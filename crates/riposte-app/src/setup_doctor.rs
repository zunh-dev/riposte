//! First-run read-only discovery, comment-preserving symlink-safe configuration setup
//! (`riposte setup`), and comprehensive environment, multi-agent, configuration, repository,
//! auto-finish, and skill diagnostics (`riposte doctor`).
//!
//! All external edges are injectable (`GitHubReader`, `ProgramRunner`, `AgentEnvProbe`, `Clock`)
//! so both CLI commands and future UI frontends stay deterministic and testable offline.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use jiff::SignedDuration;
use jiff::tz::TimeZone;
use riposte_core::agent::{AgentProvider, FinishMode};
use riposte_core::clean::{clean_multiline, clean_single_line};
use riposte_core::pull::{PrKey, is_valid_github_owner};
use toml_edit::{Array, DocumentMut, Value as TomlValue};

use crate::agent::{
    AgentEnvProbe, GrokAdapter, PROBE_COMMAND_TIMEOUT, ProviderReadiness, ProviderReadinessState,
    REX_BUNDLED_MACOS_PATH, RexSessionInfo, adapter_for, list_rex_sessions, probe_all_providers,
};
use crate::config::{Config, ConfigError, RepoConfig, TeamConfig, expand_tilde};
use crate::flows::{FlowError, is_pre_transmission_error, record_offline};
use crate::github::{GitHubError, GitHubReader, RecentPrSummary};
use crate::program::{Clock, ProgramRunner, ProgramSpec};
use crate::skills::{
    EMBEDDED_VERSION, ProviderSkillSummary, SkillInstallState, inspect_provider_skills,
    load_embedded_skills, sha256_hex,
};
use crate::store::{BudgetDecision, StoreHandle};

const DISCOVERY_LOOKBACK_DAYS: i64 = 90;
const ESTIMATED_SETUP_DISCOVERY_COST: u32 = 2;
const MAX_CLONE_SCAN_DEPTH: usize = 4;
const MAX_SCAN_DIRS_VISITED: usize = 20_000;
const MAX_TEMP_ATTEMPTS: u32 = 10_000;
static SETUP_TMP_COUNTER: AtomicU64 = AtomicU64::new(1);
const DEFAULT_SCAN_ROOTS: [&str; 10] = [
    "code",
    "dev",
    "Developer",
    "src",
    "projects",
    "repos",
    "work",
    "workspace",
    "git",
    "github",
];
const PROTECTED_HOME_DIRS: [&str; 7] = [
    "Desktop",
    "Documents",
    "Downloads",
    "Library",
    "Movies",
    "Music",
    "Pictures",
];
const SKIP_SCAN_DIRS: [&str; 8] = [
    ".git",
    "target",
    "node_modules",
    ".venv",
    "venv",
    "vendor",
    "dist",
    "build",
];

// ---------------------------------------------------------------------------
// 1. riposte setup — Read-only discovery, TOML generation, symlink-safe append
// ---------------------------------------------------------------------------

/// A local Git clone discovered on disk mapped to a validated GitHub `owner/repo` slug.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredClone {
    /// Validated `owner/repo` slug parsed from `origin`.
    pub repo_slug: String,
    /// Absolute local directory path.
    pub absolute_path: PathBuf,
    /// Portable TOML folder string (`~/...` when inside `$HOME`).
    pub config_folder: String,
    /// `true` for a primary Git clone (`.git` directory), `false` for a secondary worktree.
    pub is_primary_clone: bool,
}

/// Team key prefix inferred from recent pull request titles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredTeam {
    /// Uppercase issue-key prefix (for example `"WEB"`, `"API"`, `"KIT"`).
    pub key: String,
    /// Sorted repository slugs where this prefix appeared.
    pub repos: Vec<String>,
}

/// All strictly read-only facts gathered by [`discover_setup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupDiscovery {
    /// Inferred GitHub owners (organizations or users).
    pub owners: Vec<String>,
    /// Inferred teams from PR title issue keys.
    pub teams: Vec<DiscoveredTeam>,
    /// Unique `owner/repo` slugs seen in recent PRs over the last 90 days.
    pub active_repos: Vec<String>,
    /// Local Git clones discovered under scan roots.
    pub local_clones: Vec<DiscoveredClone>,
    /// Coding agent CLIs found on `PATH` in canonical picker order.
    pub installed_agents: Vec<AgentProvider>,
    /// Proposed `[agent].default` provider (first installed, defaulting to Claude).
    pub proposed_default_agent: AgentProvider,
    /// Existing Rex sessions discovered via `rex ls`, if Rex is available.
    pub rex_sessions: Vec<RexSessionInfo>,
    /// Non-fatal warnings collected during discovery (for example offline GitHub lookup).
    pub warnings: Vec<String>,
}

/// Result of inspecting a user-selected local directory for a target GitHub repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalFolderInspection {
    /// Directory exists, is a Git repository, and its `origin` matches the expected repository.
    Matched {
        /// Canonical `owner/repo` slug.
        repo_slug: String,
        /// Absolute path to the inspected folder.
        absolute_path: PathBuf,
        /// Portable `config.toml` folder string (`~/...` when inside `$HOME`).
        config_folder: String,
        /// `true` for a primary Git clone (`.git` directory), `false` for a secondary worktree.
        is_primary_clone: bool,
    },
    /// Directory is a Git repository, but its `origin` belongs to a different GitHub repository.
    WrongOrigin {
        /// Expected `owner/repo` slug.
        expected_repo_slug: String,
        /// Actual GitHub `owner/repo` slug parsed from `origin`.
        actual_repo_slug: String,
        /// Portable `config.toml` folder string.
        config_folder: String,
    },
    /// Directory is a Git repository, but its `origin` could not be matched to a GitHub URL
    /// (for example a custom SSH host alias or missing remote).
    MissingGitHubOrigin {
        /// Expected `owner/repo` slug.
        expected_repo_slug: String,
        /// Portable `config.toml` folder string.
        config_folder: String,
    },
    /// Directory exists, but is not a Git repository root (`.git` missing).
    NotGitRepo {
        /// Portable `config.toml` folder string.
        config_folder: String,
    },
    /// Directory path is not valid UTF-8 and cannot be stored safely in `config.toml`.
    InvalidPath,
    /// Path does not exist or is not a directory.
    NotDirectory,
}

/// Request options for [`discover_setup`].
#[derive(Debug, Clone, Default)]
pub struct SetupDiscoveryRequest {
    /// Explicit local directories to scan for Git clones (defaults to sibling roots of
    /// `existing_repos` followed by safe developer directories under `$HOME` when empty).
    pub scan_dirs: Vec<PathBuf>,
    /// Already-configured `[[repo]]` entries whose parent directories are searched first when
    /// `scan_dirs` is empty.
    pub existing_repos: Vec<RepoConfig>,
}

/// Proposed configuration write plan produced by [`build_setup_plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupPlan {
    /// Target `config.toml` path (may be a symlink).
    pub config_path: PathBuf,
    /// `true` when `config_path` already existed and will be appended cleanly.
    pub is_existing: bool,
    /// `true` when `config_path` is a symbolic link whose target will be updated in place.
    pub is_symlink: bool,
    /// Resolved target path written to disk (canonical real target behind any symlink).
    pub resolved_target_path: PathBuf,
    /// SHA-256 hex digest of the existing file observed when building this plan (`None` for fresh
    /// files), verified immediately before writing to prevent discarding concurrent edits.
    pub original_sha256: Option<String>,
    /// Human-readable preview of the proposed fresh file or minimal append block.
    pub preview: String,
    /// Complete resulting TOML validated via [`Config::parse_str`].
    pub final_content: String,
    /// Newly added `owners`.
    pub added_owners: Vec<String>,
    /// Newly added `[[team]]` entries.
    pub added_teams: Vec<TeamConfig>,
    /// Newly added `[[repo]]` entries.
    pub added_repos: Vec<RepoConfig>,
    /// `true` when saving will create or modify the configuration file.
    pub has_changes: bool,
    /// Underlying read-only discovery facts.
    pub discovery: SetupDiscovery,
}

/// Runs strictly read-only auto-discovery across GitHub (last 90 days, accounted in the rolling
/// SQLite GraphQL budget ledger), local Git clones, installed agent CLIs, and Rex sessions.
///
/// # Errors
/// Returns [`FlowError::AuthRequired`] (exit 3) when `gh` authentication is required, or
/// [`FlowError::Store`] if SQLite budget reservation fails. Non-auth GitHub or Rex probe errors
/// and rolling budget deferral degrade cleanly into [`SetupDiscovery::warnings`].
pub async fn discover_setup(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    runner: &dyn ProgramRunner,
    env: &dyn AgentEnvProbe,
    clock: &dyn Clock,
    request: &SetupDiscoveryRequest,
) -> Result<SetupDiscovery, FlowError> {
    discover_setup_with_progress(reader, store, runner, env, clock, request, |_| {}).await
}

/// Strictly read-only first-run discovery with per-stage progress callbacks so CLI and embedded
/// desktop setup flows can show live feedback before each slow I/O step.
///
/// # Errors
///
/// Returns [`FlowError::AuthRequired`] when `gh` is not authenticated or
/// [`FlowError::Store`] if SQLite budget reservation fails. Non-auth GitHub or Rex probe errors
/// and rolling budget deferral degrade cleanly into [`SetupDiscovery::warnings`].
#[allow(clippy::too_many_lines)]
pub async fn discover_setup_with_progress(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    runner: &dyn ProgramRunner,
    env: &dyn AgentEnvProbe,
    clock: &dyn Clock,
    request: &SetupDiscoveryRequest,
    mut on_progress: impl FnMut(&str),
) -> Result<SetupDiscovery, FlowError> {
    let mut warnings = Vec::new();

    // 1. Recent PRs over the last 90 days (strictly read-only, gated by rolling GraphQL ledger).
    on_progress("Checking GitHub pull requests from the last 90 days...");
    let now = clock.now();
    let lookback = SignedDuration::from_hours(DISCOVERY_LOOKBACK_DAYS * 24);
    let since_ts = now.checked_sub(lookback).unwrap_or(now);
    let since_zoned = TimeZone::UTC.to_datetime(since_ts);
    let since_date = format!(
        "{:04}-{:02}-{:02}",
        since_zoned.year(),
        since_zoned.month(),
        since_zoned.day()
    );

    let recent_prs = match store
        .reserve_graphql_points(now, ESTIMATED_SETUP_DISCOVERY_COST, false, false)
        .await?
    {
        BudgetDecision::Reserved(reservation) => {
            match reader.fetch_recent_prs_90d(&since_date).await {
                Ok(resp) => {
                    let _ = store
                        .reconcile_graphql_points(reservation.reservation_id, resp.rate_limit.cost)
                        .await?;
                    if let Ok(mut meta) = store.load_refresh_metadata().await {
                        meta.rate_limit_remaining = Some(resp.rate_limit.remaining);
                        meta.rate_limit_reset_at = resp.rate_limit.reset_at;
                        meta.offline_since = None;
                        let _ = store.save_refresh_metadata(meta).await;
                    }
                    resp.items
                }
                Err(err) => {
                    let settled_cost = if is_pre_transmission_error(&err) {
                        0
                    } else {
                        reservation.estimated_cost
                    };
                    let _ = store
                        .reconcile_graphql_points(reservation.reservation_id, settled_cost)
                        .await;
                    if matches!(err, GitHubError::Offline(_)) {
                        record_offline(store, now).await;
                    }
                    match err {
                        GitHubError::AuthRequired(msg) => return Err(FlowError::AuthRequired(msg)),
                        other => {
                            warnings.push(format!(
                                "Could not query recent GitHub pull requests: {}",
                                clean_single_line(&other.to_string())
                            ));
                            Vec::new()
                        }
                    }
                }
            }
        }
        BudgetDecision::PausedStale { .. } | BudgetDecision::DeferredCap { .. } => {
            warnings.push(
                "GitHub hourly GraphQL budget cap reached; skipping 90-day PR discovery and using local clones."
                    .to_owned(),
            );
            Vec::new()
        }
    };

    let (mut owners, teams, active_repos) = infer_from_recent_prs(&recent_prs);

    // 2. Local Git clones (blocking directory walk isolated from Tokio async workers).
    on_progress("Scanning local Git repositories...");
    let home = env.home_dir();
    let scan_roots = if request.scan_dirs.is_empty() {
        let existing_repos = request.existing_repos.clone();
        let home_for_roots = home.clone();
        tokio::task::spawn_blocking(move || {
            collect_candidate_scan_roots(&existing_repos, home_for_roots.as_deref())
        })
        .await
        .unwrap_or_default()
    } else {
        request.scan_dirs.clone()
    };
    let local_clones = scan_local_git_clones(&scan_roots, home.as_deref(), runner).await;

    // If GitHub was offline or returned zero recent PRs, infer owners from local GitHub clones.
    if owners.is_empty() {
        let mut clone_owners = BTreeSet::new();
        for clone in &local_clones {
            if let Some((owner, _)) = clone.repo_slug.split_once('/')
                && is_valid_github_owner(owner)
            {
                clone_owners.insert(owner.to_owned());
            }
        }
        owners.extend(clone_owners);
    }

    // 3. Installed coding agent CLIs in canonical picker order.
    on_progress("Checking installed coding agents...");
    let installed_agents: Vec<AgentProvider> = AgentProvider::ALL
        .into_iter()
        .filter(|provider| env.has_binary_on_path(provider.binary_name()))
        .collect();
    let proposed_default_agent = installed_agents
        .first()
        .copied()
        .unwrap_or(AgentProvider::Claude);

    // 4. Available Rex sessions (best-effort when Rex is installed).
    on_progress("Checking Rex sessions...");
    let rex_sessions = if let Some(rex_bin) = env.resolve_rex_binary() {
        list_rex_sessions(runner, &rex_bin)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    Ok(SetupDiscovery {
        owners,
        teams,
        active_repos,
        local_clones,
        installed_agents,
        proposed_default_agent,
        rex_sessions,
        warnings,
    })
}

fn infer_from_recent_prs(
    prs: &[RecentPrSummary],
) -> (Vec<String>, Vec<DiscoveredTeam>, Vec<String>) {
    let mut owner_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut team_repos: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut active_repos: BTreeSet<String> = BTreeSet::new();

    for pr in prs {
        let owner = pr.key.owner();
        if is_valid_github_owner(owner) {
            *owner_counts.entry(owner.to_owned()).or_insert(0) += 1;
        }
        let slug = pr.key.repo_slug();
        active_repos.insert(slug.clone());

        if let Some(team_key) = extract_title_team_key(&pr.title) {
            team_repos.entry(team_key).or_default().insert(slug);
        }
    }

    // Order owners by frequency descending, then alphabetically for determinism.
    let mut owner_vec: Vec<(String, usize)> = owner_counts.into_iter().collect();
    owner_vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let owners = owner_vec.into_iter().map(|(owner, _)| owner).collect();

    let teams = team_repos
        .into_iter()
        .map(|(key, repos)| DiscoveredTeam {
            key,
            repos: repos.into_iter().collect(),
        })
        .collect();

    (owners, teams, active_repos.into_iter().collect())
}

/// Extracts an uppercase issue-key prefix (such as `WEB` from `WEB-311 Mark months` or
/// `[API-408] Export history`).
pub fn extract_title_team_key(title: &str) -> Option<String> {
    let cleaned = clean_single_line(title);
    let candidate = cleaned.trim_start_matches(['[', '(']);
    let (prefix, after_dash) = candidate.split_once('-')?;
    if !(2..=10).contains(&prefix.len()) {
        return None;
    }
    let bytes = prefix.as_bytes();
    if !bytes[0].is_ascii_uppercase()
        || !bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return None;
    }
    let digit_count = after_dash.bytes().take_while(u8::is_ascii_digit).count();
    if digit_count == 0 {
        return None;
    }
    let valid_boundary = after_dash
        .as_bytes()
        .get(digit_count)
        .is_none_or(|b| matches!(b, b' ' | b':' | b']' | b')' | b'/' | b','));
    valid_boundary.then(|| prefix.to_owned())
}

