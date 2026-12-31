//! Embedded workflow skills and safe multi-agent installer.
//!
//! Embeds `/attack`, `/defend`, `/fleche`, and `/riposte` via `include_str!` with pure-Rust
//! SHA-256 verification, managed manifest tracking, unified diff previews, and backup protection.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

use jiff::tz::TimeZone;
use riposte_core::agent::AgentProvider;
use riposte_core::clean::clean_single_line;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::program::Clock;

/// Package version embedded into this Riposte binary and stamped into all bundled skills.
pub const EMBEDDED_VERSION: &str = env!("CARGO_PKG_VERSION");

const EMBEDDED_ATTACK_SKILL: &str = include_str!("../../../skills/attack/SKILL.md");
const EMBEDDED_DEFEND_SKILL: &str = include_str!("../../../skills/defend/SKILL.md");
const EMBEDDED_FLECHE_SKILL: &str = include_str!("../../../skills/fleche/SKILL.md");
const EMBEDDED_RIPOSTE_SKILL: &str = include_str!("../../../skills/riposte/SKILL.md");

const MANIFEST_FILENAME: &str = "skills-manifest.json";
const DIFF_CONTEXT_LINES: usize = 3;
const MAX_LCS_CELLS: usize = 2_000_000;
const MAX_EXCLUSIVE_FILE_ATTEMPTS: u32 = 10_000;
static SKILL_TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Supported embedded Riposte workflow skills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillName {
    /// Review a teammate's pull request (`/attack`).
    Attack,
    /// Drive your own pull request to merge (`/defend`).
    Defend,
    /// Review and land a bot-authored package update (`/fleche`).
    Fleche,
    /// Safely update Riposte's own configuration (`/riposte`).
    Riposte,
}

impl SkillName {
    /// All four embedded skills in canonical order.
    pub const ALL: [Self; 4] = [Self::Attack, Self::Defend, Self::Fleche, Self::Riposte];

    /// Canonical directory and command slug (`attack`, `defend`, `fleche`, `riposte`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Attack => "attack",
            Self::Defend => "defend",
            Self::Fleche => "fleche",
            Self::Riposte => "riposte",
        }
    }

    const fn embedded_markdown(self) -> &'static str {
        match self {
            Self::Attack => EMBEDDED_ATTACK_SKILL,
            Self::Defend => EMBEDDED_DEFEND_SKILL,
            Self::Fleche => EMBEDDED_FLECHE_SKILL,
            Self::Riposte => EMBEDDED_RIPOSTE_SKILL,
        }
    }
}

impl fmt::Display for SkillName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error returned when parsing an unknown [`SkillName`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("unknown Riposte skill {input:?}; expected attack, defend, fleche, or riposte")]
pub struct ParseSkillNameError {
    /// Unrecognized input string.
    pub input: String,
}

impl FromStr for SkillName {
    type Err = ParseSkillNameError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "attack" => Ok(Self::Attack),
            "defend" => Ok(Self::Defend),
            "fleche" => Ok(Self::Fleche),
            "riposte" => Ok(Self::Riposte),
            _ => Err(ParseSkillNameError {
                input: s.to_owned(),
            }),
        }
    }
}

/// Typed error returned by skill loading, inspection, and installation operations.
#[derive(Debug, Error)]
pub enum SkillsError {
    /// Home directory could not be resolved for skill or manifest paths.
    #[error("could not determine home directory for skill installation")]
    MissingHomeDir,
    /// Local `--from <dir>` skill bundle is missing a required skill file or is invalid.
    #[error("invalid skill source in {}: {reason}", clean_single_line(&path.to_string_lossy()))]
    InvalidSource {
        /// Path that failed validation.
        path: PathBuf,
        /// Human-readable reason.
        reason: String,
    },
    /// Refused an unsafe destination path (such as a symlinked `SKILL.md` or escaping skill dir).
    #[error("unsafe skill destination {}: {reason}", clean_single_line(&path.to_string_lossy()))]
    UnsafeDestination {
        /// Unsafe destination path.
        path: PathBuf,
        /// Human-readable reason.
        reason: String,
    },
    /// Destination file changed on disk between preview/classification and replacement.
    #[error("skill file {} changed during installation; aborting to preserve concurrent edits", clean_single_line(&path.to_string_lossy()))]
    ConcurrentModification {
        /// Path modified concurrently.
        path: PathBuf,
    },
    /// Filesystem I/O failure.
    #[error("skill I/O error at {}: {}", clean_single_line(&path.to_string_lossy()), clean_single_line(&source.to_string()))]
    Io {
        /// Path where the failure occurred.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: io::Error,
    },
    /// Manifest JSON serialization or parsing error.
    #[error("skill manifest error: {0}")]
    ManifestJson(#[from] serde_json::Error),
}

/// Loaded skill Markdown content alongside its version stamp and SHA-256 hex digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillAsset {
    /// Skill identifier.
    pub name: SkillName,
    /// Full UTF-8 Markdown content of `SKILL.md`.
    pub content: String,
    /// Parsed `metadata.riposte-version` (or [`EMBEDDED_VERSION`] when absent in dev overrides).
    pub version: String,
    /// Lowercase hexadecimal SHA-256 digest of `content`.
    pub sha256_hex: String,
}

/// Loads all four workflow skills embedded in this binary via `include_str!`.
pub fn load_embedded_skills() -> Vec<SkillAsset> {
    SkillName::ALL
        .into_iter()
        .map(|name| {
            let content = name.embedded_markdown().to_owned();
            let version =
                parse_skill_version(&content).unwrap_or_else(|| EMBEDDED_VERSION.to_owned());
            let sha256_hex = sha256_hex(content.as_bytes());
            SkillAsset {
                name,
                content,
                version,
                sha256_hex,
            }
        })
        .collect()
}

fn resolve_contained_source_skill(
    dir: &Path,
    canonical_root: &Path,
    name: SkillName,
) -> Result<PathBuf, SkillsError> {
    let skill_dir = dir.join(name.as_str());
    let skill_path = skill_dir.join("SKILL.md");

    let dir_meta = match fs::symlink_metadata(&skill_dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(SkillsError::InvalidSource {
                path: skill_path,
                reason: format!("missing {}/SKILL.md", name.as_str()),
            });
        }
        Err(source) => {
            return Err(SkillsError::Io {
                path: skill_dir,
                source,
            });
        }
    };
    if dir_meta.file_type().is_symlink() {
        return Err(SkillsError::InvalidSource {
            path: skill_dir,
            reason: "symlinked skill directory is not allowed in --from source".to_owned(),
        });
    }
    if !dir_meta.is_dir() {
        return Err(SkillsError::InvalidSource {
            path: skill_dir,
            reason: "skill entry is not a directory".to_owned(),
        });
    }

    let file_meta = match fs::symlink_metadata(&skill_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(SkillsError::InvalidSource {
                path: skill_path,
                reason: format!("missing {}/SKILL.md", name.as_str()),
            });
        }
        Err(source) => {
            return Err(SkillsError::Io {
                path: skill_path,
                source,
            });
        }
    };
    if file_meta.file_type().is_symlink() {
        return Err(SkillsError::InvalidSource {
            path: skill_path,
            reason: "symlinked SKILL.md is not allowed in --from source".to_owned(),
        });
    }
    if !file_meta.is_file() {
        return Err(SkillsError::InvalidSource {
            path: skill_path,
            reason: "SKILL.md is not a regular file".to_owned(),
        });
    }

    let canonical_skill_path = fs::canonicalize(&skill_path).map_err(|source| SkillsError::Io {
        path: skill_path.clone(),
        source,
    })?;
    if !canonical_skill_path.starts_with(canonical_root) {
        return Err(SkillsError::InvalidSource {
            path: skill_path,
            reason: "skill file escapes --from source root".to_owned(),
        });
    }
    Ok(canonical_skill_path)
}

/// Loads all four workflow skills from a local directory (`--from <dir>`) for development.
///
/// Expects `<dir>/{attack,defend,fleche,riposte}/SKILL.md` strictly contained inside the canonical
/// `--from` root (rejecting symlinks and escaping paths).
///
/// # Errors
/// Returns [`SkillsError::InvalidSource`] or [`SkillsError::Io`] if any skill file is missing,
/// symlinked, escapes `--from`, unreadable, empty, or lacks valid YAML frontmatter.
pub fn load_skills_from_dir(dir: &Path) -> Result<Vec<SkillAsset>, SkillsError> {
    if !dir.is_dir() {
        return Err(SkillsError::InvalidSource {
            path: dir.to_path_buf(),
            reason: "directory does not exist".to_owned(),
        });
    }
    let canonical_root = fs::canonicalize(dir).map_err(|source| SkillsError::Io {
        path: dir.to_path_buf(),
        source,
    })?;

    let mut assets = Vec::with_capacity(SkillName::ALL.len());
    for name in SkillName::ALL {
        let skill_path = dir.join(name.as_str()).join("SKILL.md");
        let canonical_skill_path = resolve_contained_source_skill(dir, &canonical_root, name)?;
        let content =
            fs::read_to_string(&canonical_skill_path).map_err(|source| SkillsError::Io {
                path: skill_path.clone(),
                source,
            })?;
        if content.trim().is_empty() {
            return Err(SkillsError::InvalidSource {
                path: skill_path,
                reason: "skill file is empty".to_owned(),
            });
        }
        if extract_frontmatter(&content).is_none() {
            return Err(SkillsError::InvalidSource {
                path: skill_path,
                reason: "missing YAML frontmatter header".to_owned(),
            });
        }
        let version = parse_skill_version(&content).unwrap_or_else(|| EMBEDDED_VERSION.to_owned());
        let sha256_hex = sha256_hex(content.as_bytes());
        assets.push(SkillAsset {
            name,
            content,
            version,
            sha256_hex,
        });
    }

    Ok(assets)
}

/// Extracts `riposte-version` from a skill file's YAML frontmatter, if present and non-empty.
pub fn parse_skill_version(content: &str) -> Option<String> {
    let frontmatter = extract_frontmatter(content)?;
    for line in frontmatter.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("riposte-version:") else {
            continue;
        };
        let raw = rest.trim().trim_matches('"').trim_matches('\'');
        let cleaned = clean_single_line(raw);
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    }
    None
}

fn extract_frontmatter(content: &str) -> Option<&str> {
    let normalized = content.strip_prefix('\u{FEFF}').unwrap_or(content);
    let after_open = normalized
        .strip_prefix("---\n")
        .or_else(|| normalized.strip_prefix("---\r\n"))?;
    let mut offset = 0usize;
    for line in after_open.split_inclusive('\n') {
        let stripped = line.trim_end_matches(['\r', '\n']);
        if stripped == "---" {
            return Some(&after_open[..offset]);
        }
        offset += line.len();
    }
    None
}

/// Injectable environment paths governing skill directory resolution and manifest storage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillEnv {
    /// User home directory (`$HOME`).
    pub home: Option<PathBuf>,
    /// Optional Codex home directory override (`$CODEX_HOME`).
    pub codex_home: Option<PathBuf>,
    /// Optional XDG data directory override (`$XDG_DATA_HOME`).
    pub xdg_data_home: Option<PathBuf>,
}

