//! Frontend-agnostic skill workflow engine: session auto-linking, 30-second heartbeats,
//! `state`, `watch`, `history`, `ask`, `hold`, `done`, and backend hold-revision verification.
//!
//! Zero UI or terminal crates belong here; both CLI commands (`riposte`) and the future
//! `UiBackend` (`#13`) share these exact types, verification rules, and SQLite state transitions.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::future::Future;
use std::io;
use std::path::Path;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use jiff::Timestamp;
use riposte_core::agent::{
    AgentActivity, AgentProvider, FinishMode, HoldActionKind, HoldReadinessEvidence, HoldRecord,
    HoldState, HoldVerification, MergeMethod, MergePlan, QuestionAnswer, QuestionOption,
    QuestionRecord, QuestionState, Role, StaleReason, is_valid_full_sha,
};
use riposte_core::clean::{clean_multiline, clean_single_line};
use riposte_core::pull::{
    Blocker, CheckConclusion, CheckStatus, LandingOwner, Mergeability, PrEvent, PrEventKind, PrKey,
    PrLifecycleState, PrNews, PullRequest, ReadinessItem, ReadinessState, ReviewDecision,
    ReviewProgress, ReviewTarget, ReviewVerdict, SeenMarker, UnstableChecksState, Viewer,
    ViewerPermission, blockers, classify_unstable_checks, condense_history_events, count_rounds,
    detect_news, is_external_contributor_pr, is_stacked_base, landing_owner, readiness_items,
    review_progress, summarize_pending_reviews, viewer_can_land,
};
use riposte_core::week::{WorkingCalendar, format_duration_words};
use thiserror::Error;
use tokio::time::Instant as TokioInstant;
use tokio_util::sync::CancellationToken;
use toml_edit::{Document, Item, TableLike};
use tracing::debug;

use crate::config::WatchConfig;
use crate::github::{
    ESTIMATED_SINGLE_DETAIL_COST, EventStreamSupport, GitHubError, GitHubReader,
    WATCH_POLL_FALLBACK_CADENCE, sanitize_pull_request,
};
use crate::program::Clock;
use crate::store::{
    BudgetDecision, DoneCleanupSummary, HoldDispatchOutcome, HoldReadinessFingerprint,
    HoldVerificationUpdate, HoldVerificationUpdateOutcome, SettleQuestionOutcome, StoreError,
    StoreHandle, StoredHold, StoredSession, StoredSnapshot, StoredStoryEvent,
    classify_readiness_fingerprint_diff_for_action,
};

pub use crate::setup_doctor::{
    DiscoveredClone, DiscoveredTeam, DoctorCheck, DoctorReport, DoctorSeverity,
    LocalFolderInspection, SetupDiscovery, SetupDiscoveryRequest, SetupPlan, apply_setup_plan,
    build_setup_plan, collect_candidate_scan_roots, discover_setup, discover_setup_with_progress,
    extract_title_team_key, find_local_clone_for_repo, format_doctor_report, format_setup_preview,
    inspect_local_repo_folder, parse_github_remote_url, run_doctor,
};

/// Heartbeat interval emitted into SQLite while `watch` or `hold` waits (`30 s`).
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);

/// Local SQLite polling interval for user replies (`ask`), fresher dashboard snapshots (`watch`),
/// and go-ahead decisions (`hold`) (`2 s`).
pub const SQLITE_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Default burst-settling quiet window during `riposte watch` (`60 s`).
pub const DEFAULT_WATCH_SETTLE_WINDOW: Duration = Duration::from_secs(60);

/// Default maximum cumulative burst-settling cap during `riposte watch` (`3 min`).
pub const DEFAULT_WATCH_MAX_SETTLE_WINDOW: Duration = Duration::from_secs(180);

/// Burst-settling window for `author` and `lander` roles during `riposte watch` (`60 s`).
pub const AUTHOR_SETTLE_WINDOW: Duration = DEFAULT_WATCH_SETTLE_WINDOW;

/// Burst-settling window for `reviewer` role during `riposte watch` (`60 s`).
pub const REVIEWER_SETTLE_WINDOW: Duration = DEFAULT_WATCH_SETTLE_WINDOW;

/// Default GitHub polling interval during `riposte watch` when no event stream exists (`60 s`).
pub const WATCH_POLL_INTERVAL: Duration = WATCH_POLL_FALLBACK_CADENCE;

/// GitHub polling interval used by `riposte hold` for periodic background re-verification (`90 s`).
pub const HOLD_VERIFY_POLL_INTERVAL: Duration = Duration::from_secs(90);

/// Minimum permitted polling interval accepted by [`run_watch`] (`1 s`, preventing tight loops).
const MIN_EFFECTIVE_WATCH_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// If a settling deadline is due within this window when `next_github` fires, skip the redundant
/// periodic poll and let `SettleVerify` perform the single read.
const IMMINENT_SETTLE_POLL_GRACE: Duration = Duration::from_secs(5);

/// Safety poll interval used when a verified optional GitHub event stream is active (`5 min`).
pub const EVENT_STREAM_SAFETY_POLL_INTERVAL: Duration = Duration::from_secs(300);

/// Minimum number of options permitted in `riposte ask`.
pub const MIN_ASK_OPTIONS: usize = 2;

/// Maximum number of options permitted in `riposte ask`.
pub const MAX_ASK_OPTIONS: usize = 4;

static NEXT_RECORD_SEQ: AtomicU64 = AtomicU64::new(1);

/// Returns the default burst-settling duration for `role` (`60 s`).
pub const fn settle_window_for_role(_role: Role) -> Duration {
    DEFAULT_WATCH_SETTLE_WINDOW
}

/// Typed error produced by skill workflow functions, mapping deterministically to CLI exit codes.
#[derive(Debug, Error)]
pub enum FlowError {
    /// Invalid CLI flag, malformed PR identifier, malformed SHA, or rejected `--text-file` (exit 2).
    #[error("{0}")]
    InvalidInput(String),
    /// GitHub sign-in required (`gh auth login`; exit 3).
    #[error("{0}")]
    AuthRequired(String),
    /// Waiting command was cancelled via `SIGINT` or `SIGTERM` (exit 130).
    #[error("interrupted")]
    Interrupted,
    /// Non-auth read-only GitHub error (exit 1).
    #[error(transparent)]
    GitHub(GitHubError),
    /// Local SQLite store error (exit 1).
    #[error(transparent)]
    Store(#[from] StoreError),
    /// Filesystem or output stream I/O error (exit 1).
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    /// General runtime error such as missing PR or unknown question ID (exit 1).
    #[error("{0}")]
    Runtime(String),
}

impl FlowError {
    /// Deterministic CLI exit code (`1` error, `2` usage, `3` auth required, `130` interrupted).
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::InvalidInput(_) => 2,
            Self::AuthRequired(_) => 3,
            Self::Interrupted => 130,
            Self::GitHub(_) | Self::Store(_) | Self::Io(_) | Self::Runtime(_) => 1,
        }
    }
}

impl From<GitHubError> for FlowError {
    fn from(err: GitHubError) -> Self {
        match err {
            GitHubError::AuthRequired(msg) => Self::AuthRequired(msg),
            other => Self::GitHub(other),
        }
    }
}

/// Validates `<pr>` accepting either a canonical slug (`owner/repo#number`) or a strict canonical
/// GitHub pull request URL (`https://github.com/owner/repo/pull/number`).
///
/// # Errors
/// Returns [`FlowError::InvalidInput`] (exit code `2`) if the input fails strict validation.
pub fn parse_pr_arg(raw: &str) -> Result<PrKey, FlowError> {
    let trimmed = raw.trim();
    PrKey::parse(trimmed)
        .or_else(|_| PrKey::from_github_url(trimmed))
        .map_err(|_| {
            FlowError::InvalidInput(format!(
                "invalid pull request {:?}; expected <owner>/<repo>#<number> or https://github.com/<owner>/<repo>/pull/<number>",
                clean_single_line(trimmed)
            ))
        })
}

fn generate_opaque_id(prefix: &str, now: Timestamp) -> String {
    let seq = NEXT_RECORD_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = u128::try_from(now.as_nanosecond()).unwrap_or(0);
    format!("{prefix}-{nanos:x}-{:x}-{seq:x}", std::process::id())
}

// ---------------------------------------------------------------------------
// Tier 1 session context & auto-linking
// ---------------------------------------------------------------------------

/// Provider and session identity collected from CLI flags and environment variables.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionContext {
    /// Explicitly chosen or environment-detected coding agent provider.
    pub provider: Option<AgentProvider>,
    /// Explicit local session ID (`--session-id` or `RIPOSTE_SESSION_ID`).
    pub session_id: Option<String>,
    /// Provider-native conversation/thread/session ID (`CLAUDE_SESSION_ID`, `AGY_CONVERSATION_ID`,
    /// `CODEX_THREAD_ID`, `GROK_SESSION_ID`).
    pub external_session_id: Option<String>,
    /// Rex pane/block ID (`REX_BLOCK`).
    pub rex_block_id: Option<String>,
    /// Fallback default provider from config (`[agent].default`, defaults to Claude).
    pub default_provider: Option<AgentProvider>,
    /// Optional effective finish mode (`hold` or `auto`).
    pub finish_mode: Option<FinishMode>,
}

impl SessionContext {
    /// Builds a [`SessionContext`] from optional CLI flags and an injectable environment lookup
    /// closure (keeping tests independent of process-global environment variables).
    ///
    /// # Errors
    /// Returns [`FlowError::InvalidInput`] if `RIPOSTE_AGENT` is set to an unknown provider name.
    pub fn from_flags_and_env<F>(
        provider_flag: Option<AgentProvider>,
        session_id_flag: Option<&str>,
        default_provider: Option<AgentProvider>,
        finish_mode: Option<FinishMode>,
        env_get: F,
    ) -> Result<Self, FlowError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let env_provider = match env_get("RIPOSTE_AGENT") {
            Some(raw) if !clean_single_line(&raw).is_empty() => {
                let cleaned = clean_single_line(&raw).to_ascii_lowercase();
                let parsed = if cleaned == "agy" {
                    AgentProvider::Antigravity
                } else {
                    AgentProvider::from_str(&cleaned)
                        .map_err(|err| FlowError::InvalidInput(err.to_string()))?
                };
                Some(parsed)
            }
            _ => None,
        };

        let detected_provider_env = detect_provider_session_env(&env_get);
        let provider = provider_flag
            .or(env_provider)
            .or_else(|| detected_provider_env.as_ref().map(|(p, _)| *p));

        let session_id = session_id_flag
            .map(clean_single_line)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                env_get("RIPOSTE_SESSION_ID")
                    .map(|s| clean_single_line(&s))
                    .filter(|s| !s.is_empty())
            });

        let external_session_id = detected_provider_env.map(|(_, id)| id);
        let rex_block_id = env_get("REX_BLOCK")
            .map(|s| clean_single_line(&s))
            .filter(|s| !s.is_empty());

        Ok(Self {
            provider,
            session_id,
            external_session_id,
            rex_block_id,
            default_provider,
            finish_mode,
        })
    }
}

fn detect_provider_session_env<F>(env_get: &F) -> Option<(AgentProvider, String)>
where
    F: Fn(&str) -> Option<String>,
{
    let candidates = [
        ("CLAUDE_SESSION_ID", AgentProvider::Claude),
        ("AGY_CONVERSATION_ID", AgentProvider::Antigravity),
        ("CODEX_THREAD_ID", AgentProvider::Codex),
        ("GROK_SESSION_ID", AgentProvider::Grok),
    ];
    for (var, provider) in candidates {
        if let Some(raw) = env_get(var) {
            let cleaned = clean_single_line(&raw);
            if !cleaned.is_empty() {
                return Some((provider, cleaned));
            }
        }
    }
    None
}

/// Automatically registers or updates the local SQLite `sessions` row linking this agent process
/// to `pr_key` (Tier 1 universal protocol across Claude, Antigravity, Codex, and Grok).
///
/// Never resurrects an already-stopped session, and preserves an existing session's `finish_mode`
/// unless explicitly overridden by `ctx.finish_mode`.
///
/// # Errors
/// Returns [`FlowError::Store`] if SQLite reads/writes fail, if an explicit `session_id` belongs
/// to a different pull request, or if the targeted session was already stopped.
pub async fn link_or_update_session(
    store: &StoreHandle,
    pr_key: &PrKey,
    role: Role,
    ctx: &SessionContext,
    watching: bool,
    now: Timestamp,
) -> Result<StoredSession, FlowError> {
    let existing_sessions = store.load_sessions().await?;
    validate_explicit_session_ownership(&existing_sessions, pr_key, ctx)?;
    validate_explicit_session_not_stopped(&existing_sessions, pr_key, ctx)?;
    let matched = find_matching_session(&existing_sessions, pr_key, ctx);
    if let Some(prev) = matched
        && prev.stopped
    {
        return Err(FlowError::Store(StoreError::SessionAlreadyStopped {
            session_id: prev.session_id.clone(),
        }));
    }

    let provider = ctx
        .provider
        .or_else(|| matched.map(|s| s.provider))
        .or(ctx.default_provider)
        .unwrap_or(AgentProvider::Claude);

    let session_id = resolve_session_id(&existing_sessions, matched, pr_key, provider, ctx, now);
    let finish_mode = ctx
        .finish_mode
        .or_else(|| matched.map(|s| s.finish_mode))
        .unwrap_or(FinishMode::Hold);

    let external_session_id = ctx
        .external_session_id
        .clone()
        .or_else(|| matched.and_then(|s| s.external_session_id.clone()));
    let rex_block_id = ctx
        .rex_block_id
        .clone()
        .or_else(|| matched.and_then(|s| s.rex_block_id.clone()));

    let state_changed_at = match matched {
        Some(prev) if prev.watching == watching && !prev.stopped => prev.state_changed_at,
        _ => now,
    };
    let created_at = matched.map_or(now, |prev| prev.created_at);
    let activity = if watching {
        None
    } else {
        Some(
            matched
                .and_then(|prev| prev.activity.clone())
                .unwrap_or(AgentActivity::Working),
        )
    };
    let terminal_prompt = matched.and_then(|prev| prev.terminal_prompt);

    let session = StoredSession {
        session_id,
        pr_key: pr_key.clone(),
        provider,
        role,
        finish_mode,
        external_session_id,
        rex_block_id,
        activity,
        watching,
        terminal_prompt,
        stopped: false,
        launch_state: matched.map_or(crate::store::SessionLaunchState::Active, |prev| {
            prev.launch_state
        }),
        unexpected_exit_at: None,
        heartbeat_at: Some(now),
        state_changed_at,
        created_at,
        updated_at: now,
    };

    store.upsert_session(session.clone()).await?;
    Ok(session)
}

fn validate_explicit_session_ownership(
    sessions: &[StoredSession],
    pr_key: &PrKey,
    ctx: &SessionContext,
) -> Result<(), FlowError> {
    if let Some(explicit_id) = &ctx.session_id
        && let Some(existing) = sessions.iter().find(|s| &s.session_id == explicit_id)
        && &existing.pr_key != pr_key
    {
        return Err(FlowError::Store(StoreError::SessionPrMismatch {
            session_id: explicit_id.clone(),
            actual_pr: existing.pr_key.slug(),
            expected_pr: pr_key.slug(),
        }));
    }
    Ok(())
}

fn validate_explicit_session_not_stopped(
    sessions: &[StoredSession],
    pr_key: &PrKey,
    ctx: &SessionContext,
) -> Result<(), FlowError> {
    if let Some(explicit_id) = &ctx.session_id
        && let Some(existing) = sessions
            .iter()
            .find(|s| &s.session_id == explicit_id && &s.pr_key == pr_key)
        && existing.stopped
    {
        return Err(FlowError::Store(StoreError::SessionAlreadyStopped {
            session_id: explicit_id.clone(),
        }));
    }
    Ok(())
}

fn find_matching_session<'a>(
    sessions: &'a [StoredSession],
    pr_key: &PrKey,
    ctx: &SessionContext,
) -> Option<&'a StoredSession> {
    if let Some(explicit_id) = &ctx.session_id
        && let Some(found) = sessions
            .iter()
            .find(|s| &s.session_id == explicit_id && &s.pr_key == pr_key)
    {
        return Some(found);
    }
    if let Some(ext_id) = &ctx.external_session_id
        && let Some(found) = sessions
            .iter()
            .find(|s| &s.pr_key == pr_key && s.external_session_id.as_deref() == Some(ext_id))
    {
        return Some(found);
    }
    if let Some(rex_block) = &ctx.rex_block_id
        && let Some(found) = sessions.iter().find(|s| {
            &s.pr_key == pr_key && !s.stopped && s.rex_block_id.as_deref() == Some(rex_block)
        })
    {
        return Some(found);
    }
    if let Some(provider) = ctx.provider
        && let Some(found) = sessions
            .iter()
            .find(|s| &s.pr_key == pr_key && !s.stopped && s.provider == provider)
    {
        return Some(found);
    }
    if ctx.provider.is_none()
        && let Some(found) = sessions.iter().find(|s| &s.pr_key == pr_key && !s.stopped)
    {
        return Some(found);
    }
    None
}

fn resolve_session_id(
    existing_sessions: &[StoredSession],
    matched: Option<&StoredSession>,
    pr_key: &PrKey,
    provider: AgentProvider,
    ctx: &SessionContext,
    now: Timestamp,
) -> String {
    if let Some(explicit_id) = &ctx.session_id {
        return explicit_id.clone();
    }
    if let Some(existing) = matched {
        return existing.session_id.clone();
    }
    let candidate = match (&ctx.external_session_id, &ctx.rex_block_id) {
        (Some(ext_id), _) => format!("{}:{}:{ext_id}", provider.id(), pr_key.slug()),
        (None, Some(rex_block)) => format!("{}:{}:rex-{rex_block}", provider.id(), pr_key.slug()),
        (None, None) => format!("{}:{}", provider.id(), pr_key.slug()),
    };
    if existing_sessions
        .iter()
        .any(|s| s.session_id == candidate && s.stopped)
    {
        format!(
            "{}:{}:{}",
            provider.id(),
            pr_key.slug(),
            generate_opaque_id("s", now)
        )
    } else {
        candidate
    }
}

// ---------------------------------------------------------------------------
// Budgeted read-only single-PR detail fetch helper
// ---------------------------------------------------------------------------

/// Result of a budgeted read-only single-PR detail lookup.
#[derive(Debug, Clone)]
pub enum BudgetedPrDetail {
    /// Detail query completed against GitHub (`None` if the PR was not found).
    Fetched(Option<Box<PullRequest>>),
    /// Rolling 60-minute GraphQL budget cap prevented calling GitHub.
    BudgetDeferred,
}

type PrDetailFetch = BudgetedPrDetail;

/// Returns `true` ONLY when `err` is guaranteed to have failed locally before transmitting a
/// request to GitHub (`gh` missing, local input validation, or local read-only query guard).
///
/// Offline/timeout/connection-reset and auth errors retain the conservative GraphQL reservation so
/// repeated failures cannot silently bypass the rolling 60-minute ledger.
pub(crate) const fn is_pre_transmission_error(err: &GitHubError) -> bool {
    matches!(
        err,
        GitHubError::QueryRejected(_)
            | GitHubError::InvalidInput(_)
            | GitHubError::Program(crate::program::ProgramError::BinaryNotFound { .. })
    )
}

/// Fetches a single pull request's read-only details through the rolling 60-minute SQLite GraphQL
/// budget ledger (reserving worst-case 1 point and reconciling to `rateLimit.cost`).
///
/// # Errors
/// Returns [`FlowError::AuthRequired`] (exit 3), [`FlowError::GitHub`], or [`FlowError::Store`].
pub async fn fetch_pr_detail_for_workflow(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    pr_key: &PrKey,
) -> Result<BudgetedPrDetail, FlowError> {
    fetch_pr_detail_budgeted(reader, store, clock, pr_key, false).await
}

/// Fetches a single pull request's read-only details for pre-flight direct-merge verification.
///
/// Bypasses the 500 points/hour non-essential soft cap (matching hold verification) while still
/// recording cost into the shared GraphQL budget ledger.
///
/// # Errors
/// Returns [`FlowError::AuthRequired`] (exit 3), [`FlowError::GitHub`], or [`FlowError::Store`].
pub async fn fetch_pr_detail_for_merge_verification(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    pr_key: &PrKey,
) -> Result<BudgetedPrDetail, FlowError> {
    fetch_pr_detail_budgeted(reader, store, clock, pr_key, true).await
}

async fn fetch_pr_detail_budgeted(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    pr_key: &PrKey,
    is_hold_verification: bool,
) -> Result<PrDetailFetch, FlowError> {
    let (result, _) =
        fetch_pr_detail_budgeted_at(reader, store, clock, pr_key, is_hold_verification).await?;
    Ok(result)
}

async fn fetch_pr_detail_budgeted_at(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    pr_key: &PrKey,
    is_hold_verification: bool,
) -> Result<(PrDetailFetch, Timestamp), FlowError> {
    let now = clock.now();
    let reservation = match store
        .reserve_graphql_points(
            now,
            ESTIMATED_SINGLE_DETAIL_COST,
            is_hold_verification,
            false,
        )
        .await?
    {
        BudgetDecision::Reserved(res) => res,
        BudgetDecision::PausedStale { .. } | BudgetDecision::DeferredCap { .. } => {
            return Ok((PrDetailFetch::BudgetDeferred, now));
        }
    };

    let detail_resp = match reader
        .fetch_details_batch(std::slice::from_ref(pr_key))
        .await
    {
        Ok(resp) => {
            let _ = store
                .reconcile_graphql_points(reservation.reservation_id, resp.rate_limit.cost)
                .await?;
            resp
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
            return Err(err.into());
        }
    };

    let mut meta = store.load_refresh_metadata().await?;
    meta.rate_limit_remaining = Some(detail_resp.rate_limit.remaining);
    meta.rate_limit_reset_at = detail_resp.rate_limit.reset_at;
    meta.offline_since = None;
    store.save_refresh_metadata(meta).await?;

    let pr = detail_resp
        .pull_requests
        .into_iter()
        .find(|p| &p.key == pr_key)
        .map(sanitize_pull_request);

    if let Some(clean_pr) = &pr {
        let existing_fp = store
            .load_snapshot(pr_key.clone())
            .await?
            .map_or_default(|s| s.overview_fingerprint);
        store
            .upsert_snapshot(StoredSnapshot {
                pr: clean_pr.clone(),
                overview_fingerprint: existing_fp,
                updated_at: now,
                detail_refreshed_at: Some(now),
            })
            .await?;
        for event in &clean_pr.timeline {
            store
                .insert_story_event(StoredStoryEvent {
                    pr_key: pr_key.clone(),
                    event: event.clone(),
                })
                .await?;
        }
    }

    Ok((PrDetailFetch::Fetched(pr.map(Box::new)), now))
}