/// Parses a GitHub `origin` remote URL (SSH or HTTPS) into a validated `owner/repo` slug.
pub fn parse_github_remote_url(remote_url: &str) -> Option<String> {
    let trimmed = remote_url.trim();
    let rest = trimmed
        .strip_prefix("git@github.com:")
        .or_else(|| trimmed.strip_prefix("https://github.com/"))
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("ssh://git@github.com/"))?;
    let trimmed_slash = rest.trim_end_matches('/');
    let without_git = trimmed_slash.strip_suffix(".git").unwrap_or(trimmed_slash);
    let mut parts = without_git.split('/');
    let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else {
        return None;
    };
    let key = PrKey::new(owner, repo, 1).ok()?;
    Some(key.repo_slug())
}

fn is_protected_under_base(candidate: &Path, base: &Path) -> bool {
    let Ok(rel) = candidate.strip_prefix(base) else {
        return false;
    };
    rel.components().next().is_some_and(|comp| {
        if let std::path::Component::Normal(first) = comp {
            first.to_str().is_some_and(|name| {
                PROTECTED_HOME_DIRS
                    .iter()
                    .any(|protected| name.eq_ignore_ascii_case(protected))
            })
        } else {
            false
        }
    })
}

fn is_protected_home_path(
    candidate: &Path,
    home: Option<&Path>,
    canonical_home: Option<&Path>,
) -> bool {
    home.is_some_and(|h| is_protected_under_base(candidate, h))
        || canonical_home.is_some_and(|ch| is_protected_under_base(candidate, ch))
}

fn is_excluded_scan_root(
    dir: &Path,
    canon_dir: Option<&Path>,
    home: Option<&Path>,
    canonical_home: Option<&Path>,
) -> bool {
    if dir.parent().is_none() {
        return true;
    }
    // Exclude $HOME itself and any ancestor of $HOME (such as /Users or /home) so scanning can
    // never descend into $HOME or privacy-protected subdirectories.
    if home.is_some_and(|h| h.starts_with(dir)) {
        return true;
    }
    if canonical_home
        .zip(canon_dir)
        .is_some_and(|(ch, cd)| ch.starts_with(cd))
    {
        return true;
    }
    is_protected_home_path(dir, home, canonical_home)
        || canon_dir.is_some_and(|cd| is_protected_home_path(cd, home, canonical_home))
}

/// Collects prioritized, deduplicated local directories to scan for Git clones:
/// 1. Direct parent directories of already-configured `[[repo]]` folders.
/// 2. Safe grandparent directories of already-configured `[[repo]]` folders (only when the
///    direct parent itself is not excluded).
/// 3. Existing safe developer directories under `$HOME`.
///
/// Always excludes filesystem roots, `$HOME` and its ancestors (such as `/Users` or `/home`),
/// and macOS privacy-protected home subtrees (`Desktop`, `Documents`, `Downloads`, `Library`,
/// `Movies`, `Music`, `Pictures`).
pub fn collect_candidate_scan_roots(
    existing_repos: &[RepoConfig],
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let canonical_home = home.and_then(|h| fs::canonicalize(h).ok());
    let mut roots = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push_candidate = |dir: PathBuf| -> bool {
        if !dir.is_dir() {
            return false;
        }
        let canon = fs::canonicalize(&dir).ok();
        if is_excluded_scan_root(&dir, canon.as_deref(), home, canonical_home.as_deref()) {
            return false;
        }
        let dedup_key = canon.unwrap_or_else(|| dir.clone());
        if seen.insert(dedup_key) {
            roots.push(dir);
        }
        true
    };

    // Prioritize direct siblings of existing configured repos before grandparents and defaults.
    let mut grandparents = Vec::new();
    for repo in existing_repos {
        let expanded = expand_tilde(&repo.folder, home);
        if let Some(parent) = expanded.parent() {
            let parent_canon = fs::canonicalize(parent).ok();
            let parent_excluded = is_excluded_scan_root(
                parent,
                parent_canon.as_deref(),
                home,
                canonical_home.as_deref(),
            );
            if !parent_excluded {
                let _ = push_candidate(parent.to_path_buf());
                if let Some(grandparent) = parent.parent() {
                    grandparents.push(grandparent.to_path_buf());
                }
            }
        }
    }
    for grandparent in grandparents {
        let _ = push_candidate(grandparent);
    }

    if let Some(h) = home {
        for sub in DEFAULT_SCAN_ROOTS {
            let _ = push_candidate(h.join(sub));
        }
    }

    roots
}

enum BlockingRepoScan {
    FoundPrimary(DiscoveredClone),
    NeedsGitFallback {
        fallback_worktree: Option<DiscoveredClone>,
        git_cli_candidates: Vec<(PathBuf, bool)>,
    },
}

fn scan_repo_candidates_blocking(
    target_slug: &str,
    target_repo: &str,
    existing_repos: &[RepoConfig],
    home: Option<&Path>,
) -> BlockingRepoScan {
    let canonical_home = home.and_then(|h| fs::canonicalize(h).ok());
    let roots = collect_candidate_scan_roots(existing_repos, home);
    let mut visited = BTreeSet::new();
    let mut fallback_worktree: Option<DiscoveredClone> = None;
    let mut git_cli_candidates: Vec<(PathBuf, bool)> = Vec::new();

    // Fast path: check direct `<root>/<repo>` directories first for immediate O(1) hits.
    for root in &roots {
        let direct = root.join(target_repo);
        let is_real_dir = fs::symlink_metadata(&direct)
            .is_ok_and(|meta| meta.file_type().is_dir() && !meta.file_type().is_symlink());
        if !is_real_dir {
            continue;
        }
        let canon_direct = fs::canonicalize(&direct).unwrap_or_else(|_| direct.clone());
        if is_protected_home_path(&direct, home, canonical_home.as_deref())
            || is_protected_home_path(&canon_direct, home, canonical_home.as_deref())
        {
            continue;
        }
        let git_entry = direct.join(".git");
        if !git_entry.exists() {
            continue;
        }
        visited.insert(canon_direct);
        let is_primary = git_entry.is_dir();
        if let Some(remote_url) = read_origin_from_git_config(&direct) {
            if let Some(actual) = parse_github_remote_url(&remote_url)
                && actual.eq_ignore_ascii_case(target_slug)
                && let Some(config_folder) = format_portable_folder(&direct, home)
            {
                let found = DiscoveredClone {
                    repo_slug: target_slug.to_owned(),
                    absolute_path: direct,
                    config_folder,
                    is_primary_clone: is_primary,
                };
                if is_primary {
                    return BlockingRepoScan::FoundPrimary(found);
                }
                if fallback_worktree.is_none() {
                    fallback_worktree = Some(found);
                }
            }
        } else if is_primary || fallback_worktree.is_none() {
            git_cli_candidates.push((direct, is_primary));
        }
    }

    for root in &roots {
        if visited.len() >= MAX_SCAN_DIRS_VISITED {
            break;
        }
        let canon_root = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
        let mut repo_dirs = Vec::new();
        walk_git_dirs(
            root,
            &canon_root,
            0,
            home,
            canonical_home.as_deref(),
            &mut visited,
            &mut repo_dirs,
        );
        for (dir, is_primary, config_origin) in repo_dirs {
            if let Some(remote_url) = config_origin {
                if let Some(actual) = parse_github_remote_url(&remote_url)
                    && actual.eq_ignore_ascii_case(target_slug)
                    && let Some(config_folder) = format_portable_folder(&dir, home)
                {
                    let found = DiscoveredClone {
                        repo_slug: target_slug.to_owned(),
                        absolute_path: dir,
                        config_folder,
                        is_primary_clone: is_primary,
                    };
                    if is_primary {
                        return BlockingRepoScan::FoundPrimary(found);
                    }
                    if fallback_worktree.is_none() {
                        fallback_worktree = Some(found);
                    }
                }
            } else if is_primary || fallback_worktree.is_none() {
                git_cli_candidates.push((dir, is_primary));
            }
        }
    }

    BlockingRepoScan::NeedsGitFallback {
        fallback_worktree,
        git_cli_candidates,
    }
}

/// Searches prioritized sibling roots and safe developer directories for a local Git clone whose
/// `origin` matches `repo_slug`, preferring a primary clone over a secondary worktree.
pub async fn find_local_clone_for_repo(
    repo_slug: &str,
    existing_repos: &[RepoConfig],
    home: Option<&Path>,
    runner: &dyn ProgramRunner,
) -> Option<DiscoveredClone> {
    let (owner, repo_name) = repo_slug.split_once('/')?;
    let key = PrKey::new(owner, repo_name, 1).ok()?;
    let target_slug = key.repo_slug();
    let target_repo = key.repo().to_owned();

    let existing_owned = existing_repos.to_vec();
    let home_owned = home.map(Path::to_path_buf);
    let target_slug_for_scan = target_slug.clone();
    let scan = tokio::task::spawn_blocking(move || {
        scan_repo_candidates_blocking(
            &target_slug_for_scan,
            &target_repo,
            &existing_owned,
            home_owned.as_deref(),
        )
    })
    .await
    .ok()?;

    let (mut fallback_worktree, git_cli_candidates) = match scan {
        BlockingRepoScan::FoundPrimary(found) => return Some(found),
        BlockingRepoScan::NeedsGitFallback {
            fallback_worktree,
            git_cli_candidates,
        } => (fallback_worktree, git_cli_candidates),
    };

    for (dir, is_primary) in git_cli_candidates {
        if !is_primary && fallback_worktree.is_some() {
            continue;
        }
        let Some(remote_url) = read_origin_via_git_cli(&dir, runner).await else {
            continue;
        };
        let Some(actual) = parse_github_remote_url(&remote_url) else {
            continue;
        };
        if !actual.eq_ignore_ascii_case(&target_slug) {
            continue;
        }
        let Some(config_folder) = format_portable_folder(&dir, home) else {
            continue;
        };
        let found = DiscoveredClone {
            repo_slug: target_slug.clone(),
            absolute_path: dir,
            config_folder,
            is_primary_clone: is_primary,
        };
        if is_primary {
            return Some(found);
        }
        if fallback_worktree.is_none() {
            fallback_worktree = Some(found);
        }
    }

    fallback_worktree
}

enum BlockingFolderCheck {
    NotDirectory,
    InvalidPath,
    NotGitRepo {
        config_folder: String,
    },
    GitRepo {
        config_folder: String,
        is_primary_clone: bool,
        config_origin: Option<String>,
    },
}

/// Inspects a user-selected directory to verify that it is a local Git repository matching
/// `expected_repo_slug` before saving a `[[repo]]` entry.
pub async fn inspect_local_repo_folder(
    folder: &Path,
    expected_repo_slug: &str,
    home: Option<&Path>,
    runner: &dyn ProgramRunner,
) -> LocalFolderInspection {
    let folder_owned = folder.to_path_buf();
    let home_owned = home.map(Path::to_path_buf);
    let check = tokio::task::spawn_blocking(move || {
        if !folder_owned.is_dir() {
            return BlockingFolderCheck::NotDirectory;
        }
        let Some(config_folder) = format_portable_folder(&folder_owned, home_owned.as_deref())
        else {
            return BlockingFolderCheck::InvalidPath;
        };
        let git_entry = folder_owned.join(".git");
        if !git_entry.exists() {
            return BlockingFolderCheck::NotGitRepo { config_folder };
        }
        let is_primary_clone = git_entry.is_dir();
        let config_origin = read_origin_from_git_config(&folder_owned);
        BlockingFolderCheck::GitRepo {
            config_folder,
            is_primary_clone,
            config_origin,
        }
    })
    .await
    .unwrap_or(BlockingFolderCheck::NotDirectory);

    let (config_folder, is_primary_clone, config_origin) = match check {
        BlockingFolderCheck::NotDirectory => return LocalFolderInspection::NotDirectory,
        BlockingFolderCheck::InvalidPath => return LocalFolderInspection::InvalidPath,
        BlockingFolderCheck::NotGitRepo { config_folder } => {
            return LocalFolderInspection::NotGitRepo { config_folder };
        }
        BlockingFolderCheck::GitRepo {
            config_folder,
            is_primary_clone,
            config_origin,
        } => (config_folder, is_primary_clone, config_origin),
    };

    // Fast path via `.git/config`; if it didn't yield a recognized GitHub slug (for example a
    // worktree or a global `insteadOf` alias), ask `git` directly for this single folder.
    let parsed_slug = match config_origin.as_deref().and_then(parse_github_remote_url) {
        Some(slug) => Some(slug),
        None => read_origin_via_git_cli(folder, runner)
            .await
            .as_deref()
            .and_then(parse_github_remote_url),
    };

    match parsed_slug {
        Some(actual) if actual.eq_ignore_ascii_case(expected_repo_slug) => {
            LocalFolderInspection::Matched {
                repo_slug: expected_repo_slug.to_owned(),
                absolute_path: folder.to_path_buf(),
                config_folder,
                is_primary_clone,
            }
        }
        Some(actual) => LocalFolderInspection::WrongOrigin {
            expected_repo_slug: expected_repo_slug.to_owned(),
            actual_repo_slug: actual,
            config_folder,
        },
        None => LocalFolderInspection::MissingGitHubOrigin {
            expected_repo_slug: expected_repo_slug.to_owned(),
            config_folder,
        },
    }
}

async fn scan_local_git_clones(
    roots: &[PathBuf],
    home: Option<&Path>,
    runner: &dyn ProgramRunner,
) -> Vec<DiscoveredClone> {
    let roots_owned = roots.to_vec();
    let home_owned = home.map(Path::to_path_buf);
    let repo_dirs = tokio::task::spawn_blocking(move || {
        let canonical_home = home_owned.as_deref().and_then(|h| fs::canonicalize(h).ok());
        let mut visited = BTreeSet::new();
        let mut out: Vec<(PathBuf, bool, Option<String>)> = Vec::new();
        for root in &roots_owned {
            if visited.len() >= MAX_SCAN_DIRS_VISITED {
                break;
            }
            if root.is_dir() {
                let canon_root = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
                walk_git_dirs(
                    root,
                    &canon_root,
                    0,
                    home_owned.as_deref(),
                    canonical_home.as_deref(),
                    &mut visited,
                    &mut out,
                );
            }
        }
        out
    })
    .await
    .unwrap_or_default();

    let mut by_slug: BTreeMap<String, DiscoveredClone> = BTreeMap::new();
    for (dir, is_primary, config_origin) in repo_dirs {
        let remote = match config_origin {
            Some(url) => Some(url),
            None => read_origin_via_git_cli(&dir, runner).await,
        };
        let Some(remote_url) = remote else {
            continue;
        };
        let Some(repo_slug) = parse_github_remote_url(&remote_url) else {
            continue;
        };
        let Some(config_folder) = format_portable_folder(&dir, home) else {
            continue;
        };
        let candidate = DiscoveredClone {
            repo_slug: repo_slug.clone(),
            absolute_path: dir,
            config_folder,
            is_primary_clone: is_primary,
        };
        let replace = match by_slug.get(&repo_slug) {
            None => true,
            Some(existing) => !existing.is_primary_clone && candidate.is_primary_clone,
        };
        if replace {
            by_slug.insert(repo_slug, candidate);
        }
    }

    by_slug.into_values().collect()
}