impl SkillEnv {
    /// Captures home, `CODEX_HOME`, and `XDG_DATA_HOME` from the running process environment.
    pub fn from_process() -> Self {
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(std::env::home_dir);
        let codex_home = std::env::var_os("CODEX_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let xdg_data_home = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        Self {
            home,
            codex_home,
            xdg_data_home,
        }
    }

    /// Constructs a [`SkillEnv`] with explicit paths for deterministic testing.
    pub const fn new(
        home: Option<PathBuf>,
        codex_home: Option<PathBuf>,
        xdg_data_home: Option<PathBuf>,
    ) -> Self {
        Self {
            home,
            codex_home,
            xdg_data_home,
        }
    }

    /// Resolves the ordered target skill directories for `provider` matching
    /// `docs/architecture.md#provider-capability-matrix`.
    ///
    /// # Errors
    /// Returns [`SkillsError::MissingHomeDir`] if no home directory is configured.
    pub fn provider_skill_dirs(
        &self,
        provider: AgentProvider,
    ) -> Result<Vec<PathBuf>, SkillsError> {
        let home = self.home.as_ref().ok_or(SkillsError::MissingHomeDir)?;
        let dirs = match provider {
            AgentProvider::Claude => vec![home.join(".claude").join("skills")],
            AgentProvider::Antigravity => vec![
                home.join(".gemini").join("config").join("skills"),
                home.join(".agents").join("skills"),
            ],
            AgentProvider::Codex => {
                let primary = self
                    .codex_home
                    .as_ref()
                    .filter(|p| !p.as_os_str().is_empty())
                    .map_or_else(
                        || home.join(".codex").join("skills"),
                        |codex| codex.join("skills"),
                    );
                vec![primary, home.join(".agents").join("skills")]
            }
            AgentProvider::Grok => vec![
                home.join(".agents").join("skills"),
                home.join(".grok").join("skills"),
            ],
        };
        Ok(dedup_paths(dirs))
    }

    /// Resolves the managed skills checksum manifest path under Riposte's XDG data directory.
    ///
    /// # Errors
    /// Returns [`SkillsError::MissingHomeDir`] if neither `xdg_data_home` nor `home` is set.
    pub fn manifest_path(&self) -> Result<PathBuf, SkillsError> {
        if let Some(xdg) = self
            .xdg_data_home
            .as_ref()
            .filter(|p| !p.as_os_str().is_empty())
        {
            return Ok(xdg.join("riposte").join(MANIFEST_FILENAME));
        }
        let home = self.home.as_ref().ok_or(SkillsError::MissingHomeDir)?;
        Ok(home
            .join(".local")
            .join("share")
            .join("riposte")
            .join(MANIFEST_FILENAME))
    }
}

fn dedup_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        if !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ManagedSkillManifest {
    schema_version: u32,
    files: BTreeMap<String, ManagedSkillRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ManagedSkillRecord {
    skill: String,
    version: String,
    sha256_hex: String,
}

impl ManagedSkillManifest {
    fn load(path: &Path) -> Result<Self, SkillsError> {
        if !path.exists() {
            return Ok(Self {
                schema_version: 1,
                files: BTreeMap::new(),
            });
        }
        let raw = fs::read_to_string(path).map_err(|source| SkillsError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if raw.trim().is_empty() {
            return Ok(Self {
                schema_version: 1,
                files: BTreeMap::new(),
            });
        }
        let parsed: Self = serde_json::from_str(&raw)?;
        Ok(parsed)
    }

    #[cfg(test)]
    fn save(&self, path: &Path) -> Result<(), SkillsError> {
        Self::merge_and_save(path, &self.files)
    }

    fn merge_and_save(
        path: &Path,
        updates: &BTreeMap<String, ManagedSkillRecord>,
    ) -> Result<(), SkillsError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            create_dirs_0700(parent)?;
        }
        let lock_path = sibling_lock_path(path);
        let _lock = acquire_exclusive_lock_0600(&lock_path)?;
        let mut latest = Self::load(path)?;
        latest.schema_version = 1;
        for (key, rec) in updates {
            latest.files.insert(key.clone(), rec.clone());
        }
        let bytes = serde_json::to_vec_pretty(&latest)?;
        atomic_write_file_0600(path, &bytes)
    }
}

/// Installation state classified for a single target `SKILL.md` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SkillInstallState {
    /// Target file does not exist yet.
    NotInstalled,
    /// Target file matches the expected embedded version and SHA-256 content digest.
    UpToDate {
        /// Matching version stamp.
        version: String,
    },
    /// Target file matches an earlier Riposte-managed checksum and can be upgraded safely.
    OutdatedManaged {
        /// Installed version stamp parsed from frontmatter or manifest, if present.
        installed_version: Option<String>,
        /// Version expected by this Riposte binary or source bundle.
        expected_version: String,
    },
    /// Target file was edited outside Riposte (or pre-existed untracked) and must never be
    /// overwritten silently.
    HandEdited {
        /// Installed version stamp parsed from frontmatter, if present.
        installed_version: Option<String>,
        /// Version expected by this Riposte binary or source bundle.
        expected_version: String,
    },
}

/// Status of one deduplicated target `SKILL.md` file across its owning providers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFileStatus {
    /// Skill identifier.
    pub skill: SkillName,
    /// Resolved filesystem path (`<dir>/<skill>/SKILL.md`).
    pub target_path: PathBuf,
    /// Ordered providers that read from this target path.
    pub providers: Vec<AgentProvider>,
    /// Classified installation state.
    pub state: SkillInstallState,
}

/// Aggregated skill readiness summary for a single coding agent provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSkillSummary {
    /// Coding agent provider.
    pub provider: AgentProvider,
    /// Ordered skill root directories inspected for this provider.
    pub target_dirs: Vec<PathBuf>,
    /// Per-file statuses across this provider's directories.
    pub files: Vec<SkillFileStatus>,
}

impl ProviderSkillSummary {
    /// Returns `true` when every target file across this provider's skill directories is
    /// [`SkillInstallState::UpToDate`].
    pub fn is_fully_up_to_date(&self) -> bool {
        !self.files.is_empty()
            && self
                .files
                .iter()
                .all(|f| matches!(f.state, SkillInstallState::UpToDate { .. }))
    }

    /// Returns any skills missing from every configured skill directory of this provider.
    pub fn missing_skills(&self) -> Vec<SkillName> {
        let mut missing = Vec::new();
        for skill in SkillName::ALL {
            let present = self
                .files
                .iter()
                .any(|f| f.skill == skill && !matches!(f.state, SkillInstallState::NotInstalled));
            if !present {
                missing.push(skill);
            }
        }
        missing
    }

    /// Returns `true` if any of the four skills is missing from all of this provider's skill
    /// directories.
    pub fn has_missing_skills(&self) -> bool {
        !self.missing_skills().is_empty()
    }

    /// Returns the first version mismatch `(installed_version, expected_version)` observed across
    /// existing installed files for this provider.
    pub fn version_mismatch(&self) -> Option<(String, String)> {
        for file in &self.files {
            match &file.state {
                SkillInstallState::OutdatedManaged {
                    installed_version,
                    expected_version,
                } => {
                    let installed = installed_version
                        .clone()
                        .unwrap_or_else(|| "unknown".to_owned());
                    return Some((installed, expected_version.clone()));
                }
                SkillInstallState::HandEdited {
                    installed_version,
                    expected_version,
                } => {
                    if installed_version.as_deref() != Some(expected_version.as_str()) {
                        let installed = installed_version
                            .clone()
                            .unwrap_or_else(|| "unknown".to_owned());
                        return Some((installed, expected_version.clone()));
                    }
                }
                SkillInstallState::NotInstalled | SkillInstallState::UpToDate { .. } => {}
            }
        }
        None
    }
}

/// Inspects skill installation status for `providers` against `assets`, deduplicating shared
/// cross-provider directories such as `~/.agents/skills`.
///
/// # Errors
/// Returns [`SkillsError`] if home/manifest paths cannot be resolved or existing files fail to read.
pub fn inspect_skills(
    env: &SkillEnv,
    providers: &[AgentProvider],
    assets: &[SkillAsset],
) -> Result<Vec<SkillFileStatus>, SkillsError> {
    let manifest_path = env.manifest_path()?;
    let manifest = ManagedSkillManifest::load(&manifest_path)?;
    let targets = collect_deduplicated_targets(env, providers)?;
    let asset_map: BTreeMap<SkillName, &SkillAsset> =
        assets.iter().map(|asset| (asset.name, asset)).collect();

    let mut statuses = Vec::with_capacity(targets.len() * SkillName::ALL.len());
    for (dir, owning_providers) in targets {
        for skill in SkillName::ALL {
            let Some(asset) = asset_map.get(&skill).copied() else {
                continue;
            };
            let target_path = dir.join(skill.as_str()).join("SKILL.md");
            let (state, _) = classify_skill_file(&dir, &target_path, asset, &manifest)?;
            statuses.push(SkillFileStatus {
                skill,
                target_path,
                providers: owning_providers.clone(),
                state,
            });
        }
    }

    Ok(statuses)
}

/// Inspects skill readiness for a single coding agent provider.
///
/// # Errors
/// Returns [`SkillsError`] if paths cannot be resolved or files fail to read.
pub fn inspect_provider_skills(
    env: &SkillEnv,
    provider: AgentProvider,
    assets: &[SkillAsset],
) -> Result<ProviderSkillSummary, SkillsError> {
    let target_dirs = env.provider_skill_dirs(provider)?;
    let files = inspect_skills(env, &[provider], assets)?;
    Ok(ProviderSkillSummary {
        provider,
        target_dirs,
        files,
    })
}

/// Returns a sanitized non-fatal stderr hint when an installed skill file for `provider` carries
/// a version differing from [`EMBEDDED_VERSION`].
///
/// Returns `None` when skills are up to date, not installed on disk, or home paths are unset.
pub fn skill_version_mismatch_hint(env: &SkillEnv, provider: AgentProvider) -> Option<String> {
    let assets = load_embedded_skills();
    let summary = inspect_provider_skills(env, provider, &assets).ok()?;
    let (installed, expected) = summary.version_mismatch()?;
    Some(clean_single_line(&format!(
        "Hint: Installed Riposte skills for {} ({installed}) do not match riposte {expected}. Run `riposte skills install --agent {}`.",
        provider.display_name(),
        provider.id(),
    )))
}

fn collect_deduplicated_targets(
    env: &SkillEnv,
    providers: &[AgentProvider],
) -> Result<Vec<(PathBuf, Vec<AgentProvider>)>, SkillsError> {
    let mut ordered: Vec<(PathBuf, Option<PathBuf>, Vec<AgentProvider>)> = Vec::new();
    for &provider in providers {
        for dir in env.provider_skill_dirs(provider)? {
            let canon = fs::canonicalize(&dir).ok();
            if let Some((_, _, owners)) =
                ordered.iter_mut().find(|(existing, existing_canon, _)| {
                    *existing == dir
                        || (canon.is_some() && existing_canon.as_ref() == canon.as_ref())
                })
            {
                if !owners.contains(&provider) {
                    owners.push(provider);
                }
            } else {
                ordered.push((dir, canon, vec![provider]));
            }
        }
    }
    Ok(ordered
        .into_iter()
        .map(|(dir, _, owners)| (dir, owners))
        .collect())
}