pub(crate) async fn record_offline(store: &StoreHandle, now: Timestamp) {
    if let Ok(mut meta) = store.load_refresh_metadata().await {
        if meta.offline_since.is_none() {
            meta.offline_since = Some(now);
        }
        let _ = store.save_refresh_metadata(meta).await;
    }
}

// ---------------------------------------------------------------------------
// 1. riposte state
// ---------------------------------------------------------------------------

/// Input options for [`run_state`].
#[derive(Debug, Clone)]
pub struct StateRequest {
    /// Target pull request identifier.
    pub pr_key: PrKey,
    /// Role evaluating state (`author`, `reviewer`, or `lander`).
    pub role: Role,
    /// When `true`, evaluate full initial state rather than incremental news since last seen.
    pub all: bool,
    /// Viewer login/teams used for direct and team review-request matching.
    pub viewer: Viewer,
    /// Repositories configured with `maintainer = true` in `[[repo]]`.
    pub maintainer_repos: Vec<String>,
    /// Provider and session identity from flags/environment.
    pub session_ctx: SessionContext,
}

/// Structured output returned by [`run_state`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct StateReport {
    /// Linked local session updated in SQLite.
    pub session: StoredSession,
    /// Sanitized pull request detail.
    pub pr: PullRequest,
    /// Role evaluated.
    pub role: Role,
    /// Responsibility for merging this pull request (`author` or `maintainer`).
    pub landing_owner: LandingOwner,
    /// Whether the viewer is responsible for and permitted to merge this pull request.
    pub viewer_can_land: bool,
    /// Whether the pull request comes from an external contributor outside repo membership.
    pub is_external_contributor: bool,
    /// Whether `--all` was requested.
    pub all: bool,
    /// Whether data fell back to SQLite cache due to rolling budget cap.
    pub from_cache: bool,
    /// Detected role-specific news items.
    pub news: Vec<PrNews>,
    /// Active merge blockers.
    pub blockers: Vec<Blocker>,
    /// Plain-English readiness checklist.
    pub readiness: Vec<ReadinessItem>,
    /// Review point progress (`None` when zero threads exist).
    pub review_progress: Option<ReviewProgress>,
    /// Open or answered questions currently attached to this pull request.
    pub questions: Vec<QuestionRecord>,
}

/// Executes `riposte state <pr> --role <role> [--all]`.
///
/// Fetches fresh read-only PR details (persisting the sanitized snapshot and timeline events),
/// evaluates role-specific news, blockers, readiness, review progress, and open/answered questions,
/// and updates the per-role `seen` marker (including `was_merge_ready`) in SQLite.
///
/// # Errors
/// Returns [`FlowError::AuthRequired`] (exit 3), [`FlowError::GitHub`], [`FlowError::Store`], or
/// [`FlowError::Runtime`] if the PR is absent or budget-blocked with no cached snapshot.
pub async fn run_state(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    request: StateRequest,
) -> Result<StateReport, FlowError> {
    let now = clock.now();
    let session = link_or_update_session(
        store,
        &request.pr_key,
        request.role,
        &request.session_ctx,
        false,
        now,
    )
    .await?;
    // Clean up any expired open hold left behind by a previously terminated `riposte hold`.
    let _ = store
        .close_open_holds_for_session(
            session.session_id.clone(),
            request.pr_key.clone(),
            Some("Hold expired".to_owned()),
            true,
            now,
        )
        .await;

    let (effective_viewer, viewer_budget_deferred) =
        match resolve_viewer_via_reader(reader, store, clock, &request.viewer).await? {
            ViewerResolve::Resolved(viewer) => (viewer, false),
            ViewerResolve::BudgetDeferred => (request.viewer.clone(), true),
        };

    let (pr, from_cache) = if viewer_budget_deferred {
        let Some(cached) = store.load_snapshot(request.pr_key.clone()).await? else {
            return Err(FlowError::Runtime(format!(
                "GitHub hourly budget cap reached and no cached snapshot exists for {}",
                request.pr_key.slug()
            )));
        };
        (sanitize_pull_request(cached.pr), true)
    } else {
        match fetch_pr_detail_budgeted(reader, store, clock, &request.pr_key, false).await? {
            PrDetailFetch::Fetched(Some(pr)) => (*pr, false),
            PrDetailFetch::Fetched(None) => {
                return Err(FlowError::Runtime(format!(
                    "pull request {} was not found",
                    request.pr_key.slug()
                )));
            }
            PrDetailFetch::BudgetDeferred => {
                let Some(cached) = store.load_snapshot(request.pr_key.clone()).await? else {
                    return Err(FlowError::Runtime(format!(
                        "GitHub hourly budget cap reached and no cached snapshot exists for {}",
                        request.pr_key.slug()
                    )));
                };
                (sanitize_pull_request(cached.pr), true)
            }
        }
    };

    let prev_seen = store
        .load_seen(request.pr_key.clone(), request.role)
        .await?;
    let news = if request.all {
        detect_news(&pr, request.role, &effective_viewer, None)
    } else {
        detect_news(&pr, request.role, &effective_viewer, prev_seen.as_ref())
    };

    let pr_blockers = blockers(&pr);
    let readiness = readiness_items(&pr);
    let progress = review_progress(&pr);
    let questions: Vec<QuestionRecord> = store
        .load_questions_for_pr(request.pr_key.clone())
        .await?
        .into_iter()
        .filter(|q| matches!(q.state, QuestionState::Open | QuestionState::Answered))
        .collect();

    // Never advance the seen marker when budget exhaustion left the viewer unresolved, otherwise
    // direct/team review requests would be silently swallowed before viewer resolution succeeds.
    if !viewer_budget_deferred {
        let marker = SeenMarker::from_pr(&pr, now);
        store
            .upsert_seen(request.pr_key.clone(), request.role, marker)
            .await?;
    }

    let pr_landing_owner = landing_owner(&pr, request.role, &request.maintainer_repos);
    let can_land = viewer_can_land(&pr, request.role, &request.maintainer_repos);
    let external_contributor =
        (pr.is_cross_repository || request.role != Role::Lander) && is_external_contributor_pr(&pr);

    Ok(StateReport {
        session,
        pr,
        role: request.role,
        landing_owner: pr_landing_owner,
        viewer_can_land: can_land,
        is_external_contributor: external_contributor,
        all: request.all,
        from_cache,
        news,
        blockers: pr_blockers,
        readiness,
        review_progress: progress,
        questions,
    })
}

/// Result of a budgeted read-only GitHub viewer lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetedViewerResolve {
    /// Viewer identity resolved (either already supplied or fetched within rolling budget).
    Resolved(Viewer),
    /// Rolling 60-minute GraphQL budget cap prevented calling GitHub.
    BudgetDeferred,
}

type ViewerResolve = BudgetedViewerResolve;

/// Resolves the authenticated GitHub viewer identity through the rolling GraphQL budget ledger.
///
/// Reserves worst-case 2 points for the viewer login plus optional team-membership query and
/// reconciles actual cost on completion.
///
/// # Errors
/// Returns [`FlowError::AuthRequired`] (exit 3), [`FlowError::GitHub`], or [`FlowError::Store`].
pub async fn resolve_viewer_budgeted(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    requested: &Viewer,
) -> Result<BudgetedViewerResolve, FlowError> {
    resolve_viewer_via_reader(reader, store, clock, requested).await
}

async fn resolve_viewer_via_reader(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    requested: &Viewer,
) -> Result<ViewerResolve, FlowError> {
    let cleaned_login = clean_single_line(&requested.login);
    if !cleaned_login.is_empty() {
        let cleaned_teams: Vec<String> = requested
            .teams
            .iter()
            .map(|t| clean_single_line(t))
            .filter(|t| !t.is_empty())
            .collect();
        return Ok(ViewerResolve::Resolved(Viewer::with_teams(
            cleaned_login,
            cleaned_teams,
        )));
    }

    // Reserve worst-case cost (login + optional teams query = 2 pts) against the shared rolling
    // 60-minute SQLite GraphQL ledger BEFORE calling GitHub.
    let now = clock.now();
    let reservation = match store.reserve_graphql_points(now, 2, false, false).await? {
        BudgetDecision::Reserved(reservation) => reservation,
        BudgetDecision::PausedStale { .. } | BudgetDecision::DeferredCap { .. } => {
            return Ok(ViewerResolve::BudgetDeferred);
        }
    };

    match reader.fetch_viewer().await {
        Ok(resp) => {
            store
                .reconcile_graphql_points(reservation.reservation_id, resp.cost.max(1))
                .await?;
            let mut fetched = resp.viewer;
            for team in &requested.teams {
                let cleaned_team = clean_single_line(team);
                if !cleaned_team.is_empty() && !fetched.is_in_team(&cleaned_team) {
                    fetched.teams.push(cleaned_team);
                }
            }
            if let Ok(mut meta) = store.load_refresh_metadata().await {
                if let Some(rl) = resp.rate_limit {
                    meta.rate_limit_remaining = Some(rl.remaining);
                    meta.rate_limit_reset_at = rl.reset_at;
                }
                meta.offline_since = None;
                let cleaned_login = clean_single_line(&fetched.login);
                if !cleaned_login.is_empty() {
                    meta.viewer_login = Some(cleaned_login);
                    meta.viewer_teams = fetched
                        .teams
                        .iter()
                        .map(|t| clean_single_line(t))
                        .filter(|t| !t.is_empty())
                        .collect();
                }
                let _ = store.save_refresh_metadata(meta).await;
            }
            Ok(ViewerResolve::Resolved(fetched))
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
            Err(FlowError::from(err))
        }
    }
}

async fn poll_optional_future<F>(opt: &mut Option<Pin<Box<F>>>) -> F::Output
where
    F: Future + ?Sized,
{
    std::future::poll_fn(|cx| {
        opt.as_mut()
            .map_or_else(|| std::task::Poll::Pending, |fut| fut.as_mut().poll(cx))
    })
    .await
}

/// Formats a [`StateReport`] into clean, sanitized plain-English output.
pub fn format_state_report(report: &StateReport) -> String {
    let mut out = String::new();
    let title = clean_single_line(&report.pr.title);
    let short_sha = short_sha(&report.pr.head_sha);
    let _ = writeln!(
        out,
        "{} \u{00B7} {title} ({}, head {short_sha})",
        report.pr.key.slug(),
        lifecycle_label(report.pr.state),
    );
    let _ = writeln!(
        out,
        "Role: {} \u{00B7} Base: {} (default: {})",
        report.role.as_str(),
        clean_single_line(&report.pr.base_branch),
        clean_single_line(&report.pr.default_branch),
    );
    let landing_line = match (report.landing_owner, report.viewer_can_land) {
        (LandingOwner::Maintainer, true) => "Landing: maintainer (you can merge)",
        (LandingOwner::Maintainer, false) => "Landing: maintainer (read-only — you cannot merge)",
        (LandingOwner::Author, _) => "Landing: author",
    };
    let _ = writeln!(out, "{landing_line}");
    if report.role != Role::Author && report.is_external_contributor {
        let origin = if report.pr.is_cross_repository {
            "Origin: external fork (untrusted code — review statically before running local commands)"
        } else {
            "Origin: external contributor (untrusted code — review statically before running local commands)"
        };
        let _ = writeln!(out, "{origin}");
    }
    if report.from_cache {
        let _ = writeln!(
            out,
            "Notice: Hourly GitHub budget cap reached; showing saved state."
        );
    }

    if report.news.is_empty() {
        if !report.all {
            let _ = writeln!(out, "News: No new updates.");
        }
    } else {
        let _ = writeln!(out, "News:");
        for item in &report.news {
            let _ = writeln!(out, "  - {}", format_news_item(item));
        }
    }

    if let Some(progress) = report.review_progress {
        let _ = writeln!(
            out,
            "Review points: {}/{} resolved",
            progress.resolved, progress.total
        );
    }

    if !report.readiness.is_empty() {
        let _ = writeln!(out, "Readiness:");
        for item in &report.readiness {
            let glyph = match item.state {
                ReadinessState::Pass => "\u{2713}",
                ReadinessState::Fail => "\u{2717}",
                ReadinessState::Pending => "\u{25CB}",
            };
            let _ = writeln!(out, "  {glyph} {}", clean_single_line(&item.label));
        }
        let pending = summarize_pending_reviews(&report.pr, None);
        if let Some(label) = pending.details_label() {
            let names = pending.display_names();
            if names.is_empty() {
                let _ = writeln!(out, "  \u{25CB} {label}");
            } else {
                let _ = writeln!(out, "  \u{25CB} {label}  {}", names.join(", "));
            }
        }
    }

    if !report.blockers.is_empty() {
        let _ = writeln!(out, "Blockers:");
        for blocker in &report.blockers {
            let _ = writeln!(out, "  - {}", format_blocker(blocker));
        }
    }

    if !report.questions.is_empty() {
        let _ = writeln!(out, "Questions:");
        for q in &report.questions {
            let state_label = match q.state {
                QuestionState::Open => "open",
                QuestionState::Answered => "answered",
                QuestionState::Settled => "settled",
            };
            let _ = writeln!(
                out,
                "  - [{}] {}: {}",
                state_label,
                clean_single_line(&q.id),
                clean_single_line(&q.prompt),
            );
            if let Some(answer) = &q.answer {
                let _ = writeln!(out, "    Answer: {}", format_question_answer(q, answer));
            }
        }
    }

    out
}

// ---------------------------------------------------------------------------
// 2. riposte watch
// ---------------------------------------------------------------------------

/// Polling and bounded burst-settling durations for [`run_watch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchTimings {
    /// Fallback GitHub polling interval when no verified event stream is active (`default: 60 s`).
    pub poll_interval: Duration,
    /// Quiet settling window after comment or push bursts (`default: 60 s`; `0 s` wakes immediately).
    pub settle_window: Duration,
    /// Maximum cumulative burst-settling cap before waking (`default: 180 s`).
    pub max_settle_window: Duration,
}

impl Default for WatchTimings {
    fn default() -> Self {
        Self {
            poll_interval: WATCH_POLL_INTERVAL,
            settle_window: DEFAULT_WATCH_SETTLE_WINDOW,
            max_settle_window: DEFAULT_WATCH_MAX_SETTLE_WINDOW,
        }
    }
}

impl WatchTimings {
    /// Builds [`WatchTimings`] from a validated `[watch]` configuration section.
    pub const fn from_config(config: WatchConfig) -> Self {
        Self {
            poll_interval: config.poll_duration(),
            settle_window: config.settle_duration(),
            max_settle_window: config.max_settle_duration(),
        }
    }
}

/// Input options for [`run_watch`].
#[derive(Debug, Clone)]
pub struct WatchRequest {
    /// Pull request to follow.
    pub pr_key: PrKey,
    /// Role governing news filtering.
    pub role: Role,
    /// When `true`, wake immediately once required checks finish passing or failing.
    pub watch_checks: bool,
    /// Optional timeout in whole hours (`>= 1`; `Some(0)` is rejected with exit code `2`).
    pub max_hours: Option<u64>,
    /// Viewer identity used for direct/team review-request detection.
    pub viewer: Viewer,
    /// Provider and session identity from flags/environment.
    pub session_ctx: SessionContext,
    /// Polling cadence and bounded burst-settling timings (defaults to `60 s` poll/settle, `3 m` cap).
    pub timings: WatchTimings,
}

/// Terminal check rollup observed while `--checks` is active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchCheckOutcome {
    /// All required checks passed (or none configured).
    Passed,
    /// One or more required checks failed.
    Failed {
        /// Names of failing required checks.
        failed_checks: Vec<String>,
    },
}

/// Outcome produced when [`run_watch`] returns cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchOutcome {
    /// Settled GitHub news (or immediate merge/close/check completion) arrived.
    News {
        /// Latest sanitized PR snapshot.
        pr: Box<PullRequest>,
        /// Coalesced role-specific news items.
        news: Vec<PrNews>,
        /// Check completion outcome if `--checks` triggered wakeup.
        checks: Option<WatchCheckOutcome>,
    },
    /// User answered an open `riposte ask` question in SQLite.
    UserAnswer {
        /// Answered question record including the user's choice or custom reply.
        question: QuestionRecord,
    },
    /// `--max-hours` expired before any new activity or user answer arrived.
    TimedOut {
        /// Watched pull request identifier.
        pr_key: PrKey,
        /// Elapsed timeout in hours.
        max_hours: u64,
    },
}

/// Executes `riposte watch <pr> --role <role> [--checks] [--max-hours N]`.
///
/// Registers `watching = true` on the linked session, emits 30-second heartbeats, polls SQLite
/// every 2 seconds for user replies to `riposte ask` and fresher detailed dashboard snapshots,
/// polls GitHub read-only at `[watch].poll` (default `60 s`, or `5 min` with an optional event
/// stream), wakes immediately on formal review decisions (`Approved`, `ChangesRequested`,
/// `Dismissed`), merges/closes, and `--checks` completion, coalesces comment and push bursts over
/// `[watch].settle` (default `60 s`) bounded by `[watch].max_settle` (default `3 min`), clears
/// `watching = false` on every exit path, and exits with [`FlowError::Interrupted`] (exit code
/// `130`) on cancellation.
///
/// # Errors
/// Returns [`FlowError::InvalidInput`] for `--max-hours 0`, [`FlowError::AuthRequired`] on
/// authentication failure, [`FlowError::Interrupted`] on cancellation, or [`FlowError::Store`].
#[allow(clippy::too_many_lines)]
pub async fn run_watch(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    cancel: &CancellationToken,
    request: WatchRequest,
) -> Result<WatchOutcome, FlowError> {
    let max_deadline = match request.max_hours {
        Some(0) => {
            return Err(FlowError::InvalidInput(
                "--max-hours must be at least 1".to_owned(),
            ));
        }
        Some(hours) => {
            let secs = hours.checked_mul(3_600).ok_or_else(|| {
                FlowError::InvalidInput(format!("--max-hours value {hours} is too large"))
            })?;
            let deadline = TokioInstant::now()
                .checked_add(Duration::from_secs(secs))
                .ok_or_else(|| {
                    FlowError::InvalidInput(format!(
                        "--max-hours value {hours} exceeds representable deadline"
                    ))
                })?;
            Some(deadline)
        }
        None => None,
    };

    let start_wall = clock.now();
    let session = link_or_update_session(
        store,
        &request.pr_key,
        request.role,
        &request.session_ctx,
        true,
        start_wall,
    )
    .await?;
    // Entering `riposte watch` proves this session is no longer waiting in an earlier hold.
    let _ = store
        .close_open_holds_for_session(
            session.session_id.clone(),
            request.pr_key.clone(),
            Some("Session moved on to watch".to_owned()),
            false,
            start_wall,
        )
        .await;

    let result = run_watch_inner(
        reader,
        store,
        clock,
        cancel,
        &request,
        &session,
        max_deadline,
    )
    .await;

    // On normal wakeup (news, answer, checks complete, timeout), atomically resume active Working
    // state so the dashboard never flashes a false stopped status while the agent acts on the
    // wakeup. On interruption/error, clear `watching` without claiming fresh work or stopped.
    if result.is_ok() {
        let _ = store
            .resume_session_working(
                session.session_id.clone(),
                request.pr_key.clone(),
                clock.now(),
            )
            .await;
    } else {
        let _ = store
            .update_session_heartbeat(session.session_id.clone(), Some(false), clock.now())
            .await;
    }

    result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchFetchKind {
    Initial,
    Periodic,
    SettleVerify,
}

struct WatchPollOutput {
    eval: WatchPollEval,
    resolved_viewer: Option<Viewer>,
    detail_refreshed_at: Option<Timestamp>,
}

struct SqliteSnapshotUpdate {
    eval: WatchPollEval,
    detail_refreshed_at: Timestamp,
}

type InFlightWatchFetch<'a> =
    Pin<Box<dyn Future<Output = (WatchFetchKind, Result<WatchPollOutput, FlowError>)> + Send + 'a>>;

struct ActiveWatchFetch<'a> {
    kind: WatchFetchKind,
    fut: InFlightWatchFetch<'a>,
}

fn add_duration_safe(base: TokioInstant, delta: Duration) -> TokioInstant {
    base.checked_add(delta).unwrap_or_else(|| {
        // Clamp extreme caller-supplied durations instead of panicking on `Instant` overflow.
        base.checked_add(Duration::from_hours(8_760))
            .unwrap_or(base)
    })
}

async fn poll_active_watch_fetch(
    slot: &mut Option<ActiveWatchFetch<'_>>,
) -> (WatchFetchKind, Result<WatchPollOutput, FlowError>) {
    if let Some(active) = slot.as_mut() {
        active.fut.as_mut().await
    } else {
        std::future::pending().await
    }
}

async fn commit_watch_outcome(
    store: &StoreHandle,
    clock: &dyn Clock,
    request: &WatchRequest,
    outcome: WatchOutcome,
) -> Result<WatchOutcome, FlowError> {
    if let WatchOutcome::News { pr, .. } = &outcome {
        store
            .upsert_seen(
                request.pr_key.clone(),
                request.role,
                SeenMarker::from_pr(pr, clock.now()),
            )
            .await?;
    }
    Ok(outcome)
}