fn walk_git_dirs(
    dir: &Path,
    canon_dir: &Path,
    depth: usize,
    home: Option<&Path>,
    canonical_home: Option<&Path>,
    visited: &mut BTreeSet<PathBuf>,
    out: &mut Vec<(PathBuf, bool, Option<String>)>,
) {
    if visited.len() >= MAX_SCAN_DIRS_VISITED {
        return;
    }
    if is_protected_home_path(dir, home, canonical_home)
        || is_protected_home_path(canon_dir, home, canonical_home)
    {
        return;
    }
    if !visited.insert(canon_dir.to_path_buf()) {
        return;
    }
    let git_entry = dir.join(".git");
    if git_entry.exists() {
        let is_primary = git_entry.is_dir();
        let config_origin = read_origin_from_git_config(dir);
        out.push((dir.to_path_buf(), is_primary, config_origin));
        return;
    }
    if depth >= MAX_CLONE_SCAN_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut subdirs: Vec<(PathBuf, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file_type = entry.file_type().ok()?;
            if !file_type.is_dir() || file_type.is_symlink() {
                return None;
            }
            let name = entry.file_name();
            let name_str = name.to_str()?;
            if name_str.starts_with('.') || SKIP_SCAN_DIRS.contains(&name_str) {
                return None;
            }
            Some((entry.path(), canon_dir.join(&name)))
        })
        .collect();
    subdirs.sort_by(|a, b| a.0.cmp(&b.0));
    for (sub, canon_sub) in subdirs {
        if visited.len() >= MAX_SCAN_DIRS_VISITED {
            break;
        }
        walk_git_dirs(
            &sub,
            &canon_sub,
            depth + 1,
            home,
            canonical_home,
            visited,
            out,
        );
    }
}

fn read_origin_from_git_config(repo_dir: &Path) -> Option<String> {
    let config_path = repo_dir.join(".git").join("config");
    let raw = fs::read_to_string(config_path).ok()?;
    let mut in_origin = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_origin = trimmed.eq_ignore_ascii_case("[remote \"origin\"]");
            continue;
        }
        if in_origin
            && let Some((key, val)) = trimmed.split_once('=')
            && key.trim().eq_ignore_ascii_case("url")
        {
            let trimmed_val = val.trim();
            let unquoted = trimmed_val
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(trimmed_val)
                .trim();
            if !unquoted.is_empty() {
                return Some(unquoted.to_owned());
            }
        }
    }
    None
}

const GIT_ENV_ISOLATION_VARS: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

fn git_spec_isolated() -> ProgramSpec {
    let mut spec = ProgramSpec::new("git");
    for var in GIT_ENV_ISOLATION_VARS {
        spec = spec.env_remove(var);
    }
    spec
}

async fn read_origin_via_git_cli(repo_dir: &Path, runner: &dyn ProgramRunner) -> Option<String> {
    let spec = git_spec_isolated()
        .args([
            "-C",
            &repo_dir.to_string_lossy(),
            "remote",
            "get-url",
            "origin",
        ])
        .timeout(Some(Duration::from_secs(3)));
    let output = runner.run(&spec).await.ok()?;
    if !output.success() {
        return None;
    }
    let url = clean_single_line(&output.stdout_lossy());
    (!url.is_empty()).then_some(url)
}

fn format_portable_folder(dir: &Path, home: Option<&Path>) -> Option<String> {
    if let Some(home_dir) = home {
        if let Ok(rel) = dir.strip_prefix(home_dir)
            && !rel.as_os_str().is_empty()
        {
            return rel.to_str().map(|s| format!("~/{s}"));
        }
        if let (Ok(canon_dir), Ok(canon_home)) = (fs::canonicalize(dir), fs::canonicalize(home_dir))
            && let Ok(rel) = canon_dir.strip_prefix(&canon_home)
            && !rel.as_os_str().is_empty()
        {
            return rel.to_str().map(|s| format!("~/{s}"));
        }
    }
    dir.to_str().map(str::to_owned)
}

fn propose_rex_session_for_repo(
    repo_slug: &str,
    teams: &[DiscoveredTeam],
    rex_sessions: &[RexSessionInfo],
) -> Option<String> {
    let default_name = repo_slug.split_once('/').map_or(repo_slug, |(_, r)| r);
    // Exact case-insensitive match to default repo name needs no explicit override unless casing differs.
    if let Some(exact) = rex_sessions
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(default_name))
    {
        if exact.name == default_name {
            return None;
        }
        return Some(exact.name.clone());
    }
    // Check `owner-repo` or team-key match (for example session `api` or `WEB` for a team repo).
    let dashed = repo_slug.replace('/', "-");
    if let Some(found) = rex_sessions
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(&dashed))
    {
        return Some(found.name.clone());
    }
    for team in teams {
        if team.repos.iter().any(|r| r.eq_ignore_ascii_case(repo_slug))
            && let Some(found) = rex_sessions
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(&team.key))
        {
            return Some(found.name.clone());
        }
    }
    None
}

/// Builds a validated [`SetupPlan`] for either a brand-new `config.toml` or a comment-preserving
/// append to an existing `config.toml` (following symlinks transparently).
///
/// # Errors
/// Returns [`FlowError`] if an existing configuration file is unreadable or invalid, if no owners
/// could be discovered for a brand-new file, or if the generated TOML fails validation.
pub fn build_setup_plan(
    config_path: &Path,
    discovery: SetupDiscovery,
) -> Result<SetupPlan, FlowError> {
    let symlink_meta = fs::symlink_metadata(config_path).ok();
    let is_symlink = symlink_meta
        .as_ref()
        .is_some_and(|m| m.file_type().is_symlink());
    let is_existing = config_path.exists();
    let resolved_target_path = if is_symlink {
        fs::canonicalize(config_path).unwrap_or_else(|_| {
            fs::read_link(config_path).map_or_else(
                |_| config_path.to_path_buf(),
                |link| {
                    if link.is_absolute() {
                        link
                    } else {
                        config_path
                            .parent()
                            .map_or_else(|| link.clone(), |p| p.join(&link))
                    }
                },
            )
        })
    } else if is_existing {
        fs::canonicalize(config_path).unwrap_or_else(|_| config_path.to_path_buf())
    } else {
        config_path.to_path_buf()
    };

    if !is_existing {
        return build_fresh_setup_plan(config_path, resolved_target_path, is_symlink, discovery);
    }

    build_append_setup_plan(config_path, resolved_target_path, is_symlink, discovery)
}

fn build_fresh_setup_plan(
    config_path: &Path,
    resolved_target_path: PathBuf,
    is_symlink: bool,
    discovery: SetupDiscovery,
) -> Result<SetupPlan, FlowError> {
    if discovery.owners.is_empty() {
        return Err(FlowError::Runtime(
            "No GitHub owners were discovered from recent PRs or local clones. Create config.toml with owners = [\"acme\"] or run `gh auth login` first.".to_owned(),
        ));
    }

    let owner_set: BTreeSet<String> = discovery
        .owners
        .iter()
        .map(|o| o.to_ascii_lowercase())
        .collect();

    let added_teams: Vec<TeamConfig> = discovery
        .teams
        .iter()
        .map(|t| TeamConfig {
            key: t.key.clone(),
            repos: t.repos.clone(),
            finish: FinishMode::Hold,
            agent: None,
        })
        .collect();

    let added_repos: Vec<RepoConfig> = discovery
        .local_clones
        .iter()
        .filter(|clone| {
            clone
                .repo_slug
                .split_once('/')
                .is_some_and(|(o, _)| owner_set.contains(&o.to_ascii_lowercase()))
        })
        .map(|clone| {
            let default_rex = clone
                .repo_slug
                .split_once('/')
                .map_or_else(|| clone.repo_slug.clone(), |(_, r)| r.to_owned());
            let rex_session = propose_rex_session_for_repo(
                &clone.repo_slug,
                &discovery.teams,
                &discovery.rex_sessions,
            )
            .unwrap_or(default_rex);
            RepoConfig {
                name: clone.repo_slug.clone(),
                folder: clone.config_folder.clone(),
                rex_session,
                agent: None,
                maintainer: false,
            }
        })
        .collect();

    let mut toml = String::new();
    let _ = writeln!(toml, "# Generated by riposte setup");
    let _ = writeln!(
        toml,
        "owners = {}",
        format_toml_string_array(&discovery.owners)
    );
    let _ = writeln!(toml);
    let _ = writeln!(toml, "[agent]");
    let _ = writeln!(
        toml,
        "default = {}",
        format_toml_string(discovery.proposed_default_agent.id())
    );

    for team in &added_teams {
        let _ = writeln!(toml);
        write_team_block(&mut toml, team);
    }

    for repo in &added_repos {
        let _ = writeln!(toml);
        write_repo_block(&mut toml, repo);
    }

    // Validate generated TOML before ever previewing or saving.
    Config::parse_str(&toml, config_path)
        .map_err(|err| FlowError::Runtime(format!("generated invalid config: {err}")))?;

    let added_owners = discovery.owners.clone();
    Ok(SetupPlan {
        config_path: config_path.to_path_buf(),
        is_existing: false,
        is_symlink,
        resolved_target_path,
        original_sha256: None,
        preview: toml.clone(),
        final_content: toml,
        added_owners,
        added_teams,
        added_repos,
        has_changes: true,
        discovery,
    })
}

#[allow(clippy::too_many_lines)]
fn build_append_setup_plan(
    config_path: &Path,
    resolved_target_path: PathBuf,
    is_symlink: bool,
    discovery: SetupDiscovery,
) -> Result<SetupPlan, FlowError> {
    let existing_raw = fs::read_to_string(&resolved_target_path)?;
    let original_sha256 = Some(sha256_hex(existing_raw.as_bytes()));
    let existing_cfg = Config::parse_str(&existing_raw, config_path)
        .map_err(|err| FlowError::Runtime(clean_multiline(&err.to_string())))?;

    let added_owners: Vec<String> = discovery
        .owners
        .iter()
        .filter(|owner| {
            !existing_cfg
                .owners
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(owner))
        })
        .cloned()
        .collect();

    let mut combined_owners: BTreeSet<String> = existing_cfg
        .owners
        .iter()
        .map(|o| o.to_ascii_lowercase())
        .collect();
    for owner in &added_owners {
        combined_owners.insert(owner.to_ascii_lowercase());
    }

    let added_teams: Vec<TeamConfig> = discovery
        .teams
        .iter()
        .filter(|t| existing_cfg.team_by_key(&t.key).is_none())
        .map(|t| TeamConfig {
            key: t.key.clone(),
            repos: t.repos.clone(),
            finish: FinishMode::Hold,
            agent: None,
        })
        .collect();

    let added_repos: Vec<RepoConfig> = discovery
        .local_clones
        .iter()
        .filter(|clone| {
            clone
                .repo_slug
                .split_once('/')
                .is_some_and(|(o, _)| combined_owners.contains(&o.to_ascii_lowercase()))
                && !existing_cfg
                    .repos
                    .iter()
                    .any(|r| r.name.eq_ignore_ascii_case(&clone.repo_slug))
        })
        .map(|clone| {
            let default_rex = clone
                .repo_slug
                .split_once('/')
                .map_or_else(|| clone.repo_slug.clone(), |(_, r)| r.to_owned());
            let rex_session = propose_rex_session_for_repo(
                &clone.repo_slug,
                &discovery.teams,
                &discovery.rex_sessions,
            )
            .unwrap_or(default_rex);
            RepoConfig {
                name: clone.repo_slug.clone(),
                folder: clone.config_folder.clone(),
                rex_session,
                agent: None,
                maintainer: false,
            }
        })
        .collect();

    let has_changes =
        !added_owners.is_empty() || !added_teams.is_empty() || !added_repos.is_empty();
    if !has_changes {
        return Ok(SetupPlan {
            config_path: config_path.to_path_buf(),
            is_existing: true,
            is_symlink,
            resolved_target_path,
            original_sha256,
            preview: String::new(),
            final_content: existing_raw,
            added_owners,
            added_teams,
            added_repos,
            has_changes: false,
            discovery,
        });
    }

    // Preserve existing lines and comments verbatim: only touch `owners` via toml_edit if new
    // owners were found; otherwise start from `existing_raw` untouched and append missing blocks.
    let mut base_content = if added_owners.is_empty() {
        existing_raw
    } else {
        let mut doc = existing_raw.parse::<DocumentMut>().map_err(|err| {
            FlowError::Runtime(format!(
                "could not preserve TOML comments while updating owners: {}",
                clean_single_line(&err.to_string())
            ))
        })?;
        if let Some(owners_arr) = doc.get_mut("owners").and_then(|item| item.as_array_mut()) {
            for owner in &added_owners {
                owners_arr.push(owner.as_str());
            }
        } else {
            let mut arr = Array::new();
            for owner in &existing_cfg.owners {
                arr.push(owner.as_str());
            }
            for owner in &added_owners {
                arr.push(owner.as_str());
            }
            doc["owners"] = toml_edit::value(arr);
        }
        doc.to_string()
    };

    let mut append_block = String::new();
    for team in &added_teams {
        if !append_block.is_empty() {
            append_block.push('\n');
        }
        write_team_block(&mut append_block, team);
    }
    for repo in &added_repos {
        if !append_block.is_empty() {
            append_block.push('\n');
        }
        write_repo_block(&mut append_block, repo);
    }

    if !append_block.is_empty() {
        if !base_content.ends_with('\n') {
            base_content.push('\n');
        }
        if !base_content.ends_with("\n\n") {
            base_content.push('\n');
        }
        base_content.push_str(&append_block);
    }

    // Validate the full resulting configuration before previewing or saving.
    Config::parse_str(&base_content, config_path)
        .map_err(|err| FlowError::Runtime(format!("merged config failed validation: {err}")))?;

    let mut preview = String::new();
    if !added_owners.is_empty() {
        let _ = writeln!(
            preview,
            "# Add to owners: {}",
            format_toml_string_array(&added_owners)
        );
    }
    if !append_block.is_empty() {
        if !preview.is_empty() {
            preview.push('\n');
        }
        preview.push_str(&append_block);
    }

    Ok(SetupPlan {
        config_path: config_path.to_path_buf(),
        is_existing: true,
        is_symlink,
        resolved_target_path,
        original_sha256,
        preview,
        final_content: base_content,
        added_owners,
        added_teams,
        added_repos,
        has_changes: true,
        discovery,
    })
}