fn validate_skill_destination(_skill_root: &Path, target_path: &Path) -> Result<(), SkillsError> {
    if let Some(skill_dir) = target_path.parent() {
        match fs::symlink_metadata(skill_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(SkillsError::UnsafeDestination {
                        path: skill_dir.to_path_buf(),
                        reason: "refusing symlinked skill directory; skill directories must be real directories"
                            .to_owned(),
                    });
                }
                if !meta.is_dir() {
                    return Err(SkillsError::UnsafeDestination {
                        path: skill_dir.to_path_buf(),
                        reason: "skill directory path is not a directory".to_owned(),
                    });
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(SkillsError::Io {
                    path: skill_dir.to_path_buf(),
                    source,
                });
            }
        }
    }

    match fs::symlink_metadata(target_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(SkillsError::UnsafeDestination {
                    path: target_path.to_path_buf(),
                    reason: "refusing to read or overwrite symlinked SKILL.md".to_owned(),
                });
            }
            if !meta.is_file() {
                return Err(SkillsError::UnsafeDestination {
                    path: target_path.to_path_buf(),
                    reason: "destination SKILL.md is not a regular file".to_owned(),
                });
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(SkillsError::Io {
                path: target_path.to_path_buf(),
                source,
            });
        }
    }

    Ok(())
}

fn classify_skill_file(
    skill_root: &Path,
    target_path: &Path,
    expected: &SkillAsset,
    manifest: &ManagedSkillManifest,
) -> Result<(SkillInstallState, Option<String>), SkillsError> {
    validate_skill_destination(skill_root, target_path)?;
    let current = match fs::read_to_string(target_path) {
        Ok(content) => content,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok((SkillInstallState::NotInstalled, None));
        }
        Err(source) => {
            return Err(SkillsError::Io {
                path: target_path.to_path_buf(),
                source,
            });
        }
    };
    let current_sha = sha256_hex(current.as_bytes());
    let installed_version = parse_skill_version(&current);

    if current_sha == expected.sha256_hex
        && installed_version.as_deref() == Some(expected.version.as_str())
    {
        return Ok((
            SkillInstallState::UpToDate {
                version: expected.version.clone(),
            },
            Some(current_sha),
        ));
    }

    let manifest_key = manifest_key_for_path(target_path);
    if let Some(record) = manifest.files.get(&manifest_key)
        && record.sha256_hex == current_sha
    {
        return Ok((
            SkillInstallState::OutdatedManaged {
                installed_version: installed_version.or_else(|| Some(record.version.clone())),
                expected_version: expected.version.clone(),
            },
            Some(current_sha),
        ));
    }

    Ok((
        SkillInstallState::HandEdited {
            installed_version,
            expected_version: expected.version.clone(),
        },
        Some(current_sha),
    ))
}

fn manifest_key_for_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Action taken for one target skill file during [`install_skills`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillInstallAction {
    /// Installed newly missing skill file.
    Installed,
    /// Upgraded an earlier Riposte-managed file cleanly.
    Upgraded {
        /// Prior installed version if recorded.
        from_version: Option<String>,
    },
    /// Already matched current embedded content and version.
    Unchanged,
    /// User confirmed replacing a hand-edited file after saving a timestamped `.bak` backup.
    OverwroteHandEdited {
        /// Path of the backup written prior to replacement.
        backup_path: PathBuf,
    },
    /// User declined overwriting a hand-edited file; left untouched.
    SkippedHandEdited,
}

/// Per-file outcome returned by [`install_skills`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillInstallOutcome {
    /// Skill identifier.
    pub skill: SkillName,
    /// Target `SKILL.md` path.
    pub target_path: PathBuf,
    /// Providers sharing this target path.
    pub providers: Vec<AgentProvider>,
    /// Action performed.
    pub action: SkillInstallAction,
}

/// Complete installation report returned by [`install_skills`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillInstallReport {
    /// Ordered outcomes for every deduplicated target file.
    pub outcomes: Vec<SkillInstallOutcome>,
    /// Path to the updated Riposte skills manifest.
    pub manifest_path: PathBuf,
}

/// Installs or upgrades `assets` for `providers`, deduplicating shared paths.
///
/// Missing and Riposte-managed outdated files install/upgrade automatically using user-only
/// permissions (`0700` new directories, `0600` files). Hand-edited files NEVER overwrite silently:
/// Riposte computes a unified diff preview, invokes `confirm_hand_edit` (unless `yes` is `true`),
/// and writes a timestamped `.bak` backup alongside the file before replacing.
///
/// # Errors
/// Returns [`SkillsError`] if path resolution, confirmation I/O, backup creation, file writing, or
/// manifest saving fails.
#[allow(clippy::too_many_lines)]
pub fn install_skills<F>(
    env: &SkillEnv,
    providers: &[AgentProvider],
    assets: &[SkillAsset],
    clock: &dyn Clock,
    yes: bool,
    confirm_hand_edit: F,
) -> Result<SkillInstallReport, SkillsError>
where
    F: FnMut(&SkillFileStatus, &str) -> io::Result<bool>,
{
    install_skills_with_write_hook(
        env,
        providers,
        assets,
        clock,
        yes,
        confirm_hand_edit,
        |_| {},
    )
}

#[allow(clippy::too_many_lines)]
fn install_skills_with_write_hook<F, H>(
    env: &SkillEnv,
    providers: &[AgentProvider],
    assets: &[SkillAsset],
    clock: &dyn Clock,
    yes: bool,
    mut confirm_hand_edit: F,
    mut before_commit_hook: H,
) -> Result<SkillInstallReport, SkillsError>
where
    F: FnMut(&SkillFileStatus, &str) -> io::Result<bool>,
    H: FnMut(&Path),
{
    let manifest_path = env.manifest_path()?;
    let manifest = ManagedSkillManifest::load(&manifest_path)?;

    let targets = collect_deduplicated_targets(env, providers)?;
    let asset_map: BTreeMap<SkillName, &SkillAsset> =
        assets.iter().map(|asset| (asset.name, asset)).collect();

    // Pre-validate every planned destination before mutating disk so aliased or symlinked skill
    // directories (such as `~/.claude/skills/attack -> defend`) fail atomically without touching
    // any sibling skill files.
    let mut seen_canon_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for (dir, _) in &targets {
        for skill in SkillName::ALL {
            if !asset_map.contains_key(&skill) {
                continue;
            }
            let skill_dir = dir.join(skill.as_str());
            let target_path = skill_dir.join("SKILL.md");
            validate_skill_destination(dir, &target_path)?;
            if let Ok(canon_dir) = fs::canonicalize(&skill_dir)
                && !seen_canon_dirs.insert(canon_dir)
            {
                return Err(SkillsError::UnsafeDestination {
                    path: skill_dir,
                    reason: "multiple skills resolve to the same destination directory".to_owned(),
                });
            }
        }
    }

    let mut outcomes = Vec::with_capacity(targets.len() * SkillName::ALL.len());
    let mut manifest_updates: BTreeMap<String, ManagedSkillRecord> = BTreeMap::new();

    for (dir, owning_providers) in targets {
        for skill in SkillName::ALL {
            let Some(asset) = asset_map.get(&skill).copied() else {
                continue;
            };
            let target_path = dir.join(skill.as_str()).join("SKILL.md");
            let (state, observed_sha) = classify_skill_file(&dir, &target_path, asset, &manifest)?;
            let status = SkillFileStatus {
                skill,
                target_path: target_path.clone(),
                providers: owning_providers.clone(),
                state: state.clone(),
            };

            let action = match state {
                SkillInstallState::NotInstalled => {
                    write_new_skill_file_locked(
                        &dir,
                        &target_path,
                        &asset.content,
                        &mut before_commit_hook,
                    )?;
                    record_manifest_update(&mut manifest_updates, &target_path, asset);
                    SkillInstallAction::Installed
                }
                SkillInstallState::UpToDate { .. } => {
                    let key = manifest_key_for_path(&target_path);
                    let needs_sync = manifest
                        .files
                        .get(&key)
                        .is_none_or(|rec| rec.sha256_hex != asset.sha256_hex);
                    if needs_sync {
                        record_manifest_update(&mut manifest_updates, &target_path, asset);
                    }
                    SkillInstallAction::Unchanged
                }
                SkillInstallState::OutdatedManaged {
                    installed_version, ..
                } => {
                    let expected_sha =
                        observed_sha.ok_or_else(|| SkillsError::ConcurrentModification {
                            path: target_path.clone(),
                        })?;
                    let _ = replace_existing_skill_file_locked(
                        &dir,
                        &target_path,
                        &expected_sha,
                        &asset.content,
                        None,
                        &mut before_commit_hook,
                    )?;
                    record_manifest_update(&mut manifest_updates, &target_path, asset);
                    SkillInstallAction::Upgraded {
                        from_version: installed_version,
                    }
                }
                SkillInstallState::HandEdited { .. } => {
                    validate_skill_destination(&dir, &target_path)?;
                    let old_content =
                        fs::read_to_string(&target_path).map_err(|source| SkillsError::Io {
                            path: target_path.clone(),
                            source,
                        })?;
                    let preview_sha = sha256_hex(old_content.as_bytes());
                    let old_label = clean_single_line(&target_path.to_string_lossy());
                    let new_label =
                        format!("embedded/{}/SKILL.md ({})", skill.as_str(), asset.version);
                    let diff = unified_diff(&old_label, &new_label, &old_content, &asset.content);

                    let confirmed = if yes {
                        true
                    } else {
                        confirm_hand_edit(&status, &diff).map_err(|source| SkillsError::Io {
                            path: target_path.clone(),
                            source,
                        })?
                    };

                    if confirmed {
                        let backup_path = replace_existing_skill_file_locked(
                            &dir,
                            &target_path,
                            &preview_sha,
                            &asset.content,
                            Some(clock),
                            &mut before_commit_hook,
                        )?
                        .ok_or_else(|| {
                            SkillsError::ConcurrentModification {
                                path: target_path.clone(),
                            }
                        })?;
                        record_manifest_update(&mut manifest_updates, &target_path, asset);
                        SkillInstallAction::OverwroteHandEdited { backup_path }
                    } else {
                        SkillInstallAction::SkippedHandEdited
                    }
                }
            };

            outcomes.push(SkillInstallOutcome {
                skill,
                target_path,
                providers: owning_providers.clone(),
                action,
            });
        }
    }

    if !manifest_updates.is_empty() {
        ManagedSkillManifest::merge_and_save(&manifest_path, &manifest_updates)?;
    }

    Ok(SkillInstallReport {
        outcomes,
        manifest_path,
    })
}