#[allow(clippy::too_many_lines)]
async fn run_watch_inner(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    cancel: &CancellationToken,
    request: &WatchRequest,
    session: &StoredSession,
    max_deadline: Option<TokioInstant>,
) -> Result<WatchOutcome, FlowError> {
    if cancel.is_cancelled() {
        return Err(FlowError::Interrupted);
    }

    // Immediate local check: if a user answer already landed before `watch` started, return at once.
    if let Some(answered) =
        find_answered_question(store, &request.pr_key, &session.session_id).await?
    {
        return Ok(WatchOutcome::UserAnswer { question: answered });
    }

    let baseline_seen = store
        .load_seen(request.pr_key.clone(), request.role)
        .await?;
    let settle_window = request.timings.settle_window;
    let max_settle_window = request.timings.max_settle_window.max(settle_window);
    let configured_poll = request
        .timings
        .poll_interval
        .max(MIN_EFFECTIVE_WATCH_POLL_INTERVAL);
    let event_support = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(FlowError::Interrupted),
        support = reader.detect_event_stream_support() => support,
    };
    let github_cadence = match event_support {
        EventStreamSupport::Available { .. } => EVENT_STREAM_SAFETY_POLL_INTERVAL,
        EventStreamSupport::PollingFallback { .. } => configured_poll,
    };

    let start_wall = clock.now();
    let start_tokio = TokioInstant::now();

    // Only pre-populate `resolved_viewer` when the caller explicitly supplied a login. Leaving it
    // `None` otherwise ensures the initial GitHub fetch calls `resolve_viewer_via_reader` to
    // discover the active `gh` login and team memberships (merging `RIPOSTE_VIEWER_TEAMS`).
    let mut resolved_viewer: Option<Viewer> = {
        let cleaned_login = clean_single_line(&request.viewer.login);
        (!cleaned_login.is_empty()).then(|| {
            let cleaned_teams: Vec<String> = request
                .viewer
                .teams
                .iter()
                .map(|t| clean_single_line(t))
                .filter(|t| !t.is_empty())
                .collect();
            Viewer::with_teams(cleaned_login, cleaned_teams)
        })
    };

    let mut last_observed_detail_at: Timestamp = match baseline_seen.as_ref() {
        Some(marker) => marker.seen_at,
        None => store
            .load_snapshot(request.pr_key.clone())
            .await?
            .and_then(|snap| snap.detail_refreshed_at)
            .map_or(start_wall, |ts| ts.max(start_wall)),
    };

    let mut settling: Option<WatchSettlingState> = None;
    let mut settle_verify_pending: Option<WatchSettlingState> = None;

    // Launch initial read-only GitHub poll as a non-blocking in-flight future so 2 s answer and
    // snapshot polling, 30 s heartbeats, --max-hours deadlines, and SIGINT never stall on slow
    // GitHub reads.
    let mut in_flight: Option<ActiveWatchFetch<'_>> = Some(launch_watch_fetch(
        WatchFetchKind::Initial,
        reader,
        store,
        clock,
        request,
        baseline_seen.as_ref(),
        resolved_viewer.clone(),
    ));

    let mut next_heartbeat = add_duration_safe(start_tokio, HEARTBEAT_INTERVAL);
    let mut next_sqlite = add_duration_safe(start_tokio, SQLITE_POLL_INTERVAL);
    let mut next_github = add_duration_safe(start_tokio, github_cadence);

    loop {
        let settle_deadline = settling.as_ref().map(|s| s.deadline);
        let has_in_flight = in_flight.is_some();

        tokio::select! {
            biased;

            () = cancel.cancelled() => {
                drop(in_flight);
                return Err(FlowError::Interrupted);
            }

            () = wait_optional_deadline(max_deadline), if max_deadline.is_some() => {
                drop(in_flight);
                if let Some(pending) = settling.or(settle_verify_pending) {
                    return finalize_settled_watch(
                        store,
                        clock,
                        request,
                        baseline_seen.as_ref(),
                        resolved_viewer.as_ref().unwrap_or(&request.viewer),
                        pending.latest_pr,
                        pending.accumulated_news,
                    )
                    .await;
                }
                return Ok(WatchOutcome::TimedOut {
                    pr_key: request.pr_key.clone(),
                    max_hours: request.max_hours.unwrap_or(0),
                });
            }

            () = tokio::time::sleep_until(next_heartbeat) => {
                next_heartbeat = add_duration_safe(TokioInstant::now(), HEARTBEAT_INTERVAL);
                let _ = store
                    .update_session_heartbeat(session.session_id.clone(), Some(true), clock.now())
                    .await?;
            }

            () = tokio::time::sleep_until(next_sqlite) => {
                next_sqlite = add_duration_safe(TokioInstant::now(), SQLITE_POLL_INTERVAL);
                let _ = store.data_version().await?;
                if let Some(answered) =
                    find_answered_question(store, &request.pr_key, &session.session_id).await?
                {
                    drop(in_flight);
                    return Ok(WatchOutcome::UserAnswer { question: answered });
                }

                if let Some(snap_update) = check_sqlite_snapshot_update(
                    store,
                    request,
                    baseline_seen.as_ref(),
                    resolved_viewer.as_ref(),
                    &mut last_observed_detail_at,
                )
                .await?
                {
                    advance_next_github_for_snapshot(
                        &mut next_github,
                        github_cadence,
                        clock.now(),
                        snap_update.detail_refreshed_at,
                    );
                    match snap_update.eval {
                        WatchPollEval::Immediate(outcome) => {
                            drop(in_flight);
                            return commit_watch_outcome(store, clock, request, *outcome).await;
                        }
                        WatchPollEval::Burst { pr, news, fingerprint } => {
                            if let Some(mut pending) = settle_verify_pending.take() {
                                if fingerprint == pending.fingerprint {
                                    settle_verify_pending = Some(pending);
                                } else {
                                    pending.fingerprint = fingerprint;
                                    pending.latest_pr = pr;
                                    pending.accumulated_news = news;
                                    let now = TokioInstant::now();
                                    if settle_window.is_zero() {
                                        drop(in_flight);
                                        return finalize_settled_watch(
                                            store,
                                            clock,
                                            request,
                                            baseline_seen.as_ref(),
                                            resolved_viewer.as_ref().unwrap_or(&request.viewer),
                                            pending.latest_pr,
                                            pending.accumulated_news,
                                        )
                                        .await;
                                    } else if now < pending.max_deadline {
                                        pending.deadline =
                                            add_duration_safe(now, settle_window)
                                                .min(pending.max_deadline);
                                        settling = Some(pending);
                                        if in_flight
                                            .as_ref()
                                            .is_some_and(|a| a.kind == WatchFetchKind::SettleVerify)
                                        {
                                            in_flight = None;
                                        }
                                    } else {
                                        // Cap already reached: keep fresher PR so finalization
                                        // never drops this burst or regresses to older state.
                                        settle_verify_pending = Some(pending);
                                    }
                                }
                            } else if let Some(outcome) = apply_watch_burst(
                                store,
                                clock,
                                request,
                                baseline_seen.as_ref(),
                                resolved_viewer.as_ref().unwrap_or(&request.viewer),
                                &mut settling,
                                settle_window,
                                max_settle_window,
                                pr,
                                news,
                                fingerprint,
                            )
                            .await?
                            {
                                drop(in_flight);
                                return Ok(outcome);
                            }
                        }
                        WatchPollEval::Quiet => {}
                    }
                }
            }

            (fetch_kind, poll_res) = poll_active_watch_fetch(&mut in_flight), if has_in_flight => {
                in_flight = None;
                let output = poll_res?;
                if let Some(viewer) = output.resolved_viewer {
                    resolved_viewer = Some(viewer);
                }
                let is_stale_response = output
                    .detail_refreshed_at
                    .is_some_and(|detail_at| detail_at < last_observed_detail_at);
                if let Some(detail_at) = output.detail_refreshed_at {
                    last_observed_detail_at = last_observed_detail_at.max(detail_at);
                }
                if matches!(fetch_kind, WatchFetchKind::Initial | WatchFetchKind::Periodic)
                    && !is_stale_response
                    && output.detail_refreshed_at.is_some()
                {
                    let target = add_duration_safe(TokioInstant::now(), github_cadence);
                    if target > next_github {
                        next_github = target;
                    }
                }
                let eval = output.eval;

                match fetch_kind {
                    WatchFetchKind::SettleVerify => {
                        let Some(mut state) = settle_verify_pending.take() else {
                            continue;
                        };
                        if is_stale_response {
                            // A newer SQLite snapshot landed while SettleVerify was in flight.
                            // Never regress to older PR state: finalize with fresher `state` if
                            // at the cap, otherwise re-verify with a fresh read.
                            if TokioInstant::now() >= state.max_deadline {
                                return finalize_settled_watch(
                                    store,
                                    clock,
                                    request,
                                    baseline_seen.as_ref(),
                                    resolved_viewer.as_ref().unwrap_or(&request.viewer),
                                    state.latest_pr,
                                    state.accumulated_news,
                                )
                                .await;
                            }
                            settle_verify_pending = Some(state);
                            in_flight = Some(launch_watch_fetch(
                                WatchFetchKind::SettleVerify,
                                reader,
                                store,
                                clock,
                                request,
                                baseline_seen.as_ref(),
                                resolved_viewer.clone(),
                            ));
                            continue;
                        }
                        match eval {
                            WatchPollEval::Immediate(outcome) => {
                                return commit_watch_outcome(store, clock, request, *outcome).await;
                            }
                            WatchPollEval::Burst { pr, news, fingerprint } => {
                                let now = TokioInstant::now();
                                if fingerprint == state.fingerprint || now >= state.max_deadline {
                                    return finalize_settled_watch(
                                        store,
                                        clock,
                                        request,
                                        baseline_seen.as_ref(),
                                        resolved_viewer.as_ref().unwrap_or(&request.viewer),
                                        pr,
                                        news,
                                    )
                                    .await;
                                }
                                state.fingerprint = fingerprint;
                                state.latest_pr = pr;
                                state.accumulated_news = news;
                                state.deadline = add_duration_safe(now, settle_window)
                                    .min(state.max_deadline);
                                settling = Some(state);
                            }
                            WatchPollEval::Quiet => {
                                return finalize_settled_watch(
                                    store,
                                    clock,
                                    request,
                                    baseline_seen.as_ref(),
                                    resolved_viewer.as_ref().unwrap_or(&request.viewer),
                                    state.latest_pr,
                                    state.accumulated_news,
                                )
                                .await;
                            }
                        }
                    }
                    WatchFetchKind::Initial | WatchFetchKind::Periodic => {
                        if is_stale_response {
                            // A fresher detailed SQLite snapshot already updated watch state while
                            // this GitHub read was in flight; ignore the stale response.
                            if settle_verify_pending.is_some() {
                                in_flight = Some(launch_watch_fetch(
                                    WatchFetchKind::SettleVerify,
                                    reader,
                                    store,
                                    clock,
                                    request,
                                    baseline_seen.as_ref(),
                                    resolved_viewer.clone(),
                                ));
                            }
                            continue;
                        }
                        match eval {
                            WatchPollEval::Immediate(outcome) => {
                                return commit_watch_outcome(store, clock, request, *outcome).await;
                            }
                            WatchPollEval::Burst { pr, news, fingerprint } => {
                                if let Some(mut pending) = settle_verify_pending.take() {
                                    let now = TokioInstant::now();
                                    if fingerprint == pending.fingerprint
                                        || now >= pending.max_deadline
                                    {
                                        // Settling window or max cap elapsed while a prior fetch
                                        // was in-flight; run one final verification read.
                                        pending.fingerprint = fingerprint;
                                        pending.latest_pr = pr;
                                        pending.accumulated_news = news;
                                        settle_verify_pending = Some(pending);
                                        in_flight = Some(launch_watch_fetch(
                                            WatchFetchKind::SettleVerify,
                                            reader,
                                            store,
                                            clock,
                                            request,
                                            baseline_seen.as_ref(),
                                            resolved_viewer.clone(),
                                        ));
                                    } else {
                                        pending.fingerprint = fingerprint;
                                        pending.latest_pr = pr;
                                        pending.accumulated_news = news;
                                        pending.deadline = add_duration_safe(now, settle_window)
                                            .min(pending.max_deadline);
                                        settling = Some(pending);
                                    }
                                } else if let Some(outcome) = apply_watch_burst(
                                    store,
                                    clock,
                                    request,
                                    baseline_seen.as_ref(),
                                    resolved_viewer.as_ref().unwrap_or(&request.viewer),
                                    &mut settling,
                                    settle_window,
                                    max_settle_window,
                                    pr,
                                    news,
                                    fingerprint,
                                )
                                .await?
                                {
                                    return Ok(outcome);
                                }
                            }
                            WatchPollEval::Quiet => {
                                if settle_verify_pending.is_some() {
                                    in_flight = Some(launch_watch_fetch(
                                        WatchFetchKind::SettleVerify,
                                        reader,
                                        store,
                                        clock,
                                        request,
                                        baseline_seen.as_ref(),
                                        resolved_viewer.clone(),
                                    ));
                                }
                            }
                        }
                    }
                }
            }

            () = wait_optional_deadline(settle_deadline), if settle_deadline.is_some() => {
                if let Some(state) = settling.take() {
                    settle_verify_pending = Some(state);
                    if in_flight.is_none() {
                        in_flight = Some(launch_watch_fetch(
                            WatchFetchKind::SettleVerify,
                            reader,
                            store,
                            clock,
                            request,
                            baseline_seen.as_ref(),
                            resolved_viewer.clone(),
                        ));
                    }
                }
            }

            () = tokio::time::sleep_until(next_github) => {
                let now = TokioInstant::now();
                next_github = add_duration_safe(now, github_cadence);
                let imminent_settle = settling.as_ref().is_some_and(|s| {
                    s.deadline <= add_duration_safe(now, IMMINENT_SETTLE_POLL_GRACE)
                });
                if in_flight.is_none() && !imminent_settle {
                    in_flight = Some(launch_watch_fetch(
                        WatchFetchKind::Periodic,
                        reader,
                        store,
                        clock,
                        request,
                        baseline_seen.as_ref(),
                        resolved_viewer.clone(),
                    ));
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn apply_watch_burst(
    store: &StoreHandle,
    clock: &dyn Clock,
    request: &WatchRequest,
    baseline_seen: Option<&SeenMarker>,
    effective_viewer: &Viewer,
    settling: &mut Option<WatchSettlingState>,
    settle_window: Duration,
    max_settle_window: Duration,
    pr: Box<PullRequest>,
    news: Vec<PrNews>,
    fingerprint: String,
) -> Result<Option<WatchOutcome>, FlowError> {
    if settle_window.is_zero() {
        let outcome = finalize_settled_watch(
            store,
            clock,
            request,
            baseline_seen,
            effective_viewer,
            pr,
            news,
        )
        .await?;
        return Ok(Some(outcome));
    }

    let now = TokioInstant::now();
    if let Some(state) = settling {
        if fingerprint != state.fingerprint {
            state.fingerprint = fingerprint;
            state.latest_pr = pr;
            state.accumulated_news = news;
            state.deadline = add_duration_safe(now, settle_window).min(state.max_deadline);
        }
    } else {
        let max_deadline = add_duration_safe(now, max_settle_window);
        let deadline = add_duration_safe(now, settle_window).min(max_deadline);
        *settling = Some(WatchSettlingState {
            deadline,
            max_deadline,
            fingerprint,
            latest_pr: pr,
            accumulated_news: news,
        });
    }
    Ok(None)
}

async fn finalize_settled_watch(
    store: &StoreHandle,
    clock: &dyn Clock,
    request: &WatchRequest,
    baseline_seen: Option<&SeenMarker>,
    effective_viewer: &Viewer,
    pr: Box<PullRequest>,
    fallback_news: Vec<PrNews>,
) -> Result<WatchOutcome, FlowError> {
    let final_news =
        compute_final_watch_news(&pr, request, effective_viewer, baseline_seen, fallback_news);
    commit_watch_outcome(
        store,
        clock,
        request,
        WatchOutcome::News {
            pr,
            news: final_news,
            checks: None,
        },
    )
    .await
}

async fn check_sqlite_snapshot_update(
    store: &StoreHandle,
    request: &WatchRequest,
    baseline_seen: Option<&SeenMarker>,
    resolved_viewer: Option<&Viewer>,
    last_observed_detail_at: &mut Timestamp,
) -> Result<Option<SqliteSnapshotUpdate>, FlowError> {
    let Some(snap) = store.load_snapshot(request.pr_key.clone()).await? else {
        return Ok(None);
    };
    if !snap.pr.detail_loaded {
        return Ok(None);
    }
    let Some(detail_at) = snap.detail_refreshed_at else {
        return Ok(None);
    };
    if detail_at <= *last_observed_detail_at {
        return Ok(None);
    }

    // Use live resolved viewer when available; fall back temporarily to cached metadata (merging
    // any caller-supplied `RIPOSTE_VIEWER_TEAMS`) without bypassing live viewer resolution.
    let effective_viewer = if let Some(viewer) = resolved_viewer {
        viewer.clone()
    } else if let Some(cached) = store.load_refresh_metadata().await?.cached_viewer() {
        let mut teams = cached.teams;
        for team in &request.viewer.teams {
            let cleaned = clean_single_line(team);
            if !cleaned.is_empty() && !teams.iter().any(|t| t.eq_ignore_ascii_case(&cleaned)) {
                teams.push(cleaned);
            }
        }
        Viewer::with_teams(cached.login, teams)
    } else {
        return Ok(None);
    };

    *last_observed_detail_at = detail_at;
    let clean_pr = sanitize_pull_request(snap.pr);
    let eval = evaluate_watch_pr(request, baseline_seen, &effective_viewer, clean_pr);
    Ok(Some(SqliteSnapshotUpdate {
        eval,
        detail_refreshed_at: detail_at,
    }))
}

fn advance_next_github_for_snapshot(
    next_github: &mut TokioInstant,
    github_cadence: Duration,
    now_wall: Timestamp,
    detail_refreshed_at: Timestamp,
) {
    let age =
        Duration::try_from(now_wall.duration_since(detail_refreshed_at)).unwrap_or(Duration::ZERO);
    if let Some(remaining) = github_cadence.checked_sub(age) {
        let target = add_duration_safe(TokioInstant::now(), remaining);
        if target > *next_github {
            *next_github = target;
        }
    }
}

fn launch_watch_fetch<'a>(
    kind: WatchFetchKind,
    reader: &'a dyn GitHubReader,
    store: &'a StoreHandle,
    clock: &'a dyn Clock,
    request: &'a WatchRequest,
    baseline_seen: Option<&'a SeenMarker>,
    cached_viewer: Option<Viewer>,
) -> ActiveWatchFetch<'a> {
    ActiveWatchFetch {
        kind,
        fut: Box::pin(async move {
            let res =
                poll_watch_github(reader, store, clock, request, baseline_seen, cached_viewer)
                    .await;
            (kind, res)
        }),
    }
}

struct WatchSettlingState {
    deadline: TokioInstant,
    max_deadline: TokioInstant,
    fingerprint: String,
    latest_pr: Box<PullRequest>,
    accumulated_news: Vec<PrNews>,
}

enum WatchPollEval {
    Immediate(Box<WatchOutcome>),
    Burst {
        pr: Box<PullRequest>,
        news: Vec<PrNews>,
        fingerprint: String,
    },
    Quiet,
}

async fn wait_optional_deadline(deadline: Option<TokioInstant>) {
    if let Some(target) = deadline {
        tokio::time::sleep_until(target).await;
    } else {
        std::future::pending::<()>().await;
    }
}

async fn find_answered_question(
    store: &StoreHandle,
    pr_key: &PrKey,
    session_id: &str,
) -> Result<Option<QuestionRecord>, FlowError> {
    let questions = store.load_questions_for_pr(pr_key.clone()).await?;
    if let Some(q) = questions
        .iter()
        .rev()
        .find(|q| q.state == QuestionState::Answered && q.session_id == session_id)
    {
        return Ok(Some(q.clone()));
    }
    Ok(questions
        .into_iter()
        .rev()
        .find(|q| q.state == QuestionState::Answered))
}

fn evaluate_watch_pr(
    request: &WatchRequest,
    baseline_seen: Option<&SeenMarker>,
    effective_viewer: &Viewer,
    pr: PullRequest,
) -> WatchPollEval {
    let news = detect_news(&pr, request.role, effective_viewer, baseline_seen);
    let immediate_decision = news.iter().any(PrNews::is_immediate_watch_decision);

    if immediate_decision {
        let terminal_lifecycle = news
            .iter()
            .any(|item| matches!(item, PrNews::Merged { .. } | PrNews::Closed));
        let checks = if request.watch_checks && !terminal_lifecycle {
            evaluate_watch_checks(&pr)
        } else {
            None
        };
        return WatchPollEval::Immediate(Box::new(WatchOutcome::News {
            pr: Box::new(pr),
            news,
            checks,
        }));
    }

    if request.watch_checks
        && let Some(check_outcome) = evaluate_watch_checks(&pr)
    {
        return WatchPollEval::Immediate(Box::new(WatchOutcome::News {
            pr: Box::new(pr),
            news,
            checks: Some(check_outcome),
        }));
    }

    if news.is_empty() {
        return WatchPollEval::Quiet;
    }

    let fingerprint = pr_activity_fingerprint(&pr);
    WatchPollEval::Burst {
        pr: Box::new(pr),
        news,
        fingerprint,
    }
}

async fn poll_watch_github(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    request: &WatchRequest,
    baseline_seen: Option<&SeenMarker>,
    cached_viewer: Option<Viewer>,
) -> Result<WatchPollOutput, FlowError> {
    let effective_viewer = if let Some(viewer) = cached_viewer {
        viewer
    } else {
        match resolve_viewer_via_reader(reader, store, clock, &request.viewer).await {
            Ok(ViewerResolve::Resolved(viewer)) => viewer,
            Ok(ViewerResolve::BudgetDeferred) => {
                return Ok(WatchPollOutput {
                    eval: WatchPollEval::Quiet,
                    resolved_viewer: None,
                    detail_refreshed_at: None,
                });
            }
            Err(FlowError::AuthRequired(msg)) => return Err(FlowError::AuthRequired(msg)),
            Err(FlowError::GitHub(err)) => {
                debug!(error = %err, pr = %request.pr_key, "transient viewer lookup error during watch; will retry");
                return Ok(WatchPollOutput {
                    eval: WatchPollEval::Quiet,
                    resolved_viewer: None,
                    detail_refreshed_at: None,
                });
            }
            Err(other) => return Err(other),
        }
    };

    let (pr, detail_refreshed_at) = match fetch_pr_detail_budgeted_at(
        reader,
        store,
        clock,
        &request.pr_key,
        false,
    )
    .await
    {
        Ok((PrDetailFetch::Fetched(Some(pr)), fetched_at)) => (*pr, fetched_at),
        Ok((PrDetailFetch::Fetched(None) | PrDetailFetch::BudgetDeferred, _)) => {
            return Ok(WatchPollOutput {
                eval: WatchPollEval::Quiet,
                resolved_viewer: Some(effective_viewer),
                detail_refreshed_at: None,
            });
        }
        Err(FlowError::AuthRequired(msg)) => return Err(FlowError::AuthRequired(msg)),
        Err(FlowError::GitHub(err)) => {
            debug!(error = %err, pr = %request.pr_key, "transient GitHub poll error during watch; will retry");
            return Ok(WatchPollOutput {
                eval: WatchPollEval::Quiet,
                resolved_viewer: Some(effective_viewer),
                detail_refreshed_at: None,
            });
        }
        Err(other) => return Err(other),
    };

    let eval = evaluate_watch_pr(request, baseline_seen, &effective_viewer, pr);
    Ok(WatchPollOutput {
        eval,
        resolved_viewer: Some(effective_viewer),
        detail_refreshed_at: Some(detail_refreshed_at),
    })
}

fn evaluate_watch_checks(pr: &PullRequest) -> Option<WatchCheckOutcome> {
    let checks = pr.checks.as_ref()?;
    let required: Vec<&CheckStatus> = checks.iter().filter(|c| c.required).collect();
    if required.is_empty() {
        return Some(WatchCheckOutcome::Passed);
    }
    let failed: Vec<String> = required
        .iter()
        .filter(|c| c.conclusion == CheckConclusion::Failing)
        .map(|c| clean_single_line(&c.name))
        .collect();
    if !failed.is_empty() {
        return Some(WatchCheckOutcome::Failed {
            failed_checks: failed,
        });
    }
    if required
        .iter()
        .any(|c| c.conclusion == CheckConclusion::Pending)
    {
        return None;
    }
    Some(WatchCheckOutcome::Passed)
}

fn pr_activity_fingerprint(pr: &PullRequest) -> String {
    let last_review = pr
        .reviews
        .iter()
        .max_by_key(|r| r.submitted_at)
        .map(|r| format!("{}:{:?}:{}", r.author, r.verdict, r.submitted_at));
    let last_event = pr
        .timeline
        .iter()
        .max_by_key(|e| (e.at, &e.id))
        .map(|e| format!("{}:{}", e.id, e.at));
    let check_state = evaluate_watch_checks(pr);
    format!(
        "state={:?}|sha={}|upd={}|thr={}/{}|rev={}:{:?}|tl={}:{:?}|merge={:?}|chk={:?}",
        pr.state,
        pr.head_sha,
        pr.updated_at,
        pr.resolved_threads,
        pr.total_threads,
        pr.reviews.len(),
        last_review,
        pr.timeline.len(),
        last_event,
        pr.mergeability,
        check_state,
    )
}

fn compute_final_watch_news(
    pr: &PullRequest,
    request: &WatchRequest,
    effective_viewer: &Viewer,
    baseline_seen: Option<&SeenMarker>,
    fallback: Vec<PrNews>,
) -> Vec<PrNews> {
    let computed = detect_news(pr, request.role, effective_viewer, baseline_seen);
    if computed.is_empty() {
        fallback
    } else {
        computed
    }
}

/// Formats a [`WatchOutcome`] into clean, sanitized plain-English output.
pub fn format_watch_outcome(outcome: &WatchOutcome) -> String {
    let mut out = String::new();
    match outcome {
        WatchOutcome::UserAnswer { question } => {
            let _ = writeln!(out, "ANSWER {}", clean_single_line(&question.id));
            let _ = writeln!(out, "Question: {}", clean_single_line(&question.prompt));
            if let Some(answer) = &question.answer {
                let _ = writeln!(out, "Reply: {}", format_question_answer(question, answer));
            }
        }
        WatchOutcome::News { pr, news, checks } => {
            let _ = writeln!(
                out,
                "NEWS {} ({}, head {})",
                pr.key.slug(),
                lifecycle_label(pr.state),
                short_sha(&pr.head_sha),
            );
            if let Some(check_out) = checks {
                match check_out {
                    WatchCheckOutcome::Passed => {
                        let _ = writeln!(out, "  - Required checks passing");
                    }
                    WatchCheckOutcome::Failed { failed_checks } => {
                        let _ = writeln!(out, "  - Checks failed: {}", failed_checks.join(", "));
                    }
                }
            }
            for item in news {
                let _ = writeln!(out, "  - {}", format_news_item(item));
            }
        }
        WatchOutcome::TimedOut { pr_key, max_hours } => {
            let _ = writeln!(
                out,
                "TIMEOUT {} after {}h with no new updates.",
                pr_key.slug(),
                max_hours
            );
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 3. riposte history
// ---------------------------------------------------------------------------

/// Input options for [`run_history`].
#[derive(Debug, Clone)]
pub struct HistoryRequest {
    /// Target pull request identifier.
    pub pr_key: PrKey,
    /// Optional role hint for session linking (defaults to existing session role or `Reviewer`).
    pub role: Option<Role>,
    /// Working calendar and local timezone used for local `HH:MM`/date rendering and working time.
    pub calendar: WorkingCalendar,
    /// Provider and session identity from flags/environment.
    pub session_ctx: SessionContext,
}

/// Strictly observed counts derived from stored and fetched pull request events (never guessed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySummary {
    /// Completed review rounds (`count_rounds`).
    pub rounds: u32,
    /// Observed resolved and total review threads (`None` when zero threads or unobserved).
    pub points: Option<ReviewProgress>,
    /// Observed approval review submissions.
    pub approvals: u32,
    /// Observed explicit review dismissals (never guessed from pushes between approvals).
    pub approval_resets: u32,
    /// Elapsed working seconds from ready/open to observed merge/close (or `now` while open);
    /// `None` when the PR is closed/merged without an observed closing timestamp or never ready.
    pub elapsed_working_secs: Option<u64>,
    /// `true` when `elapsed_working_secs` reflects an open pull request measured up to `now`.
    pub elapsed_is_open: bool,
}

/// Single formatted local-time entry in a condensed pull request history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    /// Local calendar date (`YYYY-MM-DD`).
    pub local_date: String,
    /// Local 24-hour clock time (`HH:MM`).
    pub local_hhmm: String,
    /// Sanitized plain-English description of what occurred.
    pub summary: String,
}

/// Structured output returned by [`run_history`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryReport {
    /// Target pull request key.
    pub pr_key: PrKey,
    /// Sanitized pull request title, when a snapshot is available.
    pub title: Option<String>,
    /// Condensed local-time history entries ordered oldest to newest.
    pub entries: Vec<HistoryEntry>,
    /// Observed completion counts (never guessed).
    pub summary: HistorySummary,
    /// Whether offline/budget fallback used stored events only.
    pub from_cache: bool,
}

/// Executes `riposte history <pr>`.
///
/// Combines freshly fetched read-only timeline events (when reachable) with persisted `stories`
/// rows, prints local-time (`HH:MM` / date) entries, and computes strictly observed counts for
/// completion reports.
///
/// # Errors
/// Returns [`FlowError::AuthRequired`] on GitHub sign-in error, or [`FlowError::GitHub`] /
/// [`FlowError::Runtime`] when offline with zero stored history for `pr_key`.
pub async fn run_history(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    request: HistoryRequest,
) -> Result<HistoryReport, FlowError> {
    let now = clock.now();
    let existing_role = store
        .load_sessions()
        .await?
        .into_iter()
        .find(|s| s.pr_key == request.pr_key)
        .map(|s| s.role);
    let link_role = request.role.or(existing_role).unwrap_or(Role::Reviewer);
    let _ = link_or_update_session(
        store,
        &request.pr_key,
        link_role,
        &request.session_ctx,
        false,
        now,
    )
    .await?;

    let (fetched_pr, from_cache) =
        match fetch_pr_detail_budgeted(reader, store, clock, &request.pr_key, false).await {
            Ok(PrDetailFetch::Fetched(pr)) => (pr.map(|boxed| *boxed), false),
            Ok(PrDetailFetch::BudgetDeferred) => (None, true),
            Err(FlowError::AuthRequired(msg)) => return Err(FlowError::AuthRequired(msg)),
            Err(FlowError::GitHub(err)) => {
                let stored_events = store.load_story_events(request.pr_key.clone()).await?;
                let cached = store.load_snapshot(request.pr_key.clone()).await?;
                if stored_events.is_empty() && cached.is_none() {
                    return Err(err.into());
                }
                (None, true)
            }
            Err(other) => return Err(other),
        };

    let snapshot = match fetched_pr {
        Some(pr) => Some(pr),
        None => store
            .load_snapshot(request.pr_key.clone())
            .await?
            .map(|s| sanitize_pull_request(s.pr)),
    };

    let mut events_by_id: BTreeMap<String, PrEvent> = BTreeMap::new();
    for ev in store.load_story_events(request.pr_key.clone()).await? {
        events_by_id.insert(ev.id.clone(), ev);
    }
    if let Some(pr) = &snapshot {
        for ev in &pr.timeline {
            events_by_id.insert(ev.id.clone(), ev.clone());
        }
    }

    let mut timeline: Vec<PrEvent> = events_by_id.into_values().collect();
    timeline.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));

    if timeline.is_empty() && snapshot.is_none() {
        return Err(FlowError::Runtime(format!(
            "no history found for {}",
            request.pr_key.slug()
        )));
    }

    let summary = compute_history_summary(snapshot.as_ref(), &timeline, &request.calendar, now);
    let entries = condense_history_entries(&timeline, &request.calendar);
    let title = snapshot.as_ref().map(|p| clean_single_line(&p.title));

    Ok(HistoryReport {
        pr_key: request.pr_key,
        title,
        entries,
        summary,
        from_cache,
    })
}