fn write_team_block(out: &mut String, team: &TeamConfig) {
    let _ = writeln!(out, "[[team]]");
    let _ = writeln!(out, "key = {}", format_toml_string(&team.key));
    if !team.repos.is_empty() {
        let _ = writeln!(out, "repos = {}", format_toml_string_array(&team.repos));
    }
    let _ = writeln!(out, "finish = {}", format_toml_string(team.finish.as_str()));
}

fn write_repo_block(out: &mut String, repo: &RepoConfig) {
    let _ = writeln!(out, "[[repo]]");
    let _ = writeln!(out, "name = {}", format_toml_string(&repo.name));
    let _ = writeln!(out, "folder = {}", format_toml_string(&repo.folder));
    let default_rex = repo
        .name
        .split_once('/')
        .map_or(repo.name.as_str(), |(_, r)| r);
    if repo.rex_session != default_rex {
        let _ = writeln!(
            out,
            "rex_session = {}",
            format_toml_string(&repo.rex_session)
        );
    }
}

fn format_toml_string(raw: &str) -> String {
    TomlValue::from(raw).to_string()
}

fn format_toml_string_array(values: &[String]) -> String {
    let mut arr = Array::new();
    for val in values {
        arr.push(val.as_str());
    }
    TomlValue::Array(arr).to_string()
}

/// Applies a validated [`SetupPlan`] atomically to disk without discarding concurrent edits.
///
/// Verifies that the resolved target file has not changed since previewing, preserves dotfile
/// symlinks, and uses user-only permissions (`0700` new parent dirs, `0600` temp file atomically
/// renamed into place) on Unix.
///
/// # Errors
/// Returns [`FlowError`] if validation fails, if concurrent edits occurred since previewing, or if
/// disk I/O fails.
pub fn apply_setup_plan(plan: &SetupPlan) -> Result<(), FlowError> {
    apply_setup_plan_with_hook(plan, |_| {})
}

fn apply_setup_plan_with_hook<H>(plan: &SetupPlan, before_commit_hook: H) -> Result<(), FlowError>
where
    H: FnMut(&Path),
{
    if !plan.has_changes {
        return Ok(());
    }

    write_config(
        &plan.config_path,
        &plan.resolved_target_path,
        plan.original_sha256.as_deref(),
        &plan.final_content,
        before_commit_hook,
    )
}