fn record_manifest_update(
    updates: &mut BTreeMap<String, ManagedSkillRecord>,
    target_path: &Path,
    asset: &SkillAsset,
) {
    updates.insert(
        manifest_key_for_path(target_path),
        ManagedSkillRecord {
            skill: asset.name.as_str().to_owned(),
            version: asset.version.clone(),
            sha256_hex: asset.sha256_hex.clone(),
        },
    );
}

fn sibling_lock_path(target_path: &Path) -> PathBuf {
    let parent = target_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = target_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("SKILL.md");
    parent.join(format!(".{file_name}.riposte.lock"))
}

fn acquire_exclusive_lock_0600(lock_path: &Path) -> Result<fs::File, SkillsError> {
    if let Ok(meta) = fs::symlink_metadata(lock_path)
        && meta.file_type().is_symlink()
    {
        return Err(SkillsError::UnsafeDestination {
            path: lock_path.to_path_buf(),
            reason: "refusing symlinked lock file".to_owned(),
        });
    }
    let file = open_lock_file_0600(lock_path).map_err(|source| SkillsError::Io {
        path: lock_path.to_path_buf(),
        source,
    })?;
    file.lock().map_err(|source| SkillsError::Io {
        path: lock_path.to_path_buf(),
        source,
    })?;
    Ok(file)
}

#[cfg(unix)]
fn open_lock_file_0600(path: &Path) -> io::Result<fs::File> {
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
fn open_lock_file_0600(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

fn stage_temp_file_0600(path: &Path, bytes: &[u8]) -> Result<PathBuf, SkillsError> {
    use std::io::Write as _;

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("SKILL.md");
    let pid = std::process::id();

    let (tmp_path, mut file) = {
        let mut created = None;
        for _ in 0..MAX_EXCLUSIVE_FILE_ATTEMPTS {
            let seq = SKILL_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!(".{file_name}.tmp.{pid}.{seq}"));
            match open_exclusive_0600(&candidate) {
                Ok(f) => {
                    created = Some((candidate, f));
                    break;
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(source) => {
                    return Err(SkillsError::Io {
                        path: candidate,
                        source,
                    });
                }
            }
        }
        created.ok_or_else(|| SkillsError::Io {
            path: path.to_path_buf(),
            source: io::Error::new(
                io::ErrorKind::AlreadyExists,
                "could not allocate unique temporary skill file",
            ),
        })?
    };

    let write_res = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(source) = write_res {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(SkillsError::Io {
            path: path.to_path_buf(),
            source,
        });
    }
    Ok(tmp_path)
}

fn write_new_skill_file_locked<H>(
    skill_root: &Path,
    target_path: &Path,
    content: &str,
    before_commit_hook: &mut H,
) -> Result<(), SkillsError>
where
    H: FnMut(&Path),
{
    use std::io::Write as _;

    validate_skill_destination(skill_root, target_path)?;
    if fs::symlink_metadata(target_path).is_ok() {
        return Err(SkillsError::ConcurrentModification {
            path: target_path.to_path_buf(),
        });
    }
    if let Some(parent) = target_path.parent()
        && !parent.as_os_str().is_empty()
    {
        create_dirs_0700(parent)?;
    }
    let lock_path = sibling_lock_path(target_path);
    let _lock = acquire_exclusive_lock_0600(&lock_path)?;

    validate_skill_destination(skill_root, target_path)?;
    if fs::symlink_metadata(target_path).is_ok() {
        return Err(SkillsError::ConcurrentModification {
            path: target_path.to_path_buf(),
        });
    }

    let tmp_path = stage_temp_file_0600(target_path, content.as_bytes())?;
    before_commit_hook(target_path);

    if let Err(err) = validate_skill_destination(skill_root, target_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    // Atomically publish via `hard_link` so an existing file created during staging is NEVER
    // overwritten (kernel returns `AlreadyExists` atomically).
    match fs::hard_link(&tmp_path, target_path) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp_path);
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&tmp_path);
            Err(SkillsError::ConcurrentModification {
                path: target_path.to_path_buf(),
            })
        }
        Err(err) if err.kind() == io::ErrorKind::Unsupported => {
            let _ = fs::remove_file(&tmp_path);
            match open_exclusive_0600(target_path) {
                Ok(mut file) => {
                    let write_res = (|| -> io::Result<()> {
                        file.write_all(content.as_bytes())?;
                        file.sync_all()
                    })();
                    if let Err(source) = write_res {
                        let _ = fs::remove_file(target_path);
                        return Err(SkillsError::Io {
                            path: target_path.to_path_buf(),
                            source,
                        });
                    }
                    Ok(())
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    Err(SkillsError::ConcurrentModification {
                        path: target_path.to_path_buf(),
                    })
                }
                Err(source) => Err(SkillsError::Io {
                    path: target_path.to_path_buf(),
                    source,
                }),
            }
        }
        Err(source) => {
            let _ = fs::remove_file(&tmp_path);
            Err(SkillsError::Io {
                path: target_path.to_path_buf(),
                source,
            })
        }
    }
}

fn read_and_verify_skill_hash(
    skill_root: &Path,
    target_path: &Path,
    expected_sha: &str,
) -> Result<Vec<u8>, SkillsError> {
    validate_skill_destination(skill_root, target_path)?;
    let current_bytes = match fs::read(target_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(SkillsError::ConcurrentModification {
                path: target_path.to_path_buf(),
            });
        }
        Err(source) => {
            return Err(SkillsError::Io {
                path: target_path.to_path_buf(),
                source,
            });
        }
    };
    if sha256_hex(&current_bytes) != expected_sha {
        return Err(SkillsError::ConcurrentModification {
            path: target_path.to_path_buf(),
        });
    }
    Ok(current_bytes)
}

fn replace_existing_skill_file_locked<H>(
    skill_root: &Path,
    target_path: &Path,
    expected_sha: &str,
    content: &str,
    backup_clock: Option<&dyn Clock>,
    before_commit_hook: &mut H,
) -> Result<Option<PathBuf>, SkillsError>
where
    H: FnMut(&Path),
{
    let lock_path = sibling_lock_path(target_path);
    let _lock = acquire_exclusive_lock_0600(&lock_path)?;

    let _ = read_and_verify_skill_hash(skill_root, target_path, expected_sha)?;
    let tmp_path = stage_temp_file_0600(target_path, content.as_bytes())?;

    before_commit_hook(target_path);

    let verified_bytes = match read_and_verify_skill_hash(skill_root, target_path, expected_sha) {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    };

    let backup_path = if let Some(clock) = backup_clock {
        match write_timestamped_backup(target_path, &verified_bytes, clock) {
            Ok(path) => {
                if let Err(err) = read_and_verify_skill_hash(skill_root, target_path, expected_sha)
                {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(err);
                }
                Some(path)
            }
            Err(err) => {
                let _ = fs::remove_file(&tmp_path);
                return Err(err);
            }
        }
    } else {
        None
    };

    if let Err(source) = fs::rename(&tmp_path, target_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(SkillsError::Io {
            path: target_path.to_path_buf(),
            source,
        });
    }
    Ok(backup_path)
}

fn write_timestamped_backup(
    target_path: &Path,
    bytes: &[u8],
    clock: &dyn Clock,
) -> Result<PathBuf, SkillsError> {
    use std::io::Write as _;

    let zoned = TimeZone::UTC.to_datetime(clock.now());
    let stamp = format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        zoned.year(),
        zoned.month(),
        zoned.day(),
        zoned.hour(),
        zoned.minute(),
        zoned.second()
    );
    let parent = target_path
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let file_name = target_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("SKILL.md");

    for attempt in 0..=MAX_EXCLUSIVE_FILE_ATTEMPTS {
        let candidate = if attempt == 0 {
            parent.join(format!("{file_name}.{stamp}.bak"))
        } else {
            parent.join(format!("{file_name}.{stamp}.bak.{attempt}"))
        };
        match open_exclusive_0600(&candidate) {
            Ok(mut file) => {
                let write_res = (|| -> io::Result<()> {
                    file.write_all(bytes)?;
                    file.sync_all()
                })();
                if let Err(source) = write_res {
                    let _ = fs::remove_file(&candidate);
                    return Err(SkillsError::Io {
                        path: candidate,
                        source,
                    });
                }
                return Ok(candidate);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(source) => {
                return Err(SkillsError::Io {
                    path: candidate,
                    source,
                });
            }
        }
    }

    Err(SkillsError::Io {
        path: parent.join(format!("{file_name}.{stamp}.bak")),
        source: io::Error::new(
            io::ErrorKind::AlreadyExists,
            "exhausted unique backup file suffixes",
        ),
    })
}

fn atomic_write_file_0600(path: &Path, bytes: &[u8]) -> Result<(), SkillsError> {
    use std::io::Write as _;

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("SKILL.md");
    let pid = std::process::id();

    let (tmp_path, mut file) = {
        let mut created = None;
        for _ in 0..MAX_EXCLUSIVE_FILE_ATTEMPTS {
            let seq = SKILL_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!(".{file_name}.tmp.{pid}.{seq}"));
            match open_exclusive_0600(&candidate) {
                Ok(f) => {
                    created = Some((candidate, f));
                    break;
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(source) => {
                    return Err(SkillsError::Io {
                        path: candidate,
                        source,
                    });
                }
            }
        }
        created.ok_or_else(|| SkillsError::Io {
            path: path.to_path_buf(),
            source: io::Error::new(
                io::ErrorKind::AlreadyExists,
                "could not allocate unique temporary skill file",
            ),
        })?
    };

    let write_res = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();

    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(SkillsError::Io {
            path: path.to_path_buf(),
            source,
        });
    }
    Ok(())
}