fn compute_history_summary(
    snapshot: Option<&PullRequest>,
    timeline: &[PrEvent],
    calendar: &WorkingCalendar,
    now: Timestamp,
) -> HistorySummary {
    let rounds = snapshot.map_or_else(
        || count_rounds_from_events_only(timeline),
        |pr| {
            let mut combined = pr.clone();
            combined.timeline = timeline.to_vec();
            count_rounds(&combined)
        },
    );

    let points = snapshot.and_then(review_progress);

    let (mut approvals, mut approval_resets) = count_approvals_and_resets(timeline);
    if let Some(pr) = snapshot {
        if approvals == 0 {
            let from_reviews = pr
                .reviews
                .iter()
                .filter(|r| {
                    !r.author.eq_ignore_ascii_case(&pr.author)
                        && r.verdict == ReviewVerdict::Approved
                })
                .count();
            approvals = u32::try_from(from_reviews).unwrap_or(u32::MAX);
        }
        if approval_resets == 0 && timeline.is_empty() {
            let dismissed = pr
                .reviews
                .iter()
                .filter(|r| {
                    !r.author.eq_ignore_ascii_case(&pr.author)
                        && r.verdict == ReviewVerdict::Dismissed
                })
                .count();
            approval_resets = u32::try_from(dismissed).unwrap_or(u32::MAX);
        }
    }

    let (elapsed_working_secs, elapsed_is_open) = snapshot.map_or((None, false), |pr| {
        let Some(start) = pr
            .ready_at
            .or_else(|| (pr.state != PrLifecycleState::Draft).then_some(pr.created_at))
        else {
            return (None, false);
        };
        match pr.state {
            PrLifecycleState::Merged => {
                let end = pr.merged_at.or_else(|| {
                    timeline
                        .iter()
                        .rev()
                        .find(|ev| matches!(ev.kind, PrEventKind::Merged { .. }))
                        .map(|ev| ev.at)
                });
                (
                    end.map(|at| calendar.working_seconds_between(start, at)),
                    false,
                )
            }
            PrLifecycleState::Closed => {
                // Only compute elapsed working time when an explicit closing timestamp was observed;
                // never accrue closed PR time up to `now`.
                let end = timeline
                    .iter()
                    .rev()
                    .find(|ev| matches!(ev.kind, PrEventKind::Closed))
                    .map(|ev| ev.at);
                (
                    end.map(|at| calendar.working_seconds_between(start, at)),
                    false,
                )
            }
            PrLifecycleState::Open | PrLifecycleState::Draft => {
                (Some(calendar.working_seconds_between(start, now)), true)
            }
        }
    });

    HistorySummary {
        rounds,
        points,
        approvals,
        approval_resets,
        elapsed_working_secs,
        elapsed_is_open,
    }
}

fn count_rounds_from_events_only(timeline: &[PrEvent]) -> u32 {
    let mut awaiting_fix = false;
    let mut rounds = 0u32;
    for ev in timeline {
        match &ev.kind {
            PrEventKind::ReviewSubmitted {
                verdict,
                points_raised,
                ..
            } if *verdict == ReviewVerdict::ChangesRequested || *points_raised > 0 => {
                awaiting_fix = true;
            }
            PrEventKind::CommentAdded { .. } => {
                awaiting_fix = true;
            }
            PrEventKind::CommitPushed { .. } if awaiting_fix => {
                rounds = rounds.saturating_add(1);
                awaiting_fix = false;
            }
            _ => {}
        }
    }
    rounds
}

fn count_approvals_and_resets(timeline: &[PrEvent]) -> (u32, u32) {
    let mut approvals = 0u32;
    let mut resets = 0u32;

    for ev in timeline {
        match &ev.kind {
            PrEventKind::ReviewSubmitted {
                verdict: ReviewVerdict::Approved,
                ..
            } => {
                approvals = approvals.saturating_add(1);
            }
            PrEventKind::ReviewDismissed {
                previous_verdict: Some(ReviewVerdict::Approved),
                ..
            } => {
                resets = resets.saturating_add(1);
            }
            _ => {}
        }
    }

    (approvals, resets)
}

fn condense_history_entries(timeline: &[PrEvent], calendar: &WorkingCalendar) -> Vec<HistoryEntry> {
    let condensed = condense_history_events(timeline, calendar.time_zone());
    let mut entries = Vec::new();
    let mut idx = 0usize;

    while idx < condensed.len() {
        let ev = &condensed[idx];
        let dt = calendar.time_zone().to_datetime(ev.at);
        let local_date = format!("{:04}-{:02}-{:02}", dt.year(), dt.month(), dt.day());
        let local_hhmm = format!("{:02}:{:02}", dt.hour(), dt.minute());

        if matches!(ev.kind, PrEventKind::ThreadResolved { .. }) {
            let mut count = 1u32;
            while idx + 1 < condensed.len()
                && matches!(condensed[idx + 1].kind, PrEventKind::ThreadResolved { .. })
            {
                idx += 1;
                count = count.saturating_add(1);
            }
            let summary = if count == 1 {
                "Resolved 1 point".to_owned()
            } else {
                format!("Resolved {count} points")
            };
            entries.push(HistoryEntry {
                local_date,
                local_hhmm,
                summary,
            });
            idx += 1;
            continue;
        }

        let summary = format_timeline_event_kind(&ev.kind);
        entries.push(HistoryEntry {
            local_date,
            local_hhmm,
            summary,
        });
        idx += 1;
    }

    entries
}

fn format_timeline_event_kind(kind: &PrEventKind) -> String {
    match kind {
        PrEventKind::CommitPushed { sha, author } => {
            let short = short_sha(sha);
            let clean_author = clean_single_line(author);
            if clean_author.is_empty() {
                format!("Pushed {short}")
            } else {
                format!("{clean_author} pushed {short}")
            }
        }
        PrEventKind::ReviewSubmitted {
            author,
            verdict,
            points_raised,
            ..
        } => {
            let clean_author = clean_single_line(author);
            if *verdict == ReviewVerdict::Commented && *points_raised > 0 {
                let unit = if *points_raised == 1 {
                    "comment"
                } else {
                    "comments"
                };
                return if clean_author.is_empty() {
                    format!("Left {points_raised} {unit}")
                } else {
                    format!("{clean_author} left {points_raised} {unit}")
                };
            }
            let base = match verdict {
                ReviewVerdict::Approved => format!("Approved by {clean_author}"),
                ReviewVerdict::ChangesRequested => {
                    format!("Changes requested by {clean_author}")
                }
                ReviewVerdict::Dismissed => format!("Review dismissed ({clean_author})"),
                ReviewVerdict::Commented => format!("Reviewed by {clean_author}"),
            };
            if *points_raised > 0 {
                let unit = if *points_raised == 1 {
                    "point"
                } else {
                    "points"
                };
                format!("{base} ({points_raised} {unit})")
            } else {
                base
            }
        }
        PrEventKind::ReviewDismissed {
            reviewer,
            dismissed_by,
            ..
        } => {
            let clean_rev = reviewer
                .as_deref()
                .map(clean_single_line)
                .filter(|s| !s.is_empty());
            let clean_by = dismissed_by
                .as_deref()
                .map(clean_single_line)
                .filter(|s| !s.is_empty());
            match (clean_rev, clean_by) {
                (Some(rev), Some(by)) => format!("Review by {rev} dismissed by {by}"),
                (Some(rev), None) => format!("Review dismissed ({rev})"),
                (None, Some(by)) => format!("Review dismissed by {by}"),
                (None, None) => "Review dismissed".to_owned(),
            }
        }
        PrEventKind::CommentAdded { author, .. } => {
            format!("Commented by {}", clean_single_line(author))
        }
        PrEventKind::ReviewRequested { target } => match target {
            ReviewTarget::User { login } => {
                format!("Review requested from {}", clean_single_line(login))
            }
            ReviewTarget::Team { team_slug } => {
                format!(
                    "Team review requested from {}",
                    clean_single_line(team_slug)
                )
            }
        },
        PrEventKind::ThreadResolved { .. } => "Resolved 1 point".to_owned(),
        PrEventKind::MarkedReadyForReview => "Marked ready for review".to_owned(),
        PrEventKind::ConvertedToDraft => "Converted to draft".to_owned(),
        PrEventKind::Merged { by } => match by.as_deref().map(clean_single_line) {
            Some(actor) if !actor.is_empty() => format!("Merged by {actor}"),
            _ => "Merged".to_owned(),
        },
        PrEventKind::Closed => "Closed".to_owned(),
        PrEventKind::Reopened => "Reopened".to_owned(),
    }
}

/// Formats a [`HistoryReport`] into condensed local-time plain-English lines and observed counts.
pub fn format_history_report(report: &HistoryReport) -> String {
    let mut out = String::new();
    match &report.title {
        Some(title) if !title.is_empty() => {
            let _ = writeln!(
                out,
                "History for {} \u{00B7} {}",
                report.pr_key.slug(),
                clean_single_line(title)
            );
        }
        _ => {
            let _ = writeln!(out, "History for {}", report.pr_key.slug());
        }
    }
    if report.from_cache {
        let _ = writeln!(out, "Notice: Showing saved local history.");
    }

    if report.entries.is_empty() {
        let _ = writeln!(out, "No timeline events recorded.");
    } else {
        let mut last_date: Option<&str> = None;
        for entry in &report.entries {
            if last_date != Some(entry.local_date.as_str()) {
                let _ = writeln!(out, "{}", entry.local_date);
                last_date = Some(entry.local_date.as_str());
            }
            let _ = writeln!(
                out,
                "  {}  {}",
                entry.local_hhmm,
                clean_single_line(&entry.summary)
            );
        }
    }

    let _ = writeln!(out, "Observed summary:");
    let _ = writeln!(out, "  Rounds: {}", report.summary.rounds);
    if let Some(points) = report.summary.points {
        let _ = writeln!(
            out,
            "  Points: {}/{} resolved",
            points.resolved, points.total
        );
    }
    let _ = writeln!(out, "  Approvals: {}", report.summary.approvals);
    let _ = writeln!(out, "  Resets: {}", report.summary.approval_resets);
    match report.summary.elapsed_working_secs {
        Some(elapsed) if report.summary.elapsed_is_open => {
            let _ = writeln!(
                out,
                "  Elapsed working time: {} (open)",
                format_duration_words(elapsed)
            );
        }
        Some(elapsed) => {
            let _ = writeln!(
                out,
                "  Elapsed working time: {}",
                format_duration_words(elapsed)
            );
        }
        None => {
            let _ = writeln!(out, "  Elapsed working time: unknown");
        }
    }

    out
}

// ---------------------------------------------------------------------------
// 4. riposte ask (--text-file and --settled)
// ---------------------------------------------------------------------------

/// Validated, sanitized question parsed from `--text-file`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedQuestionInput {
    /// Cleaned single-line question prompt.
    pub prompt: String,
    /// Optional cleaned multiline context.
    pub context: Option<String>,
    /// Ordered options (`2..=4`), each with unique stable ID and non-empty label.
    pub options: Vec<QuestionOption>,
    /// Optional cleaned note about independent work continuing meanwhile.
    pub independent_work: Option<String>,
}

/// Input options for [`run_ask`].
#[derive(Debug, Clone)]
pub struct AskRequest {
    /// Pull request the question belongs to.
    pub pr_key: PrKey,
    /// Role executing the workflow.
    pub role: Role,
    /// Parsed question payload.
    pub input: ParsedQuestionInput,
    /// Provider and session identity from flags/environment.
    pub session_ctx: SessionContext,
}