pub fn write_config(
    config_path: &Path,
    target: &Path,
    original_sha256: Option<&str>,
    content: &str,
    mut before_commit_hook: impl FnMut(&Path),
) -> Result<(), FlowError> {
    // Re-verify TOML validity right before writing.
    Config::parse_str(content, config_path)
        .map_err(|err| FlowError::Runtime(format!("refusing to write invalid config: {err}")))?;

    // Fast-fail before creating directories if a fresh target already appeared.
    if original_sha256.is_none() {
        match fs::symlink_metadata(target) {
            Ok(_) => {
                return Err(FlowError::Runtime(format!(
                    "configuration file {} was created while waiting for confirmation; aborting without overwriting it",
                    clean_single_line(&target.to_string_lossy())
                )));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }

    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        create_config_dirs_0700(parent)?;
    }

    // Serialize concurrent Riposte writers via an exclusive `0600` sibling lock, stage and fsync
    // the temp file first, then atomically publish (hard_link for fresh creation, re-verified
    // hash + rename for existing updates) keeping any symlink pointing to `target` intact.
    let lock_path = sibling_config_lock_path(target);
    let _lock = acquire_config_lock_0600(&lock_path)?;

    verify_setup_target_unchanged(original_sha256, target, "while waiting for confirmation")?;
    let tmp_path = stage_temp_config_file_0600(target, content.as_bytes())?;

    before_commit_hook(target);

    if original_sha256.is_some() {
        if let Err(err) = verify_setup_target_unchanged(original_sha256, target, "during write") {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        if let Err(err) = fs::rename(&tmp_path, target) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        Ok(())
    } else {
        publish_new_config_file(&tmp_path, target, content.as_bytes())
    }
}

fn verify_setup_target_unchanged(
    original_sha256: Option<&str>,
    target: &Path,
    phase: &str,
) -> Result<(), FlowError> {
    if original_sha256.is_some() {
        let current_bytes = match fs::read(target) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(FlowError::Runtime(format!(
                    "configuration file {} was removed {phase}; aborting without overwriting",
                    clean_single_line(&target.to_string_lossy())
                )));
            }
            Err(err) => return Err(err.into()),
        };
        let current_sha = sha256_hex(&current_bytes);
        if original_sha256 != Some(current_sha.as_str()) {
            return Err(FlowError::Runtime(format!(
                "configuration file {} was modified {phase}; aborting without discarding concurrent edits",
                clean_single_line(&target.to_string_lossy())
            )));
        }
    } else {
        match fs::symlink_metadata(target) {
            Ok(_) => {
                return Err(FlowError::Runtime(format!(
                    "configuration file {} was created {phase}; aborting without overwriting it",
                    clean_single_line(&target.to_string_lossy())
                )));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

fn sibling_config_lock_path(target: &Path) -> PathBuf {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let base_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.toml");
    parent.join(format!(".{base_name}.riposte.lock"))
}

fn acquire_config_lock_0600(lock_path: &Path) -> Result<fs::File, FlowError> {
    if let Ok(meta) = fs::symlink_metadata(lock_path)
        && meta.file_type().is_symlink()
    {
        return Err(FlowError::Runtime(format!(
            "refusing symlinked configuration lock file {}",
            clean_single_line(&lock_path.to_string_lossy())
        )));
    }
    let file = open_config_lock_file_0600(lock_path)?;
    file.lock()?;
    Ok(file)
}

#[cfg(unix)]
fn open_config_lock_file_0600(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

#[cfg(not(unix))]
fn open_config_lock_file_0600(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

#[cfg(unix)]
fn create_config_dirs_0700(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    if dir.is_dir() {
        return Ok(());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn create_config_dirs_0700(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

fn stage_temp_config_file_0600(target: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    use std::io::Write as _;

    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let base_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.toml");
    let pid = std::process::id();

    let (tmp_path, mut file) = {
        let mut created = None;
        for _ in 0..MAX_TEMP_ATTEMPTS {
            let seq = SETUP_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!(".{base_name}.tmp.{pid}.{seq}"));
            let open_res = open_new_file_0600(&candidate);
            match open_res {
                Ok(f) => {
                    created = Some((candidate, f));
                    break;
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(err),
            }
        }
        created.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                "could not allocate unique temporary config file",
            )
        })?
    };

    let write_res = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(tmp_path)
}

fn publish_new_config_file(tmp_path: &Path, target: &Path, bytes: &[u8]) -> Result<(), FlowError> {
    use std::io::Write as _;

    match fs::hard_link(tmp_path, target) {
        Ok(()) => {
            let _ = fs::remove_file(tmp_path);
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(tmp_path);
            Err(FlowError::Runtime(format!(
                "configuration file {} was created during write; aborting without overwriting it",
                clean_single_line(&target.to_string_lossy())
            )))
        }
        Err(err) if err.kind() == io::ErrorKind::Unsupported => {
            let _ = fs::remove_file(tmp_path);
            match open_new_file_0600(target) {
                Ok(mut file) => {
                    let write_res = (|| -> io::Result<()> {
                        file.write_all(bytes)?;
                        file.sync_all()
                    })();
                    if let Err(write_err) = write_res {
                        let _ = fs::remove_file(target);
                        return Err(write_err.into());
                    }
                    Ok(())
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    Err(FlowError::Runtime(format!(
                        "configuration file {} was created during write; aborting without overwriting it",
                        clean_single_line(&target.to_string_lossy())
                    )))
                }
                Err(e) => Err(e.into()),
            }
        }
        Err(err) => {
            let _ = fs::remove_file(tmp_path);
            Err(err.into())
        }
    }
}

#[cfg(unix)]
fn open_new_file_0600(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

#[cfg(not(unix))]
fn open_new_file_0600(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// Formats a sanitized preview of [`SetupPlan`] for display prior to confirmation.
pub fn format_setup_preview(plan: &SetupPlan) -> String {
    let mut out = String::new();
    for warning in &plan.discovery.warnings {
        let _ = writeln!(out, "Warning: {}", clean_single_line(warning));
    }

    let path_str = clean_single_line(&plan.config_path.to_string_lossy());
    if !plan.has_changes {
        let _ = writeln!(
            out,
            "Configuration at {path_str} is already up to date; nothing to add."
        );
        return out;
    }

    if plan.is_existing {
        let symlink_note = if plan.is_symlink {
            format!(
                " (following symlink to {})",
                clean_single_line(&plan.resolved_target_path.to_string_lossy())
            )
        } else {
            String::new()
        };
        let _ = writeln!(
            out,
            "Proposed additions to {path_str}{symlink_note} (existing lines and comments stay untouched):"
        );
    } else {
        let _ = writeln!(out, "Proposed configuration for {path_str}:");
    }

    let _ = writeln!(out, "---");
    out.push_str(&plan.preview);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    let _ = writeln!(out, "---");
    out
}

// ---------------------------------------------------------------------------
// 2. riposte doctor — Comprehensive workstation, agent, config, and skill checks
// ---------------------------------------------------------------------------

/// Severity of an individual check in [`DoctorReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoctorSeverity {
    /// Check passed cleanly.
    Ok,
    /// Informational note (optional integration absent or fallback active).
    Info,
    /// High-visibility warning (such as `finish = "auto"` or hand-edited skills).
    Warning,
    /// Blocking problem causing `riposte doctor` to return exit code `1` (or `3` for `gh` auth).
    Blocking,
}

/// Single diagnostic check produced by [`run_doctor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorCheck {
    /// Logical group (`gh`, `git`, `rex`, `agent`, `config`, `repo`, `auto`, `skills`).
    pub category: String,
    /// Concise check label.
    pub name: String,
    /// Outcome severity.
    pub severity: DoctorSeverity,
    /// Sanitized plain-English explanation.
    pub detail: String,
    /// Optional exact remediation command.
    pub remedy: Option<String>,
}

/// Complete diagnostic checklist returned by [`run_doctor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    /// Ordered diagnostic items.
    pub checks: Vec<DoctorCheck>,
    /// `true` when GitHub CLI sign-in (`gh auth login`) is required (maps to exit code `3`).
    pub auth_required: bool,
    /// Teams configured with `finish = "auto"` alongside their repository slugs.
    pub auto_scopes: Vec<(String, Vec<String>)>,
    /// Readiness probe results for all four coding agent providers in canonical picker order.
    pub provider_readiness: [ProviderReadiness; 4],
}

impl DoctorReport {
    /// Deterministic CLI exit code (`3` if `gh` sign-in required, `1` on blocking failure, else `0`).
    pub fn exit_code(&self) -> u8 {
        if self.auth_required {
            3
        } else {
            u8::from(
                self.checks
                    .iter()
                    .any(|c| c.severity == DoctorSeverity::Blocking),
            )
        }
    }

    /// Returns `true` when zero blocking checks failed and `gh` is signed in.
    pub fn is_healthy(&self) -> bool {
        self.exit_code() == 0
    }
}

/// Runs all `riposte doctor` checks using injectable `runner` and `env`.
#[allow(clippy::too_many_lines)]
pub async fn run_doctor(
    config_path: &Path,
    runner: &dyn ProgramRunner,
    env: &dyn AgentEnvProbe,
) -> DoctorReport {
    let mut checks = Vec::new();
    let mut auth_required = false;

    // 1. gh binary & `gh auth status`
    if env.has_binary_on_path("gh") {
        let auth_spec = ProgramSpec::new("gh")
            .args(["auth", "status"])
            .timeout(Some(PROBE_COMMAND_TIMEOUT));
        match runner.run(&auth_spec).await {
            Ok(out) if out.success() => {
                checks.push(DoctorCheck {
                    category: "gh".to_owned(),
                    name: "GitHub CLI (gh)".to_owned(),
                    severity: DoctorSeverity::Ok,
                    detail: "gh installed and signed in".to_owned(),
                    remedy: None,
                });
            }
            Ok(out) => {
                auth_required = true;
                let msg = clean_single_line(&out.stderr_lossy());
                let detail = if msg.is_empty() {
                    "gh is not signed in".to_owned()
                } else {
                    format!("gh is not signed in ({msg})")
                };
                checks.push(DoctorCheck {
                    category: "gh".to_owned(),
                    name: "GitHub CLI (gh)".to_owned(),
                    severity: DoctorSeverity::Blocking,
                    detail,
                    remedy: Some("Run `gh auth login`".to_owned()),
                });
            }
            Err(err) => {
                checks.push(DoctorCheck {
                    category: "gh".to_owned(),
                    name: "GitHub CLI (gh)".to_owned(),
                    severity: DoctorSeverity::Blocking,
                    detail: format!(
                        "failed to check gh auth status: {}",
                        clean_single_line(&err.to_string())
                    ),
                    remedy: Some("Run `gh auth status` or `gh auth login`".to_owned()),
                });
            }
        }
    } else {
        checks.push(DoctorCheck {
            category: "gh".to_owned(),
            name: "GitHub CLI (gh)".to_owned(),
            severity: DoctorSeverity::Blocking,
            detail: "gh binary not found on PATH".to_owned(),
            remedy: Some("Install GitHub CLI (gh) and run `gh auth login`".to_owned()),
        });
    }

    // 2. git binary
    if env.has_binary_on_path("git") {
        checks.push(DoctorCheck {
            category: "git".to_owned(),
            name: "Git".to_owned(),
            severity: DoctorSeverity::Ok,
            detail: "git found on PATH".to_owned(),
            remedy: None,
        });
    } else {
        checks.push(DoctorCheck {
            category: "git".to_owned(),
            name: "Git".to_owned(),
            severity: DoctorSeverity::Blocking,
            detail: "git binary not found on PATH".to_owned(),
            remedy: Some("Install git and ensure it is on PATH".to_owned()),
        });
    }

    // 3. System time zone detection
    match env.system_time_zone() {
        Ok(tz) => {
            let label = format_detected_time_zone(&tz);
            checks.push(DoctorCheck {
                category: "timezone".to_owned(),
                name: "Time zone".to_owned(),
                severity: DoctorSeverity::Ok,
                detail: format!("detected system time zone: {label}"),
                remedy: None,
            });
        }
        Err(reason) => {
            checks.push(DoctorCheck {
                category: "timezone".to_owned(),
                name: "Time zone".to_owned(),
                severity: DoctorSeverity::Warning,
                detail: format!(
                    "could not detect system time zone (falling back to UTC): {}",
                    clean_single_line(&reason)
                ),
                remedy: Some(
                    "Set TZ (for example `TZ=Europe/Helsinki`) or verify your system time zone settings"
                        .to_owned(),
                ),
            });
        }
    }

    // 4. Rex binary (PATH + bundled macOS path) & REX_BLOCK
    let rex_bin = env.resolve_rex_binary();
    let in_rex = env.in_rex();
    match &rex_bin {
        Some(path) => {
            let source = if path == REX_BUNDLED_MACOS_PATH {
                "bundled Rex.app helper"
            } else {
                "PATH"
            };
            let block_note = if in_rex {
                "running inside Rex (REX_BLOCK set)"
            } else {
                "outside Rex session (REX_BLOCK unset)"
            };
            checks.push(DoctorCheck {
                category: "rex".to_owned(),
                name: "Rex".to_owned(),
                severity: DoctorSeverity::Ok,
                detail: format!("rex found via {source}; {block_note}"),
                remedy: None,
            });
        }
        None => {
            checks.push(DoctorCheck {
                category: "rex".to_owned(),
                name: "Rex".to_owned(),
                severity: DoctorSeverity::Info,
                detail: "rex not found on PATH or bundled macOS path (standard terminal mode)"
                    .to_owned(),
                remedy: None,
            });
        }
    }

    // 4. Configuration validity + auto_scopes + local repo folders
    let mut auto_scopes: Vec<(String, Vec<String>)> = Vec::new();
    let loaded_config = if config_path.exists() {
        match Config::load_from_path(config_path) {
            Ok(cfg) => {
                checks.push(DoctorCheck {
                    category: "config".to_owned(),
                    name: "Configuration".to_owned(),
                    severity: DoctorSeverity::Ok,
                    detail: format!(
                        "valid ({}, {} owner(s), {} team(s), {} repo(s))",
                        clean_single_line(&config_path.to_string_lossy()),
                        cfg.owners.len(),
                        cfg.teams.len(),
                        cfg.repos.len()
                    ),
                    remedy: None,
                });
                Some(cfg)
            }
            Err(ConfigError::Invalid(diag)) => {
                checks.push(DoctorCheck {
                    category: "config".to_owned(),
                    name: "Configuration".to_owned(),
                    severity: DoctorSeverity::Blocking,
                    detail: clean_multiline(&diag.to_string()),
                    remedy: Some(format!(
                        "Fix line {} in {} and re-run `riposte config check`",
                        diag.line,
                        clean_single_line(&diag.file.to_string_lossy())
                    )),
                });
                None
            }
            Err(err) => {
                checks.push(DoctorCheck {
                    category: "config".to_owned(),
                    name: "Configuration".to_owned(),
                    severity: DoctorSeverity::Blocking,
                    detail: clean_single_line(&err.to_string()),
                    remedy: Some(
                        "Verify file permissions and run `riposte config check`".to_owned(),
                    ),
                });
                None
            }
        }
    } else {
        checks.push(DoctorCheck {
            category: "config".to_owned(),
            name: "Configuration".to_owned(),
            severity: DoctorSeverity::Blocking,
            detail: format!(
                "{} does not exist",
                clean_single_line(&config_path.to_string_lossy())
            ),
            remedy: Some("Run `riposte setup` to create config.toml".to_owned()),
        });
        None
    };

    if let Some(cfg) = &loaded_config {
        // High-visibility highlight of every team/repo with finish = "auto".
        for team in cfg.auto_teams() {
            auto_scopes.push((team.key.clone(), team.repos.clone()));
            let repos_text = if team.repos.is_empty() {
                "title-matched PRs".to_owned()
            } else {
                team.repos
                    .iter()
                    .map(|r| clean_single_line(r))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            checks.push(DoctorCheck {
                category: "auto".to_owned(),
                name: format!("Auto finish: team {}", clean_single_line(&team.key)),
                severity: DoctorSeverity::Warning,
                detail: format!(
                    "finish = \"auto\" is active for team {} ({repos_text}); agents can approve or merge without asking",
                    clean_single_line(&team.key)
                ),
                remedy: Some("Change finish = \"hold\" in config.toml if you want go-ahead prompts".to_owned()),
            });
        }

        // Local [[repo]] folder & git repository verification.
        let home = env.home_dir();
        for repo in &cfg.repos {
            let expanded = expand_tilde(&repo.folder, home.as_deref());
            let clean_repo = clean_single_line(&repo.name);
            let clean_dir = clean_single_line(&expanded.to_string_lossy());
            if !env.is_dir(&expanded) {
                checks.push(DoctorCheck {
                    category: "repo".to_owned(),
                    name: format!("Repo {clean_repo}"),
                    severity: DoctorSeverity::Blocking,
                    detail: format!("folder {clean_dir} does not exist"),
                    remedy: Some(format!(
                        "Update [[repo]] folder for {clean_repo} or run `riposte setup`"
                    )),
                });
            } else if !is_git_repository(&expanded, runner).await {
                checks.push(DoctorCheck {
                    category: "repo".to_owned(),
                    name: format!("Repo {clean_repo}"),
                    severity: DoctorSeverity::Blocking,
                    detail: format!("{clean_dir} exists but is not a Git repository"),
                    remedy: Some(format!(
                        "Point [[repo]] for {clean_repo} at a valid Git checkout"
                    )),
                });
            } else {
                checks.push(DoctorCheck {
                    category: "repo".to_owned(),
                    name: format!("Repo {clean_repo}"),
                    severity: DoctorSeverity::Ok,
                    detail: format!("Git checkout verified at {clean_dir}"),
                    remedy: None,
                });
            }
        }
    }

    // 5. Inspect embedded skills across all 4 providers once (preserving errors!), then probe all 4 agent CLIs.
    let skill_env = env.skill_env();
    let embedded_assets = load_embedded_skills();
    let mut skill_results: BTreeMap<AgentProvider, Result<ProviderSkillSummary, String>> =
        BTreeMap::new();
    let mut ok_skill_summaries: Vec<ProviderSkillSummary> = Vec::new();
    for provider in AgentProvider::ALL {
        match inspect_provider_skills(&skill_env, provider, &embedded_assets) {
            Ok(summary) => {
                ok_skill_summaries.push(summary.clone());
                skill_results.insert(provider, Ok(summary));
            }
            Err(err) => {
                skill_results.insert(provider, Err(clean_single_line(&err.to_string())));
            }
        }
    }

    let provider_readiness = probe_all_providers(runner, env, Some(&ok_skill_summaries)).await;
    let referenced_agents: BTreeSet<AgentProvider> =
        loaded_config.as_ref().map_or_else(BTreeSet::new, |cfg| {
            cfg.referenced_agents().into_iter().collect()
        });

    let any_installed = provider_readiness
        .iter()
        .any(|p| !matches!(p.state, ProviderReadinessState::MissingBinary));
    if !any_installed {
        checks.push(DoctorCheck {
            category: "agent".to_owned(),
            name: "Coding agents".to_owned(),
            severity: DoctorSeverity::Blocking,
            detail: "no supported coding agent CLI (claude, agy, codex, grok) found on PATH"
                .to_owned(),
            remedy: Some("Install at least one of claude, agy, codex, or grok".to_owned()),
        });
    }

    for readiness in &provider_readiness {
        let provider = readiness.provider;
        let is_configured = referenced_agents.contains(&provider);
        let print_note = if readiness.capabilities.supports_print_report {
            "tool-free print report: supported"
        } else {
            "tool-free print report: facts-only fallback"
        };
        let extra_note = if provider == AgentProvider::Grok {
            let inspect_note = if matches!(readiness.state, ProviderReadinessState::MissingBinary) {
                ""
            } else if run_grok_inspect_health(runner).await {
                "; inspect ok"
            } else {
                "; inspect unavailable"
            };
            if readiness.capabilities.has_native_background {
                format!("; grok persist: enabled (tmux found){inspect_note}")
            } else {
                format!(
                    "; grok persist: unavailable (tmux not on PATH; Rex/resume fallback){inspect_note}"
                )
            }
        } else {
            String::new()
        };

        let (severity, detail, remedy) = match &readiness.state {
            ProviderReadinessState::Ready => (
                DoctorSeverity::Ok,
                format!("{} ready ({print_note}{extra_note})", readiness.binary),
                None,
            ),
            ProviderReadinessState::MissingBinary => (
                if is_configured {
                    DoctorSeverity::Blocking
                } else {
                    DoctorSeverity::Info
                },
                format!("{} not found on PATH ({print_note})", readiness.binary),
                is_configured.then(|| readiness.remedy.clone()),
            ),
            ProviderReadinessState::NotSignedIn => (
                if is_configured {
                    DoctorSeverity::Blocking
                } else {
                    DoctorSeverity::Warning
                },
                format!(
                    "{} installed but not signed in ({print_note}{extra_note})",
                    readiness.binary
                ),
                Some(readiness.remedy.clone()),
            ),
            ProviderReadinessState::AuthCheckFailed {
                detail: auth_detail,
            } => (
                if is_configured {
                    DoctorSeverity::Blocking
                } else {
                    DoctorSeverity::Warning
                },
                format!(
                    "{} auth check failed: {auth_detail} ({print_note}{extra_note})",
                    readiness.binary
                ),
                Some(readiness.remedy.clone()),
            ),
            ProviderReadinessState::SkillsMissing => (
                if is_configured {
                    DoctorSeverity::Blocking
                } else {
                    DoctorSeverity::Warning
                },
                format!(
                    "{} installed and signed in, but Riposte skills are missing ({print_note}{extra_note})",
                    readiness.binary
                ),
                Some(format!(
                    "Run `riposte skills install --agent {}`",
                    provider.id()
                )),
            ),
            ProviderReadinessState::SkillsMismatch {
                installed_version,
                expected_version,
            } => (
                if is_configured {
                    DoctorSeverity::Blocking
                } else {
                    DoctorSeverity::Warning
                },
                format!(
                    "{} skills version {installed_version} != riposte {expected_version} ({print_note}{extra_note})",
                    readiness.binary
                ),
                Some(format!(
                    "Run `riposte skills install --agent {}`",
                    provider.id()
                )),
            ),
            ProviderReadinessState::SkillsCheckFailed {
                detail: skill_detail,
            } => (
                if is_configured {
                    DoctorSeverity::Blocking
                } else {
                    DoctorSeverity::Warning
                },
                format!(
                    "{} skills check failed: {skill_detail} ({print_note}{extra_note})",
                    readiness.binary
                ),
                Some(readiness.remedy.clone()),
            ),
        };

        checks.push(DoctorCheck {
            category: "agent".to_owned(),
            name: format!("Agent {}", provider.display_name()),
            severity,
            detail,
            remedy,
        });

        // Dedicated skill alignment entry for installed or configured providers.
        if !matches!(readiness.state, ProviderReadinessState::MissingBinary) || is_configured {
            match skill_results.get(&provider) {
                Some(Ok(summary)) => {
                    let hand_edited_count = summary
                        .files
                        .iter()
                        .filter(|f| matches!(f.state, SkillInstallState::HandEdited { .. }))
                        .count();
                    let (skill_sev, skill_detail, skill_remedy) = if let Some((inst, exp)) =
                        summary.version_mismatch()
                    {
                        (
                            if is_configured {
                                DoctorSeverity::Blocking
                            } else {
                                DoctorSeverity::Warning
                            },
                            format!("skills mismatch ({inst} != {exp})"),
                            Some(format!(
                                "Run `riposte skills install --agent {}`",
                                provider.id()
                            )),
                        )
                    } else if summary.has_missing_skills() {
                        (
                            if is_configured {
                                DoctorSeverity::Blocking
                            } else {
                                DoctorSeverity::Warning
                            },
                            format!("{} skill(s) not installed", summary.missing_skills().len()),
                            Some(format!(
                                "Run `riposte skills install --agent {}`",
                                provider.id()
                            )),
                        )
                    } else if hand_edited_count > 0 {
                        (
                            DoctorSeverity::Warning,
                            format!(
                                "skills aligned to v{EMBEDDED_VERSION} ({hand_edited_count} hand-edited file(s))"
                            ),
                            Some("Run `riposte skills status` to review local edits".to_owned()),
                        )
                    } else {
                        (
                            DoctorSeverity::Ok,
                            format!(
                                "skills aligned to v{EMBEDDED_VERSION} ({} target dir(s))",
                                adapter_for(provider).skill_dirs(&skill_env).len()
                            ),
                            None,
                        )
                    };

                    checks.push(DoctorCheck {
                        category: "skills".to_owned(),
                        name: format!("Skills ({})", provider.display_name()),
                        severity: skill_sev,
                        detail: skill_detail,
                        remedy: skill_remedy,
                    });
                }
                Some(Err(err_msg)) => {
                    checks.push(DoctorCheck {
                        category: "skills".to_owned(),
                        name: format!("Skills ({})", provider.display_name()),
                        severity: if is_configured {
                            DoctorSeverity::Blocking
                        } else {
                            DoctorSeverity::Warning
                        },
                        detail: format!("failed to inspect skills: {err_msg}"),
                        remedy: Some(format!(
                            "Run `riposte skills status --agent {}`",
                            provider.id()
                        )),
                    });
                }
                None => {}
            }
        }
    }

    DoctorReport {
        checks,
        auth_required,
        auto_scopes,
        provider_readiness,
    }
}

fn format_detected_time_zone(tz: &TimeZone) -> String {
    if let Some(name) = tz.iana_name() {
        return clean_single_line(name);
    }
    if let Ok(offset) = tz.to_fixed_offset() {
        return format!("UTC{offset}");
    }
    clean_single_line(&format!("{tz:?}"))
}

async fn is_git_repository(folder: &Path, runner: &dyn ProgramRunner) -> bool {
    let spec = git_spec_isolated()
        .args([
            "-C",
            &folder.to_string_lossy(),
            "rev-parse",
            "--show-toplevel",
        ])
        .timeout(Some(Duration::from_secs(3)));
    let Ok(out) = runner.run(&spec).await else {
        return false;
    };
    if !out.success() {
        return false;
    }
    let stdout = out.stdout_lossy();
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return false;
    }
    let toplevel = Path::new(trimmed);
    match (fs::canonicalize(toplevel), fs::canonicalize(folder)) {
        (Ok(canon_top), Ok(canon_folder)) => canon_top == canon_folder,
        _ => toplevel == folder,
    }
}

async fn run_grok_inspect_health(runner: &dyn ProgramRunner) -> bool {
    let spec = GrokAdapter::build_inspect_spec(None);
    runner.run(&spec).await.is_ok_and(|out| out.success())
}

/// Formats [`DoctorReport`] as a crisp, sanitized, actionable checklist.
pub fn format_doctor_report(report: &DoctorReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Riposte doctor (v{EMBEDDED_VERSION}):");

    if !report.auto_scopes.is_empty() {
        let labels: Vec<String> = report
            .auto_scopes
            .iter()
            .map(|(team, repos)| {
                if repos.is_empty() {
                    clean_single_line(team)
                } else {
                    format!(
                        "{} ({})",
                        clean_single_line(team),
                        repos
                            .iter()
                            .map(|r| clean_single_line(r))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            })
            .collect();
        let _ = writeln!(
            out,
            "! WARNING: finish = \"auto\" enabled for {} (agents can approve or merge without asking).",
            labels.join("; ")
        );
    }

    for check in &report.checks {
        let glyph = match check.severity {
            DoctorSeverity::Ok => "\u{2713}",
            DoctorSeverity::Info => "\u{25CB}",
            DoctorSeverity::Warning => "!",
            DoctorSeverity::Blocking => "\u{2717}",
        };
        let _ = writeln!(
            out,
            "  {glyph} {}: {}",
            clean_single_line(&check.name),
            clean_multiline(&check.detail)
        );
        if let Some(remedy) = &check.remedy {
            let _ = writeln!(out, "      Fix: {}", clean_single_line(remedy));
        }
    }

    let blocking_count = report
        .checks
        .iter()
        .filter(|c| c.severity == DoctorSeverity::Blocking)
        .count();
    if report.auth_required {
        let _ = writeln!(
            out,
            "Status: GitHub sign-in required (run `gh auth login`)."
        );
    } else if blocking_count > 0 {
        let _ = writeln!(out, "Status: {blocking_count} blocking issue(s) found.");
    } else {
        let _ = writeln!(out, "Status: Healthy.");
    }

    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Mutex;

    use jiff::Timestamp;
    use riposte_core::pull::Viewer;
    use tokio_util::sync::CancellationToken;

    use crate::github::FixtureReader;
    use crate::program::{FakeClock, ProgramError, ProgramOutput, ProgramStream};
    use crate::skills::{SkillEnv, install_skills};

    use super::*;

    #[derive(Debug, Default)]
    struct TestEnv {
        home: Option<PathBuf>,
        xdg_data_home: Option<PathBuf>,
        dirs: BTreeSet<PathBuf>,
        executables: BTreeSet<PathBuf>,
        binaries: BTreeSet<String>,
        vars: BTreeMap<String, String>,
        time_zone: Option<Result<TimeZone, String>>,
    }

    impl AgentEnvProbe for TestEnv {
        fn home_dir(&self) -> Option<PathBuf> {
            self.home.clone()
        }

        fn codex_home(&self) -> Option<PathBuf> {
            None
        }

        fn xdg_data_home(&self) -> Option<PathBuf> {
            self.xdg_data_home.clone()
        }

        fn is_dir(&self, path: &Path) -> bool {
            self.dirs.contains(path) || path.is_dir()
        }

        fn is_executable_file(&self, path: &Path) -> bool {
            self.executables.contains(path)
        }

        fn has_binary_on_path(&self, binary: &str) -> bool {
            self.binaries.contains(binary)
        }

        fn env_var(&self, key: &str) -> Option<String> {
            self.vars.get(key).cloned()
        }

        fn system_time_zone(&self) -> Result<TimeZone, String> {
            self.time_zone.clone().unwrap_or_else(|| Ok(TimeZone::UTC))
        }
    }

    #[derive(Debug, Default)]
    struct TestRunner {
        responses: Mutex<BTreeMap<(String, Vec<String>), ProgramOutput>>,
        timeouts: Mutex<BTreeSet<(String, Vec<String>)>>,
    }

    impl TestRunner {
        fn set_timeout(&self, prog: &str, args: &[&str]) {
            if let Ok(mut set) = self.timeouts.lock() {
                set.insert((
                    prog.to_owned(),
                    args.iter().map(|s| (*s).to_owned()).collect(),
                ));
            }
        }

        fn set(&self, prog: &str, args: &[&str], status: i32, stdout: &str, stderr: &str) {
            if let Ok(mut map) = self.responses.lock() {
                map.insert(
                    (
                        prog.to_owned(),
                        args.iter().map(|s| (*s).to_owned()).collect(),
                    ),
                    ProgramOutput {
                        status_code: status,
                        stdout: stdout.as_bytes().to_vec(),
                        stderr: stderr.as_bytes().to_vec(),
                    },
                );
            }
        }
    }

    impl ProgramRunner for TestRunner {
        fn run<'a>(
            &'a self,
            spec: &'a ProgramSpec,
        ) -> crate::program::BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            Box::pin(async move {
                if let Ok(set) = self.timeouts.lock()
                    && set.contains(&(spec.program.clone(), spec.args.clone()))
                {
                    return Err(ProgramError::TimedOut {
                        program: spec.program.clone(),
                        timeout: PROBE_COMMAND_TIMEOUT,
                    });
                }
                if let Ok(map) = self.responses.lock()
                    && let Some(out) = map.get(&(spec.program.clone(), spec.args.clone()))
                {
                    return Ok(out.clone());
                }
                Ok(ProgramOutput {
                    status_code: 0,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                })
            })
        }

        fn run_cancellable<'a>(
            &'a self,
            spec: &'a ProgramSpec,
            _cancel: &'a CancellationToken,
        ) -> crate::program::BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            self.run(spec)
        }

        fn spawn_stream(&self, spec: &ProgramSpec) -> Result<ProgramStream, ProgramError> {
            Err(ProgramError::BinaryNotFound {
                program: spec.program.clone(),
            })
        }

        fn run_interactive_handoff<'a>(
            &'a self,
            _spec: &'a ProgramSpec,
        ) -> crate::program::BoxFuture<'a, Result<i32, ProgramError>> {
            Box::pin(async { Ok(0) })
        }
    }

    fn make_fake_git_repo(path: &Path, remote_url: &str) {
        let git_dir = path.join(".git");
        fs::create_dir_all(&git_dir).expect("mkdir .git");
        fs::write(
            git_dir.join("config"),
            format!(
                "[core]\n\trepositoryformatversion = 0\n[remote \"origin\"]\n\turl = {remote_url}\n"
            ),
        )
        .expect("write git config");
    }

    #[test]
    fn parses_github_remotes_and_title_team_keys() {
        assert_eq!(
            parse_github_remote_url("git@github.com:acme/web-app.git").as_deref(),
            Some("acme/web-app")
        );
        assert_eq!(
            parse_github_remote_url("https://github.com/acme/api.git").as_deref(),
            Some("acme/api")
        );
        assert_eq!(
            parse_github_remote_url("ssh://git@github.com/acme/design-kit").as_deref(),
            Some("acme/design-kit")
        );
        assert!(parse_github_remote_url("https://gitlab.example/acme/api.git").is_none());

        assert_eq!(
            extract_title_team_key("WEB-311 Mark months held").as_deref(),
            Some("WEB")
        );
        assert_eq!(
            extract_title_team_key("[API-408] Export history").as_deref(),
            Some("API")
        );
        assert!(extract_title_team_key("Update tokens to 4.2.1").is_none());
    }

    #[tokio::test]
    async fn setup_fresh_discovery_and_comment_preserving_symlink_append() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let code_dir = home.join("code");
        make_fake_git_repo(&code_dir.join("web-app"), "git@github.com:acme/web-app.git");
        make_fake_git_repo(&code_dir.join("api"), "https://github.com/acme/api.git");

        let reader = FixtureReader::new(Viewer::new("Mina"));
        reader.set_recent_prs(vec![
            RecentPrSummary {
                key: PrKey::parse("acme/web-app#95").expect("key"),
                title: "WEB-311 Mark months held".to_owned(),
                author: "Mina".to_owned(),
                author_is_bot: false,
            },
            RecentPrSummary {
                key: PrKey::parse("acme/api#118").expect("key"),
                title: "API-402 Retry webhook".to_owned(),
                author: "Jonas".to_owned(),
                author_is_bot: false,
            },
        ]);

        let env = TestEnv {
            home: Some(home.clone()),
            binaries: BTreeSet::from(["codex".to_owned(), "rex".to_owned()]),
            ..TestEnv::default()
        };
        let runner = TestRunner::default();
        runner.set(
            "rex",
            &["ls", "--json"],
            0,
            "[{\"id\":\"r-1\",\"name\":\"API\"}]",
            "",
        );
        let clock = FakeClock::new(Timestamp::from_second(1_766_320_000).expect("ts"));
        let store = crate::store::SqliteStore::open(dir.path().join("setup.db"))
            .await
            .expect("open store");

        // 1. Fresh setup
        let discovery = discover_setup(
            &reader,
            &store,
            &runner,
            &env,
            &clock,
            &SetupDiscoveryRequest::default(),
        )
        .await
        .expect("discover");
        assert_eq!(discovery.owners, vec!["acme"]);
        assert_eq!(discovery.proposed_default_agent, AgentProvider::Codex);
        assert_eq!(discovery.local_clones.len(), 2);

        let fresh_path = dir.path().join("fresh/config.toml");
        let fresh_plan = build_setup_plan(&fresh_path, discovery.clone()).expect("fresh plan");
        assert!(fresh_plan.has_changes);
        assert!(fresh_plan.final_content.contains("default = \"codex\""));
        assert!(fresh_plan.final_content.contains("finish = \"hold\""));
        assert!(!fresh_plan.final_content.contains("finish = \"auto\""));
        assert!(fresh_plan.final_content.contains("rex_session = \"API\""));

        apply_setup_plan(&fresh_plan).expect("apply fresh");
        assert!(fresh_path.is_file());
        let parsed = Config::load_from_path(&fresh_path).expect("valid fresh config");
        assert_eq!(parsed.teams.len(), 2);
        assert_eq!(parsed.repos.len(), 2);

        // 2. Re-run setup through a real symlink pointing at a commented dotfile!
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            let dotfiles_target = dir.path().join("dotfiles/riposte.toml");
            fs::create_dir_all(dotfiles_target.parent().expect("parent")).expect("mkdir");
            let original = "# Personal Riposte dotfiles header\nowners = [\"acme\"] # keep comment\n\n[[team]]\nkey = \"WEB\"\nrepos = [\"acme/web-app\"]\nfinish = \"hold\"\n\n[[repo]]\nname = \"acme/web-app\"\nfolder = \"~/code/web-app\"\n";
            fs::write(&dotfiles_target, original).expect("write dotfile");

            let symlink_cfg = dir.path().join("xdg/riposte/config.toml");
            fs::create_dir_all(symlink_cfg.parent().expect("parent")).expect("mkdir xdg");
            symlink(&dotfiles_target, &symlink_cfg).expect("create symlink");

            let append_plan = build_setup_plan(&symlink_cfg, discovery).expect("append plan");
            assert!(append_plan.is_existing);
            assert!(append_plan.is_symlink);
            assert!(append_plan.has_changes);
            assert_eq!(append_plan.added_teams.len(), 1);
            assert_eq!(append_plan.added_teams[0].key, "API");
            assert_eq!(append_plan.added_repos.len(), 1);
            assert_eq!(append_plan.added_repos[0].name, "acme/api");

            apply_setup_plan(&append_plan).expect("apply symlink append");

            // Symlink MUST remain a symlink (never replaced by a regular file)!
            assert!(
                fs::symlink_metadata(&symlink_cfg)
                    .expect("meta")
                    .file_type()
                    .is_symlink()
            );
            let updated_target = fs::read_to_string(&dotfiles_target).expect("read dotfile");
            assert!(updated_target.starts_with(original));
            assert!(updated_target.contains("# Personal Riposte dotfiles header"));
            assert!(updated_target.contains("# keep comment"));
            assert!(updated_target.contains("key = \"API\""));
            assert!(updated_target.contains("name = \"acme/api\""));
            let reloaded = Config::load_from_path(&symlink_cfg).expect("valid merged config");
            assert_eq!(reloaded.teams.len(), 2);
            assert_eq!(reloaded.repos.len(), 2);
        }
    }

    #[tokio::test]
    async fn doctor_detects_healthy_signed_out_auto_missing_folder_invalid_config_and_mismatched_skills()
     {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let repo_dir = home.join("code/api");
        make_fake_git_repo(&repo_dir, "git@github.com:acme/api.git");

        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            r#"
owners = ["acme"]

[agent]
default = "claude"

[[team]]
key = "API"
repos = ["acme/api"]
finish = "auto"

[[repo]]
name = "acme/api"
folder = "~/code/api"
"#,
        )
        .expect("write config");

        let clock = FakeClock::new(Timestamp::from_second(1_766_320_000).expect("ts"));
        let skill_env = SkillEnv::new(Some(home.clone()), None, Some(data.clone()));
        let _ = install_skills(
            &skill_env,
            &[AgentProvider::Claude],
            &load_embedded_skills(),
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("install skills");

        let env = TestEnv {
            home: Some(home.clone()),
            xdg_data_home: Some(data.clone()),
            dirs: BTreeSet::from([repo_dir.clone()]),
            executables: BTreeSet::from([PathBuf::from(REX_BUNDLED_MACOS_PATH)]),
            binaries: BTreeSet::from(["gh".to_owned(), "git".to_owned(), "claude".to_owned()]),
            vars: BTreeMap::from([("REX_BLOCK".to_owned(), "blk-1".to_owned())]),
            ..TestEnv::default()
        };
        let runner = TestRunner::default();
        runner.set("gh", &["auth", "status"], 0, "Logged in", "");
        runner.set("claude", &["auth", "status"], 0, "{\"loggedIn\":true}", "");
        runner.set(
            "git",
            &[
                "-C",
                &repo_dir.to_string_lossy(),
                "rev-parse",
                "--show-toplevel",
            ],
            0,
            &format!("{}\n", repo_dir.to_string_lossy()),
            "",
        );

        // 1. Healthy (with auto team warning highlighted, still exit 0!).
        let healthy = run_doctor(&cfg_path, &runner, &env).await;
        assert_eq!(healthy.exit_code(), 0);
        assert_eq!(healthy.auto_scopes.len(), 1);
        let text = format_doctor_report(&healthy);
        assert!(text.contains("finish = \"auto\""));
        assert!(text.contains("API"));
        assert!(text.contains("bundled Rex.app helper"));

        // 2. Signed-out gh -> exit 3!
        runner.set("gh", &["auth", "status"], 1, "", "You are not logged in");
        let signed_out = run_doctor(&cfg_path, &runner, &env).await;
        assert_eq!(signed_out.exit_code(), 3);
        assert!(format_doctor_report(&signed_out).contains("gh auth login"));
        runner.set("gh", &["auth", "status"], 0, "Logged in", "");

        // 3. Mismatched skills -> exit 1!
        fs::write(
            home.join(".claude/skills/attack/SKILL.md"),
            "---\nname: attack\nmetadata:\n  riposte-version: \"0.0.9\"\n---\n\n# Old\n",
        )
        .expect("corrupt version");
        let mismatch = run_doctor(&cfg_path, &runner, &env).await;
        assert_eq!(mismatch.exit_code(), 1);
        assert!(format_doctor_report(&mismatch).contains("0.0.9"));

        // 4. Invalid config -> exit 1 with line & Levenshtein hint!
        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[me]\nrespond_witin = \"8h\"\n",
        )
        .expect("write typo");
        let invalid = run_doctor(&cfg_path, &runner, &env).await;
        assert_eq!(invalid.exit_code(), 1);
        let invalid_text = format_doctor_report(&invalid);
        assert!(invalid_text.contains("line 3"));
        assert!(invalid_text.contains("respond_within"));
    }

    #[tokio::test]
    async fn doctor_detects_missing_repo_folder_missing_binaries_and_grok_tmux_gating() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let non_git_dir = home.join("code/plain-folder");
        fs::create_dir_all(&non_git_dir).expect("mkdir plain");

        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            r#"