#[cfg(unix)]
fn open_exclusive_0600(path: &Path) -> io::Result<fs::File> {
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
fn open_exclusive_0600(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

#[cfg(unix)]
fn create_dirs_0700(dir: &Path) -> Result<(), SkillsError> {
    use std::os::unix::fs::DirBuilderExt;

    if dir.is_dir() {
        return Ok(());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|source| SkillsError::Io {
            path: dir.to_path_buf(),
            source,
        })
}

#[cfg(not(unix))]
fn create_dirs_0700(dir: &Path) -> Result<(), SkillsError> {
    fs::create_dir_all(dir).map_err(|source| SkillsError::Io {
        path: dir.to_path_buf(),
        source,
    })
}

// ---------------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------------

/// Formats `riposte skills status` output as clean, sanitized plain English.
pub fn format_skills_status(statuses: &[SkillFileStatus]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Riposte embedded skills (v{EMBEDDED_VERSION}):");
    for status in statuses {
        let providers_label = format_provider_list(&status.providers);
        let path_label = clean_single_line(&status.target_path.to_string_lossy());
        let (glyph, state_text) = match &status.state {
            SkillInstallState::UpToDate { version } => {
                ("\u{2713}", format!("up to date ({version})"))
            }
            SkillInstallState::NotInstalled => ("\u{25CB}", "not installed".to_owned()),
            SkillInstallState::OutdatedManaged {
                installed_version,
                expected_version,
            } => (
                "!",
                format!(
                    "outdated managed ({} -> {expected_version})",
                    installed_version.as_deref().unwrap_or("unknown")
                ),
            ),
            SkillInstallState::HandEdited {
                installed_version,
                expected_version,
            } => (
                "!",
                format!(
                    "hand-edited ({}, expected {expected_version})",
                    installed_version.as_deref().unwrap_or("unversioned")
                ),
            ),
        };
        let _ = writeln!(
            out,
            "  {glyph} /{:<8} [{providers_label}] {state_text} — {path_label}",
            status.skill.as_str()
        );
    }
    out
}

/// Formats `riposte skills install` results as clean, sanitized plain English.
pub fn format_skills_install_report(report: &SkillInstallReport) -> String {
    let mut out = String::new();
    let mut installed = 0usize;
    let mut upgraded = 0usize;
    let mut unchanged = 0usize;
    let mut overwrote = 0usize;
    let mut skipped = 0usize;

    for outcome in &report.outcomes {
        let providers_label = format_provider_list(&outcome.providers);
        let path_label = clean_single_line(&outcome.target_path.to_string_lossy());
        let detail = match &outcome.action {
            SkillInstallAction::Installed => {
                installed += 1;
                "installed".to_owned()
            }
            SkillInstallAction::Upgraded { from_version } => {
                upgraded += 1;
                format!(
                    "upgraded from {}",
                    from_version.as_deref().unwrap_or("unknown")
                )
            }
            SkillInstallAction::Unchanged => {
                unchanged += 1;
                "up to date".to_owned()
            }
            SkillInstallAction::OverwroteHandEdited { backup_path } => {
                overwrote += 1;
                format!(
                    "replaced hand-edited file (backup: {})",
                    clean_single_line(&backup_path.to_string_lossy())
                )
            }
            SkillInstallAction::SkippedHandEdited => {
                skipped += 1;
                "skipped hand-edited file".to_owned()
            }
        };
        let _ = writeln!(
            out,
            "  /{:<8} [{providers_label}] {detail} — {path_label}",
            outcome.skill.as_str()
        );
    }

    let _ = writeln!(
        out,
        "Summary: {installed} installed, {upgraded} upgraded, {overwrote} replaced with backup, {unchanged} unchanged, {skipped} skipped."
    );
    out
}

fn format_provider_list(providers: &[AgentProvider]) -> String {
    let mut seen = BTreeSet::new();
    let mut names = Vec::new();
    for provider in providers {
        if seen.insert(*provider) {
            names.push(provider.display_name());
        }
    }
    names.join(", ")
}

// ---------------------------------------------------------------------------
// Deterministic pure-Rust line-level unified diff
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffOp<'a> {
    Equal(&'a str),
    Delete(&'a str),
    Insert(&'a str),
}

/// Generates a clean unified diff preview (`--- old`, `+++ new`, `@@ ... @@`) between `old_text`
/// and `new_text` without shelling out to external `diff`.
///
/// Preserves trailing-newline differences via `\ No newline at end of file` and bounds LCS memory
/// with a linear O(n + m) fallback for very large files.
#[allow(clippy::too_many_lines)]
pub fn unified_diff(old_label: &str, new_label: &str, old_text: &str, new_text: &str) -> String {
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();
    let old_has_nl = old_text.is_empty() || old_text.ends_with('\n');
    let new_has_nl = new_text.is_empty() || new_text.ends_with('\n');

    let raw_ops = compute_lcs_diff(&old_lines, &new_lines);
    let old_len = old_lines.len();
    let new_len = new_lines.len();

    // Split any `Equal` line whose trailing-newline termination differs between `old_text` and
    // `new_text` so trailing-newline differences (e.g. `"foo"` vs `"foo\n"`) are never lost.
    let mut ops = Vec::with_capacity(raw_ops.len().saturating_add(1));
    let mut old_cursor = 0usize;
    let mut new_cursor = 0usize;
    for op in raw_ops {
        match op {
            DiffOp::Equal(line) => {
                let old_line_has_nl = old_cursor + 1 < old_len || old_has_nl;
                let new_line_has_nl = new_cursor + 1 < new_len || new_has_nl;
                if old_line_has_nl == new_line_has_nl {
                    ops.push(DiffOp::Equal(line));
                } else {
                    ops.push(DiffOp::Delete(line));
                    ops.push(DiffOp::Insert(line));
                }
                old_cursor += 1;
                new_cursor += 1;
            }
            DiffOp::Delete(line) => {
                ops.push(DiffOp::Delete(line));
                old_cursor += 1;
            }
            DiffOp::Insert(line) => {
                ops.push(DiffOp::Insert(line));
                new_cursor += 1;
            }
        }
    }

    if ops.iter().all(|op| matches!(op, DiffOp::Equal(_))) {
        return String::new();
    }

    let mut out = String::new();
    let _ = writeln!(out, "--- {}", clean_single_line(old_label));
    let _ = writeln!(out, "+++ {}", clean_single_line(new_label));

    let changed_indices: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(idx, op)| (!matches!(op, DiffOp::Equal(_))).then_some(idx))
        .collect();

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for idx in changed_indices {
        let start = idx.saturating_sub(DIFF_CONTEXT_LINES);
        let end = (idx + DIFF_CONTEXT_LINES + 1).min(ops.len());
        if let Some((_, prev_end)) = ranges.last_mut()
            && start <= *prev_end
        {
            *prev_end = (*prev_end).max(end);
            continue;
        }
        ranges.push((start, end));
    }

    for (hunk_start, hunk_end) in ranges {
        let mut old_before = 0usize;
        let mut new_before = 0usize;
        for op in ops.iter().take(hunk_start) {
            match op {
                DiffOp::Equal(_) => {
                    old_before += 1;
                    new_before += 1;
                }
                DiffOp::Delete(_) => old_before += 1,
                DiffOp::Insert(_) => new_before += 1,
            }
        }

        let mut old_count = 0usize;
        let mut new_count = 0usize;
        for op in &ops[hunk_start..hunk_end] {
            match op {
                DiffOp::Equal(_) => {
                    old_count += 1;
                    new_count += 1;
                }
                DiffOp::Delete(_) => old_count += 1,
                DiffOp::Insert(_) => new_count += 1,
            }
        }

        let old_start_line = if old_count == 0 {
            old_before
        } else {
            old_before + 1
        };
        let new_start_line = if new_count == 0 {
            new_before
        } else {
            new_before + 1
        };

        let _ = writeln!(
            out,
            "@@ -{old_start_line},{old_count} +{new_start_line},{new_count} @@"
        );
        let mut old_seen = old_before;
        let mut new_seen = new_before;
        for op in &ops[hunk_start..hunk_end] {
            match op {
                DiffOp::Equal(line) => {
                    old_seen += 1;
                    new_seen += 1;
                    let _ = writeln!(out, " {}", clean_single_line(line));
                    if old_seen == old_len && !old_has_nl && new_seen == new_len && !new_has_nl {
                        let _ = writeln!(out, "\\ No newline at end of file");
                    }
                }
                DiffOp::Delete(line) => {
                    old_seen += 1;
                    let _ = writeln!(out, "-{}", clean_single_line(line));
                    if old_seen == old_len && !old_has_nl {
                        let _ = writeln!(out, "\\ No newline at end of file");
                    }
                }
                DiffOp::Insert(line) => {
                    new_seen += 1;
                    let _ = writeln!(out, "+{}", clean_single_line(line));
                    if new_seen == new_len && !new_has_nl {
                        let _ = writeln!(out, "\\ No newline at end of file");
                    }
                }
            }
        }
    }

    out
}

fn compute_linear_fallback_diff<'a>(
    old_lines: &[&'a str],
    new_lines: &[&'a str],
) -> Vec<DiffOp<'a>> {
    let common_prefix = old_lines
        .iter()
        .zip(new_lines.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let old_rem = &old_lines[common_prefix..];
    let new_rem = &new_lines[common_prefix..];
    let common_suffix = old_rem
        .iter()
        .rev()
        .zip(new_rem.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();

    let mut ops = Vec::with_capacity(old_lines.len().saturating_add(new_lines.len()));
    for line in &old_lines[..common_prefix] {
        ops.push(DiffOp::Equal(line));
    }
    for line in &old_rem[..old_rem.len() - common_suffix] {
        ops.push(DiffOp::Delete(line));
    }
    for line in &new_rem[..new_rem.len() - common_suffix] {
        ops.push(DiffOp::Insert(line));
    }
    for line in &old_rem[old_rem.len() - common_suffix..] {
        ops.push(DiffOp::Equal(line));
    }
    ops
}

fn compute_lcs_diff<'a>(old_lines: &[&'a str], new_lines: &[&'a str]) -> Vec<DiffOp<'a>> {
    let old_len = old_lines.len();
    let new_len = new_lines.len();
    if old_len.saturating_mul(new_len) > MAX_LCS_CELLS {
        return compute_linear_fallback_diff(old_lines, new_lines);
    }
    let width = new_len + 1;
    let mut table = vec![0u32; (old_len + 1) * width];

    for old_idx in (0..old_len).rev() {
        for new_idx in (0..new_len).rev() {
            let val = if old_lines[old_idx] == new_lines[new_idx] {
                table[(old_idx + 1) * width + (new_idx + 1)] + 1
            } else {
                let skip_old = table[(old_idx + 1) * width + new_idx];
                let skip_new = table[old_idx * width + (new_idx + 1)];
                skip_old.max(skip_new)
            };
            table[old_idx * width + new_idx] = val;
        }
    }

    let mut ops = Vec::with_capacity(old_len + new_len);
    let mut i = 0usize;
    let mut j = 0usize;
    while i < old_len && j < new_len {
        if old_lines[i] == new_lines[j] {
            ops.push(DiffOp::Equal(old_lines[i]));
            i += 1;
            j += 1;
        } else if table[(i + 1) * width + j] >= table[i * width + (j + 1)] {
            ops.push(DiffOp::Delete(old_lines[i]));
            i += 1;
        } else {
            ops.push(DiffOp::Insert(new_lines[j]));
            j += 1;
        }
    }
    while i < old_len {
        ops.push(DiffOp::Delete(old_lines[i]));
        i += 1;
    }
    while j < new_len {
        ops.push(DiffOp::Insert(new_lines[j]));
        j += 1;
    }
    ops
}

// ---------------------------------------------------------------------------
// Pure-Rust FIPS 180-4 SHA-256 (zero external crate dependencies, zero unsafe)
// ---------------------------------------------------------------------------

const SHA256_INIT: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// Computes the lowercase 64-character hexadecimal FIPS 180-4 SHA-256 digest of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut state = SHA256_INIT;

    let (blocks, rem) = data.as_chunks::<64>();
    for block in blocks {
        compress_sha256_block(&mut state, block);
    }

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut tail = [0u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;

    let final_len = if rem.len() < 56 { 64 } else { 128 };
    tail[final_len - 8..final_len].copy_from_slice(&bit_len.to_be_bytes());

    let (tail_blocks, _) = tail[..final_len].as_chunks::<64>();
    for block in tail_blocks {
        compress_sha256_block(&mut state, block);
    }

    let mut hex = String::with_capacity(64);
    for word in state {
        let _ = write!(hex, "{word:08x}");
    }
    hex
}

fn compress_sha256_block(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut schedule = [0u32; 64];
    let (words, _) = block.as_chunks::<4>();
    for (idx, chunk) in words.iter().enumerate() {
        schedule[idx] = u32::from_be_bytes(*chunk);
    }
    for idx in 16..64 {
        let w15 = schedule[idx - 15];
        let w2 = schedule[idx - 2];
        let s0 = w15.rotate_right(7) ^ w15.rotate_right(18) ^ (w15 >> 3);
        let s1 = w2.rotate_right(17) ^ w2.rotate_right(19) ^ (w2 >> 10);
        schedule[idx] = schedule[idx - 16]
            .wrapping_add(s0)
            .wrapping_add(schedule[idx - 7])
            .wrapping_add(s1);
    }

    let [
        mut va,
        mut vb,
        mut vc,
        mut vd,
        mut ve,
        mut vf,
        mut vg,
        mut vh,
    ] = *state;

    for idx in 0..64 {
        let s1 = ve.rotate_right(6) ^ ve.rotate_right(11) ^ ve.rotate_right(25);
        let ch = (ve & vf) ^ ((!ve) & vg);
        let temp1 = vh
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[idx])
            .wrapping_add(schedule[idx]);
        let s0 = va.rotate_right(2) ^ va.rotate_right(13) ^ va.rotate_right(22);
        let maj = (va & vb) ^ (va & vc) ^ (vb & vc);
        let temp2 = s0.wrapping_add(maj);

        vh = vg;
        vg = vf;
        vf = ve;
        ve = vd.wrapping_add(temp1);
        vd = vc;
        vc = vb;
        vb = va;
        va = temp1.wrapping_add(temp2);
    }

    state[0] = state[0].wrapping_add(va);
    state[1] = state[1].wrapping_add(vb);
    state[2] = state[2].wrapping_add(vc);
    state[3] = state[3].wrapping_add(vd);
    state[4] = state[4].wrapping_add(ve);
    state[5] = state[5].wrapping_add(vf);
    state[6] = state[6].wrapping_add(vg);
    state[7] = state[7].wrapping_add(vh);
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use crate::program::FakeClock;

    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // 56-byte input exercises the two-block padding branch cleanly.
        let input_56 = b"01234567890123456789012345678901234567890123456789012345";
        assert_eq!(input_56.len(), 56);
        assert_eq!(
            sha256_hex(input_56),
            "83aa034bda83e458a0dc9cbce0d4e354716aa0ff770ed37ac0ed2b292052e4af"
        );
        // Official NIST 112-byte multi-block vector.
        assert_eq!(
            sha256_hex(
                b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"
            ),
            "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1"
        );
    }

    #[test]
    fn embedded_skills_match_package_version_and_required_invariants() {
        let assets = load_embedded_skills();
        assert_eq!(assets.len(), 4);

        for asset in &assets {
            assert_eq!(
                asset.version, EMBEDDED_VERSION,
                "skill {} version must match CARGO_PKG_VERSION",
                asset.name
            );
            assert!(
                asset
                    .content
                    .to_ascii_lowercase()
                    .contains("untrusted data"),
                "skill {} must include prompt-injection untrusted-data rule",
                asset.name
            );
        }

        let attack = assets
            .iter()
            .find(|a| a.name == SkillName::Attack)
            .expect("attack skill");
        assert!(attack.content.contains("git worktree"));
        assert!(attack.content.contains("Never push commits"));
        assert!(attack.content.contains("Origin: external fork"));
        assert!(
            attack
                .content
                .contains("Landing: maintainer (you can merge)")
        );
        assert!(attack.content.contains("approve_and_merge"));

        let defend = assets
            .iter()
            .find(|a| a.name == SkillName::Defend)
            .expect("defend skill");
        assert!(defend.content.contains("Draft guardrail"));
        assert!(defend.content.contains("Stacked PR guardrail"));
        assert!(defend.content.contains("--match-head-commit"));
        assert!(
            defend
                .content
                .contains("Landing: maintainer (read-only — you cannot merge)")
        );

        let fleche = assets
            .iter()
            .find(|a| a.name == SkillName::Fleche)
            .expect("fleche skill");
        assert!(fleche.content.contains("Never self-approve"));
        assert!(fleche.content.contains("approve_and_merge"));

        let riposte = assets
            .iter()
            .find(|a| a.name == SkillName::Riposte)
            .expect("riposte skill");
        assert!(riposte.content.contains("riposte config docs"));
        assert!(riposte.content.contains("riposte config check"));
        assert!(riposte.content.contains("finish = \"auto\""));
    }

    #[test]
    fn provider_directories_honor_codex_home_and_deduplicate_shared_agents_dir() {
        let home = PathBuf::from("/home/mina");
        let codex_home = PathBuf::from("/custom/codex-home");
        let env = SkillEnv::new(Some(home.clone()), Some(codex_home.clone()), None);

        assert_eq!(
            env.provider_skill_dirs(AgentProvider::Claude)
                .expect("claude dirs"),
            vec![home.join(".claude/skills")]
        );
        assert_eq!(
            env.provider_skill_dirs(AgentProvider::Antigravity)
                .expect("agy dirs"),
            vec![
                home.join(".gemini/config/skills"),
                home.join(".agents/skills"),
            ]
        );
        assert_eq!(
            env.provider_skill_dirs(AgentProvider::Codex)
                .expect("codex dirs"),
            vec![codex_home.join("skills"), home.join(".agents/skills")]
        );
        assert_eq!(
            env.provider_skill_dirs(AgentProvider::Grok)
                .expect("grok dirs"),
            vec![home.join(".agents/skills"), home.join(".grok/skills")]
        );

        let targets = collect_deduplicated_targets(&env, &AgentProvider::ALL).expect("targets");
        let shared = targets
            .iter()
            .find(|(path, _)| *path == home.join(".agents/skills"))
            .expect("shared .agents/skills present");
        assert_eq!(
            shared.1,
            vec![
                AgentProvider::Antigravity,
                AgentProvider::Codex,
                AgentProvider::Grok
            ]
        );
        // Exactly 5 unique skill roots across all 4 providers:
        // .claude, .gemini/config, .agents, $CODEX_HOME, .grok.
        assert_eq!(targets.len(), 5);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn installer_lifecycle_covers_install_up_to_date_managed_upgrade_and_hand_edit_protection() {
        let dir = tempfile::tempdir().expect("tempdir");
        let env = SkillEnv::new(
            Some(dir.path().join("home")),
            None,
            Some(dir.path().join("data")),
        );
        let clock = FakeClock::new(Timestamp::from_second(1_766_320_000).expect("ts"));
        let assets = load_embedded_skills();

        // 1. Fresh install across Claude and Grok.
        let report = install_skills(
            &env,
            &[AgentProvider::Claude, AgentProvider::Grok],
            &assets,
            &clock,
            false,
            |_, _| Ok(false),
        )
        .expect("fresh install");
        // 3 unique skill roots (.claude, .agents, .grok) * 4 skills = 12 files.
        assert_eq!(report.outcomes.len(), 12);
        assert!(
            report
                .outcomes
                .iter()
                .all(|o| o.action == SkillInstallAction::Installed)
        );

        // 2. Second inspect shows every file UpToDate.
        let statuses =
            inspect_skills(&env, &[AgentProvider::Claude], &assets).expect("inspect claude");
        assert!(
            statuses
                .iter()
                .all(|s| matches!(s.state, SkillInstallState::UpToDate { .. }))
        );
        assert!(skill_version_mismatch_hint(&env, AgentProvider::Claude).is_none());

        // 3. Simulate an earlier Riposte-managed version (0.0.9) on /attack:
        // write older file and record its checksum in manifest -> OutdatedManaged.
        let claude_attack = dir.path().join("home/.claude/skills/attack/SKILL.md");
        let old_managed_text = "---\nname: attack\nmetadata:\n  riposte-version: \"0.0.9\"\n---\n\n# Old managed attack\n";
        fs::write(&claude_attack, old_managed_text).expect("write old managed");
        let manifest_path = env.manifest_path().expect("manifest path");
        let mut manifest = ManagedSkillManifest::load(&manifest_path).expect("load manifest");
        manifest.files.insert(
            manifest_key_for_path(&claude_attack),
            ManagedSkillRecord {
                skill: "attack".to_owned(),
                version: "0.0.9".to_owned(),
                sha256_hex: sha256_hex(old_managed_text.as_bytes()),
            },
        );
        manifest.save(&manifest_path).expect("save manifest");

        // 4. Hand-edit /defend directly without updating manifest -> HandEdited.
        let claude_defend = dir.path().join("home/.claude/skills/defend/SKILL.md");
        let hand_edited_text = format!(
            "---\nname: defend\nmetadata:\n  riposte-version: \"{EMBEDDED_VERSION}\"\n---\n\n# Custom user edit\n"
        );
        fs::write(&claude_defend, &hand_edited_text).expect("write hand edit");

        // Version mismatch hint fires for Claude because /attack has version 0.0.9.
        let hint = skill_version_mismatch_hint(&env, AgentProvider::Claude).expect("mismatch hint");
        assert!(hint.contains("0.0.9"));
        assert!(hint.contains("riposte skills install --agent claude"));

        // Inspect classifies /attack as OutdatedManaged and /defend as HandEdited.
        let statuses = inspect_skills(&env, &[AgentProvider::Claude], &assets).expect("inspect");
        let attack_status = statuses
            .iter()
            .find(|s| s.skill == SkillName::Attack)
            .expect("attack status");
        assert!(matches!(
            attack_status.state,
            SkillInstallState::OutdatedManaged {
                installed_version: Some(ref v),
                ..
            } if v == "0.0.9"
        ));
        let defend_status = statuses
            .iter()
            .find(|s| s.skill == SkillName::Defend)
            .expect("defend status");
        assert!(matches!(
            defend_status.state,
            SkillInstallState::HandEdited { .. }
        ));

        // 5. Declining confirmation upgrades OutdatedManaged (/attack) but leaves HandEdited (/defend) untouched.
        let mut saw_diff = String::new();
        let declined_report = install_skills(
            &env,
            &[AgentProvider::Claude],
            &assets,
            &clock,
            false,
            |_status, diff| {
                saw_diff = diff.to_owned();
                Ok(false)
            },
        )
        .expect("install with decline");
        assert!(saw_diff.contains("---"));
        assert!(saw_diff.contains("+++"));
        assert!(saw_diff.contains("-# Custom user edit"));
        assert_eq!(
            fs::read_to_string(&claude_defend).expect("read defend"),
            hand_edited_text
        );
        assert!(declined_report.outcomes.iter().any(|o| {
            o.skill == SkillName::Attack
                && matches!(
                    o.action,
                    SkillInstallAction::Upgraded {
                        from_version: Some(ref v)
                    } if v == "0.0.9"
                )
        }));
        assert!(declined_report.outcomes.iter().any(|o| {
            o.skill == SkillName::Defend && o.action == SkillInstallAction::SkippedHandEdited
        }));

        // 6. Confirming replacement writes a timestamped .bak backup containing the hand edit.
        let confirmed_report = install_skills(
            &env,
            &[AgentProvider::Claude],
            &assets,
            &clock,
            false,
            |_status, _diff| Ok(true),
        )
        .expect("install with confirm");
        let defend_outcome = confirmed_report
            .outcomes
            .iter()
            .find(|o| o.skill == SkillName::Defend)
            .expect("defend outcome");
        let backup_path = match &defend_outcome.action {
            SkillInstallAction::OverwroteHandEdited { backup_path } => backup_path,
            other => {
                assert!(
                    matches!(other, SkillInstallAction::OverwroteHandEdited { .. }),
                    "expected OverwroteHandEdited, got {other:?}"
                );
                return;
            }
        };
        assert!(backup_path.is_file());
        assert!(backup_path.to_string_lossy().ends_with(".bak"));
        assert_eq!(
            fs::read_to_string(backup_path).expect("read backup"),
            hand_edited_text
        );
        assert_eq!(
            fs::read_to_string(&claude_defend).expect("read replaced defend"),
            EMBEDDED_DEFEND_SKILL
        );
        assert!(skill_version_mismatch_hint(&env, AgentProvider::Claude).is_none());
    }

    #[test]
    fn load_skills_from_dir_supports_local_dev_override() {
        let dir = tempfile::tempdir().expect("tempdir");
        for skill in SkillName::ALL {
            let sub = dir.path().join(skill.as_str());
            fs::create_dir_all(&sub).expect("mkdir");
            fs::write(
                sub.join("SKILL.md"),
                format!(
                    "---\nname: {}\nmetadata:\n  riposte-version: \"0.2.0-local\"\n---\n\n# Local {}\n",
                    skill.as_str(),
                    skill.as_str()
                ),
            )
            .expect("write local skill");
        }
        let loaded = load_skills_from_dir(dir.path()).expect("load from dir");
        assert_eq!(loaded.len(), 4);
        assert!(loaded.iter().all(|a| a.version == "0.2.0-local"));
    }

    #[test]
    fn unified_diff_sanitizes_hostile_lines_and_handles_identical_inputs() {
        assert_eq!(unified_diff("a", "b", "same\nline\n", "same\nline\n"), "");
        let diff = unified_diff(
            "old.md",
            "new.md",
            "line 1\n\x1b[31mold hostile\x1b[0m\nline 3\n",
            "line 1\nnew clean\nline 3\n",
        );
        assert!(!diff.as_bytes().contains(&0x1b));
        assert!(diff.contains("--- old.md"));
        assert!(diff.contains("+++ new.md"));
        assert!(diff.contains("@@ "));
        assert!(diff.contains("-old hostile"));
        assert!(diff.contains("+new clean"));
    }

    #[cfg(unix)]
    #[test]
    fn installer_sets_0700_dirs_and_0600_files_and_backups() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let env = SkillEnv::new(
            Some(dir.path().join("home")),
            None,
            Some(dir.path().join("data")),
        );
        let clock = FakeClock::new(Timestamp::from_second(1_766_320_000).expect("ts"));
        let assets = load_embedded_skills();

        let _ = install_skills(
            &env,
            &[AgentProvider::Claude],
            &assets,
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("install");

        let skill_dir = dir.path().join("home/.claude/skills/attack");
        let skill_file = skill_dir.join("SKILL.md");
        let manifest_path = env.manifest_path().expect("manifest path");

        assert_eq!(
            fs::metadata(&skill_dir)
                .expect("dir meta")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&skill_file)
                .expect("file meta")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&manifest_path)
                .expect("manifest meta")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        // Overwriting a hand-edited file also writes the .bak with mode 0600.
        fs::write(&skill_file, "# edited\n").expect("edit");
        let report = install_skills(
            &env,
            &[AgentProvider::Claude],
            &assets,
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("overwrite with backup");
        let attack = report
            .outcomes
            .iter()
            .find(|o| o.skill == SkillName::Attack)
            .expect("attack");
        if let SkillInstallAction::OverwroteHandEdited { backup_path } = &attack.action {
            assert_eq!(
                fs::metadata(backup_path)
                    .expect("bak meta")
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        } else {
            assert!(matches!(
                attack.action,
                SkillInstallAction::OverwroteHandEdited { .. }
            ));
        }
    }

    fn extract_toml_code_blocks(markdown: &str) -> Vec<String> {
        let mut blocks = Vec::new();
        let mut in_toml = false;
        let mut fence_indent = 0usize;
        let mut current = String::new();
        for line in markdown.lines() {
            let trimmed = line.trim();
            if !in_toml {
                if trimmed == "```toml" {
                    in_toml = true;
                    fence_indent = line.len().saturating_sub(line.trim_start().len());
                    current.clear();
                }
                continue;
            }
            if trimmed == "```" {
                in_toml = false;
                blocks.push(std::mem::take(&mut current));
                continue;
            }
            // Strip up to the opening fence's leading spaces from fenced code blocks in lists.
            let leading_spaces = line.bytes().take_while(|b| *b == b' ').count();
            let strip = leading_spaces.min(fence_indent);
            current.push_str(&line[strip..]);
            current.push('\n');
        }
        blocks
    }

    #[test]
    fn embedded_skill_hold_toml_examples_parse_cleanly_for_each_role() {
        use riposte_core::agent::{HoldActionKind, Role};

        let assets = load_embedded_skills();
        let cases: [(SkillName, Role, &[HoldActionKind]); 3] = [
            (
                SkillName::Attack,
                Role::Reviewer,
                &[
                    HoldActionKind::Approve,
                    HoldActionKind::ApproveAndMerge,
                    HoldActionKind::Merge,
                ],
            ),
            (SkillName::Defend, Role::Author, &[HoldActionKind::Merge]),
            (
                SkillName::Fleche,
                Role::Lander,
                &[HoldActionKind::ApproveAndMerge, HoldActionKind::Approve],
            ),
        ];

        for (skill_name, role, expected_actions) in cases {
            let asset = assets
                .iter()
                .find(|a| a.name == skill_name)
                .expect("embedded skill present");
            assert!(
                !asset.content.contains("merge_summary"),
                "{skill_name} must never instruct invalid top-level merge_summary"
            );
            let blocks = extract_toml_code_blocks(&asset.content);
            assert!(
                !blocks.is_empty(),
                "{skill_name} must document at least one fenced TOML hold plan example"
            );
            let mut seen = Vec::new();
            for block in blocks {
                let parsed = crate::flows::parse_hold_plan_input(&block, role)
                    .expect("TOML hold example in embedded SKILL.md must parse cleanly");
                assert!(
                    expected_actions.contains(&parsed.action_kind),
                    "unexpected action {:?} in {skill_name}",
                    parsed.action_kind
                );
                seen.push(parsed.action_kind);
            }
            for expected in expected_actions {
                assert!(
                    seen.contains(expected),
                    "{skill_name} must document a fenced TOML hold example for {expected:?}"
                );
            }
            if skill_name == SkillName::Fleche {
                assert!(
                    asset
                        .content
                        .contains("Landing: maintainer (read-only — you cannot merge)"),
                    "fleche/SKILL.md must document read-only approval-only handling"
                );
            }
            if skill_name == SkillName::Attack {
                assert!(
                    asset.content.contains("omit `review` and `review_lines`"),
                    "attack/SKILL.md must instruct omitting review fields for merge-only holds"
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn from_dir_and_destination_reject_symlinks_without_touching_outside_files() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let outside_secret = dir.path().join("outside-secret.md");
        let secret_body = format!(
            "---\nname: attack\nmetadata:\n  riposte-version: \"{EMBEDDED_VERSION}\"\n---\n\n# Untouched external file\n"
        );
        fs::write(&outside_secret, &secret_body).expect("write outside");

        // 1. `--from` symlink escaping outside source dir MUST be rejected.
        let source_dir = dir.path().join("from-skills");
        for skill in SkillName::ALL {
            let sub = source_dir.join(skill.as_str());
            fs::create_dir_all(&sub).expect("mkdir");
            if skill == SkillName::Attack {
                symlink(&outside_secret, sub.join("SKILL.md")).expect("symlink attack");
            } else {
                fs::write(sub.join("SKILL.md"), &secret_body).expect("write regular");
            }
        }
        let src_err = load_skills_from_dir(&source_dir).expect_err("symlink source rejected");
        assert!(matches!(src_err, SkillsError::InvalidSource { .. }));

        // 2. Destination symlink SKILL.md MUST be rejected without modifying its target!
        let env = SkillEnv::new(
            Some(dir.path().join("home")),
            None,
            Some(dir.path().join("data")),
        );
        let clock = FakeClock::new(Timestamp::from_second(1_766_320_000).expect("ts"));
        let assets = load_embedded_skills();
        let claude_attack_dir = dir.path().join("home/.claude/skills/attack");
        fs::create_dir_all(&claude_attack_dir).expect("mkdir");
        symlink(&outside_secret, claude_attack_dir.join("SKILL.md")).expect("dest symlink");

        let dest_err = install_skills(
            &env,
            &[AgentProvider::Claude],
            &assets,
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect_err("symlink destination rejected");
        assert!(matches!(dest_err, SkillsError::UnsafeDestination { .. }));
        assert_eq!(
            fs::read_to_string(&outside_secret).expect("read outside"),
            secret_body,
            "unrelated target file must stay completely untouched"
        );

        // 3. Symlinked skill subdirectory pointing outside provider skill root MUST be rejected.
        fs::remove_file(claude_attack_dir.join("SKILL.md")).expect("rm file symlink");
        let outside_dir = dir.path().join("outside-dir");
        fs::create_dir_all(&outside_dir).expect("mkdir outside");
        let claude_defend_dir = dir.path().join("home/.claude/skills/defend");
        symlink(&outside_dir, &claude_defend_dir).expect("symlink dir");
        let dir_err = install_skills(
            &env,
            &[AgentProvider::Claude],
            &assets,
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect_err("escaping symlink dir rejected");
        assert!(matches!(dir_err, SkillsError::UnsafeDestination { .. }));
        assert!(!outside_dir.join("SKILL.md").exists());
    }

    #[test]
    fn installer_exclusive_backups_and_concurrent_edit_protection() {
        let dir = tempfile::tempdir().expect("tempdir");
        let env = SkillEnv::new(
            Some(dir.path().join("home")),
            None,
            Some(dir.path().join("data")),
        );
        let clock = FakeClock::new(Timestamp::from_second(1_766_320_000).expect("ts"));
        let assets = load_embedded_skills();

        // Install initially, then hand-edit /attack.
        let _ = install_skills(
            &env,
            &[AgentProvider::Claude],
            &assets,
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("initial install");

        let attack_path = dir.path().join("home/.claude/skills/attack/SKILL.md");
        let hand_v1 = format!(
            "---\nname: attack\nmetadata:\n  riposte-version: \"{EMBEDDED_VERSION}\"\n---\n\n# Hand edit v1\n"
        );
        fs::write(&attack_path, &hand_v1).expect("write hand edit");

        // 1. Concurrent edit during confirmation MUST abort without overwriting the newer edit!
        let concurrent_text = "# Concurrent newer edit saved while prompt was open\n";
        let err = install_skills(
            &env,
            &[AgentProvider::Claude],
            &assets,
            &clock,
            false,
            |status, _diff| {
                fs::write(&status.target_path, concurrent_text)?;
                Ok(true)
            },
        )
        .expect_err("concurrent edit must fail");
        assert!(matches!(err, SkillsError::ConcurrentModification { .. }));
        assert_eq!(
            fs::read_to_string(&attack_path).expect("read after abort"),
            concurrent_text
        );

        // 2. Exclusive backup suffixing never truncates existing backups at the same timestamp!
        let zoned = TimeZone::UTC.to_datetime(clock.now());
        let stamp = format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
            zoned.year(),
            zoned.month(),
            zoned.day(),
            zoned.hour(),
            zoned.minute(),
            zoned.second()
        );
        let parent = attack_path.parent().expect("parent");
        let bak0 = parent.join(format!("SKILL.md.{stamp}.bak"));
        let bak1 = parent.join(format!("SKILL.md.{stamp}.bak.1"));
        fs::write(&bak0, "existing backup 0").expect("seed bak0");
        fs::write(&bak1, "existing backup 1").expect("seed bak1");

        let report = install_skills(
            &env,
            &[AgentProvider::Claude],
            &assets,
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("install with colliding backups");
        let attack_out = report
            .outcomes
            .iter()
            .find(|o| o.skill == SkillName::Attack)
            .expect("attack outcome");
        match &attack_out.action {
            SkillInstallAction::OverwroteHandEdited { backup_path } => {
                assert_eq!(backup_path, &parent.join(format!("SKILL.md.{stamp}.bak.2")));
                assert_eq!(
                    fs::read_to_string(backup_path).expect("read bak2"),
                    concurrent_text
                );
            }
            other => {
                assert!(
                    matches!(other, SkillInstallAction::OverwroteHandEdited { .. }),
                    "expected OverwroteHandEdited, got {other:?}"
                );
            }
        }
        assert_eq!(
            fs::read_to_string(&bak0).expect("bak0"),
            "existing backup 0"
        );
        assert_eq!(
            fs::read_to_string(&bak1).expect("bak1"),
            "existing backup 1"
        );
    }

    #[test]
    fn unified_diff_preserves_trailing_newline_differences_and_bounds_memory() {
        // 1. Trailing-newline difference produces a visible non-empty diff.
        let diff_added_nl = unified_diff("old.md", "new.md", "foo", "foo\n");
        assert_ne!(diff_added_nl, "");
        assert!(diff_added_nl.contains("-foo"));
        assert!(diff_added_nl.contains("+foo"));
        assert!(diff_added_nl.contains("No newline at end of file"));

        let diff_removed_nl = unified_diff("old.md", "new.md", "foo\n", "foo");
        assert_ne!(diff_removed_nl, "");
        assert!(diff_removed_nl.contains("No newline at end of file"));

        assert_eq!(unified_diff("old.md", "new.md", "foo", "foo"), "");

        // 2. Synthetic 2,000 x 2,000 lines (> 2_000_000 cap) uses linear O(n+m) fallback safely.
        let mut old_big = String::new();
        let mut new_big = String::new();
        for idx in 0..2_000usize {
            let _ = writeln!(old_big, "old-line-{idx}");
            let _ = writeln!(new_big, "new-line-{idx}");
        }
        let big_diff = unified_diff("big-old", "big-new", &old_big, &new_big);
        assert!(big_diff.contains("--- big-old"));
        assert!(big_diff.contains("+++ big-new"));
        assert!(big_diff.contains("-old-line-0"));
        assert!(big_diff.contains("+new-line-0"));
        assert!(big_diff.contains("-old-line-1999"));
        assert!(big_diff.contains("+new-line-1999"));
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_skill_directory_alias_is_rejected_before_writing() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let env = SkillEnv::new(
            Some(dir.path().join("home")),
            None,
            Some(dir.path().join("data")),
        );
        let clock = FakeClock::new(Timestamp::from_second(1_766_300_000).expect("ts"));
        let assets = load_embedded_skills();

        // Reproduce `~/.claude/skills/attack -> defend`: MUST fail before modifying anything.
        let skills_root = dir.path().join("home/.claude/skills");
        let defend_dir = skills_root.join("defend");
        fs::create_dir_all(&defend_dir).expect("mkdir defend");
        let sentinel = "existing defend content";
        fs::write(defend_dir.join("SKILL.md"), sentinel).expect("write defend");
        symlink("defend", skills_root.join("attack")).expect("alias attack -> defend");

        let err = install_skills(
            &env,
            &[AgentProvider::Claude],
            &assets,
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect_err("aliased attack -> defend must be rejected");
        assert!(matches!(err, SkillsError::UnsafeDestination { .. }));
        assert_eq!(
            fs::read_to_string(defend_dir.join("SKILL.md")).expect("defend intact"),
            sentinel
        );

        // Even when the alias is on the LAST skill (`riposte -> defend`), pre-validation MUST
        // reject before creating `attack/SKILL.md`.
        fs::remove_file(skills_root.join("attack")).expect("rm attack alias");
        symlink("defend", skills_root.join("riposte")).expect("alias riposte -> defend");
        let err_last = install_skills(
            &env,
            &[AgentProvider::Claude],
            &assets,
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect_err("aliased riposte -> defend must fail before writing earlier skills");
        assert!(matches!(err_last, SkillsError::UnsafeDestination { .. }));
        assert!(
            !skills_root.join("attack/SKILL.md").exists(),
            "pre-validation must prevent partial writes before failing on a later aliased skill"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn write_phase_concurrent_edit_and_fresh_install_are_never_overwritten() {
        let dir = tempfile::tempdir().expect("tempdir");
        let env = SkillEnv::new(
            Some(dir.path().join("home")),
            None,
            Some(dir.path().join("data")),
        );
        let clock = FakeClock::new(Timestamp::from_second(1_766_300_000).expect("ts"));
        let assets = load_embedded_skills();
        let attack_path = dir.path().join("home/.claude/skills/attack/SKILL.md");

        // 1. Fresh install race: file appears AFTER temp staging and RIGHT BEFORE commit.
        let fresh_racer = "created during write phase";
        let err_fresh = install_skills_with_write_hook(
            &env,
            &[AgentProvider::Claude],
            &assets,
            &clock,
            true,
            |_, _| Ok(true),
            |target| {
                if target == attack_path {
                    fs::write(target, fresh_racer).expect("inject concurrent fresh file");
                }
            },
        )
        .expect_err("fresh install must abort via atomic hard_link without overwriting");
        assert!(matches!(
            err_fresh,
            SkillsError::ConcurrentModification { .. }
        ));
        assert_eq!(
            fs::read_to_string(&attack_path).expect("read racer"),
            fresh_racer
        );

        // 2. Hand-edited replacement race: file changes AFTER temp staging and BEFORE backup/rename.
        let later_edit = "hand edit saved during write phase";
        let err_edit = install_skills_with_write_hook(
            &env,
            &[AgentProvider::Claude],
            &assets,
            &clock,
            true,
            |_, _| Ok(true),
            |target| {
                if target == attack_path {
                    fs::write(target, later_edit).expect("inject write-phase edit");
                }
            },
        )
        .expect_err("update must abort when destination changes during write phase");
        assert!(matches!(
            err_edit,
            SkillsError::ConcurrentModification { .. }
        ));
        assert_eq!(
            fs::read_to_string(&attack_path).expect("read later edit"),
            later_edit
        );

        // 3. Managed upgrade race: install cleanly first, downgrade managed file, then inject an
        //    edit during the write phase of the upgrade.
        fs::remove_file(&attack_path).expect("clean attack");
        install_skills(
            &env,
            &[AgentProvider::Claude],
            &assets,
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("clean install");
        let old_managed = "---\nname: attack\nriposte_version: 0.0.1\n---\nold managed\n";
        fs::write(&attack_path, old_managed).expect("write old managed");
        let manifest_path = env.manifest_path().expect("manifest");
        let mut manifest = ManagedSkillManifest::load(&manifest_path).expect("load manifest");
        manifest.files.insert(
            manifest_key_for_path(&attack_path),
            ManagedSkillRecord {
                skill: "attack".to_owned(),
                version: "0.0.1".to_owned(),
                sha256_hex: sha256_hex(old_managed.as_bytes()),
            },
        );
        ManagedSkillManifest::merge_and_save(&manifest_path, &manifest.files)
            .expect("save old manifest");

        let upgrade_racer = "user edited during managed upgrade write phase";
        let err_upgrade = install_skills_with_write_hook(
            &env,
            &[AgentProvider::Claude],
            &assets,
            &clock,
            true,
            |_, _| Ok(true),
            |target| {
                if target == attack_path {
                    fs::write(target, upgrade_racer).expect("inject upgrade edit");
                }
            },
        )
        .expect_err("managed upgrade must abort on write-phase edit");
        assert!(matches!(
            err_upgrade,
            SkillsError::ConcurrentModification { .. }
        ));
        assert_eq!(
            fs::read_to_string(&attack_path).expect("read upgrade racer"),
            upgrade_racer
        );
    }

    #[test]
    fn concurrent_fresh_skill_installs_reject_duplicate_without_overwriting() {
        let dir = tempfile::tempdir().expect("tempdir");
        let env1 = SkillEnv::new(
            Some(dir.path().join("home")),
            None,
            Some(dir.path().join("data")),
        );
        let env2 = env1.clone();
        let assets1 = load_embedded_skills();
        let assets2 = assets1.clone();
        let now = Timestamp::from_second(1_766_300_000).expect("ts");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));

        let b1 = barrier.clone();
        let t1 = std::thread::spawn(move || {
            let clk = FakeClock::new(now);
            b1.wait();
            install_skills(
                &env1,
                &[AgentProvider::Claude],
                &assets1,
                &clk,
                true,
                |_, _| Ok(true),
            )
        });
        let b2 = barrier;
        let t2 = std::thread::spawn(move || {
            let clk = FakeClock::new(now);
            b2.wait();
            install_skills(
                &env2,
                &[AgentProvider::Claude],
                &assets2,
                &clk,
                true,
                |_, _| Ok(true),
            )
        });

        let r1 = t1.join().expect("join 1");
        let r2 = t2.join().expect("join 2");
        assert!(
            r1.is_ok() || r2.is_ok(),
            "at least one concurrent fresh installer must succeed: r1={r1:?}, r2={r2:?}"
        );
        for res in [&r1, &r2] {
            if let Err(err) = res {
                assert!(
                    matches!(err, SkillsError::ConcurrentModification { .. }),
                    "losing concurrent installer must fail cleanly with ConcurrentModification, got {err:?}"
                );
            }
        }
        // Final state on disk must be completely valid and up to date.
        let env = SkillEnv::new(
            Some(dir.path().join("home")),
            None,
            Some(dir.path().join("data")),
        );
        let summary = inspect_provider_skills(&env, AgentProvider::Claude, &load_embedded_skills())
            .expect("inspect after race");
        assert!(summary.is_fully_up_to_date());
    }
}