/// Input options for [`run_ask_settled`].
#[derive(Debug, Clone)]
pub struct AskSettledRequest {
    /// Pull request the question belongs to.
    pub pr_key: PrKey,
    /// Opaque question identifier to settle.
    pub question_id: String,
    /// Optional role hint for session linking.
    pub role: Option<Role>,
    /// Provider and session identity from flags/environment.
    pub session_ctx: SessionContext,
}

/// Reads and parses a UTF-8 `riposte ask --text-file <path>` document.
///
/// # Errors
/// Returns [`FlowError::InvalidInput`] (exit code `2`) if the file cannot be read as valid UTF-8
/// or fails structured validation (`prompt` non-empty, `2..=4` options with unique IDs).
pub fn parse_question_file(path: &Path) -> Result<ParsedQuestionInput, FlowError> {
    let raw = fs::read_to_string(path).map_err(|err| {
        FlowError::InvalidInput(format!(
            "could not read question file {}: {}",
            clean_single_line(&path.to_string_lossy()),
            clean_single_line(&err.to_string())
        ))
    })?;
    parse_question_input(&raw)
}

/// Parses a structured UTF-8 question document in either TOML or Markdown/key-value format.
///
/// # Errors
/// Returns [`FlowError::InvalidInput`] (exit code `2`) on empty prompt, `< 2` or `> 4` options,
/// duplicate option IDs, multiple recommended markers, or malformed structure.
pub fn parse_question_input(raw: &str) -> Result<ParsedQuestionInput, FlowError> {
    if let Ok(doc) = raw.parse::<Document<String>>()
        && (doc.contains_key("prompt") || doc.contains_key("option") || doc.contains_key("options"))
    {
        return parse_question_toml(&doc);
    }
    parse_question_markdown(raw)
}

fn parse_question_toml(doc: &Document<String>) -> Result<ParsedQuestionInput, FlowError> {
    for (key, _) in doc.iter() {
        if !matches!(
            key,
            "prompt" | "context" | "independent_work" | "option" | "options"
        ) {
            return Err(FlowError::InvalidInput(format!(
                "unknown field {:?} in question file",
                clean_single_line(key)
            )));
        }
    }

    let prompt = doc
        .get("prompt")
        .and_then(Item::as_str)
        .map_or_default(clean_single_line);

    let context = match doc.get("context") {
        None => None,
        Some(item) => {
            let text = item.as_str().ok_or_else(|| {
                FlowError::InvalidInput("question \"context\" must be a string".to_owned())
            })?;
            let cleaned = clean_multiline(text);
            (!clean_single_line(&cleaned).is_empty()).then_some(cleaned)
        }
    };

    let independent_work = match doc.get("independent_work") {
        None => None,
        Some(item) => {
            let text = item.as_str().ok_or_else(|| {
                FlowError::InvalidInput("question \"independent_work\" must be a string".to_owned())
            })?;
            let cleaned = clean_single_line(text);
            (!cleaned.is_empty()).then_some(cleaned)
        }
    };

    let options_item = doc.get("option").or_else(|| doc.get("options"));
    let mut options = Vec::new();
    if let Some(item) = options_item {
        let array = item.as_array_of_tables().ok_or_else(|| {
            FlowError::InvalidInput(
                "question options must be defined as [[option]] tables".to_owned(),
            )
        })?;
        for (idx, table) in array.iter().enumerate() {
            options.push(parse_toml_question_option(table, idx)?);
        }
    }

    validate_question_parts(prompt, context, options, independent_work)
}