owners = ["acme"]

[agent]
default = "grok"

[[repo]]
name = "acme/api"
folder = "~/code/missing-api"

[[repo]]
name = "acme/web-app"
folder = "~/code/plain-folder"
"#,
        )
        .expect("write config");

        let env = TestEnv {
            home: Some(home.clone()),
            xdg_data_home: Some(data.clone()),
            dirs: BTreeSet::from([non_git_dir.clone()]),
            binaries: BTreeSet::from(["gh".to_owned(), "grok".to_owned()]),
            ..TestEnv::default()
        };
        let runner = TestRunner::default();
        runner.set("gh", &["auth", "status"], 0, "Logged in", "");
        runner.set(
            "grok",
            &["whoami", "--format", "json"],
            0,
            "{\"authenticated\":true}",
            "",
        );
        runner.set("grok", &["inspect", "--json"], 0, "{}", "");
        runner.set(
            "git",
            &[
                "-C",
                &non_git_dir.to_string_lossy(),
                "rev-parse",
                "--show-toplevel",
            ],
            128,
            "",
            "not a git repository",
        );

        let report = run_doctor(&cfg_path, &runner, &env).await;
        assert_eq!(report.exit_code(), 1);
        let text = format_doctor_report(&report);
        assert!(text.contains("git binary not found on PATH"));
        assert!(text.contains("missing-api"));
        assert!(text.contains("not a Git repository"));
        assert!(text.contains("tmux not on PATH"));
        assert!(text.contains("facts-only fallback"));
        assert!(text.contains("inspect ok"));
    }

    #[cfg(unix)]
    #[test]
    fn setup_sets_0700_0600_on_fresh_config_and_appends_new_owners_preserving_comments() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let fresh_path = dir.path().join("secure/riposte/config.toml");
        let discovery = SetupDiscovery {
            owners: vec!["acme".to_owned()],
            teams: vec![],
            active_repos: vec![],
            local_clones: vec![],
            installed_agents: vec![AgentProvider::Claude],
            proposed_default_agent: AgentProvider::Claude,
            rex_sessions: vec![],
            warnings: vec![],
        };
        let fresh = build_setup_plan(&fresh_path, discovery).expect("fresh plan");
        apply_setup_plan(&fresh).expect("apply fresh");

        assert_eq!(
            fs::metadata(fresh_path.parent().expect("parent"))
                .expect("dir meta")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&fresh_path)
                .expect("file meta")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        // Existing config with comments gets a second owner appended without losing comments.
        let existing_path = dir.path().join("existing.toml");
        fs::write(
            &existing_path,
            "# Top comment\nowners = [\"acme\"] # inline comment\n",
        )
        .expect("write existing");
        let second_discovery = SetupDiscovery {
            owners: vec!["acme".to_owned(), "acme-labs".to_owned()],
            teams: vec![],
            active_repos: vec![],
            local_clones: vec![],
            installed_agents: vec![AgentProvider::Claude],
            proposed_default_agent: AgentProvider::Claude,
            rex_sessions: vec![],
            warnings: vec![],
        };
        let append_plan = build_setup_plan(&existing_path, second_discovery).expect("append");
        assert_eq!(append_plan.added_owners, vec!["acme-labs"]);
        apply_setup_plan(&append_plan).expect("apply append");
        let updated = fs::read_to_string(&existing_path).expect("read updated");
        assert!(updated.contains("# Top comment"));
        assert!(updated.contains("# inline comment"));
        let reloaded = Config::load_from_path(&existing_path).expect("valid merged config");
        assert_eq!(reloaded.owners, vec!["acme", "acme-labs"]);
    }

    #[tokio::test]
    async fn discover_setup_respects_rolling_graphql_budget_cap_and_records_consumed_points() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        make_fake_git_repo(&home.join("code/api"), "git@github.com:acme/api.git");
        let clock = FakeClock::new(Timestamp::from_second(1_766_320_000).expect("ts"));
        let env = TestEnv {
            home: Some(home),
            ..TestEnv::default()
        };
        let runner = TestRunner::default();

        // 1. Fresh store: records actual consumed GraphQL cost in rolling ledger.
        let store_ok = crate::store::SqliteStore::open(dir.path().join("ok.db"))
            .await
            .expect("open store");
        let reader_ok = FixtureReader::new(Viewer::new("Mina"));
        reader_ok.set_recent_prs_cost(2);
        reader_ok.set_recent_prs(vec![RecentPrSummary {
            key: PrKey::parse("acme/api#118").expect("key"),
            title: "API-12 Retry".to_owned(),
            author: "Mina".to_owned(),
            author_is_bot: false,
        }]);
        let found = discover_setup(
            &reader_ok,
            &store_ok,
            &runner,
            &env,
            &clock,
            &SetupDiscoveryRequest::default(),
        )
        .await
        .expect("discover within budget");
        assert_eq!(reader_ok.recent_prs_calls(), 1);
        assert_eq!(found.owners, vec!["acme"]);
        assert_eq!(
            store_ok
                .graphql_budget_used(clock.now())
                .await
                .expect("budget used"),
            2
        );

        // 2. Exhausted rolling budget (500/500): NEVER calls reader.fetch_recent_prs_90d!
        let store_full = crate::store::SqliteStore::open(dir.path().join("full.db"))
            .await
            .expect("open full store");
        let _ = store_full
            .reserve_graphql_points(clock.now(), 500, false, false)
            .await
            .expect("fill budget");
        let reader_full = FixtureReader::new(Viewer::new("Mina"));
        let deferred = discover_setup(
            &reader_full,
            &store_full,
            &runner,
            &env,
            &clock,
            &SetupDiscoveryRequest::default(),
        )
        .await
        .expect("budget deferral degrades cleanly");
        assert_eq!(
            reader_full.recent_prs_calls(),
            0,
            "exhausted rolling budget must prevent calling GitHub"
        );
        assert!(
            deferred
                .warnings
                .iter()
                .any(|w| w.contains("budget cap reached")),
            "expected budget warning: {:?}",
            deferred.warnings
        );
        // Local clone fallback still infers owner `acme`.
        assert_eq!(deferred.owners, vec!["acme"]);
    }

    #[test]
    fn apply_setup_plan_rejects_concurrent_edits_and_preserves_symlink_atomically() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.toml");
        let initial = "# Original\nowners = [\"acme\"]\n";
        fs::write(&cfg_path, initial).expect("write initial");

        let discovery = SetupDiscovery {
            owners: vec!["acme".to_owned(), "acme-labs".to_owned()],
            teams: vec![],
            active_repos: vec![],
            local_clones: vec![],
            installed_agents: vec![AgentProvider::Claude],
            proposed_default_agent: AgentProvider::Claude,
            rex_sessions: vec![],
            warnings: vec![],
        };
        let plan = build_setup_plan(&cfg_path, discovery.clone()).expect("build plan");
        assert!(plan.original_sha256.is_some());

        // Simulate user editing config.toml while preview confirmation is displayed!
        let concurrent_edit =
            "# User edited during confirmation\nowners = [\"acme\", \"custom\"]\n";
        fs::write(&cfg_path, concurrent_edit).expect("concurrent edit");

        let err = apply_setup_plan(&plan).expect_err("must reject concurrent modification");
        assert!(
            err.to_string().contains("modified while waiting"),
            "unexpected error: {err}"
        );
        assert_eq!(
            fs::read_to_string(&cfg_path).expect("read"),
            concurrent_edit,
            "concurrent user edit must not be discarded"
        );

        // Symlinked config stays a symlink after atomic replacement of its resolved target.
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};

            let real_target = dir.path().join("dotfiles/config.toml");
            fs::create_dir_all(real_target.parent().expect("parent")).expect("mkdir");
            fs::write(&real_target, initial).expect("write target");
            let link_path = dir.path().join("xdg/config.toml");
            fs::create_dir_all(link_path.parent().expect("parent")).expect("mkdir");
            symlink(&real_target, &link_path).expect("symlink");

            let sym_plan = build_setup_plan(&link_path, discovery).expect("symlink plan");
            assert!(sym_plan.is_symlink);
            apply_setup_plan(&sym_plan).expect("apply symlink atomically");

            assert!(
                fs::symlink_metadata(&link_path)
                    .expect("meta")
                    .file_type()
                    .is_symlink(),
                "symlink must remain a symlink after atomic rename onto target"
            );
            assert_eq!(
                fs::metadata(&real_target)
                    .expect("target meta")
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            let updated = fs::read_to_string(&real_target).expect("read target");
            assert!(updated.contains("acme-labs"));
        }
    }

    #[tokio::test]
    async fn doctor_rejects_empty_git_file_and_nested_subfolder_using_real_git() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runner = crate::program::SystemProgramRunner;

        // 1. Folder containing an empty `.git` file MUST be rejected!
        let fake_git_dir = dir.path().join("empty-git-file");
        fs::create_dir_all(&fake_git_dir).expect("mkdir");
        fs::write(fake_git_dir.join(".git"), "").expect("write empty .git file");
        assert!(
            !is_git_repository(&fake_git_dir, &runner).await,
            "empty .git file must not pass as a valid Git checkout"
        );

        // 2. Real git repo root passes, while a nested subfolder inside it MUST be rejected!
        let real_repo = dir.path().join("real-repo");
        fs::create_dir_all(&real_repo).expect("mkdir real repo");
        let init_out = runner
            .run(
                &git_spec_isolated()
                    .args(["init", "-q"])
                    .cwd(&real_repo)
                    .timeout(Some(Duration::from_secs(5))),
            )
            .await
            .expect("git init");
        assert!(init_out.success(), "git init must succeed");

        let nested_sub = real_repo.join("packages/sub");
        fs::create_dir_all(&nested_sub).expect("mkdir nested");

        assert!(
            is_git_repository(&real_repo, &runner).await,
            "real git repo root must pass"
        );
        assert!(
            !is_git_repository(&nested_sub, &runner).await,
            "nested subfolder whose toplevel differs from configured folder must fail"
        );

        // 3. End-to-end through run_doctor: both invalid folders surface as Blocking!
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let clock = FakeClock::new(Timestamp::from_second(1_766_320_000).expect("ts"));
        let skill_env = SkillEnv::new(Some(home.clone()), None, Some(data.clone()));
        let _ = install_skills(
            &skill_env,
            &[AgentProvider::Claude],
            &load_embedded_skills(),
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("install skills");

        let cfg_path = dir.path().join("doctor-git.toml");
        fs::write(
            &cfg_path,
            format!(
                "owners = [\"acme\"]\n[agent]\ndefault = \"claude\"\n[[repo]]\nname = \"acme/fake\"\nfolder = {:?}\n[[repo]]\nname = \"acme/nested\"\nfolder = {:?}\n",
                fake_git_dir.to_string_lossy(),
                nested_sub.to_string_lossy()
            ),
        )
        .expect("write cfg");

        let env = TestEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            dirs: BTreeSet::from([fake_git_dir.clone(), nested_sub.clone()]),
            binaries: BTreeSet::from(["gh".to_owned(), "git".to_owned(), "claude".to_owned()]),
            ..TestEnv::default()
        };
        let stub = TestRunner::default();
        stub.set("gh", &["auth", "status"], 0, "Logged in", "");
        stub.set("claude", &["auth", "status"], 0, "{\"loggedIn\":true}", "");
        stub.set(
            "git",
            &[
                "-C",
                &fake_git_dir.to_string_lossy(),
                "rev-parse",
                "--show-toplevel",
            ],
            128,
            "",
            "fatal: not a git repository",
        );
        stub.set(
            "git",
            &[
                "-C",
                &nested_sub.to_string_lossy(),
                "rev-parse",
                "--show-toplevel",
            ],
            0,
            &format!("{}\n", real_repo.to_string_lossy()),
            "",
        );

        let report = run_doctor(&cfg_path, &stub, &env).await;
        assert_eq!(report.exit_code(), 1);
        let repo_blocking_count = report
            .checks
            .iter()
            .filter(|c| c.category == "repo" && c.severity == DoctorSeverity::Blocking)
            .count();
        assert_eq!(
            repo_blocking_count, 2,
            "both empty-.git folder and nested subfolder must be Blocking"
        );
    }

    #[tokio::test]
    async fn doctor_surfaces_failed_auth_probes_and_failed_skill_inspection_as_blocking() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[agent]\ndefault = \"claude\"\n",
        )
        .expect("write cfg");

        let env = TestEnv {
            home: Some(home),
            xdg_data_home: Some(data.clone()),
            binaries: BTreeSet::from(["gh".to_owned(), "git".to_owned(), "claude".to_owned()]),
            ..TestEnv::default()
        };

        // 1. Auth probe timeout -> AuthCheckFailed (Blocking) with `claude login` remedy.
        let runner_auth_timeout = TestRunner::default();
        runner_auth_timeout.set("gh", &["auth", "status"], 0, "Logged in", "");
        runner_auth_timeout.set_timeout("claude", &["auth", "status"]);
        let report_auth = run_doctor(&cfg_path, &runner_auth_timeout, &env).await;
        assert_eq!(report_auth.exit_code(), 1);
        assert!(matches!(
            report_auth.provider_readiness[0].state,
            ProviderReadinessState::AuthCheckFailed { .. }
        ));
        let auth_text = format_doctor_report(&report_auth);
        assert!(auth_text.contains("auth check failed"));
        assert!(auth_text.contains("claude login"));

        // 2. Corrupted skill manifest -> SkillsCheckFailed (Blocking) with `riposte skills status`.
        fs::create_dir_all(data.join("riposte")).expect("mkdir");
        fs::write(data.join("riposte/skills-manifest.json"), "{invalid").expect("write corrupt");
        let runner_ok_auth = TestRunner::default();
        runner_ok_auth.set("gh", &["auth", "status"], 0, "Logged in", "");
        runner_ok_auth.set("claude", &["auth", "status"], 0, "{\"loggedIn\":true}", "");
        let report_skills = run_doctor(&cfg_path, &runner_ok_auth, &env).await;
        assert_eq!(report_skills.exit_code(), 1);
        assert!(matches!(
            report_skills.provider_readiness[0].state,
            ProviderReadinessState::SkillsCheckFailed { .. }
        ));
        let skills_text = format_doctor_report(&report_skills);
        assert!(skills_text.contains("skills check failed"));
        assert!(skills_text.contains("riposte skills status --agent claude"));
    }

    #[test]
    fn apply_setup_plan_protects_against_write_phase_edits_and_concurrent_fresh_creation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("riposte/config.toml");

        let discovery = SetupDiscovery {
            owners: vec!["acme".to_owned()],
            teams: vec![DiscoveredTeam {
                key: "WEB".to_owned(),
                repos: vec!["acme/web-app".to_owned()],
            }],
            active_repos: vec!["acme/web-app".to_owned()],
            local_clones: vec![DiscoveredClone {
                repo_slug: "acme/web-app".to_owned(),
                absolute_path: dir.path().join("code/web-app"),
                config_folder: "~/code/web-app".to_owned(),
                is_primary_clone: true,
            }],
            installed_agents: vec![AgentProvider::Claude],
            proposed_default_agent: AgentProvider::Claude,
            rex_sessions: Vec::new(),
            warnings: Vec::new(),
        };

        // 1. Fresh config creation race: concurrent file appears AFTER temp staging, RIGHT BEFORE
        //    commit -> atomic `hard_link` MUST reject without overwriting.
        let fresh_plan = build_setup_plan(&cfg_path, discovery.clone()).expect("fresh plan");
        assert!(!fresh_plan.is_existing);
        let concurrent_created = "owners = [\"acme\"]\n# created during write phase\n";
        let err_fresh = apply_setup_plan_with_hook(&fresh_plan, |target| {
            fs::write(target, concurrent_created).expect("inject fresh file");
        })
        .expect_err("fresh write must fail without overwriting concurrent file");
        assert!(err_fresh.to_string().contains("created during write"));
        assert_eq!(
            fs::read_to_string(&cfg_path).expect("read fresh racer"),
            concurrent_created
        );

        // 2. Existing config update race: concurrent edit arrives AFTER temp staging and BEFORE
        //    rename -> re-verification MUST abort and preserve the concurrent edit.
        let update_plan = build_setup_plan(&cfg_path, discovery.clone()).expect("update plan");
        assert!(update_plan.is_existing);
        assert!(update_plan.has_changes);
        let write_phase_edit = "owners = [\"acme\"]\n# edited during write phase\n";
        let err_update = apply_setup_plan_with_hook(&update_plan, |target| {
            fs::write(target, write_phase_edit).expect("inject write-phase edit");
        })
        .expect_err("update must abort when config changes during write phase");
        assert!(err_update.to_string().contains("modified during write"));
        assert_eq!(
            fs::read_to_string(&cfg_path).expect("read write-phase edit"),
            write_phase_edit
        );

        // 3. Two threads racing `apply_setup_plan` on a brand-new path: strictly one wins and the
        //    second rejects cleanly under the exclusive lock + hard_link.
        let race_path = dir.path().join("race/config.toml");
        let plan_a = build_setup_plan(&race_path, discovery.clone()).expect("plan a");
        let plan_b = build_setup_plan(&race_path, discovery).expect("plan b");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let b1 = barrier.clone();
        let t1 = std::thread::spawn(move || {
            b1.wait();
            apply_setup_plan(&plan_a)
        });
        let b2 = barrier;
        let t2 = std::thread::spawn(move || {
            b2.wait();
            apply_setup_plan(&plan_b)
        });
        let r1 = t1.join().expect("join 1");
        let r2 = t2.join().expect("join 2");
        let ok_count = usize::from(r1.is_ok()) + usize::from(r2.is_ok());
        assert_eq!(
            ok_count, 1,
            "strictly one concurrent fresh setup apply may succeed: r1={r1:?}, r2={r2:?}"
        );
    }

    #[tokio::test]
    async fn doctor_reports_detected_time_zone_and_warns_on_fallback() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[agent]\ndefault = \"claude\"\n",
        )
        .expect("write cfg");

        let runner = TestRunner::default();
        runner.set("gh", &["auth", "status"], 0, "Logged in", "");
        runner.set("claude", &["auth", "status"], 0, "{\"loggedIn\":true}", "");

        // 1. IANA time zone -> Ok check displaying exact IANA zone name.
        let helsinki = TimeZone::get("Europe/Helsinki").expect("iana tz");
        let env_iana = TestEnv {
            home: Some(home.clone()),
            xdg_data_home: Some(data.clone()),
            binaries: BTreeSet::from(["gh".to_owned(), "git".to_owned(), "claude".to_owned()]),
            time_zone: Some(Ok(helsinki)),
            ..TestEnv::default()
        };
        let report_iana = run_doctor(&cfg_path, &runner, &env_iana).await;
        let tz_check = report_iana
            .checks
            .iter()
            .find(|c| c.category == "timezone")
            .expect("timezone check");
        assert_eq!(tz_check.severity, DoctorSeverity::Ok);
        assert!(tz_check.detail.contains("Europe/Helsinki"));
        assert!(format_doctor_report(&report_iana).contains("Europe/Helsinki"));

        // 2. Fixed-offset time zone -> Ok check displaying UTC+02:00.
        let fixed_plus_two = TimeZone::fixed(jiff::tz::offset(2));
        let env_fixed = TestEnv {
            home: Some(home.clone()),
            xdg_data_home: Some(data.clone()),
            binaries: BTreeSet::from(["gh".to_owned(), "git".to_owned(), "claude".to_owned()]),
            time_zone: Some(Ok(fixed_plus_two)),
            ..TestEnv::default()
        };
        let report_fixed = run_doctor(&cfg_path, &runner, &env_fixed).await;
        let fixed_check = report_fixed
            .checks
            .iter()
            .find(|c| c.category == "timezone")
            .expect("fixed timezone check");
        assert_eq!(fixed_check.severity, DoctorSeverity::Ok);
        assert!(fixed_check.detail.contains("UTC+02"));

        // 3. Undetectable system time zone -> Warning (not Blocking) mentioning UTC fallback + TZ remedy.
        let env_err = TestEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            binaries: BTreeSet::from(["gh".to_owned(), "git".to_owned(), "claude".to_owned()]),
            time_zone: Some(Err("failed to read /etc/localtime".to_owned())),
            ..TestEnv::default()
        };
        let report_err = run_doctor(&cfg_path, &runner, &env_err).await;
        let err_check = report_err
            .checks
            .iter()
            .find(|c| c.category == "timezone")
            .expect("error timezone check");
        assert_eq!(err_check.severity, DoctorSeverity::Warning);
        assert!(err_check.detail.contains("falling back to UTC"));
        assert!(
            err_check
                .remedy
                .as_deref()
                .is_some_and(|r| r.contains("TZ="))
        );
    }

    #[tokio::test]
    async fn find_local_clone_searches_siblings_expanded_roots_depth_4_and_skips_protected_dirs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let sibling_hub = home.join("custom-hub/acme");
        make_fake_git_repo(
            &sibling_hub.join("web-app"),
            "git@github.com:acme/web-app.git",
        );
        make_fake_git_repo(&sibling_hub.join("api"), "https://github.com/acme/api.git");

        // Depth 4 inside expanded default root ~/Developer/org/team/group/design-kit.
        let deep_repo = home.join("Developer/org/team/group/design-kit");
        make_fake_git_repo(&deep_repo, "git@github.com:acme/design-kit.git");

        // Protected home directory decoy that must never be scanned.
        let protected_repo = home.join("Documents/secret-doc");
        make_fake_git_repo(&protected_repo, "git@github.com:acme/secret-doc.git");

        // Worktree vs primary clone preference: put worktree under sibling root with repo name,
        // and primary clone under ~/repos with a different directory name.
        let worktree_dir = sibling_hub.join("cli-helper");
        fs::create_dir_all(&worktree_dir).expect("mkdir worktree");
        fs::write(worktree_dir.join(".git"), "gitdir: /tmp/fake-wt\n").expect("write .git file");
        let primary_dir = home.join("repos/my-cli-helper");
        make_fake_git_repo(&primary_dir, "git@github.com:acme/cli-helper.git");

        let existing = vec![RepoConfig {
            name: "acme/web-app".to_owned(),
            folder: "~/custom-hub/acme/web-app".to_owned(),
            rex_session: "web-app".to_owned(),
            agent: None,
            maintainer: false,
        }];

        let roots = collect_candidate_scan_roots(&existing, Some(&home));
        assert_eq!(roots[0], sibling_hub);
        assert_eq!(roots[1], home.join("custom-hub"));
        assert!(roots.contains(&home.join("Developer")));
        assert!(roots.contains(&home.join("repos")));
        assert!(!roots.contains(&home));
        assert!(!roots.contains(&home.join("Documents")));

        // Runner only answers for the worktree; primary clones read `.git/config` directly.
        let runner = TestRunner::default();
        runner.set(
            "git",
            &[
                "-C",
                &worktree_dir.to_string_lossy(),
                "remote",
                "get-url",
                "origin",
            ],
            0,
            "git@github.com:acme/cli-helper.git\n",
            "",
        );

        let api = find_local_clone_for_repo("acme/api", &existing, Some(&home), &runner)
            .await
            .expect("sibling clone found");
        assert_eq!(api.repo_slug, "acme/api");
        assert_eq!(api.config_folder, "~/custom-hub/acme/api");
        assert!(api.is_primary_clone);

        let deep = find_local_clone_for_repo("acme/design-kit", &existing, Some(&home), &runner)
            .await
            .expect("depth-4 clone found");
        assert_eq!(deep.config_folder, "~/Developer/org/team/group/design-kit");

        let protected =
            find_local_clone_for_repo("acme/secret-doc", &existing, Some(&home), &runner).await;
        assert!(protected.is_none(), "must not scan ~/Documents");

        let preferred =
            find_local_clone_for_repo("acme/cli-helper", &existing, Some(&home), &runner)
                .await
                .expect("primary preferred over worktree");
        assert_eq!(preferred.config_folder, "~/repos/my-cli-helper");
        assert!(preferred.is_primary_clone);
    }

    #[tokio::test]
    async fn inspect_local_repo_folder_validates_match_wrong_origin_unrecognized_and_non_git() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let api_dir = home.join("work/api");
        make_fake_git_repo(&api_dir, "git@github.com:acme/api.git");

        let web_dir = home.join("work/web-app");
        make_fake_git_repo(&web_dir, "https://github.com/acme/web-app.git");

        let alias_dir = home.join("work/custom-alias");
        make_fake_git_repo(&alias_dir, "git@github-work:acme/api.git");

        let plain_dir = home.join("work/plain");
        fs::create_dir_all(&plain_dir).expect("mkdir plain");

        let runner = TestRunner::default();

        assert_eq!(
            inspect_local_repo_folder(&api_dir, "acme/api", Some(&home), &runner).await,
            LocalFolderInspection::Matched {
                repo_slug: "acme/api".to_owned(),
                absolute_path: api_dir.clone(),
                config_folder: "~/work/api".to_owned(),
                is_primary_clone: true,
            }
        );

        assert_eq!(
            inspect_local_repo_folder(&web_dir, "acme/api", Some(&home), &runner).await,
            LocalFolderInspection::WrongOrigin {
                expected_repo_slug: "acme/api".to_owned(),
                actual_repo_slug: "acme/web-app".to_owned(),
                config_folder: "~/work/web-app".to_owned(),
            }
        );

        assert_eq!(
            inspect_local_repo_folder(&alias_dir, "acme/api", Some(&home), &runner).await,
            LocalFolderInspection::MissingGitHubOrigin {
                expected_repo_slug: "acme/api".to_owned(),
                config_folder: "~/work/custom-alias".to_owned(),
            }
        );

        assert_eq!(
            inspect_local_repo_folder(&plain_dir, "acme/api", Some(&home), &runner).await,
            LocalFolderInspection::NotGitRepo {
                config_folder: "~/work/plain".to_owned(),
            }
        );

        assert_eq!(
            inspect_local_repo_folder(&home.join("work/missing"), "acme/api", Some(&home), &runner)
                .await,
            LocalFolderInspection::NotDirectory
        );

        // Quoted URL in `.git/config` parses directly, and `insteadOf` alias falls back to `git`.
        let quoted_dir = home.join("work/quoted-api");
        make_fake_git_repo(&quoted_dir, "\"https://github.com/acme/api.git\"");
        assert_eq!(
            inspect_local_repo_folder(&quoted_dir, "acme/api", Some(&home), &runner).await,
            LocalFolderInspection::Matched {
                repo_slug: "acme/api".to_owned(),
                absolute_path: quoted_dir,
                config_folder: "~/work/quoted-api".to_owned(),
                is_primary_clone: true,
            }
        );

        let rewrite_dir = home.join("work/rewrite-api");
        make_fake_git_repo(&rewrite_dir, "work-gh:acme/api.git");
        runner.set(
            "git",
            &[
                "-C",
                &rewrite_dir.to_string_lossy(),
                "remote",
                "get-url",
                "origin",
            ],
            0,
            "https://github.com/acme/api.git\n",
            "",
        );
        assert_eq!(
            inspect_local_repo_folder(&rewrite_dir, "acme/api", Some(&home), &runner).await,
            LocalFolderInspection::Matched {
                repo_slug: "acme/api".to_owned(),
                absolute_path: rewrite_dir,
                config_folder: "~/work/rewrite-api".to_owned(),
                is_primary_clone: true,
            }
        );
    }

    #[tokio::test]
    async fn scan_roots_never_escalate_to_home_ancestors_or_nested_protected_dirs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let users_dir = dir.path().join("Users");
        let home = users_dir.join("mina");
        let other_home_repo = users_dir.join("jonas/code/api");
        make_fake_git_repo(&other_home_repo, "git@github.com:acme/api.git");

        let direct_home_repo = home.join("my-repo");
        make_fake_git_repo(&direct_home_repo, "git@github.com:acme/web-app.git");

        let nested_docs_repo = home.join("Documents/work/design-kit");
        make_fake_git_repo(&nested_docs_repo, "git@github.com:acme/design-kit.git");
        let nested_docs_sibling = home.join("Documents/work/secret-sibling");
        make_fake_git_repo(
            &nested_docs_sibling,
            "git@github.com:acme/secret-sibling.git",
        );

        let existing = vec![
            RepoConfig {
                name: "acme/web-app".to_owned(),
                folder: "~/my-repo".to_owned(),
                rex_session: "web-app".to_owned(),
                agent: None,
                maintainer: false,
            },
            RepoConfig {
                name: "acme/design-kit".to_owned(),
                folder: "~/Documents/work/design-kit".to_owned(),
                rex_session: "design-kit".to_owned(),
                agent: None,
                maintainer: false,
            },
        ];

        let roots = collect_candidate_scan_roots(&existing, Some(&home));
        assert!(
            !roots.contains(&users_dir),
            "must never escalate to /Users ancestor: {roots:?}"
        );
        assert!(
            !roots.contains(&home),
            "must never scan $HOME directly: {roots:?}"
        );
        assert!(
            !roots.contains(&home.join("Documents")),
            "must never scan ~/Documents: {roots:?}"
        );
        assert!(
            !roots.contains(&home.join("Documents/work")),
            "must never scan nested ~/Documents/work: {roots:?}"
        );

        let runner = TestRunner::default();
        assert!(
            find_local_clone_for_repo("acme/api", &existing, Some(&home), &runner)
                .await
                .is_none(),
            "must not discover clones in other users' home dirs"
        );
        assert!(
            find_local_clone_for_repo("acme/secret-sibling", &existing, Some(&home), &runner)
                .await
                .is_none(),
            "must not discover clones under ~/Documents"
        );
    }

    #[tokio::test]
    async fn discover_setup_with_progress_reports_each_discovery_stage_in_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        make_fake_git_repo(&home.join("code/api"), "git@github.com:acme/api.git");
        let clock = FakeClock::new(Timestamp::from_second(1_766_320_000).expect("ts"));
        let env = TestEnv {
            home: Some(home),
            ..TestEnv::default()
        };
        let runner = TestRunner::default();
        let store = crate::store::SqliteStore::open(dir.path().join("progress.db"))
            .await
            .expect("open store");
        let reader = FixtureReader::new(Viewer::new("Mina"));

        let mut stages = Vec::new();
        let _ = discover_setup_with_progress(
            &reader,
            &store,
            &runner,
            &env,
            &clock,
            &SetupDiscoveryRequest::default(),
            |step| stages.push(step.to_owned()),
        )
        .await
        .expect("discover setup with progress");

        assert_eq!(
            stages,
            vec![
                "Checking GitHub pull requests from the last 90 days...",
                "Scanning local Git repositories...",
                "Checking installed coding agents...",
                "Checking Rex sessions...",
            ]
        );
    }
}