fn parse_toml_question_option(
    table: &dyn TableLike,
    idx: usize,
) -> Result<QuestionOption, FlowError> {
    for (key, _) in table.iter() {
        if !matches!(key, "id" | "label" | "explanation" | "recommended") {
            return Err(FlowError::InvalidInput(format!(
                "unknown field {:?} in question option {}",
                clean_single_line(key),
                idx + 1
            )));
        }
    }
    let id = match table.get("id") {
        Some(item) => clean_single_line(item.as_str().ok_or_else(|| {
            FlowError::InvalidInput(format!("option {} \"id\" must be a string", idx + 1))
        })?),
        None => format!("opt-{}", idx + 1),
    };
    let label = table
        .get("label")
        .and_then(Item::as_str)
        .map_or_default(clean_single_line);
    let explanation = match table.get("explanation") {
        None => None,
        Some(item) => {
            let raw = item.as_str().ok_or_else(|| {
                FlowError::InvalidInput(format!(
                    "option {} \"explanation\" must be a string",
                    idx + 1
                ))
            })?;
            let cleaned = clean_single_line(raw);
            (!cleaned.is_empty()).then_some(cleaned)
        }
    };
    let recommended = match table.get("recommended") {
        None => false,
        Some(item) => item.as_bool().ok_or_else(|| {
            FlowError::InvalidInput(format!(
                "option {} \"recommended\" must be a boolean",
                idx + 1
            ))
        })?,
    };
    Ok(QuestionOption {
        id,
        label,
        explanation,
        recommended,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AskMdSection {
    None,
    Context,
    Options,
}

fn parse_question_markdown(raw: &str) -> Result<ParsedQuestionInput, FlowError> {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut prompt = String::new();
    let mut context_lines: Vec<String> = Vec::new();
    let mut independent_work: Option<String> = None;
    let mut options: Vec<QuestionOption> = Vec::new();
    let mut section = AskMdSection::None;

    for line in normalized.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();

        if let Some(rest) = strip_key_prefix(trimmed, "prompt:") {
            prompt = clean_single_line(rest);
            section = AskMdSection::None;
            continue;
        }
        if let Some(rest) = strip_key_prefix(trimmed, "independent-work:")
            .or_else(|| strip_key_prefix(trimmed, "independent_work:"))
            .or_else(|| strip_key_prefix(trimmed, "independent work:"))
        {
            let cleaned = clean_single_line(rest);
            if !cleaned.is_empty() {
                independent_work = Some(cleaned);
            }
            section = AskMdSection::None;
            continue;
        }
        if let Some(rest) = strip_key_prefix(trimmed, "context:") {
            section = AskMdSection::Context;
            if !rest.trim().is_empty() {
                context_lines.push(rest.trim().to_owned());
            }
            continue;
        }
        if lower == "## context" || lower == "# context" {
            section = AskMdSection::Context;
            continue;
        }
        if lower == "options:" || lower == "## options" || lower == "# options" {
            section = AskMdSection::Options;
            continue;
        }

        match section {
            AskMdSection::Context => {
                context_lines.push(line.to_owned());
            }
            AskMdSection::Options => {
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(item_text) = strip_list_bullet(trimmed) {
                    let opt = parse_markdown_option_line(item_text, options.len());
                    options.push(opt);
                } else if (line.starts_with("  ") || line.starts_with('\t'))
                    && let Some(last) = options.last_mut()
                {
                    let extra = clean_single_line(trimmed);
                    if !extra.is_empty() {
                        match &mut last.explanation {
                            Some(existing) => {
                                existing.push(' ');
                                existing.push_str(&extra);
                            }
                            None => last.explanation = Some(extra),
                        }
                    }
                }
            }
            AskMdSection::None => {}
        }
    }

    let raw_context = context_lines.join("\n");
    let cleaned_context = clean_multiline(raw_context.trim());
    let context = (!clean_single_line(&cleaned_context).is_empty()).then_some(cleaned_context);

    validate_question_parts(prompt, context, options, independent_work)
}

fn parse_markdown_option_line(raw: &str, idx: usize) -> QuestionOption {
    let mut text = raw.trim();
    let mut recommended = false;

    for marker in ["[recommended]", "(recommended)", "*"] {
        if let Some(rest) = strip_ascii_prefix_case_insensitive(text, marker) {
            recommended = true;
            text = rest.trim();
        }
    }

    let (main_part, explanation) = split_option_explanation(text);
    let mut main_trimmed = main_part.trim();
    for suffix in ["(recommended)", "[recommended]"] {
        if let Some(before) = strip_ascii_suffix_case_insensitive(main_trimmed, suffix) {
            recommended = true;
            main_trimmed = before.trim();
        }
    }

    let (id, label) = if let Some((left, right)) = main_trimmed.split_once(':') {
        let candidate_id = clean_single_line(left);
        let candidate_label = clean_single_line(right);
        if !candidate_id.is_empty() && !candidate_id.contains(' ') && !candidate_label.is_empty() {
            (candidate_id, candidate_label)
        } else {
            (format!("opt-{}", idx + 1), clean_single_line(main_trimmed))
        }
    } else {
        (format!("opt-{}", idx + 1), clean_single_line(main_trimmed))
    };

    QuestionOption {
        id,
        label,
        explanation: explanation.map(clean_single_line).filter(|s| !s.is_empty()),
        recommended,
    }
}

fn split_option_explanation(text: &str) -> (&str, Option<&str>) {
    for sep in [" \u{2014} ", " -- ", " | "] {
        if let Some((left, right)) = text.split_once(sep) {
            return (left, Some(right));
        }
    }
    (text, None)
}

fn validate_question_parts(
    prompt: String,
    context: Option<String>,
    options: Vec<QuestionOption>,
    independent_work: Option<String>,
) -> Result<ParsedQuestionInput, FlowError> {
    if prompt.is_empty() {
        return Err(FlowError::InvalidInput(
            "question prompt cannot be empty".to_owned(),
        ));
    }
    if options.len() < MIN_ASK_OPTIONS || options.len() > MAX_ASK_OPTIONS {
        return Err(FlowError::InvalidInput(format!(
            "question must provide between {MIN_ASK_OPTIONS} and {MAX_ASK_OPTIONS} options (found {})",
            options.len()
        )));
    }

    let mut seen_ids = BTreeSet::new();
    let mut recommended_count = 0usize;
    for (idx, opt) in options.iter().enumerate() {
        if opt.id.is_empty() {
            return Err(FlowError::InvalidInput(format!(
                "question option {} has an empty id",
                idx + 1
            )));
        }
        if !seen_ids.insert(opt.id.clone()) {
            return Err(FlowError::InvalidInput(format!(
                "duplicate question option id {:?}",
                opt.id
            )));
        }
        if opt.label.is_empty() {
            return Err(FlowError::InvalidInput(format!(
                "question option {:?} has an empty label",
                opt.id
            )));
        }
        if opt.recommended {
            recommended_count += 1;
        }
    }
    if recommended_count > 1 {
        return Err(FlowError::InvalidInput(
            "at most one question option may be marked recommended".to_owned(),
        ));
    }

    Ok(ParsedQuestionInput {
        prompt,
        context,
        options,
        independent_work,
    })
}

/// Registers a versioned non-blocking agent question (`riposte ask --text-file`) in SQLite,
/// replacing any prior open question for that session with a higher revision, and returns immediately.
///
/// # Errors
/// Returns [`FlowError::Store`] if persistence fails.
pub async fn run_ask(
    store: &StoreHandle,
    clock: &dyn Clock,
    request: AskRequest,
) -> Result<QuestionRecord, FlowError> {
    let now = clock.now();
    let session = link_or_update_session(
        store,
        &request.pr_key,
        request.role,
        &request.session_ctx,
        false,
        now,
    )
    .await?;

    let question = QuestionRecord {
        id: generate_opaque_id("q", now),
        revision: 1,
        session_id: session.session_id,
        pr_key: request.pr_key,
        state: QuestionState::Open,
        prompt: request.input.prompt,
        context: request.input.context,
        options: request.input.options,
        independent_work: request.input.independent_work,
        answer: None,
        created_at: now,
    };

    let saved = store.upsert_question_replacing_open(question, now).await?;
    Ok(saved)
}

/// Settles an open or answered question (`riposte ask <pr> --settled <id>`), rejecting unknown
/// identifiers or questions belonging to another pull request cleanly.
///
/// # Errors
/// Returns [`FlowError::InvalidInput`] on empty question ID, [`FlowError::Runtime`] when unknown
/// or owned by another PR, or [`FlowError::Store`] on SQLite failure.
pub async fn run_ask_settled(
    store: &StoreHandle,
    clock: &dyn Clock,
    request: AskSettledRequest,
) -> Result<QuestionRecord, FlowError> {
    let cleaned_id = clean_single_line(&request.question_id);
    if cleaned_id.is_empty() {
        return Err(FlowError::InvalidInput(
            "--settled requires a non-empty question ID".to_owned(),
        ));
    }

    let now = clock.now();
    let existing_role = store
        .load_sessions()
        .await?
        .into_iter()
        .find(|s| s.pr_key == request.pr_key)
        .map(|s| s.role);
    let _ = link_or_update_session(
        store,
        &request.pr_key,
        request.role.or(existing_role).unwrap_or(Role::Reviewer),
        &request.session_ctx,
        false,
        now,
    )
    .await?;

    match store
        .settle_question(cleaned_id.clone(), request.pr_key.clone(), now)
        .await?
    {
        SettleQuestionOutcome::Settled(record) | SettleQuestionOutcome::AlreadySettled(record) => {
            Ok(*record)
        }
        SettleQuestionOutcome::NotFound => Err(FlowError::Runtime(format!(
            "question {cleaned_id:?} was not found"
        ))),
        SettleQuestionOutcome::PrMismatch => Err(FlowError::Runtime(format!(
            "question {cleaned_id:?} does not belong to {}",
            request.pr_key.slug()
        ))),
    }
}

// ---------------------------------------------------------------------------
// 5. Backend Hold-Revision Verification (#7 & #13/#19 handoff)
// ---------------------------------------------------------------------------

/// Outcome of a read-only GitHub PR fetch fed into [`verify_hold_revision`].
#[derive(Debug, Clone)]
pub enum HoldReadResult {
    /// Fresh sanitized PR detail returned from GitHub (`None` if the PR vanished).
    Detail(Option<Box<PullRequest>>),
    /// Connectivity failure prevented reading fresh state.
    Offline,
    /// Refresh was deferred or not yet completed (cache still catching up).
    Deferred,
}

/// Timestamped, SQLite-sequenced observation passed into [`verify_hold_revision`].
#[derive(Debug, Clone)]
pub struct HoldReadObservation {
    /// Strictly monotonic SQLite refresh sequence allocated via [`StoreHandle::allocate_refresh_seq`]
    /// before starting the GitHub read.
    pub refresh_seq: u64,
    /// Wall-clock timestamp when this read started (must be post-hold to establish verification).
    pub read_started_at: Timestamp,
    /// `true` if this observation came from a cached snapshot rather than a live post-hold read.
    pub is_cached: bool,
    /// Result of the read-only GitHub fetch.
    pub result: HoldReadResult,
}

/// Result returned by [`verify_hold_revision`] and [`fetch_and_verify_hold_revision`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldVerificationOutcome {
    /// Effective verification state for `(hold.id, hold.revision)`.
    pub verification: HoldVerification,
    /// Readiness evidence captured for `hold.head_sha`, when applicable.
    pub readiness_evidence: Option<HoldReadinessEvidence>,
    /// Canonical readiness fingerprint observed or latched for this verification.
    pub readiness_fingerprint: Option<String>,
    /// `true` if the observation was discarded as out-of-order relative to a newer read.
    pub discarded_out_of_order: bool,
    /// `true` if the SQLite hold row was updated by this call.
    pub persisted: bool,
    /// Latest fresh sanitized `PullRequest` observed (useful for rendering updated state on `STALE`).
    pub observed_pr: Option<PullRequest>,
}

#[derive(Debug, Default)]
struct TrackedRevisionState {
    registered_seq: u64,
    last_applied_seq: u64,
    last_applied_started_at: Option<Timestamp>,
}

/// Concurrency-safe verification coordinator backed by SQLite's monotonic `refresh_seq` sequence.
///
/// Both `riposte hold` and `UiBackend` (`#13`) use this tracker with [`verify_hold_revision`].
/// Authoritative ordering (`refresh_seq > registration_seq` and
/// `refresh_seq > last_accepted_refresh_seq`) is enforced atomically in SQLite inside
/// `BEGIN IMMEDIATE`, so independent processes or trackers sharing one database can never apply
/// pre-registration or out-of-order reads.
#[derive(Debug, Default)]
pub struct HoldVerificationTracker {
    last_seen_seq: AtomicU64,
    revisions: Mutex<HashMap<(String, u64), TrackedRevisionState>>,
}

impl HoldVerificationTracker {
    /// Creates an empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Allocates the next strictly increasing refresh sequence from SQLite BEFORE starting a
    /// GitHub read, keeping cross-process ordering linearizable.
    ///
    /// # Errors
    /// Returns [`StoreError`] if SQLite sequence allocation fails.
    pub async fn allocate_refresh_seq(&self, store: &StoreHandle) -> Result<u64, StoreError> {
        let seq = store.allocate_refresh_seq().await?;
        self.last_seen_seq.fetch_max(seq, Ordering::SeqCst);
        Ok(seq)
    }

    /// Synchronizes the local mirror with a hold's SQLite `registration_seq`.
    pub fn sync_hold_registration(&self, hold_id: &str, revision: u64, registration_seq: u64) {
        self.last_seen_seq
            .fetch_max(registration_seq, Ordering::SeqCst);
        if let Ok(mut guard) = self.revisions.lock() {
            let entry = guard.entry((hold_id.to_owned(), revision)).or_default();
            entry.registered_seq = entry.registered_seq.max(registration_seq);
        }
    }

    fn registered_seq(&self, hold_id: &str, revision: u64) -> u64 {
        self.revisions
            .lock()
            .ok()
            .and_then(|g| {
                g.get(&(hold_id.to_owned(), revision))
                    .map(|s| s.registered_seq)
            })
            .unwrap_or(0)
    }

    fn is_out_of_order(&self, hold_id: &str, revision: u64, obs: &HoldReadObservation) -> bool {
        let Ok(guard) = self.revisions.lock() else {
            return false;
        };
        let Some(state) = guard.get(&(hold_id.to_owned(), revision)) else {
            return false;
        };
        if state.last_applied_seq > 0 && obs.refresh_seq <= state.last_applied_seq {
            return true;
        }
        if let Some(prev_started) = state.last_applied_started_at
            && obs.read_started_at < prev_started
        {
            return true;
        }
        false
    }

    fn record_applied(&self, hold_id: &str, revision: u64, obs: &HoldReadObservation) {
        self.last_seen_seq
            .fetch_max(obs.refresh_seq, Ordering::SeqCst);
        if let Ok(mut guard) = self.revisions.lock() {
            let entry = guard.entry((hold_id.to_owned(), revision)).or_default();
            entry.last_applied_seq = entry.last_applied_seq.max(obs.refresh_seq);
            entry.last_applied_started_at = Some(
                entry
                    .last_applied_started_at
                    .map_or(obs.read_started_at, |prev| prev.max(obs.read_started_at)),
            );
        }
    }
}

/// Verifies a specific `(hold.id, hold.revision)` against a SQLite-sequenced read observation.
///
/// Persists verification, readiness evidence, and latched readiness fingerprint inside
/// `BEGIN IMMEDIATE`. Exported for BOTH `riposte hold` and `UiBackend` (`#13`):
/// - Cached snapshots and reads started before hold registration (`refresh_seq <= registration_seq`
///   or `read_started_at < created_at`) yield [`HoldVerification::CacheLag`].
/// - Out-of-order refresh results (`refresh_seq <= last_accepted_refresh_seq`) are atomically
///   discarded without mutating SQLite, even across independent processes.
/// - Once [`HoldVerification::Superseded`], the revision stays permanently superseded.
/// - [`HoldVerification::Verified`] latches `verified_readiness_fingerprint` on the hold row; any
///   later change to checks, reviews, approval policy, threads, or merge evidence — even after an
///   intervening `Offline` or `MissingEvidence` — transitions the hold permanently to `Superseded`.
///
/// # Errors
/// Returns [`FlowError::Store`] if SQLite reads or updates fail.
pub async fn verify_hold_revision(
    store: &StoreHandle,
    hold: &HoldRecord,
    observation: HoldReadObservation,
    tracker: Option<&HoldVerificationTracker>,
    now: Timestamp,
) -> Result<HoldVerificationOutcome, FlowError> {
    verify_hold_revision_internal(store, hold, observation, tracker, None, &[], now, false).await
}

/// Verifies a specific `(hold.id, hold.revision)` against a SQLite-sequenced read observation
/// using configured `maintainer_repos` for reviewer merge-hold eligibility checks.
///
/// # Errors
/// Returns [`FlowError::Store`] if SQLite reads or updates fail.
pub async fn verify_hold_revision_with_maintainers(
    store: &StoreHandle,
    hold: &HoldRecord,
    observation: HoldReadObservation,
    tracker: Option<&HoldVerificationTracker>,
    maintainer_repos: &[String],
    now: Timestamp,
) -> Result<HoldVerificationOutcome, FlowError> {
    verify_hold_revision_internal(
        store,
        hold,
        observation,
        tracker,
        None,
        maintainer_repos,
        now,
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn verify_hold_revision_internal(
    store: &StoreHandle,
    hold: &HoldRecord,
    observation: HoldReadObservation,
    tracker: Option<&HoldVerificationTracker>,
    role_override: Option<Role>,
    maintainer_repos: &[String],
    now: Timestamp,
    allow_approved_recheck: bool,
) -> Result<HoldVerificationOutcome, FlowError> {
    let stored = store.load_hold_with_meta(hold.id.clone()).await?;
    let Some(current) = stored else {
        return Ok(HoldVerificationOutcome {
            verification: HoldVerification::Superseded {
                reason: StaleReason::PlanChanged,
            },
            readiness_evidence: None,
            readiness_fingerprint: None,
            discarded_out_of_order: false,
            persisted: false,
            observed_pr: None,
        });
    };

    if current.record.revision != hold.revision {
        return Ok(HoldVerificationOutcome {
            verification: HoldVerification::Superseded {
                reason: StaleReason::PlanChanged,
            },
            readiness_evidence: None,
            readiness_fingerprint: None,
            discarded_out_of_order: false,
            persisted: false,
            observed_pr: None,
        });
    }

    if current.record.verification.is_superseded() {
        return Ok(HoldVerificationOutcome {
            verification: current.record.verification,
            readiness_evidence: current.record.readiness_evidence,
            readiness_fingerprint: current.verified_readiness_fingerprint,
            discarded_out_of_order: false,
            persisted: false,
            observed_pr: None,
        });
    }

    let eligible_state = current.record.is_open()
        || (allow_approved_recheck
            && current.record.state == HoldState::Approved
            && current.dispatched_at.is_none());
    if !eligible_state {
        let verification = match &current.record.state {
            HoldState::Stale { reason } => HoldVerification::Superseded {
                reason: reason.clone(),
            },
            _ => current.record.verification,
        };
        return Ok(HoldVerificationOutcome {
            verification,
            readiness_evidence: current.record.readiness_evidence,
            readiness_fingerprint: current.verified_readiness_fingerprint,
            discarded_out_of_order: false,
            persisted: false,
            observed_pr: None,
        });
    }

    // Discard out-of-order refresh results before evaluation (SQLite also enforces atomically).
    let stale_seq = current.last_accepted_refresh_seq > 0
        && observation.refresh_seq <= current.last_accepted_refresh_seq;
    let stale_local = tracker.is_some_and(|tr| {
        tr.is_out_of_order(&current.record.id, current.record.revision, &observation)
    });
    if stale_seq || stale_local {
        return Ok(HoldVerificationOutcome {
            verification: current.record.verification,
            readiness_evidence: current.record.readiness_evidence,
            readiness_fingerprint: current.verified_readiness_fingerprint,
            discarded_out_of_order: true,
            persisted: false,
            observed_pr: None,
        });
    }

    // A cached snapshot or an in-flight read started before hold registration cannot establish
    // Verified or Superseded, even when wall clocks match under frozen test time.
    let reg_barrier = current.registration_seq.max(tracker.map_or(0, |tr| {
        tr.registered_seq(&current.record.id, current.record.revision)
    }));
    let started_before_hold = observation.is_cached
        || observation.read_started_at < current.record.created_at
        || (reg_barrier > 0 && observation.refresh_seq <= reg_barrier);

    if started_before_hold {
        if current.record.verification.can_confirm() {
            return Ok(HoldVerificationOutcome {
                verification: current.record.verification,
                readiness_evidence: current.record.readiness_evidence,
                readiness_fingerprint: current.verified_readiness_fingerprint,
                discarded_out_of_order: true,
                persisted: false,
                observed_pr: None,
            });
        }
        return Ok(HoldVerificationOutcome {
            verification: HoldVerification::CacheLag,
            readiness_evidence: current.record.readiness_evidence,
            readiness_fingerprint: current.verified_readiness_fingerprint,
            discarded_out_of_order: false,
            persisted: false,
            observed_pr: None,
        });
    }

    let effective_role = match role_override {
        Some(role) => Some(role),
        None => store
            .load_session(current.record.session_id.clone())
            .await?
            .map(|s| s.role),
    };
    let evaluated = evaluate_fresh_hold_read(
        &current,
        observation.result.clone(),
        effective_role,
        maintainer_repos,
    )?;

    let apply_outcome = store
        .apply_hold_verification(
            HoldVerificationUpdate {
                hold_id: current.record.id.clone(),
                revision: current.record.revision,
                refresh_seq: observation.refresh_seq,
                verification: evaluated.verification,
                readiness_evidence: evaluated.readiness_evidence,
                fresh_readiness_fingerprint: evaluated.fresh_readiness_fingerprint.clone(),
                allow_approved_recheck,
            },
            now,
        )
        .await?;

    match apply_outcome {
        HoldVerificationUpdateOutcome::Applied(updated) => {
            if let Some(tr) = tracker {
                tr.sync_hold_registration(
                    &updated.record.id,
                    updated.record.revision,
                    updated.registration_seq,
                );
                tr.record_applied(&updated.record.id, updated.record.revision, &observation);
            }
            Ok(HoldVerificationOutcome {
                verification: updated.record.verification,
                readiness_evidence: updated.record.readiness_evidence,
                readiness_fingerprint: evaluated
                    .fresh_readiness_fingerprint
                    .or(updated.verified_readiness_fingerprint),
                discarded_out_of_order: false,
                persisted: true,
                observed_pr: evaluated.observed_pr,
            })
        }
        HoldVerificationUpdateOutcome::PreRegistration(stored_now) => {
            if stored_now.record.verification.can_confirm() {
                Ok(HoldVerificationOutcome {
                    verification: stored_now.record.verification,
                    readiness_evidence: stored_now.record.readiness_evidence,
                    readiness_fingerprint: stored_now.verified_readiness_fingerprint,
                    discarded_out_of_order: true,
                    persisted: false,
                    observed_pr: None,
                })
            } else {
                Ok(HoldVerificationOutcome {
                    verification: HoldVerification::CacheLag,
                    readiness_evidence: stored_now.record.readiness_evidence,
                    readiness_fingerprint: stored_now.verified_readiness_fingerprint,
                    discarded_out_of_order: false,
                    persisted: false,
                    observed_pr: None,
                })
            }
        }
        HoldVerificationUpdateOutcome::OutOfOrder(stored_now) => Ok(HoldVerificationOutcome {
            verification: stored_now.record.verification,
            readiness_evidence: stored_now.record.readiness_evidence,
            readiness_fingerprint: stored_now.verified_readiness_fingerprint,
            discarded_out_of_order: true,
            persisted: false,
            observed_pr: None,
        }),
        HoldVerificationUpdateOutcome::AlreadySuperseded(stored_now) => {
            Ok(HoldVerificationOutcome {
                verification: stored_now.record.verification,
                readiness_evidence: stored_now.record.readiness_evidence,
                readiness_fingerprint: stored_now.verified_readiness_fingerprint,
                discarded_out_of_order: false,
                persisted: false,
                observed_pr: evaluated.observed_pr,
            })
        }
        HoldVerificationUpdateOutcome::NotEligible(stored_opt) => {
            let verification = match stored_opt.as_deref() {
                Some(s) if s.record.revision != hold.revision => HoldVerification::Superseded {
                    reason: StaleReason::PlanChanged,
                },
                Some(s) => match &s.record.state {
                    HoldState::Stale { reason } => HoldVerification::Superseded {
                        reason: reason.clone(),
                    },
                    _ => s.record.verification.clone(),
                },
                None => HoldVerification::Superseded {
                    reason: StaleReason::PlanChanged,
                },
            };
            Ok(HoldVerificationOutcome {
                verification,
                readiness_evidence: stored_opt
                    .as_ref()
                    .and_then(|s| s.record.readiness_evidence.clone()),
                readiness_fingerprint: stored_opt.and_then(|s| s.verified_readiness_fingerprint),
                discarded_out_of_order: false,
                persisted: false,
                observed_pr: evaluated.observed_pr,
            })
        }
    }
}

struct EvaluatedHoldRead {
    verification: HoldVerification,
    readiness_evidence: Option<HoldReadinessEvidence>,
    fresh_readiness_fingerprint: Option<String>,
    observed_pr: Option<PullRequest>,
}

fn evaluate_fresh_hold_read(
    stored: &StoredHold,
    result: HoldReadResult,
    role: Option<Role>,
    maintainer_repos: &[String],
) -> Result<EvaluatedHoldRead, FlowError> {
    match result {
        HoldReadResult::Deferred => Ok(EvaluatedHoldRead {
            verification: HoldVerification::CacheLag,
            readiness_evidence: stored.record.readiness_evidence.clone(),
            fresh_readiness_fingerprint: None,
            observed_pr: None,
        }),
        HoldReadResult::Offline => Ok(EvaluatedHoldRead {
            verification: HoldVerification::Offline,
            readiness_evidence: stored.record.readiness_evidence.clone(),
            fresh_readiness_fingerprint: None,
            observed_pr: None,
        }),
        HoldReadResult::Detail(None) => Ok(EvaluatedHoldRead {
            verification: HoldVerification::Superseded {
                reason: StaleReason::PlanChanged,
            },
            readiness_evidence: stored.record.readiness_evidence.clone(),
            fresh_readiness_fingerprint: None,
            observed_pr: None,
        }),
        HoldReadResult::Detail(Some(pr)) => {
            let (verification, readiness_evidence, fresh_readiness_fingerprint) =
                evaluate_pr_against_hold(stored, &pr, role, maintainer_repos)?;
            Ok(EvaluatedHoldRead {
                verification,
                readiness_evidence,
                fresh_readiness_fingerprint,
                observed_pr: Some(*pr),
            })
        }
    }
}

#[allow(clippy::too_many_lines)]
fn evaluate_pr_against_hold(
    stored: &StoredHold,
    pr: &PullRequest,
    role: Option<Role>,
    maintainer_repos: &[String],
) -> Result<
    (
        HoldVerification,
        Option<HoldReadinessEvidence>,
        Option<String>,
    ),
    FlowError,
> {
    let hold = &stored.record;
    if let Some(early) = check_hold_lifecycle_head_and_base(hold, pr, role, maintainer_repos) {
        return Ok((early, hold.readiness_evidence.clone(), None));
    }

    // Treat any previously Verified revision (including after transient Offline or MissingEvidence)
    // as anchored to its latched readiness baseline.
    let was_ever_verified =
        hold.verification.can_confirm() || stored.verified_readiness_fingerprint.is_some();

    let (mut checks_summary, mut checks_passing, mut checks_pending) =
        match evaluate_hold_checks(hold.action_kind, pr, was_ever_verified) {
            Ok(info) => info,
            Err(ver) => return Ok((ver, hold.readiness_evidence.clone(), None)),
        };

    // Unloaded details or truncated review/thread evidence MUST fail closed as MissingEvidence
    // before evaluating reviews so incomplete thread pages never falsely trigger `ReviewsChanged`.
    if !pr.detail_loaded || pr.reviews_truncated || pr.threads_truncated {
        return Ok((
            HoldVerification::MissingEvidence,
            hold.readiness_evidence.clone(),
            None,
        ));
    }

    let (approvers, unresolved_points) = match evaluate_hold_reviews(hold, pr, was_ever_verified) {
        Ok(pair) => pair,
        Err(ver) => return Ok((ver, hold.readiness_evidence.clone(), None)),
    };

    // Unknown mergeability MUST fail closed as MissingEvidence.
    if pr.mergeability == Mergeability::Unknown {
        return Ok((
            HoldVerification::MissingEvidence,
            hold.readiness_evidence.clone(),
            None,
        ));
    }

    match pr.mergeability {
        Mergeability::Conflicting => {
            return Ok((
                HoldVerification::Superseded {
                    reason: StaleReason::PlanChanged,
                },
                hold.readiness_evidence.clone(),
                None,
            ));
        }
        Mergeability::Behind => {
            // Approving a PR does not merge it; a branch behind base is still reviewable and
            // approvable, whereas Merge and ApproveAndMerge holds must fail closed.
            if hold.action_kind != HoldActionKind::Approve {
                return Ok((
                    HoldVerification::Superseded {
                        reason: StaleReason::PlanChanged,
                    },
                    hold.readiness_evidence.clone(),
                    None,
                ));
            }
        }
        Mergeability::Unstable => match classify_unstable_checks(pr) {
            Some(UnstableChecksState::Pending(pending_names))
                if hold.action_kind == HoldActionKind::Approve =>
            {
                // Approving does not merge; running optional checks with zero failures do not
                // block approval. Once previously verified with passing checks, a regression back
                // to pending is still caught by the latched fingerprint below.
                checks_passing = false;
                if !checks_pending {
                    checks_pending = true;
                    checks_summary = format_running_checks_summary(pending_names.len(), false);
                }
            }
            Some(UnstableChecksState::Pending(_)) if !was_ever_verified => {
                // Optional checks are still in progress with zero failures on a merge hold; wait
                // as missing evidence (matching pending required checks) rather than superseding.
                return Ok((
                    HoldVerification::MissingEvidence,
                    hold.readiness_evidence.clone(),
                    None,
                ));
            }
            _ => {
                return Ok((
                    HoldVerification::Superseded {
                        reason: StaleReason::ChecksChanged,
                    },
                    hold.readiness_evidence.clone(),
                    None,
                ));
            }
        },
        Mergeability::Blocked => {
            // Approve holds never merge (protected branches routinely report BLOCKED while
            // awaiting approvals, CODEOWNERS, or other merge-only rules). Merge and
            // ApproveAndMerge holds fail closed on BLOCKED because GitHub does not prove that a
            // single approval will clear all repository rulesets or branch-protection gates.
            if hold.action_kind != HoldActionKind::Approve {
                return Ok((
                    HoldVerification::Superseded {
                        reason: StaleReason::PlanChanged,
                    },
                    hold.readiness_evidence.clone(),
                    None,
                ));
            }
        }
        Mergeability::Mergeable | Mergeability::Unknown => {}
    }

    let fresh_fp_json = HoldReadinessFingerprint::from_pr(pr)
        .map(|fp| fp.to_canonical_json())
        .transpose()?;

    if let Some(latched_fp) = stored.verified_readiness_fingerprint.as_deref()
        && let Some(reason) = classify_readiness_fingerprint_diff_for_action(
            latched_fp,
            fresh_fp_json.as_deref(),
            hold.action_kind,
        )
    {
        return Ok((
            HoldVerification::Superseded { reason },
            hold.readiness_evidence.clone(),
            fresh_fp_json,
        ));
    }

    if was_ever_verified
        && let Some(prev_ev) = &hold.readiness_evidence
        && prev_ev.checks_summary != checks_summary
    {
        let benign_approve_progress = hold.action_kind == HoldActionKind::Approve
            && prev_ev.checks_pending
            && (checks_passing || checks_pending);
        if !benign_approve_progress {
            return Ok((
                HoldVerification::Superseded {
                    reason: StaleReason::ChecksChanged,
                },
                hold.readiness_evidence.clone(),
                fresh_fp_json,
            ));
        }
    }

    let evidence = HoldReadinessEvidence {
        head_sha: pr.head_sha.clone(),
        checks_summary,
        checks_passing,
        checks_pending,
        approvers,
        unresolved_points,
        mergeable_clean: pr.mergeability == Mergeability::Mergeable,
        mergeability: Some(pr.mergeability),
    };

    let mut candidate = hold.clone();
    candidate.state = HoldState::Open;
    candidate.verification = HoldVerification::Verified;
    candidate.readiness_evidence = Some(evidence.clone());

    if candidate
        .validate_for_go(&hold.id, hold.revision, &hold.session_id, &hold.head_sha)
        .is_ok()
    {
        Ok((HoldVerification::Verified, Some(evidence), fresh_fp_json))
    } else {
        Ok((
            HoldVerification::Superseded {
                reason: StaleReason::PlanChanged,
            },
            Some(evidence),
            fresh_fp_json,
        ))
    }
}

fn check_hold_lifecycle_head_and_base(
    hold: &HoldRecord,
    pr: &PullRequest,
    role: Option<Role>,
    maintainer_repos: &[String],
) -> Option<HoldVerification> {
    if pr.state != PrLifecycleState::Open {
        return Some(HoldVerification::Superseded {
            reason: StaleReason::PlanChanged,
        });
    }
    if !is_valid_full_sha(&pr.head_sha) {
        return Some(HoldVerification::MissingEvidence);
    }
    if pr.head_sha != hold.head_sha {
        return Some(HoldVerification::Superseded {
            reason: StaleReason::NewCommit {
                latest_head_sha: Some(pr.head_sha.clone()),
            },
        });
    }
    if matches!(
        hold.action_kind,
        HoldActionKind::Merge | HoldActionKind::ApproveAndMerge
    ) {
        match role {
            Some(Role::Reviewer) => {
                // Reviewer merge / approve_and_merge holds require maintainer landing ownership
                // AND affirmative merge permission (`Admin`, `Maintain`, or `Write`).
                if !viewer_can_land(pr, Role::Reviewer, maintainer_repos) {
                    return Some(HoldVerification::Superseded {
                        reason: StaleReason::PlanChanged,
                    });
                }
            }
            Some(Role::Author | Role::Lander) | None => {
                if matches!(
                    pr.viewer_permission,
                    Some(ViewerPermission::Read | ViewerPermission::Triage)
                ) {
                    return Some(HoldVerification::Superseded {
                        reason: StaleReason::PlanChanged,
                    });
                }
            }
        }
        if is_stacked_base(pr) {
            return Some(HoldVerification::Superseded {
                reason: StaleReason::PlanChanged,
            });
        }
        if let Some(plan) = &hold.merge_plan
            && pr.base_branch != plan.base_branch
        {
            return Some(HoldVerification::Superseded {
                reason: StaleReason::PlanChanged,
            });
        }
    }
    if pr.mergeability == Mergeability::Conflicting {
        return Some(HoldVerification::Superseded {
            reason: StaleReason::PlanChanged,
        });
    }
    None
}

fn format_running_checks_summary(pending_count: usize, required: bool) -> String {
    let prefix = if required {
        "Required checks running"
    } else {
        "Checks running"
    };
    if pending_count == 0 {
        prefix.to_owned()
    } else {
        format!("{prefix} ({pending_count} pending)")
    }
}

fn evaluate_hold_checks(
    action_kind: HoldActionKind,
    pr: &PullRequest,
    was_verified: bool,
) -> Result<(String, bool, bool), HoldVerification> {
    let Some(checks) = &pr.checks else {
        return Err(HoldVerification::MissingEvidence);
    };
    let required_checks: Vec<&CheckStatus> = checks.iter().filter(|c| c.required).collect();
    if required_checks
        .iter()
        .any(|c| c.conclusion == CheckConclusion::Failing)
    {
        return Err(HoldVerification::Superseded {
            reason: StaleReason::ChecksChanged,
        });
    }
    let pending_required = required_checks
        .iter()
        .filter(|c| c.conclusion == CheckConclusion::Pending)
        .count();
    if pending_required > 0 {
        if action_kind == HoldActionKind::Approve {
            return Ok((
                format_running_checks_summary(pending_required, true),
                false,
                true,
            ));
        }
        return Err(if was_verified {
            HoldVerification::Superseded {
                reason: StaleReason::ChecksChanged,
            }
        } else {
            HoldVerification::MissingEvidence
        });
    }
    if required_checks.is_empty() {
        Ok(("No required checks".to_owned(), true, false))
    } else {
        Ok(("Required checks passing".to_owned(), true, false))
    }
}

fn evaluate_hold_reviews(
    hold: &HoldRecord,
    pr: &PullRequest,
    was_verified: bool,
) -> Result<(Vec<String>, u32), HoldVerification> {
    let (approvers, changes_requested_by) = latest_non_author_review_verdicts(pr);
    let unresolved_points = review_progress(pr).map_or(0, ReviewProgress::unresolved);
    // Merge and ApproveAndMerge require clean review state before merging (including no aggregate
    // GitHub `CHANGES_REQUESTED` decision and zero unresolved threads). Approval-only holds
    // (`/attack`) allow pre-existing open threads and change requests (for example, the reviewer's
    // own threads being resolved upon approval); once verified, `HoldReadinessFingerprint` catches
    // any subsequent review or thread change as `ReviewsChanged`.
    if hold.action_kind != HoldActionKind::Approve
        && (!changes_requested_by.is_empty()
            || pr.review_decision == Some(ReviewDecision::ChangesRequested)
            || unresolved_points > 0)
    {
        return Err(HoldVerification::Superseded {
            reason: StaleReason::ReviewsChanged,
        });
    }
    let approval_count = u32::try_from(approvers.len()).unwrap_or(u32::MAX);
    if hold.action_kind == HoldActionKind::Merge
        && (approval_count < pr.required_approvals || approvers.is_empty())
    {
        return Err(HoldVerification::Superseded {
            reason: StaleReason::ReviewsChanged,
        });
    }
    if hold.action_kind == HoldActionKind::ApproveAndMerge
        && pr.required_approvals.saturating_sub(approval_count) > 1
    {
        return Err(HoldVerification::Superseded {
            reason: StaleReason::ReviewsChanged,
        });
    }
    if was_verified
        && let Some(prev_ev) = &hold.readiness_evidence
        && (prev_ev.approvers != approvers || prev_ev.unresolved_points != unresolved_points)
    {
        return Err(HoldVerification::Superseded {
            reason: StaleReason::ReviewsChanged,
        });
    }
    Ok((approvers, unresolved_points))
}

fn latest_non_author_review_verdicts(pr: &PullRequest) -> (Vec<String>, Vec<String>) {
    let mut latest: BTreeMap<String, (&str, ReviewVerdict, Timestamp)> = BTreeMap::new();
    for review in &pr.reviews {
        if review.author.eq_ignore_ascii_case(&pr.author)
            || review.verdict == ReviewVerdict::Commented
        {
            continue;
        }
        let key = review.author.to_ascii_lowercase();
        let replace = latest
            .get(&key)
            .is_none_or(|(_, _, prev_at)| review.submitted_at >= *prev_at);
        if replace {
            latest.insert(
                key,
                (review.author.as_str(), review.verdict, review.submitted_at),
            );
        }
    }

    let mut approvers = Vec::new();
    let mut changes_requested = Vec::new();
    for (display, verdict, _) in latest.into_values() {
        let cleaned = clean_single_line(display);
        match verdict {
            ReviewVerdict::Approved => approvers.push(cleaned),
            ReviewVerdict::ChangesRequested => changes_requested.push(cleaned),
            ReviewVerdict::Commented | ReviewVerdict::Dismissed => {}
        }
    }
    (approvers, changes_requested)
}

/// Performs a live prioritized read-only GitHub detail fetch for `hold` and runs
/// [`verify_hold_revision`] with a fresh monotonic generation started after registration.
///
/// # Errors
/// Returns [`FlowError::AuthRequired`] (exit 3) on GitHub sign-in failure or [`FlowError::Store`]
/// on SQLite failure. Transient offline errors map cleanly to [`HoldVerification::Offline`].
pub async fn fetch_and_verify_hold_revision(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    hold: &HoldRecord,
    tracker: &HoldVerificationTracker,
) -> Result<HoldVerificationOutcome, FlowError> {
    fetch_and_verify_hold_internal(reader, store, clock, hold, tracker, None, &[], false).await
}

/// Performs a live prioritized read-only GitHub detail fetch for `hold` and runs
/// [`verify_hold_revision_with_maintainers`] using configured `maintainer_repos`.
///
/// # Errors
/// Returns [`FlowError::AuthRequired`] (exit 3) on GitHub sign-in failure or [`FlowError::Store`]
/// on SQLite failure. Transient offline errors map cleanly to [`HoldVerification::Offline`].
pub async fn fetch_and_verify_hold_revision_with_maintainers(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    hold: &HoldRecord,
    tracker: &HoldVerificationTracker,
    maintainer_repos: &[String],
) -> Result<HoldVerificationOutcome, FlowError> {
    fetch_and_verify_hold_internal(
        reader,
        store,
        clock,
        hold,
        tracker,
        None,
        maintainer_repos,
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn fetch_and_verify_hold_internal(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    hold: &HoldRecord,
    tracker: &HoldVerificationTracker,
    role_override: Option<Role>,
    maintainer_repos: &[String],
    allow_approved_recheck: bool,
) -> Result<HoldVerificationOutcome, FlowError> {
    let refresh_seq = tracker.allocate_refresh_seq(store).await?;
    let read_started_at = clock.now();

    let result = match fetch_pr_detail_budgeted(reader, store, clock, &hold.pr_key, true).await {
        Ok(PrDetailFetch::Fetched(pr)) => HoldReadResult::Detail(pr),
        Ok(PrDetailFetch::BudgetDeferred) => HoldReadResult::Deferred,
        Err(FlowError::AuthRequired(msg)) => return Err(FlowError::AuthRequired(msg)),
        Err(FlowError::GitHub(
            GitHubError::Offline(_) | GitHubError::RateLimited { .. } | GitHubError::Program(_),
        )) => HoldReadResult::Offline,
        Err(other) => return Err(other),
    };

    let obs = HoldReadObservation {
        refresh_seq,
        read_started_at,
        is_cached: false,
        result,
    };

    verify_hold_revision_internal(
        store,
        hold,
        obs,
        Some(tracker),
        role_override,
        maintainer_repos,
        clock.now(),
        allow_approved_recheck,
    )
    .await
}

// ---------------------------------------------------------------------------
// 6. riposte hold (plan parsing + wait loop + final GitHub re-verification)
// ---------------------------------------------------------------------------

/// Validated, preview-safe hold plan parsed from `riposte hold --text-file <path>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHoldPlan {
    /// Planned action (`Merge`, `Approve`, or `ApproveAndMerge`).
    pub action_kind: HoldActionKind,
    /// Exact proposed review text lines (distinct from `merge_plan`).
    pub review_lines: Vec<String>,
    /// Exact merge method, destination branch, and summary (distinct from `review_lines`).
    pub merge_plan: Option<MergePlan>,
    /// Optional concise plain-English impact summary.
    pub impact: Option<String>,
}

/// Input options for [`run_hold`].
#[derive(Debug, Clone)]
pub struct HoldRequest {
    /// Target pull request identifier.
    pub pr_key: PrKey,
    /// Role executing the workflow.
    pub role: Role,
    /// Full 40-character lowercase hexadecimal head commit SHA.
    pub head_sha: String,
    /// Parsed, preview-safe hold plan.
    pub plan: ParsedHoldPlan,
    /// Configured `[[repo]]` entries opted into `maintainer = true` (used to verify reviewer
    /// merge-hold eligibility).
    pub maintainer_repos: Vec<String>,
    /// Provider and session identity from flags/environment.
    pub session_ctx: SessionContext,
}

/// Terminal decision outcome produced by [`run_hold`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HoldOutcome {
    /// Final read-only GitHub re-check confirmed exact head SHA and readiness.
    Go {
        /// Verified 40-character lowercase hexadecimal commit SHA.
        head_sha: String,
    },
    /// User deferred the hold with an optional cleaned note.
    NotYet {
        /// Optional user note.
        note: Option<String>,
    },
    /// Hold was invalidated before or during final verification (never emits `GO`).
    Stale {
        /// Invalidation reason.
        reason: StaleReason,
        /// Optional extra detail when final verification failed offline or with missing evidence.
        detail: Option<String>,
        /// Latest sanitized PR state observed, when available.
        updated_pr: Option<Box<PullRequest>>,
    },
    /// Hold ended externally (closed/done).
    Gone {
        /// Optional reason.
        reason: Option<String>,
    },
}

/// Reads and validates a UTF-8 `riposte hold --text-file <path>` plan.
///
/// # Errors
/// Returns [`FlowError::InvalidInput`] (exit code `2`) if the file cannot be read, violates role
/// or action constraints, lacks required review/merge fields, or contains unsafe escape, control,
/// or bidirectional characters that differ from the safe preview.
pub fn parse_hold_plan_file(path: &Path, role: Role) -> Result<ParsedHoldPlan, FlowError> {
    let raw = fs::read_to_string(path).map_err(|err| {
        FlowError::InvalidInput(format!(
            "could not read hold plan file {}: {}",
            clean_single_line(&path.to_string_lossy()),
            clean_single_line(&err.to_string())
        ))
    })?;
    parse_hold_plan_input(&raw, role)
}

/// Parses a structured UTF-8 hold plan (TOML or Markdown/key-value), enforcing strict separation
/// of proposed review lines and merge details and rejecting any text that would differ from the
/// safe preview.
///
/// # Errors
/// Returns [`FlowError::InvalidInput`] (exit code `2`) on any validation or preview-safety error.
pub fn parse_hold_plan_input(raw: &str, role: Role) -> Result<ParsedHoldPlan, FlowError> {
    if let Ok(doc) = raw.parse::<Document<String>>()
        && (doc.contains_key("action")
            || doc.contains_key("review")
            || doc.contains_key("review_lines")
            || doc.contains_key("merge")
            || doc.contains_key("impact"))
    {
        return parse_hold_plan_toml(&doc, role);
    }
    parse_hold_plan_markdown(raw, role)
}

fn ensure_safe_preview_multiline(raw: &str, field_name: &str) -> Result<String, FlowError> {
    // Normalize only explicit CRLF line endings; reject lone CR and every escape/control/BiDi char.
    let crlf_normalized = raw.replace("\r\n", "\n");
    if crlf_normalized.contains('\r') {
        return Err(FlowError::InvalidInput(format!(
            "hold plan {field_name} contains a lone carriage return that differs from the safe preview"
        )));
    }
    let cleaned = clean_multiline(&crlf_normalized);
    if cleaned != crlf_normalized {
        return Err(FlowError::InvalidInput(format!(
            "hold plan {field_name} contains unsafe escape, control, or bidirectional characters that differ from the safe preview"
        )));
    }
    Ok(cleaned)
}

fn ensure_safe_preview_single_line(raw: &str, field_name: &str) -> Result<String, FlowError> {
    // Validate the decoded raw field BEFORE any trimming so trailing `\n`, `\r`, `\t`, C0/C1,
    // BiDi, or escape characters cannot be normalized away prior to comparison.
    if raw.contains('\n') || raw.contains('\r') {
        return Err(FlowError::InvalidInput(format!(
            "hold plan {field_name} must be a single line"
        )));
    }
    let cleaned = clean_multiline(raw);
    if cleaned != raw {
        return Err(FlowError::InvalidInput(format!(
            "hold plan {field_name} contains unsafe escape, control, or bidirectional characters that differ from the safe preview"
        )));
    }
    Ok(cleaned.trim_matches(' ').to_owned())
}

fn parse_action_kind_str(raw: &str) -> Result<HoldActionKind, FlowError> {
    let safe = ensure_safe_preview_single_line(raw, "action")?;
    match safe.to_ascii_lowercase().as_str() {
        "merge" => Ok(HoldActionKind::Merge),
        "approve" => Ok(HoldActionKind::Approve),
        "approve_and_merge" | "approve-and-merge" | "approve and merge" => {
            Ok(HoldActionKind::ApproveAndMerge)
        }
        other => Err(FlowError::InvalidInput(format!(
            "unknown hold action {other:?}; expected merge, approve, or approve_and_merge"
        ))),
    }
}

fn parse_merge_method_str(raw: &str) -> Result<MergeMethod, FlowError> {
    let safe = ensure_safe_preview_single_line(raw, "merge method")?;
    match safe.to_ascii_lowercase().as_str() {
        "merge" => Ok(MergeMethod::Merge),
        "squash" => Ok(MergeMethod::Squash),
        "rebase" => Ok(MergeMethod::Rebase),
        other => Err(FlowError::InvalidInput(format!(
            "unknown merge method {other:?}; expected squash, merge, or rebase"
        ))),
    }
}

const fn default_action_for_role(role: Role) -> HoldActionKind {
    match role {
        Role::Author => HoldActionKind::Merge,
        Role::Reviewer => HoldActionKind::Approve,
        Role::Lander => HoldActionKind::ApproveAndMerge,
    }
}

fn validate_role_action(role: Role, action: HoldActionKind) -> Result<(), FlowError> {
    let allowed = match role {
        Role::Author => action == HoldActionKind::Merge,
        Role::Reviewer | Role::Lander => true,
    };
    if !allowed {
        return Err(FlowError::InvalidInput(format!(
            "hold action {:?} is not permitted for role {}",
            action,
            role.as_str()
        )));
    }
    Ok(())
}

fn parse_hold_plan_toml(doc: &Document<String>, role: Role) -> Result<ParsedHoldPlan, FlowError> {
    for (key, _) in doc.iter() {
        if !matches!(
            key,
            "action" | "review" | "review_lines" | "merge" | "impact"
        ) {
            return Err(FlowError::InvalidInput(format!(
                "unknown field {:?} in hold plan",
                clean_single_line(key)
            )));
        }
    }

    let action_kind = match doc.get("action") {
        Some(item) => {
            let raw = item.as_str().ok_or_else(|| {
                FlowError::InvalidInput("hold plan \"action\" must be a string".to_owned())
            })?;
            parse_action_kind_str(raw)?
        }
        None => default_action_for_role(role),
    };
    validate_role_action(role, action_kind)?;

    let impact = match doc.get("impact") {
        None => None,
        Some(item) => {
            let raw = item.as_str().ok_or_else(|| {
                FlowError::InvalidInput("hold plan \"impact\" must be a string".to_owned())
            })?;
            let safe = ensure_safe_preview_single_line(raw, "impact")?;
            (!safe.is_empty()).then_some(safe)
        }
    };

    if doc.contains_key("review") && doc.contains_key("review_lines") {
        return Err(FlowError::InvalidInput(
            "hold plan cannot specify both \"review\" and \"review_lines\"".to_owned(),
        ));
    }

    let review_lines = if let Some(item) = doc.get("review") {
        let raw = item.as_str().ok_or_else(|| {
            FlowError::InvalidInput("hold plan \"review\" must be a string".to_owned())
        })?;
        let safe = ensure_safe_preview_multiline(raw, "review text")?;
        split_preserved_lines(&safe)
    } else if let Some(item) = doc.get("review_lines") {
        let arr = item.as_array().ok_or_else(|| {
            FlowError::InvalidInput("hold plan \"review_lines\" must be an array".to_owned())
        })?;
        let mut lines = Vec::with_capacity(arr.len());
        for val in arr {
            let raw = val.as_str().ok_or_else(|| {
                FlowError::InvalidInput(
                    "each entry in \"review_lines\" must be a string".to_owned(),
                )
            })?;
            let safe = ensure_safe_preview_multiline(raw, "review text")?;
            lines.extend(split_preserved_lines(&safe));
        }
        lines
    } else {
        Vec::new()
    };

    let merge_plan = match doc.get("merge") {
        None => None,
        Some(item) => {
            let table = item.as_table_like().ok_or_else(|| {
                FlowError::InvalidInput("hold plan \"merge\" must be a table".to_owned())
            })?;
            Some(parse_toml_merge_plan(table)?)
        }
    };

    finalize_hold_plan(action_kind, review_lines, merge_plan, impact)
}

fn parse_toml_merge_plan(table: &dyn TableLike) -> Result<MergePlan, FlowError> {
    for (key, _) in table.iter() {
        if !matches!(key, "method" | "base_branch" | "base" | "summary") {
            return Err(FlowError::InvalidInput(format!(
                "unknown field {:?} in hold [merge] table",
                clean_single_line(key)
            )));
        }
    }
    let method_raw = table.get("method").and_then(Item::as_str).ok_or_else(|| {
        FlowError::InvalidInput(
            "hold [merge] requires \"method\" (squash, merge, or rebase)".to_owned(),
        )
    })?;
    let method = parse_merge_method_str(method_raw)?;

    let base_raw = table
        .get("base_branch")
        .or_else(|| table.get("base"))
        .and_then(Item::as_str)
        .ok_or_else(|| {
            FlowError::InvalidInput("hold [merge] requires \"base_branch\"".to_owned())
        })?;
    let base_branch = ensure_safe_preview_single_line(base_raw, "merge base_branch")?;

    let summary_raw = table.get("summary").and_then(Item::as_str).ok_or_else(|| {
        FlowError::InvalidInput("hold [merge] requires a non-empty \"summary\"".to_owned())
    })?;
    let summary = ensure_safe_preview_multiline(summary_raw, "merge summary")?;
    let summary_trimmed = summary.trim().to_owned();

    Ok(MergePlan {
        method,
        base_branch,
        summary: (!clean_single_line(&summary_trimmed).is_empty()).then_some(summary_trimmed),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoldMdSection {
    None,
    Review,
    MergeSummary,
}

fn parse_hold_plan_markdown(raw: &str, role: Role) -> Result<ParsedHoldPlan, FlowError> {
    // Normalize only explicit CRLF line endings; reject lone CR anywhere in the hold plan.
    let crlf_normalized = raw.replace("\r\n", "\n");
    if crlf_normalized.contains('\r') {
        return Err(FlowError::InvalidInput(
            "hold plan contains a lone carriage return that differs from the safe preview"
                .to_owned(),
        ));
    }

    let mut action_kind: Option<HoldActionKind> = None;
    let mut method: Option<MergeMethod> = None;
    let mut base_branch: Option<String> = None;
    let mut merge_summary_lines: Vec<String> = Vec::new();
    let mut review_raw_lines: Vec<String> = Vec::new();
    let mut impact: Option<String> = None;
    let mut section = HoldMdSection::None;

    for line in crlf_normalized.split('\n') {
        // Strip only leading ASCII spaces when checking headers so trailing controls, escapes,
        // tabs, and BiDi characters remain intact for raw preview validation.
        let header_candidate = line.trim_start_matches(' ');
        let lower_heading = header_candidate.trim_end_matches(' ').to_ascii_lowercase();

        if let Some(rest) = strip_key_prefix(header_candidate, "action:") {
            action_kind = Some(parse_action_kind_str(rest)?);
            section = HoldMdSection::None;
            continue;
        }
        if let Some(rest) = strip_key_prefix(header_candidate, "merge-method:")
            .or_else(|| strip_key_prefix(header_candidate, "merge_method:"))
            .or_else(|| strip_key_prefix(header_candidate, "method:"))
        {
            method = Some(parse_merge_method_str(rest)?);
            section = HoldMdSection::None;
            continue;
        }
        if let Some(rest) = strip_key_prefix(header_candidate, "base-branch:")
            .or_else(|| strip_key_prefix(header_candidate, "base_branch:"))
            .or_else(|| strip_key_prefix(header_candidate, "base:"))
        {
            base_branch = Some(ensure_safe_preview_single_line(rest, "merge base_branch")?);
            section = HoldMdSection::None;
            continue;
        }
        if let Some(rest) = strip_key_prefix(header_candidate, "impact:") {
            let safe = ensure_safe_preview_single_line(rest, "impact")?;
            impact = (!safe.is_empty()).then_some(safe);
            section = HoldMdSection::None;
            continue;
        }
        if let Some(rest) = strip_key_prefix(header_candidate, "merge-summary:")
            .or_else(|| strip_key_prefix(header_candidate, "merge_summary:"))
            .or_else(|| strip_key_prefix(header_candidate, "summary:"))
        {
            section = HoldMdSection::MergeSummary;
            if !rest.trim_matches(' ').is_empty() {
                merge_summary_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_owned());
            }
            continue;
        }
        if lower_heading == "## merge summary" || lower_heading == "# merge summary" {
            section = HoldMdSection::MergeSummary;
            continue;
        }
        if let Some(rest) = strip_key_prefix(header_candidate, "review:") {
            section = HoldMdSection::Review;
            if !rest.trim_matches(' ').is_empty() {
                review_raw_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_owned());
            }
            continue;
        }
        if lower_heading == "## review" || lower_heading == "# review" {
            section = HoldMdSection::Review;
            continue;
        }

        match section {
            HoldMdSection::Review => review_raw_lines.push(line.to_owned()),
            HoldMdSection::MergeSummary => merge_summary_lines.push(line.to_owned()),
            HoldMdSection::None => {}
        }
    }

    let action = action_kind.unwrap_or_else(|| default_action_for_role(role));
    validate_role_action(role, action)?;

    let review_joined = review_raw_lines.join("\n");
    let safe_review = ensure_safe_preview_multiline(&review_joined, "review text")?;
    let review_lines = split_preserved_lines(&safe_review);

    let merge_plan = if method.is_some() || base_branch.is_some() || !merge_summary_lines.is_empty()
    {
        let m = method.ok_or_else(|| {
            FlowError::InvalidInput("hold merge plan requires Merge-Method".to_owned())
        })?;
        let base = base_branch.ok_or_else(|| {
            FlowError::InvalidInput("hold merge plan requires Base-Branch".to_owned())
        })?;
        let summary_joined = merge_summary_lines.join("\n");
        let safe_summary = ensure_safe_preview_multiline(&summary_joined, "merge summary")?;
        let trimmed_summary = safe_summary.trim_matches('\n').trim_matches(' ').to_owned();
        Some(MergePlan {
            method: m,
            base_branch: base,
            summary: (!clean_single_line(&trimmed_summary).is_empty()).then_some(trimmed_summary),
        })
    } else {
        None
    };

    finalize_hold_plan(action, review_lines, merge_plan, impact)
}

fn split_preserved_lines(multiline: &str) -> Vec<String> {
    let trimmed = multiline.trim_matches('\n');
    if trimmed.is_empty() {
        return Vec::new();
    }
    trimmed.split('\n').map(str::to_owned).collect()
}

fn finalize_hold_plan(
    action_kind: HoldActionKind,
    review_lines: Vec<String>,
    merge_plan: Option<MergePlan>,
    impact: Option<String>,
) -> Result<ParsedHoldPlan, FlowError> {
    let has_review = review_lines
        .iter()
        .any(|line| !clean_single_line(line).is_empty());
    let has_complete_merge = merge_plan.as_ref().is_some_and(|plan| {
        !clean_single_line(&plan.base_branch).is_empty()
            && plan
                .summary
                .as_deref()
                .is_some_and(|s| !clean_single_line(s).is_empty())
    });

    match action_kind {
        HoldActionKind::Approve => {
            if !has_review {
                return Err(FlowError::InvalidInput(
                    "approval hold requires non-empty proposed review text".to_owned(),
                ));
            }
            if merge_plan.is_some() {
                return Err(FlowError::InvalidInput(
                    "approval-only hold cannot include a merge plan".to_owned(),
                ));
            }
        }
        HoldActionKind::Merge => {
            if !has_complete_merge {
                return Err(FlowError::InvalidInput(
                    "merge hold requires merge method, base_branch, and non-empty summary"
                        .to_owned(),
                ));
            }
            if has_review {
                return Err(FlowError::InvalidInput(
                    "merge-only hold cannot include approval review text".to_owned(),
                ));
            }
        }
        HoldActionKind::ApproveAndMerge => {
            if !has_review {
                return Err(FlowError::InvalidInput(
                    "combined hold requires non-empty proposed review text".to_owned(),
                ));
            }
            if !has_complete_merge {
                return Err(FlowError::InvalidInput(
                    "combined hold requires merge method, base_branch, and non-empty summary"
                        .to_owned(),
                ));
            }
        }
    }

    Ok(ParsedHoldPlan {
        action_kind,
        review_lines,
        merge_plan,
        impact,
    })
}

type InFlightHoldVerify<'a> =
    Pin<Box<dyn Future<Output = Result<HoldVerificationOutcome, FlowError>> + Send + 'a>>;

/// Executes `riposte hold <pr> --role <role> --head <sha> --text-file <path>`.
///
/// Registers a versioned commit-pinned hold starting in [`HoldVerification::CacheLag`], runs an
/// immediate prioritized post-hold GitHub verification read, emits 30-second hold heartbeats,
/// polls SQLite every 2 seconds for user decisions, re-verifies against GitHub before emitting
/// `GO <40-char-sha>` (turning into `STALE` if anything changed), and marks the hold `Gone` with
/// [`FlowError::Interrupted`] (exit code `130`) on cancellation.
///
/// # Errors
/// Returns [`FlowError::InvalidInput`] on invalid 40-char SHA, [`FlowError::AuthRequired`] (exit
/// 3) on GitHub sign-in error, [`FlowError::Interrupted`] (exit 130) on cancellation, or
/// [`FlowError::Store`] on SQLite failure.
#[allow(clippy::too_many_lines)]
pub async fn run_hold(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    cancel: &CancellationToken,
    request: HoldRequest,
) -> Result<HoldOutcome, FlowError> {
    if !is_valid_full_sha(&request.head_sha) {
        return Err(FlowError::InvalidInput(format!(
            "invalid --head SHA {:?}; expected a full 40-character lowercase hexadecimal commit SHA",
            clean_single_line(&request.head_sha)
        )));
    }
    if cancel.is_cancelled() {
        return Err(FlowError::Interrupted);
    }

    let now = clock.now();
    let session = link_or_update_session(
        store,
        &request.pr_key,
        request.role,
        &request.session_ctx,
        false,
        now,
    )
    .await?;

    let hold_in = HoldRecord {
        id: generate_opaque_id("h", now),
        revision: 1,
        session_id: session.session_id.clone(),
        pr_key: request.pr_key.clone(),
        head_sha: request.head_sha.clone(),
        action_kind: request.plan.action_kind,
        review_lines: request.plan.review_lines.clone(),
        merge_plan: request.plan.merge_plan.clone(),
        impact: request.plan.impact.clone(),
        readiness_evidence: None,
        state: HoldState::Open,
        verification: HoldVerification::CacheLag,
        created_at: now,
        heartbeat_at: Some(now),
    };

    let saved = store.upsert_hold_replacing_open(hold_in, now).await?;
    let tracker = HoldVerificationTracker::new();
    if let Some(meta) = store.load_hold_with_meta(saved.id.clone()).await? {
        tracker.sync_hold_registration(&saved.id, saved.revision, meta.registration_seq);
    }

    let outcome = run_hold_loop(
        reader,
        store,
        clock,
        cancel,
        &saved,
        &tracker,
        &session.session_id,
        request.role,
        &request.maintainer_repos,
    )
    .await;

    if matches!(
        outcome,
        Ok(HoldOutcome::Go { .. } | HoldOutcome::NotYet { .. } | HoldOutcome::Stale { .. })
    ) {
        let _ = store
            .resume_session_working(
                session.session_id.clone(),
                request.pr_key.clone(),
                clock.now(),
            )
            .await;
    }

    outcome
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn run_hold_loop(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    cancel: &CancellationToken,
    saved: &HoldRecord,
    tracker: &HoldVerificationTracker,
    session_id: &str,
    role: Role,
    maintainer_repos: &[String],
) -> Result<HoldOutcome, FlowError> {
    // Launch the immediate prioritized post-hold verification read inside the select! loop so
    // 30 s hold heartbeats, 2 s SQLite decision polling, and SIGINT never block on slow GitHub reads.
    let mut in_flight: Option<InFlightHoldVerify<'_>> =
        Some(Box::pin(fetch_and_verify_hold_internal(
            reader,
            store,
            clock,
            saved,
            tracker,
            Some(role),
            maintainer_repos,
            false,
        )));

    let start_tokio = TokioInstant::now();
    let mut next_heartbeat = start_tokio + HEARTBEAT_INTERVAL;
    let mut next_sqlite = start_tokio + SQLITE_POLL_INTERVAL;
    let mut next_github = start_tokio + HOLD_VERIFY_POLL_INTERVAL;

    loop {
        let has_in_flight = in_flight.is_some();

        tokio::select! {
            biased;

            () = cancel.cancelled() => {
                drop(in_flight);
                let _ = store
                    .mark_hold_gone(
                        saved.id.clone(),
                        saved.revision,
                        Some("Interrupted".to_owned()),
                        clock.now(),
                    )
                    .await;
                return Err(FlowError::Interrupted);
            }

            () = tokio::time::sleep_until(next_heartbeat) => {
                next_heartbeat = TokioInstant::now() + HEARTBEAT_INTERVAL;
                let beat_now = clock.now();
                let _ = store
                    .update_hold_heartbeat(saved.id.clone(), saved.revision, beat_now)
                    .await?;
                let _ = store
                    .update_session_heartbeat(session_id.to_owned(), None, beat_now)
                    .await?;
            }

            () = tokio::time::sleep_until(next_sqlite) => {
                next_sqlite = TokioInstant::now() + SQLITE_POLL_INTERVAL;
                let _ = store.data_version().await?;
                let Some(current) = store.load_hold(saved.id.clone()).await? else {
                    drop(in_flight);
                    return Ok(HoldOutcome::Gone {
                        reason: Some("Hold record removed".to_owned()),
                    });
                };
                if current.revision != saved.revision {
                    drop(in_flight);
                    return Ok(HoldOutcome::Stale {
                        reason: StaleReason::PlanChanged,
                        detail: None,
                        updated_pr: None,
                    });
                }

                match current.state {
                    HoldState::Open => {
                        if let HoldVerification::Superseded { reason } = current.verification {
                            drop(in_flight);
                            let _ = store
                                .mark_hold_stale(
                                    saved.id.clone(),
                                    saved.revision,
                                    reason.clone(),
                                    clock.now(),
                                )
                                .await?;
                            return Ok(HoldOutcome::Stale {
                                reason,
                                detail: None,
                                updated_pr: None,
                            });
                        }
                    }
                    HoldState::Deferred { note } => {
                        drop(in_flight);
                        return Ok(HoldOutcome::NotYet { note });
                    }
                    HoldState::Stale { reason } => {
                        drop(in_flight);
                        return Ok(HoldOutcome::Stale {
                            reason,
                            detail: None,
                            updated_pr: None,
                        });
                    }
                    HoldState::Gone { reason } => {
                        drop(in_flight);
                        return Ok(HoldOutcome::Gone { reason });
                    }
                    HoldState::Approved => {
                        drop(in_flight);
                        return perform_final_go_recheck(
                            reader,
                            store,
                            clock,
                            cancel,
                            saved,
                            tracker,
                            session_id,
                            role,
                            maintainer_repos,
                        )
                        .await;
                    }
                }
            }

            ver_res = poll_optional_future(&mut in_flight), if has_in_flight => {
                in_flight = None;
                let outcome = match ver_res {
                    Ok(out) => out,
                    Err(FlowError::AuthRequired(msg)) => {
                        let _ = store
                            .mark_hold_gone(
                                saved.id.clone(),
                                saved.revision,
                                Some("GitHub sign-in required".to_owned()),
                                clock.now(),
                            )
                            .await;
                        return Err(FlowError::AuthRequired(msg));
                    }
                    Err(other) => {
                        let _ = store
                            .mark_hold_gone(
                                saved.id.clone(),
                                saved.revision,
                                Some(clean_single_line(&other.to_string())),
                                clock.now(),
                            )
                            .await;
                        return Err(other);
                    }
                };

                if let HoldVerification::Superseded { reason } = outcome.verification {
                    let _ = store
                        .mark_hold_stale(
                            saved.id.clone(),
                            saved.revision,
                            reason.clone(),
                            clock.now(),
                        )
                        .await?;
                    return Ok(HoldOutcome::Stale {
                        reason,
                        detail: None,
                        updated_pr: outcome.observed_pr.map(Box::new),
                    });
                }
            }

            () = tokio::time::sleep_until(next_github) => {
                next_github = TokioInstant::now() + HOLD_VERIFY_POLL_INTERVAL;
                if in_flight.is_none() {
                    in_flight = Some(Box::pin(fetch_and_verify_hold_internal(
                        reader,
                        store,
                        clock,
                        saved,
                        tracker,
                        Some(role),
                        maintainer_repos,
                        false,
                    )));
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn perform_final_go_recheck(
    reader: &dyn GitHubReader,
    store: &StoreHandle,
    clock: &dyn Clock,
    cancel: &CancellationToken,
    saved: &HoldRecord,
    tracker: &HoldVerificationTracker,
    session_id: &str,
    role: Role,
    maintainer_repos: &[String],
) -> Result<HoldOutcome, FlowError> {
    if cancel.is_cancelled() {
        let _ = store
            .mark_hold_gone(
                saved.id.clone(),
                saved.revision,
                Some("Interrupted".to_owned()),
                clock.now(),
            )
            .await;
        return Err(FlowError::Interrupted);
    }

    let mut next_heartbeat = TokioInstant::now() + HEARTBEAT_INTERVAL;

    let recheck_fut = fetch_and_verify_hold_internal(
        reader,
        store,
        clock,
        saved,
        tracker,
        Some(role),
        maintainer_repos,
        true,
    );
    tokio::pin!(recheck_fut);

    let final_res = loop {
        tokio::select! {
            biased;

            () = cancel.cancelled() => {
                let _ = store
                    .mark_hold_gone(
                        saved.id.clone(),
                        saved.revision,
                        Some("Interrupted".to_owned()),
                        clock.now(),
                    )
                    .await;
                return Err(FlowError::Interrupted);
            }

            () = tokio::time::sleep_until(next_heartbeat) => {
                next_heartbeat = TokioInstant::now() + HEARTBEAT_INTERVAL;
                let _ = store
                    .update_session_heartbeat(session_id.to_owned(), None, clock.now())
                    .await?;
            }

            res = &mut recheck_fut => {
                break res;
            }
        }
    };

    // Re-check cancellation immediately after the GitHub read completes so a concurrent SIGINT
    // can never race past into GO.
    if cancel.is_cancelled() {
        let _ = store
            .mark_hold_gone(
                saved.id.clone(),
                saved.revision,
                Some("Interrupted".to_owned()),
                clock.now(),
            )
            .await;
        return Err(FlowError::Interrupted);
    }

    let final_ver = match final_res {
        Ok(ver) => ver,
        Err(FlowError::AuthRequired(msg)) => {
            let _ = store
                .mark_hold_gone(
                    saved.id.clone(),
                    saved.revision,
                    Some("GitHub sign-in required".to_owned()),
                    clock.now(),
                )
                .await;
            return Err(FlowError::AuthRequired(msg));
        }
        Err(other) => {
            let _ = store
                .mark_hold_gone(
                    saved.id.clone(),
                    saved.revision,
                    Some(clean_single_line(&other.to_string())),
                    clock.now(),
                )
                .await;
            return Err(other);
        }
    };

    if final_ver.verification == HoldVerification::Verified
        && !final_ver.discarded_out_of_order
        && let Some(pr) = &final_ver.observed_pr
        && pr.state == PrLifecycleState::Open
        && pr.head_sha == saved.head_sha
        && is_valid_full_sha(&saved.head_sha)
    {
        if cancel.is_cancelled() {
            let _ = store
                .mark_hold_gone(
                    saved.id.clone(),
                    saved.revision,
                    Some("Interrupted".to_owned()),
                    clock.now(),
                )
                .await;
            return Err(FlowError::Interrupted);
        }

        let confirm_outcome = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                let _ = store
                    .mark_hold_gone(
                        saved.id.clone(),
                        saved.revision,
                        Some("Interrupted".to_owned()),
                        clock.now(),
                    )
                    .await;
                return Err(FlowError::Interrupted);
            }
            res = store.confirm_hold_dispatchable(
                saved.id.clone(),
                saved.revision,
                saved.session_id.clone(),
                saved.pr_key.clone(),
                saved.head_sha.clone(),
                final_ver.readiness_fingerprint.clone(),
                Some(cancel.clone()),
                clock.now(),
            ) => res?,
        };

        if cancel.is_cancelled() {
            let _ = store
                .mark_hold_gone(
                    saved.id.clone(),
                    saved.revision,
                    Some("Interrupted".to_owned()),
                    clock.now(),
                )
                .await;
            return Err(FlowError::Interrupted);
        }

        match confirm_outcome {
            HoldDispatchOutcome::Confirmed => {
                return Ok(HoldOutcome::Go {
                    head_sha: saved.head_sha.clone(),
                });
            }
            HoldDispatchOutcome::Cancelled => {
                return Err(FlowError::Interrupted);
            }
            HoldDispatchOutcome::Stale { reason } => {
                let _ = store
                    .mark_hold_stale(
                        saved.id.clone(),
                        saved.revision,
                        reason.clone(),
                        clock.now(),
                    )
                    .await?;
                return Ok(HoldOutcome::Stale {
                    reason,
                    detail: None,
                    updated_pr: final_ver.observed_pr.map(Box::new),
                });
            }
            HoldDispatchOutcome::Gone { reason } => {
                return Ok(HoldOutcome::Gone { reason });
            }
            HoldDispatchOutcome::Rejected { detail } => {
                let _ = store
                    .mark_hold_stale(
                        saved.id.clone(),
                        saved.revision,
                        StaleReason::PlanChanged,
                        clock.now(),
                    )
                    .await?;
                return Ok(HoldOutcome::Stale {
                    reason: StaleReason::PlanChanged,
                    detail: Some(detail),
                    updated_pr: final_ver.observed_pr.map(Box::new),
                });
            }
        }
    }

    let (reason, detail) = match final_ver.verification {
        HoldVerification::Superseded { reason } => (reason, None),
        HoldVerification::Offline => (
            StaleReason::PlanChanged,
            Some("Could not re-verify PR with GitHub (offline). Nothing sent.".to_owned()),
        ),
        HoldVerification::MissingEvidence => (
            StaleReason::PlanChanged,
            Some(
                "Final GitHub check returned incomplete readiness evidence. Nothing sent."
                    .to_owned(),
            ),
        ),
        HoldVerification::CacheLag | HoldVerification::Verified => (
            StaleReason::PlanChanged,
            Some(
                "Final GitHub verification did not confirm commit readiness. Nothing sent."
                    .to_owned(),
            ),
        ),
    };

    let _ = store
        .mark_hold_stale(
            saved.id.clone(),
            saved.revision,
            reason.clone(),
            clock.now(),
        )
        .await?;

    Ok(HoldOutcome::Stale {
        reason,
        detail,
        updated_pr: final_ver.observed_pr.map(Box::new),
    })
}

/// Formats a [`HoldOutcome`] into clean, sanitized plain-English output.
pub fn format_hold_outcome(outcome: &HoldOutcome) -> String {
    let mut out = String::new();
    match outcome {
        HoldOutcome::Go { head_sha } => {
            let _ = writeln!(out, "GO {head_sha}");
        }
        HoldOutcome::NotYet { note } => {
            let _ = writeln!(out, "NOT YET");
            if let Some(text) = note {
                let cleaned = clean_multiline(text);
                if !clean_single_line(&cleaned).is_empty() {
                    let _ = writeln!(out, "{cleaned}");
                }
            }
        }
        HoldOutcome::Stale {
            reason,
            detail,
            updated_pr,
        } => {
            let _ = writeln!(out, "STALE");
            if let Some(msg) = detail {
                let _ = writeln!(out, "{}", clean_single_line(msg));
            } else {
                let _ = writeln!(out, "{}", reason.sentence());
            }
            if let StaleReason::NewCommit {
                latest_head_sha: Some(sha),
            } = reason
            {
                let _ = writeln!(out, "Latest: {}", clean_single_line(sha));
            }
            if let Some(pr) = updated_pr {
                let _ = writeln!(
                    out,
                    "State: {} ({}, head {})",
                    pr.key.slug(),
                    lifecycle_label(pr.state),
                    short_sha(&pr.head_sha),
                );
                for item in readiness_items(pr) {
                    let glyph = match item.state {
                        ReadinessState::Pass => "\u{2713}",
                        ReadinessState::Fail => "\u{2717}",
                        ReadinessState::Pending => "\u{25CB}",
                    };
                    let _ = writeln!(out, "  {glyph} {}", clean_single_line(&item.label));
                }
            }
        }
        HoldOutcome::Gone { reason } => {
            let _ = writeln!(out, "GONE");
            if let Some(text) = reason {
                let cleaned = clean_single_line(text);
                if !cleaned.is_empty() {
                    let _ = writeln!(out, "{cleaned}");
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 7. riposte done
// ---------------------------------------------------------------------------

/// Input options for [`run_done`].
#[derive(Debug, Clone)]
pub struct DoneRequest {
    /// Pull request whose workflow is complete.
    pub pr_key: PrKey,
    /// Optional role hint if resolving or linking a session.
    pub role: Option<Role>,
    /// Provider and session identity from flags/environment.
    pub session_ctx: SessionContext,
}

/// Structured result of [`run_done`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoneReport {
    /// Completed pull request identifier.
    pub pr_key: PrKey,
    /// Cleaned session identifier if a specific linked session was targeted.
    pub session_id: Option<String>,
    /// Counts of local rows cleared or closed.
    pub summary: DoneCleanupSummary,
}

/// Executes `riposte done <pr>`: clears per-role seen markers for `pr_key` and closes any open
/// holds, open/answered questions, and active watching state for the linked session cleanly.
///
/// # Errors
/// Returns [`FlowError::Store`] if SQLite cleanup fails.
pub async fn run_done(
    store: &StoreHandle,
    clock: &dyn Clock,
    request: DoneRequest,
) -> Result<DoneReport, FlowError> {
    let now = clock.now();
    let sessions = store.load_sessions().await?;
    validate_explicit_session_ownership(&sessions, &request.pr_key, &request.session_ctx)?;
    let matched_id = find_matching_session(&sessions, &request.pr_key, &request.session_ctx)
        .map(|s| s.session_id.clone())
        .or_else(|| request.session_ctx.session_id.clone());

    let summary = store
        .finish_workflow_for_pr(request.pr_key.clone(), matched_id.clone(), now)
        .await?;

    Ok(DoneReport {
        pr_key: request.pr_key,
        session_id: matched_id,
        summary,
    })
}

/// Formats a [`DoneReport`] into clean plain-English confirmation text.
pub fn format_done_report(report: &DoneReport) -> String {
    format!("Done: {}\n", report.pr_key.slug())
}

// ---------------------------------------------------------------------------
// Formatting & parsing utilities
// ---------------------------------------------------------------------------

fn short_sha(sha: &str) -> String {
    let cleaned = clean_single_line(sha);
    cleaned.chars().take(7).collect()
}

const fn lifecycle_label(state: PrLifecycleState) -> &'static str {
    match state {
        PrLifecycleState::Open => "open",
        PrLifecycleState::Draft => "draft",
        PrLifecycleState::Closed => "closed",
        PrLifecycleState::Merged => "merged",
    }
}

fn format_news_item(item: &PrNews) -> String {
    match item {
        PrNews::Merged { .. } => "Pull request merged".to_owned(),
        PrNews::Closed => "Pull request closed".to_owned(),
        PrNews::NewCommits { head_sha, author } => {
            let short = short_sha(head_sha);
            match author.as_deref().map(clean_single_line) {
                Some(who) if !who.is_empty() => format!("New commits ({short}) by {who}"),
                _ => format!("New commits ({short})"),
            }
        }
        PrNews::ReviewSubmitted {
            author, verdict, ..
        } => {
            let who = clean_single_line(author);
            match verdict {
                ReviewVerdict::Approved => format!("Approved by {who}"),
                ReviewVerdict::ChangesRequested => format!("Changes requested by {who}"),
                ReviewVerdict::Dismissed => format!("Review dismissed ({who})"),
                ReviewVerdict::Commented => format!("Review comments by {who}"),
            }
        }
        PrNews::NewComments { count: 1 } => "1 new review comment".to_owned(),
        PrNews::NewComments { count } => format!("{count} new review comments"),
        PrNews::ChecksFailed { failed_checks } => {
            let names: Vec<String> = failed_checks.iter().map(|c| clean_single_line(c)).collect();
            format!("Checks failed: {}", names.join(", "))
        }
        PrNews::MergeConflicts => "Resolve merge conflicts".to_owned(),
        PrNews::ReviewRequested { direct: true } => "Review requested".to_owned(),
        PrNews::ReviewRequested { direct: false } => "Your team was asked to review".to_owned(),
        PrNews::ReadyToMerge => "Ready to merge".to_owned(),
    }
}

fn format_blocker(blocker: &Blocker) -> String {
    match blocker {
        Blocker::Draft => "Draft".to_owned(),
        Blocker::StackedBase {
            base_branch,
            default_branch,
        } => format!(
            "Targets {} instead of default branch {}",
            clean_single_line(base_branch),
            clean_single_line(default_branch),
        ),
        Blocker::ChecksFailed { failed_checks } => {
            let names: Vec<String> = failed_checks.iter().map(|c| clean_single_line(c)).collect();
            format!("Checks failed: {}", names.join(", "))
        }
        Blocker::ChecksRunning { pending_checks } => {
            let names: Vec<String> = pending_checks
                .iter()
                .map(|c| clean_single_line(c))
                .collect();
            format!("Checks running: {}", names.join(", "))
        }
        Blocker::MergeConflicts => "Resolve merge conflicts".to_owned(),
        Blocker::BranchBehind { base_branch } => {
            format!("Branch behind {}", clean_single_line(base_branch))
        }
        Blocker::BlockedByRules => "Blocked by repo rules".to_owned(),
        Blocker::ChecksUnstable => "Check failures reported".to_owned(),
        Blocker::ChangesRequested { reviewers } => {
            let names: Vec<String> = reviewers
                .iter()
                .map(|r| clean_single_line(r))
                .filter(|r| !r.is_empty())
                .collect();
            if names.is_empty() {
                "Changes requested".to_owned()
            } else {
                format!("Changes requested by {}", names.join(", "))
            }
        }
        Blocker::UnresolvedPoints { count: 1 } => "1 unresolved review point".to_owned(),
        Blocker::UnresolvedPoints { count } => format!("{count} unresolved review points"),
        Blocker::MissingApprovals { have, required } => {
            format!("{have}/{required} required approvals")
        }
    }
}

fn format_question_answer(question: &QuestionRecord, answer: &QuestionAnswer) -> String {
    match answer {
        QuestionAnswer::Option { option_id } => {
            let clean_id = clean_single_line(option_id);
            question
                .options
                .iter()
                .find(|opt| opt.id == *option_id)
                .map_or_else(
                    || format!("Option {clean_id}"),
                    |opt| format!("{} ({clean_id})", clean_single_line(&opt.label)),
                )
        }
        QuestionAnswer::CustomReply { text } => clean_multiline(text),
        QuestionAnswer::Delegated => "Delegated to agent".to_owned(),
    }
}

fn strip_key_prefix<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    if line.len() < key.len() {
        return None;
    }
    let head = line.get(..key.len())?;
    if head.eq_ignore_ascii_case(key) {
        line.get(key.len()..)
    } else {
        None
    }
}

fn strip_ascii_prefix_case_insensitive<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if text.len() < prefix.len() {
        return None;
    }
    let head = text.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        text.get(prefix.len()..)
    } else {
        None
    }
}

fn strip_ascii_suffix_case_insensitive<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    if text.len() < suffix.len() {
        return None;
    }
    let split_at = text.len() - suffix.len();
    let tail = text.get(split_at..)?;
    if tail.eq_ignore_ascii_case(suffix) {
        text.get(..split_at)
    } else {
        None
    }
}

fn strip_list_bullet(trimmed: &str) -> Option<&str> {
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
    {
        return Some(rest);
    }
    let digit_count = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digit_count > 0 {
        let after_digits = trimmed.get(digit_count..)?;
        if let Some(rest) = after_digits
            .strip_prefix(". ")
            .or_else(|| after_digits.strip_prefix(") "))
        {
            return Some(rest);
        }
    }
    None
}
