//! Local SQLite persistence in WAL mode, versioned embedded migrations, dedicated OS-thread actor,
//! atomic decision acceptance, rolling GraphQL budget ledger, and cross-process change detection.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use jiff::Timestamp;
use riposte_core::agent::{
    AgentActivity, AgentProvider, AgentSessionState, FinishMode, HoldActionKind,
    HoldReadinessEvidence, HoldRecord, HoldState, HoldValidationError, HoldVerification, MergePlan,
    QuestionAnswer, QuestionOption, QuestionRecord, QuestionState, Role, StaleReason,
    TerminalPrompt, is_valid_full_sha,
};
use riposte_core::clean::{clean_multiline, clean_single_line};
use riposte_core::pull::{
    CheckConclusion, Mergeability, PrEvent, PrKey, PrLifecycleState, PullRequest, ReviewDecision,
    ReviewProgress, ReviewVerdict, SeenMarker, Viewer, is_stacked_base, review_progress,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use tracing::debug;

/// Rolling window length (60 minutes) for the shared GraphQL cost ledger.
pub const GRAPHQL_BUDGET_WINDOW_SECS: i64 = 3_600;

/// Rolling 60-minute reserved+spent threshold at which stale PR re-reads pause.
pub const GRAPHQL_STALE_PAUSE_THRESHOLD: u32 = 400;

/// Rolling 60-minute soft cap above which non-essential GraphQL refreshes defer.
pub const GRAPHQL_SOFT_CAP: u32 = 500;

const ACTOR_CHANNEL_CAPACITY: usize = 256;
const BUSY_TIMEOUT_MS: u32 = 5_000;
const INIT_RETRY_DEADLINE: Duration = Duration::from_secs(5);
const INIT_RETRY_MIN_BACKOFF_MS: u64 = 10;
const INIT_RETRY_MAX_BACKOFF_MS: u64 = 100;
const NANOS_PER_SEC: i64 = 1_000_000_000;

/// Latest embedded SQLite schema migration version.
pub const LATEST_SCHEMA_VERSION: i64 = 6;

/// Alias matching the trait/handle naming in `docs/architecture.md`.
pub type StoreHandle = SqliteStore;

/// Error returned when resolving local data or SQLite database paths.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StorePathError {
    /// Neither `XDG_DATA_HOME` nor a home directory could be determined.
    #[error("could not determine data directory: neither XDG_DATA_HOME nor HOME is set")]
    MissingHomeDir,
}

/// Resolves the default SQLite database path following XDG conventions:
/// 1. Explicit `override_path`, if supplied.
/// 2. `$XDG_DATA_HOME/riposte/riposte.db`, if `XDG_DATA_HOME` is set and non-empty.
/// 3. `~/.local/share/riposte/riposte.db`.
///
/// # Errors
/// Returns [`StorePathError::MissingHomeDir`] if neither `XDG_DATA_HOME` nor a home directory is
/// available.
pub fn resolve_db_path(override_path: Option<&Path>) -> Result<PathBuf, StorePathError> {
    let xdg = std::env::var_os("XDG_DATA_HOME");
    let home =
        std::env::var_os("HOME").or_else(|| std::env::home_dir().map(PathBuf::into_os_string));
    resolve_db_path_with_env(override_path, xdg.as_deref(), home.as_deref())
}

/// Deterministic, environment-injected variant of [`resolve_db_path`].
///
/// # Errors
/// Returns [`StorePathError::MissingHomeDir`] when no path can be derived.
pub fn resolve_db_path_with_env(
    override_path: Option<&Path>,
    xdg_data_home: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Result<PathBuf, StorePathError> {
    if let Some(explicit) = override_path {
        return Ok(explicit.to_path_buf());
    }
    if let Some(xdg) = xdg_data_home
        && !xdg.is_empty()
    {
        return Ok(PathBuf::from(xdg).join("riposte").join("riposte.db"));
    }
    if let Some(home_dir) = home
        && !home_dir.is_empty()
    {
        return Ok(PathBuf::from(home_dir)
            .join(".local")
            .join("share")
            .join("riposte")
            .join("riposte.db"));
    }
    Err(StorePathError::MissingHomeDir)
}

/// Error returned by [`SqliteStore`] operations.
#[derive(Debug, Error)]
pub enum StoreError {
    /// Failed to resolve database path.
    #[error(transparent)]
    Path(#[from] StorePathError),
    /// Filesystem I/O or permission error.
    #[error("local store I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// SQLite engine error.
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// JSON serialization or deserialization error for a structured column.
    #[error("store JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    /// Existing session belongs to a different pull request than the caller's target PR.
    #[error("session {session_id:?} belongs to {actual_pr}, not {expected_pr}")]
    SessionPrMismatch {
        /// Conflicting session identifier.
        session_id: String,
        /// Pull request currently owning the session.
        actual_pr: String,
        /// Pull request targeted by the caller.
        expected_pr: String,
    },
    /// Existing session was already stopped and cannot be resurrected.
    #[error("session {session_id:?} is already stopped and cannot be reused")]
    SessionAlreadyStopped {
        /// Stopped session identifier.
        session_id: String,
    },
    /// Stored value failed domain validation or conversion.
    #[error("corrupted or invalid stored record: {0}")]
    CorruptData(String),
    /// Dedicated SQLite actor thread exited before responding.
    #[error("local store worker thread is no longer running")]
    WorkerClosed,
}

/// Sanitized pull request snapshot persisted in `snapshots` (never contains comment bodies).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSnapshot {
    /// Sanitized pull request metadata.
    pub pr: PullRequest,
    /// Canonical overview fingerprint used by the two-step refresh engine.
    pub overview_fingerprint: String,
    /// Timestamp when this snapshot row was last written.
    pub updated_at: Timestamp,
    /// Timestamp when the full detail query last refreshed this PR (`None` if overview-only).
    pub detail_refreshed_at: Option<Timestamp>,
}

/// Refresh freshness, cached viewer identity, and GitHub rate-limit status persisted in
/// `refreshed`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshMetadata {
    /// Timestamp of the last completed refresh cycle.
    pub last_complete_refresh_at: Option<Timestamp>,
    /// Last reported GitHub GraphQL remaining points.
    pub rate_limit_remaining: Option<u32>,
    /// Last reported GitHub GraphQL quota reset timestamp.
    pub rate_limit_reset_at: Option<Timestamp>,
    /// Timestamp when Riposte first lost connectivity, cleared on next successful read.
    pub offline_since: Option<Timestamp>,
    /// Authenticated GitHub viewer login persisted from the most recent live lookup.
    #[serde(default)]
    pub viewer_login: Option<String>,
    /// Authenticated GitHub viewer team slugs persisted alongside `viewer_login`.
    #[serde(default)]
    pub viewer_teams: Vec<String>,
}

impl RefreshMetadata {
    /// Restores the persisted [`Viewer`] when a non-empty `viewer_login` has been saved.
    pub fn cached_viewer(&self) -> Option<Viewer> {
        let login = self
            .viewer_login
            .as_deref()
            .map(clean_single_line)
            .filter(|s| !s.is_empty())?;
        let mut teams = Vec::new();
        for raw_team in &self.viewer_teams {
            let cleaned = clean_single_line(raw_team);
            if !cleaned.is_empty()
                && !teams
                    .iter()
                    .any(|t: &String| t.eq_ignore_ascii_case(&cleaned))
            {
                teams.push(cleaned);
            }
        }
        Some(Viewer::with_teams(login, teams))
    }
}

/// Launch lifecycle state of a persisted session row (`sessions.launch_state`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionLaunchState {
    /// Launch completed (or session was registered directly by an already-running skill/handoff).
    #[default]
    Active,
    /// External process launch (`rex run` or native background) is in flight and has not yet
    /// committed a Rex block or external session handle.
    Pending,
    /// A concurrent `stop` or `done` requested cancellation while the launch was in flight. The
    /// row stays `stopped = 0` until the launcher terminates the spawned handle on finalization
    /// (preventing duplicate launches and preserving the handle if external stop must be retried).
    Cancelling,
}

impl SessionLaunchState {
    /// Stable SQLite wire representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Pending => "pending",
            Self::Cancelling => "cancelling",
        }
    }
}

/// Persisted linked coding agent session row (`sessions`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSession {
    /// Stable local session identifier.
    pub session_id: String,
    /// Linked pull request identifier.
    pub pr_key: PrKey,
    /// Coding agent provider.
    pub provider: AgentProvider,
    /// Role executed by this session.
    pub role: Role,
    /// Effective finish mode (`hold` or `auto`).
    pub finish_mode: FinishMode,
    /// Optional provider-native external session/conversation ID.
    pub external_session_id: Option<String>,
    /// Optional Rex pane/block ID (`REX_BLOCK`).
    pub rex_block_id: Option<String>,
    /// Current non-idle agent activity, if any.
    pub activity: Option<AgentActivity>,
    /// Whether `riposte watch` is active on this session.
    pub watching: bool,
    /// Terminal permission or sign-in prompt if blocked.
    pub terminal_prompt: Option<TerminalPrompt>,
    /// Explicit stopped flag.
    pub stopped: bool,
    /// Launch lifecycle state distinguishing active sessions from in-flight/cancelling launches.
    #[serde(default)]
    pub launch_state: SessionLaunchState,
    /// Timestamp when an unexpected exit was confirmed by live provider or Rex evidence (`None`
    /// for active sessions and intentionally stopped sessions).
    #[serde(default)]
    pub unexpected_exit_at: Option<Timestamp>,
    /// Most recent 30 s process heartbeat.
    pub heartbeat_at: Option<Timestamp>,
    /// Timestamp when the current session state began.
    pub state_changed_at: Timestamp,
    /// Row creation timestamp.
    pub created_at: Timestamp,
    /// Last update timestamp.
    pub updated_at: Timestamp,
}

impl StoredSession {
    /// Combines this persisted session with its latest open question and hold into a pure
    /// [`AgentSessionState`] for `riposte-core::board`.
    pub fn into_agent_state(
        self,
        open_question: Option<QuestionRecord>,
        open_hold: Option<HoldRecord>,
    ) -> AgentSessionState {
        AgentSessionState {
            provider: self.provider,
            session_id: self.session_id,
            pr_key: self.pr_key,
            role: self.role,
            finish_mode: self.finish_mode,
            activity: self.activity,
            heartbeat_at: self.heartbeat_at,
            watching: self.watching,
            terminal_prompt: self.terminal_prompt,
            stopped: self.stopped,
            unexpectedly_stopped: self.unexpected_exit_at.is_some(),
            open_question,
            open_hold,
            state_changed_at: self.state_changed_at,
        }
    }
}

/// User decision submitted against a displayed commit-pinned hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HoldDecision {
    /// Confirm go-ahead for the exact verified hold revision and full commit SHA.
    Go,
    /// Defer the hold with an optional plain-English note.
    NotYet {
        /// Optional user note explaining why not yet.
        note: Option<String>,
    },
}

/// Conditional decision target for [`SqliteStore::decide_hold`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldDecisionRequest {
    /// Opaque stable hold identifier displayed to the user.
    pub hold_id: String,
    /// Exact hold revision displayed to the user.
    pub revision: u64,
    /// Owning local session identifier.
    pub session_id: String,
    /// Linked pull request key.
    pub pr_key: PrKey,
    /// Full 40-character lowercase hex commit SHA displayed to the user.
    pub head_sha: String,
    /// Go-ahead or Not-yet choice.
    pub decision: HoldDecision,
}

/// Reason a conditional hold decision was atomically rejected.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HoldDecisionRejection {
    /// Hold record does not exist.
    #[error("hold record not found")]
    NotFound,
    /// Pull request key did not match the stored hold.
    #[error("hold pull request does not match target")]
    PrMismatch,
    /// Hold revision was already replaced or superseded.
    #[error("hold revision {expected} is stale (current revision is {actual})")]
    RevisionMismatch {
        /// Revision targeted by the caller.
        expected: u64,
        /// Revision currently stored for this hold.
        actual: u64,
    },
    /// Hold failed core go-ahead validation (closed, unverified, SHA mismatch, missing evidence, or
    /// incomplete plan).
    #[error("{0}")]
    Validation(#[from] HoldValidationError),
}

/// Result of an atomic [`SqliteStore::decide_hold`] attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HoldDecisionOutcome {
    /// Decision was atomically persisted against the exact open revision.
    Accepted(Box<HoldRecord>),
    /// Decision was rejected without mutating the hold.
    Rejected(HoldDecisionRejection),
}

/// Canonical review entry included in [`HoldReadinessFingerprint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadinessReviewEntry {
    /// Cleaned lowercase reviewer login.
    pub author: String,
    /// Review verdict.
    pub verdict: ReviewVerdict,
    /// Optional commit SHA targeted by this review.
    pub commit_sha: Option<String>,
    /// Submission timestamp.
    pub submitted_at: Timestamp,
    /// Whether the reviewer is a bot account.
    pub is_bot: bool,
}

/// Canonical review thread entry included in [`HoldReadinessFingerprint`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ReadinessThreadEntry {
    /// Stable GitHub thread node ID (empty if absent in a legacy snapshot).
    #[serde(default)]
    pub id: String,
    /// Whether this review thread is resolved.
    pub is_resolved: bool,
    /// Lowercase opening-comment author login, if known.
    #[serde(default)]
    pub author: Option<String>,
}

/// Canonical readiness evidence fingerprint latched on a hold row once it reaches `Verified`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HoldReadinessFingerprint {
    /// Full head commit SHA pinned by this readiness snapshot.
    pub head_sha: String,
    /// Sorted required checks (`name`, `conclusion`).
    pub required_checks: Vec<(String, CheckConclusion)>,
    /// Sorted non-required checks (`name`, `conclusion`).
    pub non_required_checks: Vec<(String, CheckConclusion)>,
    /// Sorted effective latest non-comment, non-author review per reviewer.
    pub effective_reviews: Vec<ReadinessReviewEntry>,
    /// Sorted full list of non-author reviews (including comments and repeated approvals).
    pub all_non_author_reviews: Vec<ReadinessReviewEntry>,
    /// Sorted full list of all submitted reviews (including author-submitted reviews).
    #[serde(default)]
    pub all_reviews: Vec<ReadinessReviewEntry>,
    /// Aggregate GitHub `reviewDecision`, when reported.
    #[serde(default)]
    pub review_decision: Option<ReviewDecision>,
    /// Active non-author approval count.
    pub approval_count: u32,
    /// Required approval count policy.
    pub required_approvals: u32,
    /// Resolved review threads count.
    pub resolved_threads: u32,
    /// Total review threads count.
    pub total_threads: u32,
    /// Unresolved review points count.
    pub unresolved_points: u32,
    /// Sorted per-thread `(id, is_resolved, author)` states so same-count swaps are detected.
    #[serde(default)]
    pub review_threads: Vec<ReadinessThreadEntry>,
    /// Whether review history was truncated on GitHub.
    #[serde(default)]
    pub reviews_truncated: bool,
    /// Whether review threads were truncated on GitHub.
    #[serde(default)]
    pub threads_truncated: bool,
    /// Mergeability state observed on GitHub.
    pub mergeability: Mergeability,
    /// Target base branch name.
    pub base_branch: String,
    /// Repository default branch name.
    pub default_branch: String,
    /// Whether the PR targets a non-default stacked base branch.
    pub stacked_base: bool,
}

const fn check_conclusion_rank(c: CheckConclusion) -> u8 {
    match c {
        CheckConclusion::Passing => 0,
        CheckConclusion::Failing => 1,
        CheckConclusion::Pending => 2,
        CheckConclusion::Skipped => 3,
        CheckConclusion::Neutral => 4,
    }
}

const fn review_verdict_rank(v: ReviewVerdict) -> u8 {
    match v {
        ReviewVerdict::Approved => 0,
        ReviewVerdict::ChangesRequested => 1,
        ReviewVerdict::Commented => 2,
        ReviewVerdict::Dismissed => 3,
    }
}

fn fingerprint_threads(pr: &PullRequest) -> Vec<ReadinessThreadEntry> {
    let mut review_threads: Vec<ReadinessThreadEntry> = pr
        .review_threads
        .iter()
        .map(|thread| ReadinessThreadEntry {
            id: thread
                .id
                .as_deref()
                .map_or_else(String::new, clean_single_line),
            is_resolved: thread.is_resolved,
            author: thread
                .author
                .as_deref()
                .map(clean_single_line)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_ascii_lowercase()),
        })
        .collect();
    review_threads.sort();
    review_threads
}

impl HoldReadinessFingerprint {
    /// Builds a canonical readiness fingerprint from a sanitized [`PullRequest`] whose checks
    /// have been loaded (`pr.checks.is_some()`).
    pub fn from_pr(pr: &PullRequest) -> Option<Self> {
        let checks = pr.checks.as_ref()?;
        let mut required_checks = Vec::new();
        let mut non_required_checks = Vec::new();
        for check in checks {
            let entry = (clean_single_line(&check.name), check.conclusion);
            if check.required {
                required_checks.push(entry);
            } else {
                non_required_checks.push(entry);
            }
        }
        required_checks.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| check_conclusion_rank(a.1).cmp(&check_conclusion_rank(b.1)))
        });
        non_required_checks.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| check_conclusion_rank(a.1).cmp(&check_conclusion_rank(b.1)))
        });

        let mut latest_by_reviewer: BTreeMap<String, ReadinessReviewEntry> = BTreeMap::new();
        let mut all_non_author_reviews = Vec::new();
        let mut all_reviews = Vec::new();
        for review in &pr.reviews {
            let author_key = clean_single_line(&review.author).to_ascii_lowercase();
            let entry = ReadinessReviewEntry {
                author: author_key.clone(),
                verdict: review.verdict,
                commit_sha: review.commit_sha.as_deref().map(clean_single_line),
                submitted_at: review.submitted_at,
                is_bot: review.is_bot,
            };
            all_reviews.push(entry.clone());
            if review.author.eq_ignore_ascii_case(&pr.author) {
                continue;
            }
            all_non_author_reviews.push(entry.clone());
            if review.verdict != ReviewVerdict::Commented {
                let replace = latest_by_reviewer
                    .get(&author_key)
                    .is_none_or(|prev| entry.submitted_at >= prev.submitted_at);
                if replace {
                    latest_by_reviewer.insert(author_key, entry);
                }
            }
        }

        let sort_reviews = |list: &mut Vec<ReadinessReviewEntry>| {
            list.sort_by(|a, b| {
                a.submitted_at
                    .cmp(&b.submitted_at)
                    .then_with(|| a.author.cmp(&b.author))
                    .then_with(|| {
                        review_verdict_rank(a.verdict).cmp(&review_verdict_rank(b.verdict))
                    })
                    .then_with(|| a.commit_sha.cmp(&b.commit_sha))
                    .then_with(|| a.is_bot.cmp(&b.is_bot))
            });
        };

        let effective_reviews: Vec<ReadinessReviewEntry> =
            latest_by_reviewer.into_values().collect();
        sort_reviews(&mut all_non_author_reviews);
        sort_reviews(&mut all_reviews);

        let review_threads = fingerprint_threads(pr);

        let approval_count = u32::try_from(
            effective_reviews
                .iter()
                .filter(|r| r.verdict == ReviewVerdict::Approved)
                .count(),
        )
        .unwrap_or(u32::MAX);
        let unresolved_points = review_progress(pr).map_or(0, ReviewProgress::unresolved);

        Some(Self {
            head_sha: clean_single_line(&pr.head_sha),
            required_checks,
            non_required_checks,
            effective_reviews,
            all_non_author_reviews,
            all_reviews,
            review_decision: pr.review_decision,
            approval_count,
            required_approvals: pr.required_approvals,
            resolved_threads: pr.resolved_threads,
            total_threads: pr.total_threads,
            unresolved_points,
            review_threads,
            reviews_truncated: pr.reviews_truncated,
            threads_truncated: pr.threads_truncated,
            mergeability: pr.mergeability,
            base_branch: clean_single_line(&pr.base_branch),
            default_branch: clean_single_line(&pr.default_branch),
            stacked_base: is_stacked_base(pr),
        })
    }

    /// Serializes this fingerprint into its deterministic canonical JSON string.
    ///
    /// # Errors
    /// Returns [`StoreError::Json`] if serialization fails.
    pub fn to_canonical_json(&self) -> Result<String, StoreError> {
        Ok(serde_json::to_string(self)?)
    }

    /// Compares a previously latched fingerprint against a fresh fingerprint, returning the
    /// specific [`StaleReason`] if any readiness evidence changed.
    pub fn diff_stale_reason(&self, fresh: &Self) -> Option<StaleReason> {
        self.diff_stale_reason_for_action(fresh, HoldActionKind::Merge)
    }

    /// Returns `true` when any required or non-required check in this fingerprint is `Pending`.
    pub fn has_pending_checks(&self) -> bool {
        self.required_checks
            .iter()
            .chain(&self.non_required_checks)
            .any(|(_, c)| *c == CheckConclusion::Pending)
    }

    /// Compares a previously latched fingerprint against a fresh fingerprint using action-specific
    /// rules. For `Approve`, pending checks completing cleanly (`Pending` -> `Passing` / `Skipped`
    /// / `Neutral`, including mergeability clearing from `Unstable` or `Blocked`) does not
    /// supersede the hold, while failures, regressions, newly appearing checks, review/thread
    /// changes, or new commits still supersede immediately.
    pub fn diff_stale_reason_for_action(
        &self,
        fresh: &Self,
        action_kind: HoldActionKind,
    ) -> Option<StaleReason> {
        if self == fresh {
            return None;
        }
        if self.head_sha != fresh.head_sha {
            return Some(StaleReason::NewCommit {
                latest_head_sha: Some(fresh.head_sha.clone()),
            });
        }
        let checks_ok = if action_kind == HoldActionKind::Approve {
            checks_progressed_cleanly(&self.required_checks, &fresh.required_checks)
                && checks_progressed_cleanly(&self.non_required_checks, &fresh.non_required_checks)
        } else {
            self.required_checks == fresh.required_checks
                && self.non_required_checks == fresh.non_required_checks
        };
        if !checks_ok {
            return Some(StaleReason::ChecksChanged);
        }
        if self.effective_reviews != fresh.effective_reviews
            || self.all_non_author_reviews != fresh.all_non_author_reviews
            || self.all_reviews != fresh.all_reviews
            || self.review_decision != fresh.review_decision
            || self.approval_count != fresh.approval_count
            || self.required_approvals != fresh.required_approvals
            || self.resolved_threads != fresh.resolved_threads
            || self.total_threads != fresh.total_threads
            || self.unresolved_points != fresh.unresolved_points
            || self.review_threads != fresh.review_threads
            || self.reviews_truncated != fresh.reviews_truncated
            || self.threads_truncated != fresh.threads_truncated
        {
            return Some(StaleReason::ReviewsChanged);
        }
        if self.base_branch != fresh.base_branch
            || self.default_branch != fresh.default_branch
            || self.stacked_base != fresh.stacked_base
        {
            return Some(StaleReason::PlanChanged);
        }
        if self.mergeability != fresh.mergeability {
            let benign_approve_clear = action_kind == HoldActionKind::Approve
                && self.has_pending_checks()
                && matches!(
                    (self.mergeability, fresh.mergeability),
                    (
                        Mergeability::Unstable,
                        Mergeability::Mergeable | Mergeability::Blocked | Mergeability::Behind
                    ) | (
                        Mergeability::Blocked,
                        Mergeability::Mergeable | Mergeability::Behind
                    ) | (Mergeability::Behind, Mergeability::Mergeable)
                );
            if !benign_approve_clear {
                return Some(StaleReason::PlanChanged);
            }
        }
        None
    }
}

fn checks_progressed_cleanly(
    old: &[(String, CheckConclusion)],
    new: &[(String, CheckConclusion)],
) -> bool {
    if old == new {
        return true;
    }
    if old.len() != new.len() {
        return false;
    }
    let mut old_by_name: BTreeMap<&str, Vec<CheckConclusion>> = BTreeMap::new();
    for (name, conclusion) in old {
        old_by_name
            .entry(name.as_str())
            .or_default()
            .push(*conclusion);
    }
    let mut new_by_name: BTreeMap<&str, Vec<CheckConclusion>> = BTreeMap::new();
    for (name, conclusion) in new {
        new_by_name
            .entry(name.as_str())
            .or_default()
            .push(*conclusion);
    }
    if old_by_name.len() != new_by_name.len() {
        return false;
    }
    for (name, old_list) in old_by_name {
        let Some(mut new_list) = new_by_name.remove(name) else {
            return false;
        };
        if old_list.len() != new_list.len() {
            return false;
        }
        let mut unmatched_old = Vec::new();
        for c in old_list {
            if let Some(pos) = new_list.iter().position(|nc| *nc == c) {
                new_list.swap_remove(pos);
            } else {
                unmatched_old.push(c);
            }
        }
        if !unmatched_old.iter().all(|c| *c == CheckConclusion::Pending)
            || !new_list.iter().all(|c| {
                matches!(
                    c,
                    CheckConclusion::Passing | CheckConclusion::Skipped | CheckConclusion::Neutral
                )
            })
        {
            return false;
        }
    }
    true
}

/// Compares a persisted canonical readiness fingerprint JSON string against an optional fresh
/// fingerprint JSON string, classifying any difference into a specific [`StaleReason`].
pub fn classify_readiness_fingerprint_diff(
    latched_json: &str,
    fresh_json: Option<&str>,
) -> Option<StaleReason> {
    classify_readiness_fingerprint_diff_for_action(latched_json, fresh_json, HoldActionKind::Merge)
}

/// Action-aware variant of [`classify_readiness_fingerprint_diff`].
pub fn classify_readiness_fingerprint_diff_for_action(
    latched_json: &str,
    fresh_json: Option<&str>,
    action_kind: HoldActionKind,
) -> Option<StaleReason> {
    let Some(fresh_str) = fresh_json else {
        return Some(StaleReason::PlanChanged);
    };
    if latched_json == fresh_str {
        return None;
    }
    match (
        serde_json::from_str::<HoldReadinessFingerprint>(latched_json),
        serde_json::from_str::<HoldReadinessFingerprint>(fresh_str),
    ) {
        (Ok(latched), Ok(fresh)) => latched.diff_stale_reason_for_action(&fresh, action_kind),
        _ => Some(StaleReason::PlanChanged),
    }
}

/// Persisted hold record alongside SQLite verification sequencing and readiness latch metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredHold {
    /// Core domain hold record.
    pub record: HoldRecord,
    /// Strictly monotonic SQLite refresh sequence recorded atomically when this revision registered.
    pub registration_seq: u64,
    /// Highest SQLite refresh sequence accepted for this revision (`0` before any accepted read).
    pub last_accepted_refresh_seq: u64,
    /// Canonical readiness fingerprint latched the first time this revision reached `Verified`.
    pub verified_readiness_fingerprint: Option<String>,
    /// Timestamp when `GO` dispatch was atomically confirmed, if already dispatched.
    pub dispatched_at: Option<Timestamp>,
}

/// Atomic SQLite-sequenced verification update for a specific hold revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldVerificationUpdate {
    /// Opaque hold identifier.
    pub hold_id: String,
    /// Exact hold revision.
    pub revision: u64,
    /// Monotonic SQLite refresh sequence allocated via [`SqliteStore::allocate_refresh_seq`].
    pub refresh_seq: u64,
    /// Evaluated verification state for this observation.
    pub verification: HoldVerification,
    /// Optional readiness evidence to persist alongside verification.
    pub readiness_evidence: Option<HoldReadinessEvidence>,
    /// Fresh canonical readiness fingerprint JSON observed for this read, when available.
    pub fresh_readiness_fingerprint: Option<String>,
    /// When `true`, also permits verifying an undispatched `Approved` hold during final recheck.
    pub allow_approved_recheck: bool,
}

/// Outcome of an atomic [`SqliteStore::apply_hold_verification`] transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HoldVerificationUpdateOutcome {
    /// Update was atomically accepted and `last_accepted_refresh_seq` advanced.
    Applied(Box<StoredHold>),
    /// `refresh_seq <= registration_seq`: read started before hold registration (stays `CacheLag`).
    PreRegistration(Box<StoredHold>),
    /// `refresh_seq <= last_accepted_refresh_seq`: stale out-of-order read discarded.
    OutOfOrder(Box<StoredHold>),
    /// Hold was already permanently superseded before this read arrived.
    AlreadySuperseded(Box<StoredHold>),
    /// Hold is missing, replaced by another revision, or no longer eligible for verification.
    NotEligible(Option<Box<StoredHold>>),
}

/// Outcome of atomically confirming that an approved hold revision is still dispatchable for `GO`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HoldDispatchOutcome {
    /// Hold is still the latest undispatched `Approved` revision for its session and has been
    /// atomically marked dispatched so `GO <head_sha>` may be emitted.
    Confirmed,
    /// Hold was superseded, replaced by a newer revision, or marked stale.
    Stale {
        /// Reason the hold cannot dispatch.
        reason: StaleReason,
    },
    /// Hold was marked gone or removed.
    Gone {
        /// Optional reason.
        reason: Option<String>,
    },
    /// Cancellation arrived before the atomic dispatch commit completed; hold was transitioned to
    /// `Gone` with `dispatched_at = NULL`.
    Cancelled,
    /// Hold failed a final dispatch invariant (not approved, already dispatched, identity mismatch).
    Rejected {
        /// Plain-English explanation.
        detail: String,
    },
}

/// Conditional answer target for [`SqliteStore::answer_question`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionAnswerRequest {
    /// Opaque stable question identifier.
    pub question_id: String,
    /// Exact question revision displayed to the user.
    pub revision: u64,
    /// Owning local session identifier.
    pub session_id: String,
    /// Selected option, custom reply, or delegation.
    pub answer: QuestionAnswer,
}

/// Reason a conditional question answer was atomically rejected.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum QuestionAnswerRejection {
    /// Question record does not exist.
    #[error("question record not found")]
    NotFound,
    /// Question was already answered or settled by another window or agent.
    #[error("question was already answered or settled")]
    AlreadyClosed,
    /// Question revision or session identity did not match.
    #[error("question revision or session identity is stale")]
    StaleIdentity,
    /// Chosen option ID does not exist on this question revision.
    #[error("selected option {0:?} is not valid for this question")]
    InvalidOption(String),
    /// Custom reply text was empty after sanitization.
    #[error("custom reply text cannot be empty")]
    EmptyReply,
}

/// Result of an atomic [`SqliteStore::answer_question`] attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionAnswerOutcome {
    /// Answer was atomically recorded against the exact open revision.
    Accepted(Box<QuestionRecord>),
    /// Answer was rejected without modifying the stored question.
    Rejected(QuestionAnswerRejection),
}

/// Result of settling an open or answered question (`riposte ask --settled <id>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettleQuestionOutcome {
    /// Question transitioned cleanly to `Settled`.
    Settled(Box<QuestionRecord>),
    /// Question was already settled for this pull request.
    AlreadySettled(Box<QuestionRecord>),
    /// Question identifier does not exist.
    NotFound,
    /// Question belongs to a different pull request.
    PrMismatch,
}

/// Result of atomically reserving the single active session slot for a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionReservation {
    /// Reservation succeeded and the new active session row was persisted.
    Reserved(StoredSession),
    /// An active (`stopped = 0`) session already exists for this pull request.
    AlreadyActive(StoredSession),
}

/// Outcome of atomically finalizing an in-flight launch in [`SqliteStore::finalize_session_launch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinalizeSessionOutcome {
    /// Pending launch transitioned cleanly to [`SessionLaunchState::Active`] with its handles.
    Finalized(Box<StoredSession>),
    /// Launch was cancelled or stopped while the external process was starting. When the row is
    /// still active in [`SessionLaunchState::Cancelling`], the spawned handles were durably saved
    /// on it so immediate cleanup (or a subsequent retry `stop`) can terminate the spawned agent.
    CancelledWhileLaunching(Option<Box<StoredSession>>),
}

/// Outcome of atomically checking or cancelling an in-flight launch prior to external stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestCancelPendingLaunchOutcome {
    /// Launch is still in flight with no external handle committed yet; row is now marked
    /// [`SessionLaunchState::Cancelling`] (staying `stopped = 0` so no duplicate launch can race
    /// cleanup) and the launcher will terminate the spawned handle upon finalization.
    CancelRequested(Box<StoredSession>),
    /// Session is already active (or already has a persisted handle from a prior failed cleanup)
    /// and is ready for external termination + [`SqliteStore::stop_session_matching`].
    ReadyToStop(Box<StoredSession>),
    /// Session does not exist, already stopped, or belongs to a different pull request.
    StaleOrEnded,
}

/// Outcome of atomically stopping a specific linked session in [`SqliteStore::stop_session_matching`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopSessionStoreOutcome {
    /// Target session matched `(session_id, pr_key)` while active, was marked stopped, and any
    /// open holds or questions belonging to it were closed cleanly.
    Stopped {
        /// Number of open or undispatched holds marked `Gone`.
        closed_holds: usize,
        /// Number of open or answered questions marked `Settled`.
        settled_questions: usize,
    },
    /// Target session was already stopped (for example replaced by a newer session).
    AlreadyStopped,
    /// Target session identifier does not exist.
    NotFound,
    /// Target session belongs to a different pull request.
    PrMismatch {
        /// Actual pull request owning this session ID.
        actual_pr: String,
    },
}

/// Counts of local workflow records cleaned up by [`SqliteStore::finish_workflow_for_pr`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DoneCleanupSummary {
    /// Number of per-role seen markers cleared.
    pub cleared_seen: usize,
    /// Number of open or approved holds marked gone.
    pub closed_holds: usize,
    /// Number of open or answered questions marked settled.
    pub settled_questions: usize,
    /// Number of linked sessions marked stopped and non-watching.
    pub stopped_sessions: usize,
}

/// Historical raw timeline event persisted in `stories` (never comment bodies).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredStoryEvent {
    /// Linked pull request key.
    pub pr_key: PrKey,
    /// Raw domain event (who, what, when).
    pub event: PrEvent,
}

/// Historical backfill watermark persisted in `past`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackfillWatermark {
    /// GitHub owner whose history was backfilled.
    pub owner: String,
    /// Earliest timestamp already fetched for this owner.
    pub backfilled_before: Timestamp,
    /// Last watermark update timestamp.
    pub updated_at: Timestamp,
}

/// Weekly report metadata and SHA-256 checksum persisted in `reports`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredReport {
    /// ISO week key (for example, `"2026-W51"`).
    pub iso_week: String,
    /// Local report Markdown file path.
    pub local_path: String,
    /// SHA-256 hex digest protecting manual edits.
    pub sha256_hex: String,
    /// Report lifecycle state (`draft`, `needs_review`, `facts_only`, etc.).
    pub state: String,
    /// Creation timestamp.
    pub created_at: Timestamp,
    /// Last update timestamp.
    pub updated_at: Timestamp,
}

/// Active deduplicated alert persisted in `alerted`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredAlert {
    /// Stable alert deduplication key.
    pub dedup_key: String,
    /// Timestamp when the alert condition became active.
    pub active_since: Timestamp,
}

/// Successful GraphQL point reservation from [`SqliteStore::reserve_graphql_points`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetReservation {
    /// Row identifier to pass into [`SqliteStore::reconcile_graphql_points`].
    pub reservation_id: i64,
    /// Worst-case estimated points reserved prior to spawning `gh`.
    pub estimated_cost: u32,
    /// Total rolling 60-minute reserved+spent points including this reservation.
    pub rolling_used_after: u32,
}

/// Decision returned by the atomic rolling 60-minute GraphQL budget ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetDecision {
    /// Points reserved atomically; caller may proceed and MUST reconcile afterwards.
    Reserved(BudgetReservation),
    /// Stale PR re-reads are paused at or above 400 rolling points/hour.
    PausedStale {
        /// Current rolling 60-minute points.
        rolling_used: u32,
        /// Threshold (`400`).
        threshold: u32,
    },
    /// Non-essential refresh deferred because reservation would exceed 500 rolling points/hour.
    DeferredCap {
        /// Current rolling 60-minute points.
        rolling_used: u32,
        /// Requested estimated cost.
        estimated_cost: u32,
        /// Soft cap (`500`).
        cap: u32,
    },
}

/// Cheaply cloneable async handle to the dedicated single-threaded SQLite WAL actor.
#[derive(Debug, Clone)]
pub struct SqliteStore {
    tx: mpsc::Sender<StoreRequest>,
    path: PathBuf,
}

impl SqliteStore {
    /// Opens (or creates) the SQLite WAL database at `path` inside a dedicated OS thread, applies
    /// `0700` to directories created by Riposte (or Riposte's dedicated default XDG data dir) and
    /// `0600` to the database file and WAL/SHM sidecars on Unix, sets `WAL`, `busy_timeout`,
    /// `synchronous`, and `foreign_keys` PRAGMAs, and runs embedded forward-only migrations.
    ///
    /// Pre-existing arbitrary parent directories of explicit database paths keep their existing
    /// permissions intact.
    ///
    /// # Errors
    /// Returns [`StoreError`] if permissions, SQLite open, PRAGMA setup, or migrations fail.
    pub async fn open(path: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let db_path = path.into();
        let tighten_existing_parent = is_default_xdg_db_path(&db_path);
        Self::open_internal(db_path, tighten_existing_parent).await
    }

    /// Resolves and opens the SQLite WAL database honoring an optional explicit override or XDG
    /// defaults (`$XDG_DATA_HOME/riposte/riposte.db` / `~/.local/share/riposte/riposte.db`).
    ///
    /// When opening Riposte's own default XDG data directory, ensures `0700` on that directory
    /// even if it already existed; explicit override paths never alter permissions on pre-existing
    /// parent directories.
    ///
    /// # Errors
    /// Returns [`StoreError`] if path resolution, permissions, SQLite open, or migrations fail.
    pub async fn open_with_env(
        override_path: Option<&Path>,
        xdg_data_home: Option<&OsStr>,
        home: Option<&OsStr>,
    ) -> Result<Self, StoreError> {
        let default_path = resolve_db_path_with_env(None, xdg_data_home, home).ok();
        let db_path = resolve_db_path_with_env(override_path, xdg_data_home, home)?;
        let tighten_existing_parent =
            override_path.is_none() || default_path.as_deref() == Some(db_path.as_path());
        Self::open_internal(db_path, tighten_existing_parent).await
    }

    async fn open_internal(
        db_path: PathBuf,
        tighten_existing_parent: bool,
    ) -> Result<Self, StoreError> {
        let worker_path = db_path.clone();
        let (tx, rx) = mpsc::channel(ACTOR_CHANNEL_CAPACITY);
        let (init_tx, init_rx) = oneshot::channel();

        std::thread::Builder::new()
            .name("riposte-sqlite".to_owned())
            .spawn(move || {
                match open_and_migrate_connection(&worker_path, tighten_existing_parent) {
                    Ok(conn) => {
                        let _ = init_tx.send(Ok(()));
                        run_actor_loop(conn, &worker_path, rx);
                    }
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                    }
                }
            })?;

        match init_rx.await {
            Ok(Ok(())) => Ok(Self { tx, path: db_path }),
            Ok(Err(err)) => Err(err),
            Err(_) => Err(StoreError::WorkerClosed),
        }
    }

    /// Database file path managed by this store.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads `PRAGMA data_version` for sub-millisecond cross-process change detection.
    ///
    /// # Errors
    /// Returns [`StoreError`] if the query fails or the worker has closed.
    pub async fn data_version(&self) -> Result<u64, StoreError> {
        self.call(|reply| StoreRequest::DataVersion { reply }).await
    }

    /// Reads currently applied schema migration version (`schema_migrations`).
    ///
    /// # Errors
    /// Returns [`StoreError`] if the query fails or the worker has closed.
    pub async fn schema_version(&self) -> Result<i64, StoreError> {
        self.call(|reply| StoreRequest::SchemaVersion { reply })
            .await
    }

    /// Inserts or updates a sanitized pull request snapshot (never storing comment bodies).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn upsert_snapshot(&self, snapshot: StoredSnapshot) -> Result<(), StoreError> {
        self.call(|reply| StoreRequest::UpsertSnapshot {
            snapshot: Box::new(snapshot),
            reply,
        })
        .await
    }

    /// Loads all persisted pull request snapshots ordered by PR key.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or deserialization failure.
    pub async fn load_snapshots(&self) -> Result<Vec<StoredSnapshot>, StoreError> {
        self.call(|reply| StoreRequest::LoadSnapshots { reply })
            .await
    }

    /// Loads a single persisted pull request snapshot by [`PrKey`], if cached.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or deserialization failure.
    pub async fn load_snapshot(&self, pr_key: PrKey) -> Result<Option<StoredSnapshot>, StoreError> {
        self.call(|reply| StoreRequest::LoadSnapshot { pr_key, reply })
            .await
    }

    /// Deletes snapshots for pull requests no longer tracked by the active overview.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn delete_snapshots_except(&self, keep: Vec<PrKey>) -> Result<usize, StoreError> {
        self.call(|reply| StoreRequest::DeleteSnapshotsExcept { keep, reply })
            .await
    }

    /// Updates global refresh timestamp, rate-limit status, and offline status.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn save_refresh_metadata(&self, meta: RefreshMetadata) -> Result<(), StoreError> {
        self.call(|reply| StoreRequest::SaveRefreshMetadata { meta, reply })
            .await
    }

    /// Reads global refresh timestamp, rate-limit status, and offline status.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn load_refresh_metadata(&self) -> Result<RefreshMetadata, StoreError> {
        self.call(|reply| StoreRequest::LoadRefreshMetadata { reply })
            .await
    }

    /// Saves a per-PR, per-role [`SeenMarker`] including `was_merge_ready`.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn upsert_seen(
        &self,
        pr_key: PrKey,
        role: Role,
        marker: SeenMarker,
    ) -> Result<(), StoreError> {
        self.call(|reply| StoreRequest::UpsertSeen {
            pr_key,
            role,
            marker: Box::new(marker),
            reply,
        })
        .await
    }

    /// Loads a per-PR, per-role [`SeenMarker`], if recorded.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or deserialization failure.
    pub async fn load_seen(
        &self,
        pr_key: PrKey,
        role: Role,
    ) -> Result<Option<SeenMarker>, StoreError> {
        self.call(|reply| StoreRequest::LoadSeen {
            pr_key,
            role,
            reply,
        })
        .await
    }

    /// Clears all per-role seen markers for `pr_key` (called on `riposte done`).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn clear_seen(&self, pr_key: PrKey) -> Result<(), StoreError> {
        self.call(|reply| StoreRequest::ClearSeen { pr_key, reply })
            .await
    }

    /// Inserts or updates a linked coding agent session.
    ///
    /// Rejects cross-PR session hijacking ([`StoreError::SessionPrMismatch`]) and refuses to
    /// resurrect an already-stopped session ([`StoreError::SessionAlreadyStopped`]).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite, serialization, ownership, or stopped-session failure.
    pub async fn upsert_session(&self, session: StoredSession) -> Result<(), StoreError> {
        self.call(|reply| StoreRequest::UpsertSession {
            session: Box::new(session),
            reply,
        })
        .await
    }

    /// Atomically reserves the single active (`stopped = 0`) session slot for `session.pr_key`
    /// inside `BEGIN IMMEDIATE` BEFORE spawning any external agent process.
    ///
    /// Returns [`SessionReservation::AlreadyActive`] without inserting if another active session
    /// already owns `session.pr_key`.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite, serialization, ownership, or stopped-session failure.
    pub async fn reserve_active_session(
        &self,
        session: StoredSession,
    ) -> Result<SessionReservation, StoreError> {
        self.call(|reply| StoreRequest::ReserveActiveSession {
            session: Box::new(session),
            reply,
        })
        .await
    }

    /// Atomically releases an active session reservation if spawning or launching failed, deleting
    /// the exact `(session_id, pr_key)` row so retries are never blocked by a phantom session.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn release_session_reservation(
        &self,
        session_id: String,
        pr_key: PrKey,
    ) -> Result<bool, StoreError> {
        self.call(|reply| StoreRequest::ReleaseSessionReservation {
            session_id,
            pr_key,
            reply,
        })
        .await
    }

    /// Atomically records external provider/Rex handles onto an active reserved session once the
    /// external launch succeeds, detecting concurrent cancellation while the launch was in flight.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn finalize_session_launch(
        &self,
        session_id: String,
        pr_key: PrKey,
        external_session_id: Option<String>,
        rex_block_id: Option<String>,
        now: Timestamp,
    ) -> Result<FinalizeSessionOutcome, StoreError> {
        self.call(|reply| StoreRequest::FinalizeSessionLaunch {
            session_id,
            pr_key,
            external_session_id,
            rex_block_id,
            now,
            reply,
        })
        .await
    }

    /// Atomically inspects a session target for stopping: transitions an in-flight
    /// [`SessionLaunchState::Pending`] launch to [`SessionLaunchState::Cancelling`] (keeping the
    /// PR slot locked until the launcher cleans up), or returns [`RequestCancelPendingLaunchOutcome::ReadyToStop`]
    /// when external handles are already committed and ready to stop.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn request_cancel_pending_launch(
        &self,
        session_id: String,
        pr_key: PrKey,
        now: Timestamp,
    ) -> Result<RequestCancelPendingLaunchOutcome, StoreError> {
        self.call(|reply| StoreRequest::RequestCancelPendingLaunch {
            session_id,
            pr_key,
            now,
            reply,
        })
        .await
    }

    /// Loads all linked sessions ordered by `updated_at` descending.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or deserialization failure.
    pub async fn load_sessions(&self) -> Result<Vec<StoredSession>, StoreError> {
        self.call(|reply| StoreRequest::LoadSessions { reply })
            .await
    }

    /// Loads a single linked session by its stable local `session_id`, if present.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or deserialization failure.
    pub async fn load_session(
        &self,
        session_id: String,
    ) -> Result<Option<StoredSession>, StoreError> {
        self.call(|reply| StoreRequest::LoadSession { session_id, reply })
            .await
    }

    /// Atomically stops a specific active session verifying both `session_id` and `pr_key` inside
    /// `BEGIN IMMEDIATE`, closing its open holds and settling its open questions without affecting
    /// any replacement session for the same pull request.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn stop_session_matching(
        &self,
        session_id: String,
        pr_key: PrKey,
        now: Timestamp,
    ) -> Result<StopSessionStoreOutcome, StoreError> {
        self.call(|reply| StoreRequest::StopSessionMatching {
            session_id,
            pr_key,
            now,
            reply,
        })
        .await
    }

    /// Refreshes a session's process heartbeat timestamp (and optionally updates its `watching`
    /// flag) inside a short immediate transaction without clobbering unrelated fields.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn update_session_heartbeat(
        &self,
        session_id: String,
        watching: Option<bool>,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.call(|reply| StoreRequest::UpdateSessionHeartbeat {
            session_id,
            watching,
            now,
            reply,
        })
        .await
    }

    /// Atomically transitions a live session from waiting (`watch`/`hold`) back into active work
    /// (`watching = false`, `activity = Working`, fresh heartbeat and `state_changed_at`), guarded
    /// by `(session_id, pr_key)` and `stopped = 0` so ended or replaced sessions are never touched.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn resume_session_working(
        &self,
        session_id: String,
        pr_key: PrKey,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.call(|reply| StoreRequest::ResumeSessionWorking {
            session_id,
            pr_key,
            now,
            reply,
        })
        .await
    }

    /// Refreshes live provider observation (`activity`, `terminal_prompt`, `heartbeat_at`) for an
    /// active session without erasing an active watch wait or reviving an ended session.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn update_session_live_observation(
        &self,
        session_id: String,
        pr_key: PrKey,
        activity: Option<AgentActivity>,
        terminal_prompt: Option<TerminalPrompt>,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.call(|reply| StoreRequest::UpdateSessionLiveObservation {
            session_id,
            pr_key,
            activity,
            terminal_prompt,
            now,
            reply,
        })
        .await
    }

    /// Atomically records a confirmed unexpected exit for an active session (`stopped = 1`
    /// releasing the PR reservation for replacement launch, `unexpected_exit_at = now` keeping
    /// the actionable exit record visible, and closing any open holds and questions).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn mark_session_unexpectedly_stopped(
        &self,
        session_id: String,
        pr_key: PrKey,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.call(|reply| StoreRequest::MarkSessionUnexpectedlyStopped {
            session_id,
            pr_key,
            now,
            reply,
        })
        .await
    }

    /// Refreshes the hold-specific heartbeat timestamp for an open `(hold_id, revision)` row so
    /// dashboards observe fresh liveness on `riposte hold`.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn update_hold_heartbeat(
        &self,
        hold_id: String,
        revision: u64,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.call(|reply| StoreRequest::UpdateHoldHeartbeat {
            hold_id,
            revision,
            now,
            reply,
        })
        .await
    }

    /// Atomically marks an open or approved hold revision `Stale` and permanently `Superseded`
    /// (used both during hold polling and when final pre-`GO` GitHub verification fails).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn mark_hold_stale(
        &self,
        hold_id: String,
        revision: u64,
        reason: StaleReason,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.call(|reply| StoreRequest::MarkHoldStale {
            hold_id,
            revision,
            reason,
            now,
            reply,
        })
        .await
    }

    /// Atomically marks an open or approved hold revision `Gone` (for example on `SIGINT`/`SIGTERM`
    /// cancellation or workflow completion).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn mark_hold_gone(
        &self,
        hold_id: String,
        revision: u64,
        reason: Option<String>,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.call(|reply| StoreRequest::MarkHoldGone {
            hold_id,
            revision,
            reason,
            now,
            reply,
        })
        .await
    }

    /// Atomically marks lingering open holds for `(session_id, pr_key)` as `Gone`.
    ///
    /// When `only_expired` is `true`, only open holds whose heartbeat is missing, older than or
    /// equal to [`riposte_core::agent::HEARTBEAT_STALE_AFTER_SECS`], or in the future are closed.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn close_open_holds_for_session(
        &self,
        session_id: String,
        pr_key: PrKey,
        reason: Option<String>,
        only_expired: bool,
        now: Timestamp,
    ) -> Result<usize, StoreError> {
        self.call(|reply| StoreRequest::CloseOpenHoldsForSession {
            session_id,
            pr_key,
            reason,
            only_expired,
            now,
            reply,
        })
        .await
    }

    /// Allocates the next strictly increasing monotonic refresh sequence number from SQLite inside
    /// `BEGIN IMMEDIATE` so refresh ordering is shared and linearizable across independent
    /// processes and verifiers.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn allocate_refresh_seq(&self) -> Result<u64, StoreError> {
        self.call(|reply| StoreRequest::AllocateRefreshSeq { reply })
            .await
    }

    /// Atomically replaces any prior open or undispatched approved hold for `hold.session_id`
    /// (marking prior holds stale/superseded), records a fresh SQLite `registration_seq`, and
    /// inserts the new hold with a strictly higher monotonic revision.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn upsert_hold_replacing_open(
        &self,
        hold: HoldRecord,
        now: Timestamp,
    ) -> Result<HoldRecord, StoreError> {
        self.call(|reply| StoreRequest::UpsertHoldReplacingOpen {
            hold: Box::new(hold),
            now,
            reply,
        })
        .await
    }

    /// Atomically applies a SQLite-sequenced hold verification update inside `BEGIN IMMEDIATE`,
    /// enforcing `refresh_seq > registration_seq`, `refresh_seq > last_accepted_refresh_seq`,
    /// permanent `Superseded`, and latching `verified_readiness_fingerprint` on first `Verified`.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn apply_hold_verification(
        &self,
        update: HoldVerificationUpdate,
        now: Timestamp,
    ) -> Result<HoldVerificationUpdateOutcome, StoreError> {
        self.call(|reply| StoreRequest::ApplyHoldVerification {
            update: Box::new(update),
            now,
            reply,
        })
        .await
    }

    /// Updates backend verification and optional readiness evidence for an open, non-superseded
    /// hold revision by allocating a fresh post-registration refresh sequence atomically.
    ///
    /// Callers verifying asynchronous GitHub reads MUST use [`Self::allocate_refresh_seq`] before
    /// starting the read and pass that sequence to [`Self::apply_hold_verification`].
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn update_hold_verification(
        &self,
        hold_id: String,
        revision: u64,
        verification: HoldVerification,
        readiness_evidence: Option<HoldReadinessEvidence>,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.call(|reply| StoreRequest::UpdateHoldVerification {
            hold_id,
            revision,
            verification,
            readiness_evidence: readiness_evidence.map(Box::new),
            now,
            reply,
        })
        .await
    }

    /// Atomically verifies inside `BEGIN IMMEDIATE` that `(hold_id, revision)` is STILL the latest
    /// undispatched `Approved` hold for `session_id` (matching `pr_key`, `head_sha`, `Verified`,
    /// and latched readiness fingerprint) and marks it dispatched before stdout writes `GO <sha>`.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    #[allow(clippy::too_many_arguments)]
    pub async fn confirm_hold_dispatchable(
        &self,
        hold_id: String,
        revision: u64,
        session_id: String,
        pr_key: PrKey,
        head_sha: String,
        expected_readiness_fingerprint: Option<String>,
        cancel: Option<CancellationToken>,
        now: Timestamp,
    ) -> Result<HoldDispatchOutcome, StoreError> {
        self.call(|reply| StoreRequest::ConfirmHoldDispatchable {
            hold_id,
            revision,
            session_id,
            pr_key,
            head_sha,
            expected_readiness_fingerprint,
            cancel,
            now,
            reply,
        })
        .await
    }

    /// Loads a hold record by opaque identifier.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or deserialization failure.
    pub async fn load_hold(&self, hold_id: String) -> Result<Option<HoldRecord>, StoreError> {
        self.call(|reply| StoreRequest::LoadHold { hold_id, reply })
            .await
    }

    /// Loads a hold record together with SQLite sequencing and readiness-fingerprint metadata.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or deserialization failure.
    pub async fn load_hold_with_meta(
        &self,
        hold_id: String,
    ) -> Result<Option<StoredHold>, StoreError> {
        self.call(|reply| StoreRequest::LoadHoldWithMeta { hold_id, reply })
            .await
    }

    /// Loads all currently open holds.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or deserialization failure.
    pub async fn load_open_holds(&self) -> Result<Vec<HoldRecord>, StoreError> {
        self.call(|reply| StoreRequest::LoadOpenHolds { reply })
            .await
    }

    /// Atomically validates and records a `Go` or `NotYet` decision against the exact displayed
    /// open hold revision, session, pull request, and full commit SHA.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn decide_hold(
        &self,
        request: HoldDecisionRequest,
        now: Timestamp,
    ) -> Result<HoldDecisionOutcome, StoreError> {
        self.call(|reply| StoreRequest::DecideHold {
            request: Box::new(request),
            now,
            reply,
        })
        .await
    }

    /// Atomically replaces any prior open question for `question.session_id` (marking prior open
    /// questions settled) and inserts the new open question with a strictly higher revision.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn upsert_question_replacing_open(
        &self,
        question: QuestionRecord,
        now: Timestamp,
    ) -> Result<QuestionRecord, StoreError> {
        self.call(|reply| StoreRequest::UpsertQuestionReplacingOpen {
            question: Box::new(question),
            now,
            reply,
        })
        .await
    }

    /// Loads a question record by opaque identifier.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or deserialization failure.
    pub async fn load_question(
        &self,
        question_id: String,
    ) -> Result<Option<QuestionRecord>, StoreError> {
        self.call(|reply| StoreRequest::LoadQuestion { question_id, reply })
            .await
    }

    /// Loads all questions recorded for `pr_key` ordered oldest to newest.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or deserialization failure.
    pub async fn load_questions_for_pr(
        &self,
        pr_key: PrKey,
    ) -> Result<Vec<QuestionRecord>, StoreError> {
        self.call(|reply| StoreRequest::LoadQuestionsForPr { pr_key, reply })
            .await
    }

    /// Loads all currently open questions across all pull requests ordered oldest to newest.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or deserialization failure.
    pub async fn load_open_questions(&self) -> Result<Vec<QuestionRecord>, StoreError> {
        self.call(|reply| StoreRequest::LoadOpenQuestions { reply })
            .await
    }

    /// Loads all recorded questions (open, answered, and settled) ordered oldest to newest.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or deserialization failure.
    pub async fn load_all_questions(&self) -> Result<Vec<QuestionRecord>, StoreError> {
        self.call(|reply| StoreRequest::LoadAllQuestions { reply })
            .await
    }

    /// Atomically marks an open or answered question settled for `pr_key` (`riposte ask --settled`).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn settle_question(
        &self,
        question_id: String,
        pr_key: PrKey,
        now: Timestamp,
    ) -> Result<SettleQuestionOutcome, StoreError> {
        self.call(|reply| StoreRequest::SettleQuestion {
            question_id,
            pr_key,
            now,
            reply,
        })
        .await
    }

    /// Atomically completes a workflow for `pr_key` (`riposte done`): clears per-role seen markers,
    /// closes open/approved holds as `Gone`, settles open/answered questions, and clears active
    /// watching state on the linked session(s).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn finish_workflow_for_pr(
        &self,
        pr_key: PrKey,
        session_id: Option<String>,
        now: Timestamp,
    ) -> Result<DoneCleanupSummary, StoreError> {
        self.call(|reply| StoreRequest::FinishWorkflowForPr {
            pr_key,
            session_id,
            now,
            reply,
        })
        .await
    }

    /// Atomically accepts an answer for an open question strictly once, validating identifier,
    /// revision, session, and answer payload inside `BEGIN IMMEDIATE`.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn answer_question(
        &self,
        request: QuestionAnswerRequest,
        now: Timestamp,
    ) -> Result<QuestionAnswerOutcome, StoreError> {
        self.call(|reply| StoreRequest::AnswerQuestion {
            request: Box::new(request),
            now,
            reply,
        })
        .await
    }

    /// Records a raw historical PR event in `stories` (idempotent by event ID).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn insert_story_event(&self, story: StoredStoryEvent) -> Result<(), StoreError> {
        self.call(|reply| StoreRequest::InsertStoryEvent {
            story: Box::new(story),
            reply,
        })
        .await
    }

    /// Records a batch of raw historical PR events in `stories` inside one transaction
    /// (idempotent by event ID). Returns the number of newly inserted rows.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn insert_story_events_batch(
        &self,
        stories: Vec<StoredStoryEvent>,
    ) -> Result<usize, StoreError> {
        self.call(|reply| StoreRequest::InsertStoryEventsBatch { stories, reply })
            .await
    }

    /// Loads historical timeline events for `pr_key` ordered oldest to newest.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or deserialization failure.
    pub async fn load_story_events(&self, pr_key: PrKey) -> Result<Vec<PrEvent>, StoreError> {
        self.call(|reply| StoreRequest::LoadStoryEvents { pr_key, reply })
            .await
    }

    /// Loads all raw historical timeline events grouped by [`PrKey`] ordered oldest to newest.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or deserialization failure.
    pub async fn load_all_story_events(&self) -> Result<BTreeMap<PrKey, Vec<PrEvent>>, StoreError> {
        self.call(|reply| StoreRequest::LoadAllStoryEvents { reply })
            .await
    }

    /// Saves a batch of raw sanitized historical PR metadata records in `past_prs` (never stores
    /// comment bodies or derived weekly aggregates).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or serialization failure.
    pub async fn upsert_past_prs_batch(
        &self,
        prs: Vec<(PullRequest, Timestamp)>,
    ) -> Result<usize, StoreError> {
        self.call(|reply| StoreRequest::UpsertPastPrsBatch { prs, reply })
            .await
    }

    /// Loads all raw sanitized historical PR metadata records persisted in `past_prs`.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite or deserialization failure.
    pub async fn load_past_prs(&self) -> Result<Vec<PullRequest>, StoreError> {
        self.call(|reply| StoreRequest::LoadPastPrs { reply }).await
    }

    /// Saves historical backfill watermark for an owner (`past`).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn upsert_backfill_watermark(
        &self,
        watermark: BackfillWatermark,
    ) -> Result<(), StoreError> {
        self.call(|reply| StoreRequest::UpsertBackfillWatermark { watermark, reply })
            .await
    }

    /// Loads historical backfill watermark for an owner (`past`).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn load_backfill_watermark(
        &self,
        owner: String,
    ) -> Result<Option<BackfillWatermark>, StoreError> {
        self.call(|reply| StoreRequest::LoadBackfillWatermark { owner, reply })
            .await
    }

    /// Loads all historical backfill watermarks persisted in `past`.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn load_all_backfill_watermarks(&self) -> Result<Vec<BackfillWatermark>, StoreError> {
        self.call(|reply| StoreRequest::LoadAllBackfillWatermarks { reply })
            .await
    }

    /// Saves weekly report metadata and SHA-256 checksum (`reports`).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn upsert_report(&self, report: StoredReport) -> Result<(), StoreError> {
        self.call(|reply| StoreRequest::UpsertReport { report, reply })
            .await
    }

    /// Loads weekly report metadata by ISO week (`reports`).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn load_report(&self, iso_week: String) -> Result<Option<StoredReport>, StoreError> {
        self.call(|reply| StoreRequest::LoadReport { iso_week, reply })
            .await
    }

    /// Records an active deduplicated alert (`alerted`).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn upsert_alert(&self, alert: StoredAlert) -> Result<(), StoreError> {
        self.call(|reply| StoreRequest::UpsertAlert { alert, reply })
            .await
    }

    /// Loads all active alerts (`alerted`).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn load_alerts(&self) -> Result<Vec<StoredAlert>, StoreError> {
        self.call(|reply| StoreRequest::LoadAlerts { reply }).await
    }

    /// Loads the current monotonic alert sequence watermark (`refresh_seq.current_seq`) so callers
    /// can capture a snapshot boundary before rebuilding the board and pass it to
    /// [`Self::prune_alerts_except`].
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn load_alert_watermark(&self) -> Result<u64, StoreError> {
        self.call(|reply| StoreRequest::LoadAlertWatermark { reply })
            .await
    }

    /// Atomically claims deduplication keys in `alerted` inside `BEGIN IMMEDIATE` via
    /// `INSERT OR IGNORE`, stamping newly claimed rows with a fresh monotonic `claimed_seq` and
    /// returning ONLY the keys newly claimed by this caller so concurrent Riposte windows never
    /// double-fire the same alert.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn claim_alerts(
        &self,
        dedup_keys: Vec<String>,
        now: Timestamp,
    ) -> Result<Vec<String>, StoreError> {
        self.call(|reply| StoreRequest::ClaimAlerts {
            dedup_keys,
            now,
            reply,
        })
        .await
    }

    /// Deletes resolved alert deduplication keys from `alerted` that were claimed at or before
    /// `max_claimed_seq` and are no longer in `keep_keys`, preserving deduplication for every
    /// still-active condition and any alert concurrently claimed by another window after the
    /// caller's snapshot watermark.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn prune_alerts_except(
        &self,
        keep_keys: Vec<String>,
        max_claimed_seq: u64,
    ) -> Result<usize, StoreError> {
        self.call(|reply| StoreRequest::PruneAlertsExcept {
            keep_keys,
            max_claimed_seq,
            reply,
        })
        .await
    }

    /// Atomically prunes rolling 60-minute budget entries, enforces the 400-point stale-reread
    /// pause and 500-point non-essential soft cap, always permits explicit hold-verification reads,
    /// and reserves `estimated_cost` points before calling `gh`.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn reserve_graphql_points(
        &self,
        now: Timestamp,
        estimated_cost: u32,
        is_hold_verification: bool,
        is_stale_reread: bool,
    ) -> Result<BudgetDecision, StoreError> {
        self.call(|reply| StoreRequest::ReserveGraphqlPoints {
            now,
            estimated_cost,
            is_hold_verification,
            is_stale_reread,
            reply,
        })
        .await
    }

    /// Reconciles an earlier [`BudgetReservation`] to the reported `rateLimit.cost` (or `0` when a
    /// request fails before hitting GitHub).
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn reconcile_graphql_points(
        &self,
        reservation_id: i64,
        actual_cost: u32,
    ) -> Result<bool, StoreError> {
        self.call(|reply| StoreRequest::ReconcileGraphqlPoints {
            reservation_id,
            actual_cost,
            reply,
        })
        .await
    }

    /// Returns total reserved and actual points currently inside the rolling 60-minute window.
    ///
    /// # Errors
    /// Returns [`StoreError`] on SQLite failure.
    pub async fn graphql_budget_used(&self, now: Timestamp) -> Result<u32, StoreError> {
        self.call(|reply| StoreRequest::GraphqlBudgetUsed { now, reply })
            .await
    }

    async fn call<T, F>(&self, make_req: F) -> Result<T, StoreError>
    where
        F: FnOnce(oneshot::Sender<Result<T, StoreError>>) -> StoreRequest,
    {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(make_req(reply_tx))
            .await
            .map_err(|_| StoreError::WorkerClosed)?;
        reply_rx.await.map_err(|_| StoreError::WorkerClosed)?
    }
}

enum StoreRequest {
    DataVersion {
        reply: oneshot::Sender<Result<u64, StoreError>>,
    },
    SchemaVersion {
        reply: oneshot::Sender<Result<i64, StoreError>>,
    },
    UpsertSnapshot {
        snapshot: Box<StoredSnapshot>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    LoadSnapshots {
        reply: oneshot::Sender<Result<Vec<StoredSnapshot>, StoreError>>,
    },
    LoadSnapshot {
        pr_key: PrKey,
        reply: oneshot::Sender<Result<Option<StoredSnapshot>, StoreError>>,
    },
    DeleteSnapshotsExcept {
        keep: Vec<PrKey>,
        reply: oneshot::Sender<Result<usize, StoreError>>,
    },
    SaveRefreshMetadata {
        meta: RefreshMetadata,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    LoadRefreshMetadata {
        reply: oneshot::Sender<Result<RefreshMetadata, StoreError>>,
    },
    UpsertSeen {
        pr_key: PrKey,
        role: Role,
        marker: Box<SeenMarker>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    LoadSeen {
        pr_key: PrKey,
        role: Role,
        reply: oneshot::Sender<Result<Option<SeenMarker>, StoreError>>,
    },
    ClearSeen {
        pr_key: PrKey,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    UpsertSession {
        session: Box<StoredSession>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    ReserveActiveSession {
        session: Box<StoredSession>,
        reply: oneshot::Sender<Result<SessionReservation, StoreError>>,
    },
    ReleaseSessionReservation {
        session_id: String,
        pr_key: PrKey,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    FinalizeSessionLaunch {
        session_id: String,
        pr_key: PrKey,
        external_session_id: Option<String>,
        rex_block_id: Option<String>,
        now: Timestamp,
        reply: oneshot::Sender<Result<FinalizeSessionOutcome, StoreError>>,
    },
    RequestCancelPendingLaunch {
        session_id: String,
        pr_key: PrKey,
        now: Timestamp,
        reply: oneshot::Sender<Result<RequestCancelPendingLaunchOutcome, StoreError>>,
    },
    LoadSessions {
        reply: oneshot::Sender<Result<Vec<StoredSession>, StoreError>>,
    },
    LoadSession {
        session_id: String,
        reply: oneshot::Sender<Result<Option<StoredSession>, StoreError>>,
    },
    StopSessionMatching {
        session_id: String,
        pr_key: PrKey,
        now: Timestamp,
        reply: oneshot::Sender<Result<StopSessionStoreOutcome, StoreError>>,
    },
    UpdateSessionHeartbeat {
        session_id: String,
        watching: Option<bool>,
        now: Timestamp,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    ResumeSessionWorking {
        session_id: String,
        pr_key: PrKey,
        now: Timestamp,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    UpdateSessionLiveObservation {
        session_id: String,
        pr_key: PrKey,
        activity: Option<AgentActivity>,
        terminal_prompt: Option<TerminalPrompt>,
        now: Timestamp,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    MarkSessionUnexpectedlyStopped {
        session_id: String,
        pr_key: PrKey,
        now: Timestamp,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    UpdateHoldHeartbeat {
        hold_id: String,
        revision: u64,
        now: Timestamp,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    MarkHoldStale {
        hold_id: String,
        revision: u64,
        reason: StaleReason,
        now: Timestamp,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    MarkHoldGone {
        hold_id: String,
        revision: u64,
        reason: Option<String>,
        now: Timestamp,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    CloseOpenHoldsForSession {
        session_id: String,
        pr_key: PrKey,
        reason: Option<String>,
        only_expired: bool,
        now: Timestamp,
        reply: oneshot::Sender<Result<usize, StoreError>>,
    },
    AllocateRefreshSeq {
        reply: oneshot::Sender<Result<u64, StoreError>>,
    },
    UpsertHoldReplacingOpen {
        hold: Box<HoldRecord>,
        now: Timestamp,
        reply: oneshot::Sender<Result<HoldRecord, StoreError>>,
    },
    ApplyHoldVerification {
        update: Box<HoldVerificationUpdate>,
        now: Timestamp,
        reply: oneshot::Sender<Result<HoldVerificationUpdateOutcome, StoreError>>,
    },
    UpdateHoldVerification {
        hold_id: String,
        revision: u64,
        verification: HoldVerification,
        readiness_evidence: Option<Box<HoldReadinessEvidence>>,
        now: Timestamp,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    ConfirmHoldDispatchable {
        hold_id: String,
        revision: u64,
        session_id: String,
        pr_key: PrKey,
        head_sha: String,
        expected_readiness_fingerprint: Option<String>,
        cancel: Option<CancellationToken>,
        now: Timestamp,
        reply: oneshot::Sender<Result<HoldDispatchOutcome, StoreError>>,
    },
    LoadHold {
        hold_id: String,
        reply: oneshot::Sender<Result<Option<HoldRecord>, StoreError>>,
    },
    LoadHoldWithMeta {
        hold_id: String,
        reply: oneshot::Sender<Result<Option<StoredHold>, StoreError>>,
    },
    LoadOpenHolds {
        reply: oneshot::Sender<Result<Vec<HoldRecord>, StoreError>>,
    },
    DecideHold {
        request: Box<HoldDecisionRequest>,
        now: Timestamp,
        reply: oneshot::Sender<Result<HoldDecisionOutcome, StoreError>>,
    },
    UpsertQuestionReplacingOpen {
        question: Box<QuestionRecord>,
        now: Timestamp,
        reply: oneshot::Sender<Result<QuestionRecord, StoreError>>,
    },
    LoadQuestion {
        question_id: String,
        reply: oneshot::Sender<Result<Option<QuestionRecord>, StoreError>>,
    },
    LoadQuestionsForPr {
        pr_key: PrKey,
        reply: oneshot::Sender<Result<Vec<QuestionRecord>, StoreError>>,
    },
    LoadOpenQuestions {
        reply: oneshot::Sender<Result<Vec<QuestionRecord>, StoreError>>,
    },
    LoadAllQuestions {
        reply: oneshot::Sender<Result<Vec<QuestionRecord>, StoreError>>,
    },
    SettleQuestion {
        question_id: String,
        pr_key: PrKey,
        now: Timestamp,
        reply: oneshot::Sender<Result<SettleQuestionOutcome, StoreError>>,
    },
    FinishWorkflowForPr {
        pr_key: PrKey,
        session_id: Option<String>,
        now: Timestamp,
        reply: oneshot::Sender<Result<DoneCleanupSummary, StoreError>>,
    },
    AnswerQuestion {
        request: Box<QuestionAnswerRequest>,
        now: Timestamp,
        reply: oneshot::Sender<Result<QuestionAnswerOutcome, StoreError>>,
    },
    InsertStoryEvent {
        story: Box<StoredStoryEvent>,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    InsertStoryEventsBatch {
        stories: Vec<StoredStoryEvent>,
        reply: oneshot::Sender<Result<usize, StoreError>>,
    },
    LoadStoryEvents {
        pr_key: PrKey,
        reply: oneshot::Sender<Result<Vec<PrEvent>, StoreError>>,
    },
    LoadAllStoryEvents {
        reply: oneshot::Sender<Result<BTreeMap<PrKey, Vec<PrEvent>>, StoreError>>,
    },
    UpsertPastPrsBatch {
        prs: Vec<(PullRequest, Timestamp)>,
        reply: oneshot::Sender<Result<usize, StoreError>>,
    },
    LoadPastPrs {
        reply: oneshot::Sender<Result<Vec<PullRequest>, StoreError>>,
    },
    UpsertBackfillWatermark {
        watermark: BackfillWatermark,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    LoadBackfillWatermark {
        owner: String,
        reply: oneshot::Sender<Result<Option<BackfillWatermark>, StoreError>>,
    },
    LoadAllBackfillWatermarks {
        reply: oneshot::Sender<Result<Vec<BackfillWatermark>, StoreError>>,
    },
    UpsertReport {
        report: StoredReport,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    LoadReport {
        iso_week: String,
        reply: oneshot::Sender<Result<Option<StoredReport>, StoreError>>,
    },
    UpsertAlert {
        alert: StoredAlert,
        reply: oneshot::Sender<Result<(), StoreError>>,
    },
    LoadAlerts {
        reply: oneshot::Sender<Result<Vec<StoredAlert>, StoreError>>,
    },
    LoadAlertWatermark {
        reply: oneshot::Sender<Result<u64, StoreError>>,
    },
    ClaimAlerts {
        dedup_keys: Vec<String>,
        now: Timestamp,
        reply: oneshot::Sender<Result<Vec<String>, StoreError>>,
    },
    PruneAlertsExcept {
        keep_keys: Vec<String>,
        max_claimed_seq: u64,
        reply: oneshot::Sender<Result<usize, StoreError>>,
    },
    ReserveGraphqlPoints {
        now: Timestamp,
        estimated_cost: u32,
        is_hold_verification: bool,
        is_stale_reread: bool,
        reply: oneshot::Sender<Result<BudgetDecision, StoreError>>,
    },
    ReconcileGraphqlPoints {
        reservation_id: i64,
        actual_cost: u32,
        reply: oneshot::Sender<Result<bool, StoreError>>,
    },
    GraphqlBudgetUsed {
        now: Timestamp,
        reply: oneshot::Sender<Result<u32, StoreError>>,
    },
}

// ---------------------------------------------------------------------------
// Embedded forward-only SQL migrations
// ---------------------------------------------------------------------------

struct Migration {
    version: i64,
    name: &'static str,
    sql: &'static str,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "0001_initial_schema",
        sql: r"
CREATE TABLE snapshots (
    pr_key TEXT PRIMARY KEY,
    owner TEXT NOT NULL,
    repo TEXT NOT NULL,
    number INTEGER NOT NULL,
    pr_json TEXT NOT NULL,
    overview_fingerprint TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    detail_refreshed_at INTEGER
);
CREATE INDEX idx_snapshots_detail_refreshed ON snapshots (detail_refreshed_at);

CREATE TABLE refreshed (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    last_complete_refresh_at INTEGER,
    rate_limit_remaining INTEGER,
    rate_limit_reset_at INTEGER,
    offline_since INTEGER
);

CREATE TABLE seen (
    pr_key TEXT NOT NULL,
    role TEXT NOT NULL,
    seen_at INTEGER NOT NULL,
    head_sha TEXT,
    resolved_threads INTEGER NOT NULL,
    total_threads INTEGER NOT NULL,
    checks_failing INTEGER NOT NULL,
    conflicting INTEGER NOT NULL,
    was_merge_ready INTEGER NOT NULL,
    lifecycle_state TEXT NOT NULL,
    seen_event_ids_json TEXT NOT NULL,
    PRIMARY KEY (pr_key, role)
);

CREATE TABLE sessions (
    session_id TEXT PRIMARY KEY,
    pr_key TEXT NOT NULL,
    provider TEXT NOT NULL,
    role TEXT NOT NULL,
    finish_mode TEXT NOT NULL,
    external_session_id TEXT,
    rex_block_id TEXT,
    activity_json TEXT,
    watching INTEGER NOT NULL,
    terminal_prompt TEXT,
    stopped INTEGER NOT NULL,
    heartbeat_at INTEGER,
    state_changed_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_sessions_pr_key ON sessions (pr_key);

CREATE TABLE holds (
    id TEXT PRIMARY KEY,
    revision INTEGER NOT NULL,
    session_id TEXT NOT NULL,
    pr_key TEXT NOT NULL,
    head_sha TEXT NOT NULL,
    action_kind TEXT NOT NULL,
    review_lines_json TEXT NOT NULL,
    merge_plan_json TEXT,
    impact TEXT,
    readiness_evidence_json TEXT,
    state_kind TEXT NOT NULL,
    state_json TEXT NOT NULL,
    verification_json TEXT NOT NULL,
    heartbeat_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_holds_session_state ON holds (session_id, state_kind);
CREATE INDEX idx_holds_pr_key ON holds (pr_key);

CREATE TABLE questions (
    id TEXT PRIMARY KEY,
    revision INTEGER NOT NULL,
    session_id TEXT NOT NULL,
    pr_key TEXT NOT NULL,
    state_kind TEXT NOT NULL,
    state_json TEXT NOT NULL,
    prompt TEXT NOT NULL,
    context TEXT,
    options_json TEXT NOT NULL,
    independent_work TEXT,
    answer_json TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_questions_session_state ON questions (session_id, state_kind);
CREATE INDEX idx_questions_pr_key ON questions (pr_key);

CREATE TABLE stories (
    event_id TEXT PRIMARY KEY,
    pr_key TEXT NOT NULL,
    occurred_at INTEGER NOT NULL,
    event_json TEXT NOT NULL
);
CREATE INDEX idx_stories_pr_occurred ON stories (pr_key, occurred_at);

CREATE TABLE past (
    owner TEXT PRIMARY KEY,
    backfilled_before INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE reports (
    iso_week TEXT PRIMARY KEY,
    local_path TEXT NOT NULL,
    sha256_hex TEXT NOT NULL,
    state TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE alerted (
    dedup_key TEXT PRIMARY KEY,
    active_since INTEGER NOT NULL
);

CREATE TABLE graphql_budget (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    recorded_at INTEGER NOT NULL,
    reserved_points INTEGER NOT NULL,
    actual_points INTEGER,
    is_hold_verification INTEGER NOT NULL
);
CREATE INDEX idx_graphql_budget_recorded ON graphql_budget (recorded_at);
",
    },
    Migration {
        version: 2,
        name: "0002_hold_verification_hardening",
        sql: r"
CREATE TABLE refresh_seq (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    current_seq INTEGER NOT NULL
);
INSERT INTO refresh_seq (singleton, current_seq) VALUES (1, 0);

ALTER TABLE holds ADD COLUMN registration_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE holds ADD COLUMN last_accepted_refresh_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE holds ADD COLUMN verified_readiness_fingerprint TEXT;
ALTER TABLE holds ADD COLUMN dispatched_at INTEGER;
",
    },
    Migration {
        version: 3,
        name: "0003_active_session_unique_per_pr",
        sql: r"
UPDATE sessions
SET stopped = 1, watching = 0, activity_json = NULL
WHERE stopped = 0
  AND session_id NOT IN (
    SELECT s1.session_id
    FROM sessions s1
    WHERE s1.stopped = 0
      AND NOT EXISTS (
        SELECT 1
        FROM sessions s2
        WHERE s2.pr_key = s1.pr_key
          AND s2.stopped = 0
          AND (
            s2.updated_at > s1.updated_at
            OR (s2.updated_at = s1.updated_at AND s2.session_id > s1.session_id)
          )
      )
  );
CREATE UNIQUE INDEX IF NOT EXISTS idx_sessions_one_active_per_pr
ON sessions (pr_key)
WHERE stopped = 0;
ALTER TABLE sessions ADD COLUMN launch_state TEXT NOT NULL DEFAULT 'active';
",
    },
    Migration {
        version: 4,
        name: "0004_viewer_and_alert_seq",
        sql: r"
ALTER TABLE refreshed ADD COLUMN viewer_login TEXT;
ALTER TABLE refreshed ADD COLUMN viewer_teams_json TEXT;
ALTER TABLE alerted ADD COLUMN claimed_seq INTEGER NOT NULL DEFAULT 0;
",
    },
    Migration {
        version: 5,
        name: "0005_historical_pr_metadata",
        sql: r"
CREATE TABLE past_prs (
    pr_key TEXT PRIMARY KEY,
    owner TEXT NOT NULL,
    repo TEXT NOT NULL,
    number INTEGER NOT NULL,
    pr_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_past_prs_owner_updated ON past_prs (owner, updated_at);
",
    },
    Migration {
        version: 6,
        name: "0006_session_unexpected_exit",
        sql: r"
ALTER TABLE sessions ADD COLUMN unexpected_exit_at INTEGER;
",
    },
];

// ---------------------------------------------------------------------------
// Dedicated SQLite worker implementation
// ---------------------------------------------------------------------------

fn is_default_xdg_db_path(db_path: &Path) -> bool {
    resolve_db_path(None).is_ok_and(|default_path| default_path == db_path)
}

const fn is_sqlite_busy_or_locked(err: &StoreError) -> bool {
    matches!(
        err,
        StoreError::Sqlite(rusqlite::Error::SqliteFailure(ffi_err, _))
            if matches!(
                ffi_err.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            )
    )
}

/// Computes a process-varied exponential/jittered backoff within `10ms..=100ms` so concurrent
/// cold-start processes do not retry WAL initialization in lockstep.
fn init_retry_backoff(attempt: u32) -> Duration {
    let shift = attempt.min(4);
    let base_ms = INIT_RETRY_MIN_BACKOFF_MS
        .saturating_mul(1u64 << shift)
        .min(INIT_RETRY_MAX_BACKOFF_MS);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0u64, |d| u64::from(d.subsec_nanos()));
    let pid = u64::from(std::process::id());
    let mixed = pid
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(nanos)
        .wrapping_add(u64::from(attempt).wrapping_mul(1_442_695_040_888_963_407));
    let jitter_span = (base_ms / 2).max(1);
    let jitter_ms = mixed % jitter_span;
    let total_ms = (base_ms / 2)
        .saturating_add(jitter_ms)
        .clamp(INIT_RETRY_MIN_BACKOFF_MS, INIT_RETRY_MAX_BACKOFF_MS);
    Duration::from_millis(total_ms)
}

fn open_and_migrate_connection(
    db_path: &Path,
    tighten_existing_parent: bool,
) -> Result<Connection, StoreError> {
    if let Some(parent) = db_path.parent()
        && !parent.as_os_str().is_empty()
    {
        create_missing_dirs_0700(parent)?;
        if tighten_existing_parent {
            enforce_dir_mode_0700(parent)?;
        }
    }

    // Pre-create brand-new DB files with mode 0600 so there is zero umask exposure window.
    precreate_db_file_0600(db_path)?;

    let deadline = Instant::now() + INIT_RETRY_DEADLINE;
    let mut attempt: u32 = 0;

    loop {
        match try_open_and_initialize_once(db_path) {
            Ok(conn) => {
                enforce_db_and_sidecar_mode_0600(db_path)?;
                return Ok(conn);
            }
            Err((err, retryable)) => {
                let now = Instant::now();
                if (!retryable && !is_sqlite_busy_or_locked(&err)) || now >= deadline {
                    return Err(err);
                }
                let remaining = deadline.saturating_duration_since(now);
                let sleep_for = init_retry_backoff(attempt).min(remaining);
                attempt = attempt.saturating_add(1);
                debug!(
                    attempt,
                    backoff_ms = sleep_for.as_millis(),
                    error = %err,
                    "retrying SQLite cold-start WAL initialization after lock contention"
                );
                std::thread::sleep(sleep_for);
            }
        }
    }
}

fn try_open_and_initialize_once(db_path: &Path) -> Result<Connection, (StoreError, bool)> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut conn = Connection::open_with_flags(db_path, flags).map_err(|e| (e.into(), false))?;

    // Configure busy_timeout first, then transition to WAL and apply migrations. Because
    // concurrent cold-start processes upgrading SHARED->EXCLUSIVE during `PRAGMA journal_mode=WAL`
    // can receive immediate SQLITE_BUSY despite busy_timeout, callers retry on lock contention.
    conn.pragma_update(None, "busy_timeout", BUSY_TIMEOUT_MS)
        .map_err(|e| (e.into(), false))?;
    let journal_mode: String = conn
        .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))
        .map_err(|e| (e.into(), false))?;
    if !journal_mode.eq_ignore_ascii_case("wal") {
        return Err((
            StoreError::CorruptData(format!(
                "expected SQLite WAL journal_mode, got {journal_mode:?}"
            )),
            true,
        ));
    }
    conn.pragma_update(None, "synchronous", "NORMAL")
        .map_err(|e| (e.into(), false))?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(|e| (e.into(), false))?;

    apply_migrations(&mut conn).map_err(|e| (e, false))?;
    Ok(conn)
}

fn apply_migrations(conn: &mut Connection) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at INTEGER NOT NULL
        );",
    )?;
    tx.commit()?;

    for migration in MIGRATIONS {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let already_applied: bool = tx
            .query_row(
                "SELECT 1 FROM schema_migrations WHERE version = ?1",
                params![migration.version],
                |_| Ok(()),
            )
            .optional()?
            .is_some();

        if !already_applied {
            tx.execute_batch(migration.sql)?;
            let now_nanos = ts_to_nanos(Timestamp::now())?;
            tx.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                params![migration.version, migration.name, now_nanos],
            )?;
        }
        tx.commit()?;
    }
    Ok(())
}

#[cfg(unix)]
fn create_missing_dirs_0700(dir: &Path) -> Result<(), StoreError> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    Ok(())
}

#[cfg(not(unix))]
fn create_missing_dirs_0700(dir: &Path) -> Result<(), StoreError> {
    fs::create_dir_all(dir)?;
    Ok(())
}

#[cfg(unix)]
fn precreate_db_file_0600(db_path: &Path) -> Result<(), StoreError> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(db_path)?;
    // Tighten pre-existing permissive database files BEFORE SQLite initializes WAL or migrations.
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn precreate_db_file_0600(_db_path: &Path) -> Result<(), StoreError> {
    Ok(())
}

#[cfg(unix)]
fn enforce_dir_mode_0700(dir: &Path) -> Result<(), StoreError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(not(unix))]
fn enforce_dir_mode_0700(_dir: &Path) -> Result<(), StoreError> {
    Ok(())
}

#[cfg(unix)]
fn enforce_db_and_sidecar_mode_0600(db_path: &Path) -> Result<(), StoreError> {
    use std::os::unix::fs::PermissionsExt;

    if db_path.exists() {
        fs::set_permissions(db_path, fs::Permissions::from_mode(0o600))?;
    }

    let mut wal = db_path.as_os_str().to_os_string();
    wal.push("-wal");
    let mut shm = db_path.as_os_str().to_os_string();
    shm.push("-shm");

    for sidecar in [Path::new(&wal), Path::new(&shm)] {
        if let Err(err) = fs::set_permissions(sidecar, fs::Permissions::from_mode(0o600))
            && err.kind() != io::ErrorKind::NotFound
        {
            return Err(err.into());
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn enforce_db_and_sidecar_mode_0600(_db_path: &Path) -> Result<(), StoreError> {
    Ok(())
}

fn ts_to_nanos(ts: Timestamp) -> Result<i64, StoreError> {
    i64::try_from(ts.as_nanosecond()).map_err(|_| {
        StoreError::CorruptData(format!("timestamp out of i64 nanosecond range: {ts}"))
    })
}

fn nanos_to_ts(nanos: i64) -> Result<Timestamp, StoreError> {
    Timestamp::from_nanosecond(i128::from(nanos))
        .map_err(|err| StoreError::CorruptData(format!("invalid timestamp nanos {nanos}: {err}")))
}

fn opt_ts_to_nanos(ts: Option<Timestamp>) -> Result<Option<i64>, StoreError> {
    ts.map(ts_to_nanos).transpose()
}

fn opt_nanos_to_ts(nanos: Option<i64>) -> Result<Option<Timestamp>, StoreError> {
    nanos.map(nanos_to_ts).transpose()
}

#[allow(clippy::too_many_lines)]
fn run_actor_loop(mut conn: Connection, db_path: &Path, mut rx: mpsc::Receiver<StoreRequest>) {
    while let Some(request) = rx.blocking_recv() {
        let did_write = match request {
            StoreRequest::DataVersion { reply } => {
                let _ = reply.send(query_data_version(&conn));
                false
            }
            StoreRequest::SchemaVersion { reply } => {
                let _ = reply.send(query_schema_version(&conn));
                false
            }
            StoreRequest::UpsertSnapshot { snapshot, reply } => {
                let res = handle_upsert_snapshot(&mut conn, &snapshot);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::LoadSnapshots { reply } => {
                let _ = reply.send(handle_load_snapshots(&conn));
                false
            }
            StoreRequest::LoadSnapshot { pr_key, reply } => {
                let _ = reply.send(handle_load_snapshot(&conn, &pr_key));
                false
            }
            StoreRequest::DeleteSnapshotsExcept { keep, reply } => {
                let res = handle_delete_snapshots_except(&mut conn, &keep);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::SaveRefreshMetadata { meta, reply } => {
                let res = handle_save_refresh_metadata(&mut conn, &meta);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::LoadRefreshMetadata { reply } => {
                let _ = reply.send(handle_load_refresh_metadata(&conn));
                false
            }
            StoreRequest::UpsertSeen {
                pr_key,
                role,
                marker,
                reply,
            } => {
                let res = handle_upsert_seen(&mut conn, &pr_key, role, &marker);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::LoadSeen {
                pr_key,
                role,
                reply,
            } => {
                let _ = reply.send(handle_load_seen(&conn, &pr_key, role));
                false
            }
            StoreRequest::ClearSeen { pr_key, reply } => {
                let res = handle_clear_seen(&mut conn, &pr_key);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::UpsertSession { session, reply } => {
                let res = handle_upsert_session(&mut conn, &session);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::ReserveActiveSession { session, reply } => {
                let res = handle_reserve_active_session(&mut conn, &session);
                let ok = matches!(res, Ok(SessionReservation::Reserved(_)));
                let _ = reply.send(res);
                ok
            }
            StoreRequest::ReleaseSessionReservation {
                session_id,
                pr_key,
                reply,
            } => {
                let res = handle_release_session_reservation(&mut conn, &session_id, &pr_key);
                let ok = matches!(res, Ok(true));
                let _ = reply.send(res);
                ok
            }
            StoreRequest::FinalizeSessionLaunch {
                session_id,
                pr_key,
                external_session_id,
                rex_block_id,
                now,
                reply,
            } => {
                let res = handle_finalize_session_launch(
                    &mut conn,
                    &session_id,
                    &pr_key,
                    external_session_id.as_deref(),
                    rex_block_id.as_deref(),
                    now,
                );
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::RequestCancelPendingLaunch {
                session_id,
                pr_key,
                now,
                reply,
            } => {
                let res =
                    handle_request_cancel_pending_launch(&mut conn, &session_id, &pr_key, now);
                let ok = matches!(
                    res,
                    Ok(RequestCancelPendingLaunchOutcome::CancelRequested(_))
                );
                let _ = reply.send(res);
                ok
            }
            StoreRequest::LoadSessions { reply } => {
                let _ = reply.send(handle_load_sessions(&conn));
                false
            }
            StoreRequest::LoadSession { session_id, reply } => {
                let _ = reply.send(handle_load_session(&conn, &session_id));
                false
            }
            StoreRequest::StopSessionMatching {
                session_id,
                pr_key,
                now,
                reply,
            } => {
                let res = handle_stop_session_matching(&mut conn, &session_id, &pr_key, now);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::UpdateSessionHeartbeat {
                session_id,
                watching,
                now,
                reply,
            } => {
                let res = handle_update_session_heartbeat(&mut conn, &session_id, watching, now);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::ResumeSessionWorking {
                session_id,
                pr_key,
                now,
                reply,
            } => {
                let res = handle_resume_session_working(&mut conn, &session_id, &pr_key, now);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::UpdateSessionLiveObservation {
                session_id,
                pr_key,
                activity,
                terminal_prompt,
                now,
                reply,
            } => {
                let res = handle_update_session_live_observation(
                    &mut conn,
                    &session_id,
                    &pr_key,
                    activity.as_ref(),
                    terminal_prompt,
                    now,
                );
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::MarkSessionUnexpectedlyStopped {
                session_id,
                pr_key,
                now,
                reply,
            } => {
                let res =
                    handle_mark_session_unexpectedly_stopped(&mut conn, &session_id, &pr_key, now);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::UpdateHoldHeartbeat {
                hold_id,
                revision,
                now,
                reply,
            } => {
                let res = handle_update_hold_heartbeat(&mut conn, &hold_id, revision, now);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::MarkHoldStale {
                hold_id,
                revision,
                reason,
                now,
                reply,
            } => {
                let res = handle_mark_hold_stale(&mut conn, &hold_id, revision, &reason, now);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::MarkHoldGone {
                hold_id,
                revision,
                reason,
                now,
                reply,
            } => {
                let res =
                    handle_mark_hold_gone(&mut conn, &hold_id, revision, reason.as_deref(), now);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::CloseOpenHoldsForSession {
                session_id,
                pr_key,
                reason,
                only_expired,
                now,
                reply,
            } => {
                let res = handle_close_open_holds_for_session(
                    &mut conn,
                    &session_id,
                    &pr_key,
                    reason.as_deref(),
                    only_expired,
                    now,
                );
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::AllocateRefreshSeq { reply } => {
                let res = handle_allocate_refresh_seq(&mut conn);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::UpsertHoldReplacingOpen { hold, now, reply } => {
                let res = handle_upsert_hold_replacing_open(&mut conn, *hold, now);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::ApplyHoldVerification { update, now, reply } => {
                let res = handle_apply_hold_verification(&mut conn, &update, now);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::UpdateHoldVerification {
                hold_id,
                revision,
                verification,
                readiness_evidence,
                now,
                reply,
            } => {
                let res = handle_update_hold_verification(
                    &mut conn,
                    &hold_id,
                    revision,
                    &verification,
                    readiness_evidence.as_deref(),
                    now,
                );
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::ConfirmHoldDispatchable {
                hold_id,
                revision,
                session_id,
                pr_key,
                head_sha,
                expected_readiness_fingerprint,
                cancel,
                now,
                reply,
            } => {
                let res = handle_confirm_hold_dispatchable(
                    &mut conn,
                    &hold_id,
                    revision,
                    &session_id,
                    &pr_key,
                    &head_sha,
                    expected_readiness_fingerprint.as_deref(),
                    cancel.as_ref(),
                    now,
                );
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::LoadHold { hold_id, reply } => {
                let _ = reply.send(handle_load_hold(&conn, &hold_id));
                false
            }
            StoreRequest::LoadHoldWithMeta { hold_id, reply } => {
                let _ = reply.send(handle_load_hold_with_meta(&conn, &hold_id));
                false
            }
            StoreRequest::LoadOpenHolds { reply } => {
                let _ = reply.send(handle_load_open_holds(&conn));
                false
            }
            StoreRequest::DecideHold {
                request,
                now,
                reply,
            } => {
                let res = handle_decide_hold(&mut conn, &request, now);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::UpsertQuestionReplacingOpen {
                question,
                now,
                reply,
            } => {
                let res = handle_upsert_question_replacing_open(&mut conn, *question, now);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::LoadQuestion { question_id, reply } => {
                let _ = reply.send(handle_load_question(&conn, &question_id));
                false
            }
            StoreRequest::LoadQuestionsForPr { pr_key, reply } => {
                let _ = reply.send(handle_load_questions_for_pr(&conn, &pr_key));
                false
            }
            StoreRequest::LoadOpenQuestions { reply } => {
                let _ = reply.send(handle_load_open_questions(&conn));
                false
            }
            StoreRequest::LoadAllQuestions { reply } => {
                let _ = reply.send(handle_load_all_questions(&conn));
                false
            }
            StoreRequest::SettleQuestion {
                question_id,
                pr_key,
                now,
                reply,
            } => {
                let res = handle_settle_question(&mut conn, &question_id, &pr_key, now);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::FinishWorkflowForPr {
                pr_key,
                session_id,
                now,
                reply,
            } => {
                let res =
                    handle_finish_workflow_for_pr(&mut conn, &pr_key, session_id.as_deref(), now);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::AnswerQuestion {
                request,
                now,
                reply,
            } => {
                let res = handle_answer_question(&mut conn, &request, now);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::InsertStoryEvent { story, reply } => {
                let res = handle_insert_story_event(&mut conn, &story);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::InsertStoryEventsBatch { stories, reply } => {
                let res = handle_insert_story_events_batch(&mut conn, &stories);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::LoadStoryEvents { pr_key, reply } => {
                let _ = reply.send(handle_load_story_events(&conn, &pr_key));
                false
            }
            StoreRequest::LoadAllStoryEvents { reply } => {
                let _ = reply.send(handle_load_all_story_events(&conn));
                false
            }
            StoreRequest::UpsertPastPrsBatch { prs, reply } => {
                let res = handle_upsert_past_prs_batch(&mut conn, &prs);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::LoadPastPrs { reply } => {
                let _ = reply.send(handle_load_past_prs(&conn));
                false
            }
            StoreRequest::UpsertBackfillWatermark { watermark, reply } => {
                let res = handle_upsert_backfill_watermark(&mut conn, &watermark);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::LoadBackfillWatermark { owner, reply } => {
                let _ = reply.send(handle_load_backfill_watermark(&conn, &owner));
                false
            }
            StoreRequest::LoadAllBackfillWatermarks { reply } => {
                let _ = reply.send(handle_load_all_backfill_watermarks(&conn));
                false
            }
            StoreRequest::UpsertReport { report, reply } => {
                let res = handle_upsert_report(&mut conn, &report);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::LoadReport { iso_week, reply } => {
                let _ = reply.send(handle_load_report(&conn, &iso_week));
                false
            }
            StoreRequest::UpsertAlert { alert, reply } => {
                let res = handle_upsert_alert(&mut conn, &alert);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::LoadAlerts { reply } => {
                let _ = reply.send(handle_load_alerts(&conn));
                false
            }
            StoreRequest::LoadAlertWatermark { reply } => {
                let _ = reply.send(handle_load_alert_watermark(&conn));
                false
            }
            StoreRequest::ClaimAlerts {
                dedup_keys,
                now,
                reply,
            } => {
                let res = handle_claim_alerts(&mut conn, &dedup_keys, now);
                let ok = res.as_ref().is_ok_and(|claimed| !claimed.is_empty());
                let _ = reply.send(res);
                ok
            }
            StoreRequest::PruneAlertsExcept {
                keep_keys,
                max_claimed_seq,
                reply,
            } => {
                let res = handle_prune_alerts_except(&mut conn, &keep_keys, max_claimed_seq);
                let ok = res.as_ref().is_ok_and(|removed| *removed > 0);
                let _ = reply.send(res);
                ok
            }
            StoreRequest::ReserveGraphqlPoints {
                now,
                estimated_cost,
                is_hold_verification,
                is_stale_reread,
                reply,
            } => {
                let res = handle_reserve_graphql_points(
                    &mut conn,
                    now,
                    estimated_cost,
                    is_hold_verification,
                    is_stale_reread,
                );
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::ReconcileGraphqlPoints {
                reservation_id,
                actual_cost,
                reply,
            } => {
                let res = handle_reconcile_graphql_points(&mut conn, reservation_id, actual_cost);
                let ok = res.is_ok();
                let _ = reply.send(res);
                ok
            }
            StoreRequest::GraphqlBudgetUsed { now, reply } => {
                let _ = reply.send(handle_graphql_budget_used(&conn, now));
                false
            }
        };

        if did_write && let Err(err) = enforce_db_and_sidecar_mode_0600(db_path) {
            debug!(error = %err, "failed to tighten SQLite sidecar permissions after write");
        }
    }
}

fn query_data_version(conn: &Connection) -> Result<u64, StoreError> {
    let raw: i64 = conn.query_row("PRAGMA data_version", [], |row| row.get(0))?;
    u64::try_from(raw)
        .map_err(|_| StoreError::CorruptData(format!("negative PRAGMA data_version: {raw}")))
}

fn query_schema_version(conn: &Connection) -> Result<i64, StoreError> {
    let version: Option<i64> =
        conn.query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })?;
    Ok(version.unwrap_or(0))
}

fn handle_upsert_snapshot(conn: &mut Connection, snap: &StoredSnapshot) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let pr_slug = snap.pr.key.slug();
    let incoming_updated = ts_to_nanos(snap.updated_at)?;
    let incoming_detail = opt_ts_to_nanos(snap.detail_refreshed_at)?;

    // Reject stale snapshot regressions atomically so an out-of-order older refresh response can
    // never overwrite a fresher snapshot or newer PR detail.
    let existing: Option<(i64, Option<i64>)> = tx
        .query_row(
            "SELECT updated_at, detail_refreshed_at FROM snapshots WHERE pr_key = ?1",
            params![pr_slug],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((existing_updated, existing_detail)) = existing {
        if incoming_updated < existing_updated {
            tx.commit()?;
            return Ok(());
        }
        if let Some(existing_det) = existing_detail {
            match incoming_detail {
                Some(incoming_det) if incoming_det < existing_det => {
                    tx.commit()?;
                    return Ok(());
                }
                None if incoming_updated < existing_det => {
                    tx.commit()?;
                    return Ok(());
                }
                _ => {}
            }
        }
    }

    let pr_json = serde_json::to_string(&snap.pr)?;
    let number = i64::try_from(snap.pr.key.number())
        .map_err(|_| StoreError::CorruptData("PR number exceeds i64".to_owned()))?;
    tx.execute(
        "INSERT INTO snapshots (pr_key, owner, repo, number, pr_json, overview_fingerprint, updated_at, detail_refreshed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(pr_key) DO UPDATE SET
            pr_json = excluded.pr_json,
            overview_fingerprint = excluded.overview_fingerprint,
            updated_at = excluded.updated_at,
            detail_refreshed_at = excluded.detail_refreshed_at",
        params![
            pr_slug,
            snap.pr.key.owner(),
            snap.pr.key.repo(),
            number,
            pr_json,
            snap.overview_fingerprint,
            incoming_updated,
            incoming_detail,
        ],
    )?;
    tx.commit()?;
    Ok(())
}

fn handle_load_snapshots(conn: &Connection) -> Result<Vec<StoredSnapshot>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT pr_json, overview_fingerprint, updated_at, detail_refreshed_at
         FROM snapshots
         ORDER BY owner ASC, repo ASC, number ASC",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, Option<i64>>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (pr_json, overview_fingerprint, updated_nanos, detail_nanos) = row?;
        let pr: PullRequest = serde_json::from_str(&pr_json)?;
        out.push(StoredSnapshot {
            pr,
            overview_fingerprint,
            updated_at: nanos_to_ts(updated_nanos)?,
            detail_refreshed_at: opt_nanos_to_ts(detail_nanos)?,
        });
    }
    Ok(out)
}

fn handle_load_snapshot(
    conn: &Connection,
    pr_key: &PrKey,
) -> Result<Option<StoredSnapshot>, StoreError> {
    let row = conn
        .query_row(
            "SELECT pr_json, overview_fingerprint, updated_at, detail_refreshed_at
             FROM snapshots WHERE pr_key = ?1",
            params![pr_key.slug()],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((pr_json, overview_fingerprint, updated_nanos, detail_nanos)) = row else {
        return Ok(None);
    };
    let pr: PullRequest = serde_json::from_str(&pr_json)?;
    Ok(Some(StoredSnapshot {
        pr,
        overview_fingerprint,
        updated_at: nanos_to_ts(updated_nanos)?,
        detail_refreshed_at: opt_nanos_to_ts(detail_nanos)?,
    }))
}

fn handle_delete_snapshots_except(
    conn: &mut Connection,
    keep: &[PrKey],
) -> Result<usize, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let keep_slugs: std::collections::BTreeSet<String> = keep.iter().map(PrKey::slug).collect();
    let existing: Vec<String> = {
        let mut stmt = tx.prepare("SELECT pr_key FROM snapshots")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    let mut deleted = 0usize;
    for slug in existing {
        if !keep_slugs.contains(&slug) {
            deleted += tx.execute("DELETE FROM snapshots WHERE pr_key = ?1", params![slug])?;
        }
    }
    tx.commit()?;
    Ok(deleted)
}

fn handle_save_refresh_metadata(
    conn: &mut Connection,
    meta: &RefreshMetadata,
) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let cleaned_login = meta
        .viewer_login
        .as_deref()
        .map(clean_single_line)
        .filter(|s| !s.is_empty());
    let mut cleaned_teams: Vec<String> = Vec::new();
    for raw_team in &meta.viewer_teams {
        let cleaned = clean_single_line(raw_team);
        if !cleaned.is_empty()
            && !cleaned_teams
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&cleaned))
        {
            cleaned_teams.push(cleaned);
        }
    }
    let viewer_teams_json = if cleaned_login.is_some() || !cleaned_teams.is_empty() {
        Some(serde_json::to_string(&cleaned_teams)?)
    } else {
        None
    };

    tx.execute(
        "INSERT INTO refreshed (singleton, last_complete_refresh_at, rate_limit_remaining, rate_limit_reset_at, offline_since, viewer_login, viewer_teams_json)
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(singleton) DO UPDATE SET
            last_complete_refresh_at = excluded.last_complete_refresh_at,
            rate_limit_remaining = excluded.rate_limit_remaining,
            rate_limit_reset_at = excluded.rate_limit_reset_at,
            offline_since = excluded.offline_since,
            viewer_login = excluded.viewer_login,
            viewer_teams_json = excluded.viewer_teams_json",
        params![
            opt_ts_to_nanos(meta.last_complete_refresh_at)?,
            meta.rate_limit_remaining.map(i64::from),
            opt_ts_to_nanos(meta.rate_limit_reset_at)?,
            opt_ts_to_nanos(meta.offline_since)?,
            cleaned_login,
            viewer_teams_json,
        ],
    )?;
    tx.commit()?;
    Ok(())
}

fn handle_load_refresh_metadata(conn: &Connection) -> Result<RefreshMetadata, StoreError> {
    let row = conn
        .query_row(
            "SELECT last_complete_refresh_at, rate_limit_remaining, rate_limit_reset_at, offline_since, viewer_login, viewer_teams_json
             FROM refreshed WHERE singleton = 1",
            [],
            |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()?;

    let Some((
        last_refresh,
        remaining,
        reset_at,
        offline_since,
        viewer_login_raw,
        viewer_teams_json,
    )) = row
    else {
        return Ok(RefreshMetadata::default());
    };
    let rate_limit_remaining = remaining
        .map(|v| {
            u32::try_from(v)
                .map_err(|_| StoreError::CorruptData(format!("invalid rate_limit_remaining: {v}")))
        })
        .transpose()?;
    let viewer_login = viewer_login_raw
        .as_deref()
        .map(clean_single_line)
        .filter(|s| !s.is_empty());
    let viewer_teams: Vec<String> = match viewer_teams_json {
        Some(json_str) if !json_str.is_empty() => {
            let raw: Vec<String> = serde_json::from_str(&json_str)?;
            let mut out = Vec::new();
            for t in raw {
                let cleaned = clean_single_line(&t);
                if !cleaned.is_empty()
                    && !out
                        .iter()
                        .any(|e: &String| e.eq_ignore_ascii_case(&cleaned))
                {
                    out.push(cleaned);
                }
            }
            out
        }
        _ => Vec::new(),
    };

    Ok(RefreshMetadata {
        last_complete_refresh_at: opt_nanos_to_ts(last_refresh)?,
        rate_limit_remaining,
        rate_limit_reset_at: opt_nanos_to_ts(reset_at)?,
        offline_since: opt_nanos_to_ts(offline_since)?,
        viewer_login,
        viewer_teams,
    })
}

fn handle_upsert_seen(
    conn: &mut Connection,
    pr_key: &PrKey,
    role: Role,
    marker: &SeenMarker,
) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let lifecycle_json = serde_json::to_string(&marker.lifecycle_state)?;
    let events_json = serde_json::to_string(&marker.seen_event_ids)?;
    tx.execute(
        "INSERT INTO seen (pr_key, role, seen_at, head_sha, resolved_threads, total_threads,
                           checks_failing, conflicting, was_merge_ready, lifecycle_state, seen_event_ids_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(pr_key, role) DO UPDATE SET
            seen_at = excluded.seen_at,
            head_sha = excluded.head_sha,
            resolved_threads = excluded.resolved_threads,
            total_threads = excluded.total_threads,
            checks_failing = excluded.checks_failing,
            conflicting = excluded.conflicting,
            was_merge_ready = excluded.was_merge_ready,
            lifecycle_state = excluded.lifecycle_state,
            seen_event_ids_json = excluded.seen_event_ids_json",
        params![
            pr_key.slug(),
            role.as_str(),
            ts_to_nanos(marker.seen_at)?,
            marker.head_sha,
            i64::from(marker.resolved_threads),
            i64::from(marker.total_threads),
            i64::from(marker.checks_failing),
            i64::from(marker.conflicting),
            i64::from(marker.was_merge_ready),
            lifecycle_json,
            events_json,
        ],
    )?;
    tx.commit()?;
    Ok(())
}

fn handle_load_seen(
    conn: &Connection,
    pr_key: &PrKey,
    role: Role,
) -> Result<Option<SeenMarker>, StoreError> {
    let row = conn
        .query_row(
            "SELECT seen_at, head_sha, resolved_threads, total_threads, checks_failing,
                    conflicting, was_merge_ready, lifecycle_state, seen_event_ids_json
             FROM seen WHERE pr_key = ?1 AND role = ?2",
            params![pr_key.slug(), role.as_str()],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                ))
            },
        )
        .optional()?;

    let Some((
        seen_at,
        head_sha,
        resolved,
        total,
        checks_failing,
        conflicting,
        was_merge_ready,
        lifecycle_json,
        events_json,
    )) = row
    else {
        return Ok(None);
    };

    Ok(Some(SeenMarker {
        seen_at: nanos_to_ts(seen_at)?,
        head_sha,
        resolved_threads: u32::try_from(resolved).map_err(|_| {
            StoreError::CorruptData(format!("invalid resolved_threads: {resolved}"))
        })?,
        total_threads: u32::try_from(total)
            .map_err(|_| StoreError::CorruptData(format!("invalid total_threads: {total}")))?,
        checks_failing: checks_failing != 0,
        conflicting: conflicting != 0,
        was_merge_ready: was_merge_ready != 0,
        lifecycle_state: serde_json::from_str::<PrLifecycleState>(&lifecycle_json)?,
        seen_event_ids: serde_json::from_str::<Vec<String>>(&events_json)?,
    }))
}

fn handle_clear_seen(conn: &mut Connection, pr_key: &PrKey) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute("DELETE FROM seen WHERE pr_key = ?1", params![pr_key.slug()])?;
    tx.commit()?;
    Ok(())
}

type RawSessionRow = (
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    Option<String>,
    i64,
    String,
    Option<i64>,
    Option<i64>,
    i64,
    i64,
    i64,
);

fn parse_launch_state_str(raw: &str) -> Result<SessionLaunchState, StoreError> {
    match raw {
        "active" => Ok(SessionLaunchState::Active),
        "pending" => Ok(SessionLaunchState::Pending),
        "cancelling" => Ok(SessionLaunchState::Cancelling),
        other => Err(StoreError::CorruptData(format!(
            "invalid session launch_state: {other:?}"
        ))),
    }
}

fn extract_raw_session_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawSessionRow> {
    Ok((
        r.get::<_, String>(0)?,
        r.get::<_, String>(1)?,
        r.get::<_, String>(2)?,
        r.get::<_, String>(3)?,
        r.get::<_, String>(4)?,
        r.get::<_, Option<String>>(5)?,
        r.get::<_, Option<String>>(6)?,
        r.get::<_, Option<String>>(7)?,
        r.get::<_, i64>(8)?,
        r.get::<_, Option<String>>(9)?,
        r.get::<_, i64>(10)?,
        r.get::<_, String>(11)?,
        r.get::<_, Option<i64>>(12)?,
        r.get::<_, Option<i64>>(13)?,
        r.get::<_, i64>(14)?,
        r.get::<_, i64>(15)?,
        r.get::<_, i64>(16)?,
    ))
}

fn decode_session_row(row: RawSessionRow) -> Result<StoredSession, StoreError> {
    let (
        session_id,
        pr_key_s,
        provider_s,
        role_s,
        finish_s,
        external_session_id,
        rex_block_id,
        activity_json,
        watching,
        prompt_json,
        stopped,
        launch_state_s,
        unexpected_exit_at,
        heartbeat_at,
        state_changed_at,
        created_at,
        updated_at,
    ) = row;

    let pr_key = PrKey::parse(&pr_key_s)
        .map_err(|err| StoreError::CorruptData(format!("invalid session pr_key: {err}")))?;
    let provider = AgentProvider::from_str(&provider_s)
        .map_err(|err| StoreError::CorruptData(format!("invalid session provider: {err}")))?;
    let role = parse_role_str(&role_s)?;
    let finish_mode = parse_finish_str(&finish_s)?;
    let launch_state = parse_launch_state_str(&launch_state_s)?;
    let activity = activity_json
        .as_deref()
        .map(serde_json::from_str::<AgentActivity>)
        .transpose()?;
    let terminal_prompt = prompt_json
        .as_deref()
        .map(serde_json::from_str::<TerminalPrompt>)
        .transpose()?;

    Ok(StoredSession {
        session_id,
        pr_key,
        provider,
        role,
        finish_mode,
        external_session_id,
        rex_block_id,
        activity,
        watching: watching != 0,
        terminal_prompt,
        stopped: stopped != 0,
        launch_state,
        unexpected_exit_at: opt_nanos_to_ts(unexpected_exit_at)?,
        heartbeat_at: opt_nanos_to_ts(heartbeat_at)?,
        state_changed_at: nanos_to_ts(state_changed_at)?,
        created_at: nanos_to_ts(created_at)?,
        updated_at: nanos_to_ts(updated_at)?,
    })
}

fn handle_upsert_session(conn: &mut Connection, session: &StoredSession) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let target_slug = session.pr_key.slug();
    let existing: Option<(String, i64, String)> = tx
        .query_row(
            "SELECT pr_key, stopped, launch_state FROM sessions WHERE session_id = ?1",
            params![session.session_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some((actual_pr, stopped_flag, existing_launch_state)) = existing {
        if actual_pr != target_slug {
            return Err(StoreError::SessionPrMismatch {
                session_id: session.session_id.clone(),
                actual_pr,
                expected_pr: target_slug,
            });
        }
        if stopped_flag != 0 || existing_launch_state == SessionLaunchState::Cancelling.as_str() {
            return Err(StoreError::SessionAlreadyStopped {
                session_id: session.session_id.clone(),
            });
        }
    }

    let activity_json = session
        .activity
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let prompt_json = session
        .terminal_prompt
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;

    if !session.stopped {
        tx.execute(
            "UPDATE sessions SET unexpected_exit_at = NULL WHERE pr_key = ?1 AND unexpected_exit_at IS NOT NULL",
            params![target_slug],
        )?;
    }

    tx.execute(
        "INSERT INTO sessions (session_id, pr_key, provider, role, finish_mode,
                               external_session_id, rex_block_id, activity_json, watching,
                               terminal_prompt, stopped, launch_state, unexpected_exit_at,
                               heartbeat_at, state_changed_at, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
         ON CONFLICT(session_id) DO UPDATE SET
            provider = excluded.provider,
            role = excluded.role,
            finish_mode = excluded.finish_mode,
            external_session_id = excluded.external_session_id,
            rex_block_id = excluded.rex_block_id,
            activity_json = excluded.activity_json,
            watching = excluded.watching,
            terminal_prompt = excluded.terminal_prompt,
            stopped = excluded.stopped,
            unexpected_exit_at = excluded.unexpected_exit_at,
            heartbeat_at = excluded.heartbeat_at,
            state_changed_at = excluded.state_changed_at,
            updated_at = excluded.updated_at",
        params![
            session.session_id,
            target_slug,
            session.provider.id(),
            session.role.as_str(),
            session.finish_mode.as_str(),
            session.external_session_id,
            session.rex_block_id,
            activity_json,
            i64::from(session.watching),
            prompt_json,
            i64::from(session.stopped),
            session.launch_state.as_str(),
            opt_ts_to_nanos(session.unexpected_exit_at)?,
            opt_ts_to_nanos(session.heartbeat_at)?,
            ts_to_nanos(session.state_changed_at)?,
            ts_to_nanos(session.created_at)?,
            ts_to_nanos(session.updated_at)?,
        ],
    )?;
    tx.commit()?;
    Ok(())
}

fn handle_reserve_active_session(
    conn: &mut Connection,
    session: &StoredSession,
) -> Result<SessionReservation, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let target_slug = session.pr_key.slug();

    let existing_by_id: Option<RawSessionRow> = tx
        .query_row(
            "SELECT session_id, pr_key, provider, role, finish_mode, external_session_id,
                    rex_block_id, activity_json, watching, terminal_prompt, stopped,
                    launch_state, unexpected_exit_at, heartbeat_at, state_changed_at, created_at, updated_at
             FROM sessions WHERE session_id = ?1",
            params![session.session_id],
            extract_raw_session_row,
        )
        .optional()?;
    if let Some(raw) = existing_by_id {
        let decoded = decode_session_row(raw)?;
        if decoded.pr_key != session.pr_key {
            return Err(StoreError::SessionPrMismatch {
                session_id: session.session_id.clone(),
                actual_pr: decoded.pr_key.slug(),
                expected_pr: target_slug,
            });
        }
        if decoded.stopped {
            return Err(StoreError::SessionAlreadyStopped {
                session_id: session.session_id.clone(),
            });
        }
        return Ok(SessionReservation::AlreadyActive(decoded));
    }

    let existing_active: Option<RawSessionRow> = tx
        .query_row(
            "SELECT session_id, pr_key, provider, role, finish_mode, external_session_id,
                    rex_block_id, activity_json, watching, terminal_prompt, stopped,
                    launch_state, unexpected_exit_at, heartbeat_at, state_changed_at, created_at, updated_at
             FROM sessions
             WHERE pr_key = ?1 AND stopped = 0
             ORDER BY updated_at DESC, session_id ASC
             LIMIT 1",
            params![target_slug],
            extract_raw_session_row,
        )
        .optional()?;
    if let Some(raw) = existing_active {
        return Ok(SessionReservation::AlreadyActive(decode_session_row(raw)?));
    }

    let mut reserved = session.clone();
    reserved.stopped = false;
    reserved.unexpected_exit_at = None;
    let activity_json = reserved
        .activity
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let prompt_json = reserved
        .terminal_prompt
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;

    // Starting a replacement session clears any prior unresolved unexpected exit on this PR.
    tx.execute(
        "UPDATE sessions SET unexpected_exit_at = NULL WHERE pr_key = ?1 AND unexpected_exit_at IS NOT NULL",
        params![target_slug],
    )?;

    tx.execute(
        "INSERT INTO sessions (session_id, pr_key, provider, role, finish_mode,
                               external_session_id, rex_block_id, activity_json, watching,
                               terminal_prompt, stopped, launch_state, unexpected_exit_at,
                               heartbeat_at, state_changed_at, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, ?11, NULL, ?12, ?13, ?14, ?15)",
        params![
            reserved.session_id,
            target_slug,
            reserved.provider.id(),
            reserved.role.as_str(),
            reserved.finish_mode.as_str(),
            reserved.external_session_id,
            reserved.rex_block_id,
            activity_json,
            i64::from(reserved.watching),
            prompt_json,
            reserved.launch_state.as_str(),
            opt_ts_to_nanos(reserved.heartbeat_at)?,
            ts_to_nanos(reserved.state_changed_at)?,
            ts_to_nanos(reserved.created_at)?,
            ts_to_nanos(reserved.updated_at)?,
        ],
    )?;
    tx.commit()?;
    Ok(SessionReservation::Reserved(reserved))
}

fn handle_release_session_reservation(
    conn: &mut Connection,
    session_id: &str,
    pr_key: &PrKey,
) -> Result<bool, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let deleted = tx.execute(
        "DELETE FROM sessions WHERE session_id = ?1 AND pr_key = ?2 AND stopped = 0",
        params![session_id, pr_key.slug()],
    )?;
    tx.commit()?;
    Ok(deleted == 1)
}

fn handle_finalize_session_launch(
    conn: &mut Connection,
    session_id: &str,
    pr_key: &PrKey,
    external_session_id: Option<&str>,
    rex_block_id: Option<&str>,
    now: Timestamp,
) -> Result<FinalizeSessionOutcome, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let slug = pr_key.slug();
    let now_nanos = ts_to_nanos(now)?;
    let existing: Option<RawSessionRow> = tx
        .query_row(
            "SELECT session_id, pr_key, provider, role, finish_mode, external_session_id,
                    rex_block_id, activity_json, watching, terminal_prompt, stopped,
                    launch_state, unexpected_exit_at, heartbeat_at, state_changed_at, created_at, updated_at
             FROM sessions WHERE session_id = ?1 AND pr_key = ?2",
            params![session_id, slug],
            extract_raw_session_row,
        )
        .optional()?;
    let Some(raw) = existing else {
        tx.commit()?;
        return Ok(FinalizeSessionOutcome::CancelledWhileLaunching(None));
    };
    let decoded = decode_session_row(raw)?;
    if decoded.stopped {
        tx.commit()?;
        return Ok(FinalizeSessionOutcome::CancelledWhileLaunching(None));
    }

    if decoded.launch_state == SessionLaunchState::Cancelling {
        // Persist newly returned external handles while keeping `launch_state = 'cancelling'` and
        // `stopped = 0`, so cleanup or a retry `stop` has the handle and no duplicate launch can
        // race cleanup.
        tx.execute(
            "UPDATE sessions
             SET external_session_id = ?1, rex_block_id = ?2, heartbeat_at = ?3, updated_at = ?3
             WHERE session_id = ?4 AND pr_key = ?5 AND stopped = 0",
            params![
                external_session_id,
                rex_block_id,
                now_nanos,
                session_id,
                slug
            ],
        )?;
        let updated: Option<RawSessionRow> = tx
            .query_row(
                "SELECT session_id, pr_key, provider, role, finish_mode, external_session_id,
                        rex_block_id, activity_json, watching, terminal_prompt, stopped,
                        launch_state, unexpected_exit_at, heartbeat_at, state_changed_at, created_at, updated_at
                 FROM sessions WHERE session_id = ?1",
                params![session_id],
                extract_raw_session_row,
            )
            .optional()?;
        tx.commit()?;
        return Ok(FinalizeSessionOutcome::CancelledWhileLaunching(
            updated.map(decode_session_row).transpose()?.map(Box::new),
        ));
    }

    let updated = tx.execute(
        "UPDATE sessions
         SET external_session_id = ?1, rex_block_id = ?2, launch_state = 'active',
             heartbeat_at = ?3, updated_at = ?3
         WHERE session_id = ?4 AND pr_key = ?5 AND stopped = 0",
        params![
            external_session_id,
            rex_block_id,
            now_nanos,
            session_id,
            slug
        ],
    )?;
    if updated == 0 {
        tx.commit()?;
        return Ok(FinalizeSessionOutcome::CancelledWhileLaunching(None));
    }
    let row: Option<RawSessionRow> = tx
        .query_row(
            "SELECT session_id, pr_key, provider, role, finish_mode, external_session_id,
                    rex_block_id, activity_json, watching, terminal_prompt, stopped,
                    launch_state, unexpected_exit_at, heartbeat_at, state_changed_at, created_at, updated_at
             FROM sessions WHERE session_id = ?1",
            params![session_id],
            extract_raw_session_row,
        )
        .optional()?;
    tx.commit()?;
    Ok(row.map(decode_session_row).transpose()?.map_or(
        FinalizeSessionOutcome::CancelledWhileLaunching(None),
        |session| FinalizeSessionOutcome::Finalized(Box::new(session)),
    ))
}

fn handle_request_cancel_pending_launch(
    conn: &mut Connection,
    session_id: &str,
    pr_key: &PrKey,
    now: Timestamp,
) -> Result<RequestCancelPendingLaunchOutcome, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let slug = pr_key.slug();
    let existing: Option<RawSessionRow> = tx
        .query_row(
            "SELECT session_id, pr_key, provider, role, finish_mode, external_session_id,
                    rex_block_id, activity_json, watching, terminal_prompt, stopped,
                    launch_state, unexpected_exit_at, heartbeat_at, state_changed_at, created_at, updated_at
             FROM sessions WHERE session_id = ?1",
            params![session_id],
            extract_raw_session_row,
        )
        .optional()?;
    let Some(raw) = existing else {
        tx.commit()?;
        return Ok(RequestCancelPendingLaunchOutcome::StaleOrEnded);
    };
    let decoded = decode_session_row(raw)?;
    if decoded.pr_key != *pr_key || decoded.stopped {
        tx.commit()?;
        return Ok(RequestCancelPendingLaunchOutcome::StaleOrEnded);
    }

    match decoded.launch_state {
        SessionLaunchState::Pending => {
            let now_nanos = ts_to_nanos(now)?;
            tx.execute(
                "UPDATE sessions
                 SET launch_state = 'cancelling', updated_at = ?1
                 WHERE session_id = ?2 AND pr_key = ?3 AND stopped = 0 AND launch_state = 'pending'",
                params![now_nanos, session_id, slug],
            )?;
            let updated: Option<RawSessionRow> = tx
                .query_row(
                    "SELECT session_id, pr_key, provider, role, finish_mode, external_session_id,
                            rex_block_id, activity_json, watching, terminal_prompt, stopped,
                            launch_state, unexpected_exit_at, heartbeat_at, state_changed_at, created_at, updated_at
                     FROM sessions WHERE session_id = ?1",
                    params![session_id],
                    extract_raw_session_row,
                )
                .optional()?;
            tx.commit()?;
            Ok(updated
                .map(decode_session_row)
                .transpose()?
                .map_or(RequestCancelPendingLaunchOutcome::StaleOrEnded, |session| {
                    RequestCancelPendingLaunchOutcome::CancelRequested(Box::new(session))
                }))
        }
        SessionLaunchState::Cancelling
            if decoded.rex_block_id.is_none() && decoded.external_session_id.is_none() =>
        {
            tx.commit()?;
            Ok(RequestCancelPendingLaunchOutcome::CancelRequested(
                Box::new(decoded),
            ))
        }
        SessionLaunchState::Active | SessionLaunchState::Cancelling => {
            tx.commit()?;
            Ok(RequestCancelPendingLaunchOutcome::ReadyToStop(Box::new(
                decoded,
            )))
        }
    }
}

fn handle_load_session(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<StoredSession>, StoreError> {
    let sessions = handle_load_sessions(conn)?;
    Ok(sessions.into_iter().find(|s| s.session_id == session_id))
}

fn handle_stop_session_matching(
    conn: &mut Connection,
    session_id: &str,
    pr_key: &PrKey,
    now: Timestamp,
) -> Result<StopSessionStoreOutcome, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let slug = pr_key.slug();
    let existing: Option<(String, i64, Option<i64>)> = tx
        .query_row(
            "SELECT pr_key, stopped, unexpected_exit_at FROM sessions WHERE session_id = ?1",
            params![session_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;

    let Some((actual_pr, stopped_flag, unexpected_exit)) = existing else {
        return Ok(StopSessionStoreOutcome::NotFound);
    };
    if actual_pr != slug {
        return Ok(StopSessionStoreOutcome::PrMismatch { actual_pr });
    }
    if stopped_flag != 0 && unexpected_exit.is_none() {
        return Ok(StopSessionStoreOutcome::AlreadyStopped);
    }

    let now_nanos = ts_to_nanos(now)?;
    tx.execute(
        "UPDATE sessions
         SET stopped = 1, watching = 0, activity_json = NULL, launch_state = 'active',
             unexpected_exit_at = NULL, state_changed_at = ?1, updated_at = ?1
         WHERE session_id = ?2 AND pr_key = ?3",
        params![now_nanos, session_id, slug],
    )?;

    let gone_state = serde_json::to_string(&HoldState::Gone {
        reason: Some("Session stopped".to_owned()),
    })?;
    let settled_state = serde_json::to_string(&QuestionState::Settled)?;

    let closed_holds = tx.execute(
        "UPDATE holds
         SET state_kind = 'gone', state_json = ?1, updated_at = ?2
         WHERE session_id = ?3 AND pr_key = ?4
               AND state_kind IN ('open', 'approved') AND dispatched_at IS NULL",
        params![gone_state, now_nanos, session_id, slug],
    )?;
    let settled_questions = tx.execute(
        "UPDATE questions
         SET state_kind = 'settled', state_json = ?1, updated_at = ?2
         WHERE session_id = ?3 AND pr_key = ?4 AND state_kind IN ('open', 'answered')",
        params![settled_state, now_nanos, session_id, slug],
    )?;

    tx.commit()?;
    Ok(StopSessionStoreOutcome::Stopped {
        closed_holds,
        settled_questions,
    })
}

fn handle_load_sessions(conn: &Connection) -> Result<Vec<StoredSession>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT session_id, pr_key, provider, role, finish_mode, external_session_id,
                rex_block_id, activity_json, watching, terminal_prompt, stopped,
                launch_state, unexpected_exit_at, heartbeat_at, state_changed_at, created_at, updated_at
         FROM sessions
         ORDER BY updated_at DESC, session_id ASC",
    )?;
    let rows = stmt.query_map([], extract_raw_session_row)?;

    let mut out = Vec::new();
    for row in rows {
        out.push(decode_session_row(row?)?);
    }
    Ok(out)
}

fn handle_update_session_heartbeat(
    conn: &mut Connection,
    session_id: &str,
    watching: Option<bool>,
    now: Timestamp,
) -> Result<bool, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now_nanos = ts_to_nanos(now)?;
    let updated = match watching {
        Some(true) => tx.execute(
            "UPDATE sessions
             SET heartbeat_at = ?1, watching = 1, activity_json = NULL, updated_at = ?1
             WHERE session_id = ?2 AND stopped = 0",
            params![now_nanos, session_id],
        )?,
        Some(false) => tx.execute(
            "UPDATE sessions
             SET heartbeat_at = ?1, watching = 0, updated_at = ?1
             WHERE session_id = ?2 AND stopped = 0",
            params![now_nanos, session_id],
        )?,
        None => tx.execute(
            "UPDATE sessions
             SET heartbeat_at = ?1, updated_at = ?1
             WHERE session_id = ?2 AND stopped = 0",
            params![now_nanos, session_id],
        )?,
    };
    tx.commit()?;
    Ok(updated == 1)
}

fn handle_resume_session_working(
    conn: &mut Connection,
    session_id: &str,
    pr_key: &PrKey,
    now: Timestamp,
) -> Result<bool, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now_nanos = ts_to_nanos(now)?;
    let working_json = serde_json::to_string(&AgentActivity::Working)?;
    let updated = tx.execute(
        "UPDATE sessions
         SET watching = 0, activity_json = ?1, heartbeat_at = ?2,
             state_changed_at = ?2, updated_at = ?2
         WHERE session_id = ?3 AND pr_key = ?4 AND stopped = 0",
        params![working_json, now_nanos, session_id, pr_key.slug()],
    )?;
    tx.commit()?;
    Ok(updated == 1)
}

fn handle_update_session_live_observation(
    conn: &mut Connection,
    session_id: &str,
    pr_key: &PrKey,
    activity: Option<&AgentActivity>,
    terminal_prompt: Option<TerminalPrompt>,
    now: Timestamp,
) -> Result<bool, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let slug = pr_key.slug();
    let existing: Option<(i64, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT watching, activity_json, terminal_prompt FROM sessions
             WHERE session_id = ?1 AND pr_key = ?2 AND stopped = 0",
            params![session_id, slug],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((watching_flag, prev_activity, prev_prompt)) = existing else {
        tx.commit()?;
        return Ok(false);
    };
    let now_nanos = ts_to_nanos(now)?;
    let prompt_json = terminal_prompt
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let next_activity = if watching_flag != 0 {
        prev_activity.clone()
    } else if let Some(act) = activity {
        Some(serde_json::to_string(act)?)
    } else {
        prev_activity.clone()
    };
    let state_changed = next_activity != prev_activity || prompt_json != prev_prompt;
    let updated = if state_changed {
        tx.execute(
            "UPDATE sessions
             SET activity_json = ?1, terminal_prompt = ?2, heartbeat_at = ?3,
                 state_changed_at = ?3, updated_at = ?3
             WHERE session_id = ?4 AND pr_key = ?5 AND stopped = 0",
            params![next_activity, prompt_json, now_nanos, session_id, slug],
        )?
    } else {
        tx.execute(
            "UPDATE sessions
             SET heartbeat_at = ?1, updated_at = ?1
             WHERE session_id = ?2 AND pr_key = ?3 AND stopped = 0",
            params![now_nanos, session_id, slug],
        )?
    };
    tx.commit()?;
    Ok(updated == 1)
}

fn handle_mark_session_unexpectedly_stopped(
    conn: &mut Connection,
    session_id: &str,
    pr_key: &PrKey,
    now: Timestamp,
) -> Result<bool, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let slug = pr_key.slug();
    let now_nanos = ts_to_nanos(now)?;
    let updated = tx.execute(
        "UPDATE sessions
         SET stopped = 1, watching = 0, activity_json = NULL, terminal_prompt = NULL,
             launch_state = 'active', unexpected_exit_at = ?1,
             state_changed_at = ?1, updated_at = ?1
         WHERE session_id = ?2 AND pr_key = ?3 AND stopped = 0",
        params![now_nanos, session_id, slug],
    )?;
    if updated == 1 {
        let gone_state = serde_json::to_string(&HoldState::Gone {
            reason: Some("Agent exited unexpectedly".to_owned()),
        })?;
        let settled_state = serde_json::to_string(&QuestionState::Settled)?;
        tx.execute(
            "UPDATE holds
             SET state_kind = 'gone', state_json = ?1, updated_at = ?2
             WHERE session_id = ?3 AND pr_key = ?4
                   AND state_kind IN ('open', 'approved') AND dispatched_at IS NULL",
            params![gone_state, now_nanos, session_id, slug],
        )?;
        tx.execute(
            "UPDATE questions
             SET state_kind = 'settled', state_json = ?1, updated_at = ?2
             WHERE session_id = ?3 AND pr_key = ?4 AND state_kind IN ('open', 'answered')",
            params![settled_state, now_nanos, session_id, slug],
        )?;
    }
    tx.commit()?;
    Ok(updated == 1)
}

fn handle_update_hold_heartbeat(
    conn: &mut Connection,
    hold_id: &str,
    revision: u64,
    now: Timestamp,
) -> Result<bool, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now_nanos = ts_to_nanos(now)?;
    let rev_i64 = i64::try_from(revision)
        .map_err(|_| StoreError::CorruptData("hold revision exceeds i64".to_owned()))?;
    let updated = tx.execute(
        "UPDATE holds
         SET heartbeat_at = ?1, updated_at = ?1
         WHERE id = ?2 AND revision = ?3 AND state_kind = 'open'",
        params![now_nanos, hold_id, rev_i64],
    )?;
    tx.commit()?;
    Ok(updated == 1)
}

fn handle_mark_hold_stale(
    conn: &mut Connection,
    hold_id: &str,
    revision: u64,
    reason: &StaleReason,
    now: Timestamp,
) -> Result<bool, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now_nanos = ts_to_nanos(now)?;
    let rev_i64 = i64::try_from(revision)
        .map_err(|_| StoreError::CorruptData("hold revision exceeds i64".to_owned()))?;
    let stale_state = serde_json::to_string(&HoldState::Stale {
        reason: reason.clone(),
    })?;
    let superseded_ver = serde_json::to_string(&HoldVerification::Superseded {
        reason: reason.clone(),
    })?;
    let updated = tx.execute(
        "UPDATE holds
         SET state_kind = 'stale', state_json = ?1, verification_json = ?2, updated_at = ?3
         WHERE id = ?4 AND revision = ?5 AND state_kind IN ('open', 'approved')
               AND dispatched_at IS NULL",
        params![stale_state, superseded_ver, now_nanos, hold_id, rev_i64],
    )?;
    tx.commit()?;
    Ok(updated == 1)
}

fn mark_hold_gone_in_tx(
    tx: &rusqlite::Transaction<'_>,
    hold_id: &str,
    revision: u64,
    reason: Option<&str>,
    now: Timestamp,
) -> Result<bool, StoreError> {
    let now_nanos = ts_to_nanos(now)?;
    let rev_i64 = i64::try_from(revision)
        .map_err(|_| StoreError::CorruptData("hold revision exceeds i64".to_owned()))?;
    let cleaned_reason = reason
        .map(clean_single_line)
        .filter(|text| !text.is_empty());
    let gone_state = serde_json::to_string(&HoldState::Gone {
        reason: cleaned_reason,
    })?;
    let updated = tx.execute(
        "UPDATE holds
         SET state_kind = 'gone', state_json = ?1, updated_at = ?2
         WHERE id = ?3 AND revision = ?4 AND state_kind IN ('open', 'approved')
               AND dispatched_at IS NULL",
        params![gone_state, now_nanos, hold_id, rev_i64],
    )?;
    Ok(updated == 1)
}

fn handle_mark_hold_gone(
    conn: &mut Connection,
    hold_id: &str,
    revision: u64,
    reason: Option<&str>,
    now: Timestamp,
) -> Result<bool, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let updated = mark_hold_gone_in_tx(&tx, hold_id, revision, reason, now)?;
    tx.commit()?;
    Ok(updated)
}

fn handle_close_open_holds_for_session(
    conn: &mut Connection,
    session_id: &str,
    pr_key: &PrKey,
    reason: Option<&str>,
    only_expired: bool,
    now: Timestamp,
) -> Result<usize, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let slug = pr_key.slug();
    let now_nanos = ts_to_nanos(now)?;
    let cleaned_reason = reason
        .map(clean_single_line)
        .filter(|text| !text.is_empty());
    let gone_state = serde_json::to_string(&HoldState::Gone {
        reason: cleaned_reason,
    })?;
    let updated = if only_expired {
        // Matches `is_heartbeat_fresh` (< 90 s strictly): missing, >= 90 s old, or future.
        let cutoff = now
            .checked_sub(jiff::SignedDuration::from_secs(
                riposte_core::agent::HEARTBEAT_STALE_AFTER_SECS,
            ))
            .map_err(|_| StoreError::CorruptData("timestamp underflow".to_owned()))?;
        let stale_cutoff = ts_to_nanos(cutoff)?;
        tx.execute(
            "UPDATE holds
             SET state_kind = 'gone', state_json = ?1, updated_at = ?2
             WHERE session_id = ?3 AND pr_key = ?4 AND state_kind = 'open'
                   AND (heartbeat_at IS NULL OR heartbeat_at <= ?5 OR heartbeat_at > ?2)",
            params![gone_state, now_nanos, session_id, slug, stale_cutoff],
        )?
    } else {
        tx.execute(
            "UPDATE holds
             SET state_kind = 'gone', state_json = ?1, updated_at = ?2
             WHERE session_id = ?3 AND pr_key = ?4 AND state_kind = 'open'",
            params![gone_state, now_nanos, session_id, slug],
        )?
    };
    tx.commit()?;
    Ok(updated)
}

fn parse_role_str(s: &str) -> Result<Role, StoreError> {
    match s {
        "author" => Ok(Role::Author),
        "reviewer" => Ok(Role::Reviewer),
        "lander" => Ok(Role::Lander),
        other => Err(StoreError::CorruptData(format!("unknown role {other:?}"))),
    }
}

fn parse_finish_str(s: &str) -> Result<FinishMode, StoreError> {
    match s {
        "hold" => Ok(FinishMode::Hold),
        "auto" => Ok(FinishMode::Auto),
        other => Err(StoreError::CorruptData(format!(
            "unknown finish mode {other:?}"
        ))),
    }
}

const fn hold_state_kind(state: &HoldState) -> &'static str {
    match state {
        HoldState::Open => "open",
        HoldState::Approved => "approved",
        HoldState::Deferred { .. } => "deferred",
        HoldState::Stale { .. } => "stale",
        HoldState::Gone { .. } => "gone",
    }
}

const fn question_state_kind(state: QuestionState) -> &'static str {
    match state {
        QuestionState::Open => "open",
        QuestionState::Answered => "answered",
        QuestionState::Settled => "settled",
    }
}

fn allocate_refresh_seq_tx(tx: &rusqlite::Transaction<'_>) -> Result<u64, StoreError> {
    tx.execute(
        "INSERT INTO refresh_seq (singleton, current_seq) VALUES (1, 1)
         ON CONFLICT(singleton) DO UPDATE SET current_seq = current_seq + 1",
        [],
    )?;
    let seq_i64: i64 = tx.query_row(
        "SELECT current_seq FROM refresh_seq WHERE singleton = 1",
        [],
        |r| r.get(0),
    )?;
    u64::try_from(seq_i64)
        .map_err(|_| StoreError::CorruptData(format!("invalid refresh_seq {seq_i64}")))
}

fn handle_allocate_refresh_seq(conn: &mut Connection) -> Result<u64, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let seq = allocate_refresh_seq_tx(&tx)?;
    tx.commit()?;
    Ok(seq)
}

fn handle_upsert_hold_replacing_open(
    conn: &mut Connection,
    mut hold: HoldRecord,
    now: Timestamp,
) -> Result<HoldRecord, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now_nanos = ts_to_nanos(now)?;

    let max_rev: i64 = tx.query_row(
        "SELECT COALESCE(MAX(revision), 0) FROM holds WHERE session_id = ?1",
        params![hold.session_id],
        |r| r.get(0),
    )?;
    let min_next = u64::try_from(max_rev).unwrap_or(0).saturating_add(1);
    hold.revision = hold.revision.max(min_next);

    // Supersede both open and undispatched approved holds for this session so an in-flight final
    // recheck for an earlier revision at the same SHA can never emit GO after replacement.
    let superseded_state = serde_json::to_string(&HoldState::Stale {
        reason: StaleReason::PlanChanged,
    })?;
    let superseded_ver = serde_json::to_string(&HoldVerification::Superseded {
        reason: StaleReason::PlanChanged,
    })?;
    tx.execute(
        "UPDATE holds
         SET state_kind = 'stale', state_json = ?1, verification_json = ?2, updated_at = ?3
         WHERE session_id = ?4 AND state_kind IN ('open', 'approved') AND dispatched_at IS NULL",
        params![superseded_state, superseded_ver, now_nanos, hold.session_id],
    )?;

    let registration_seq = allocate_refresh_seq_tx(&tx)?;
    let reg_seq_i64 = i64::try_from(registration_seq)
        .map_err(|_| StoreError::CorruptData("registration_seq exceeds i64".to_owned()))?;

    let rev_i64 = i64::try_from(hold.revision)
        .map_err(|_| StoreError::CorruptData("hold revision exceeds i64".to_owned()))?;
    let action_kind_json = serde_json::to_string(&hold.action_kind)?;
    let review_lines_json = serde_json::to_string(&hold.review_lines)?;
    let merge_plan_json = hold
        .merge_plan
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let readiness_json = hold
        .readiness_evidence
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let state_json = serde_json::to_string(&hold.state)?;
    let verification_json = serde_json::to_string(&hold.verification)?;

    tx.execute(
        "INSERT INTO holds (id, revision, session_id, pr_key, head_sha, action_kind,
                            review_lines_json, merge_plan_json, impact, readiness_evidence_json,
                            state_kind, state_json, verification_json, heartbeat_at,
                            created_at, updated_at, registration_seq, last_accepted_refresh_seq,
                            verified_readiness_fingerprint, dispatched_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, 0, NULL, NULL)
         ON CONFLICT(id) DO UPDATE SET
            revision = excluded.revision,
            session_id = excluded.session_id,
            pr_key = excluded.pr_key,
            head_sha = excluded.head_sha,
            action_kind = excluded.action_kind,
            review_lines_json = excluded.review_lines_json,
            merge_plan_json = excluded.merge_plan_json,
            impact = excluded.impact,
            readiness_evidence_json = excluded.readiness_evidence_json,
            state_kind = excluded.state_kind,
            state_json = excluded.state_json,
            verification_json = excluded.verification_json,
            heartbeat_at = excluded.heartbeat_at,
            updated_at = excluded.updated_at,
            registration_seq = excluded.registration_seq,
            last_accepted_refresh_seq = 0,
            verified_readiness_fingerprint = NULL,
            dispatched_at = NULL",
        params![
            hold.id,
            rev_i64,
            hold.session_id,
            hold.pr_key.slug(),
            hold.head_sha,
            action_kind_json,
            review_lines_json,
            merge_plan_json,
            hold.impact,
            readiness_json,
            hold_state_kind(&hold.state),
            state_json,
            verification_json,
            opt_ts_to_nanos(hold.heartbeat_at)?,
            ts_to_nanos(hold.created_at)?,
            now_nanos,
            reg_seq_i64,
        ],
    )?;
    tx.commit()?;
    Ok(hold)
}

#[allow(clippy::too_many_arguments)]
fn execute_hold_verification_update_sql(
    tx: &rusqlite::Transaction<'_>,
    hold_id: &str,
    rev_i64: i64,
    ver_json: &str,
    readiness_evidence: Option<&HoldReadinessEvidence>,
    latch_fp: Option<&str>,
    seq_i64: i64,
    now_nanos: i64,
    approved_target: bool,
) -> Result<usize, StoreError> {
    let state_predicate = if approved_target {
        "state_kind = 'approved' AND dispatched_at IS NULL"
    } else {
        "state_kind = 'open'"
    };
    if let Some(ev) = readiness_evidence {
        let ev_json = serde_json::to_string(ev)?;
        let sql = format!(
            "UPDATE holds
             SET verification_json = ?1,
                 readiness_evidence_json = ?2,
                 verified_readiness_fingerprint = COALESCE(verified_readiness_fingerprint, ?3),
                 last_accepted_refresh_seq = ?4,
                 updated_at = ?5
             WHERE id = ?6 AND revision = ?7 AND {state_predicate}"
        );
        Ok(tx.execute(
            &sql,
            params![
                ver_json, ev_json, latch_fp, seq_i64, now_nanos, hold_id, rev_i64
            ],
        )?)
    } else {
        let sql = format!(
            "UPDATE holds
             SET verification_json = ?1,
                 verified_readiness_fingerprint = COALESCE(verified_readiness_fingerprint, ?2),
                 last_accepted_refresh_seq = ?3,
                 updated_at = ?4
             WHERE id = ?5 AND revision = ?6 AND {state_predicate}"
        );
        Ok(tx.execute(
            &sql,
            params![ver_json, latch_fp, seq_i64, now_nanos, hold_id, rev_i64],
        )?)
    }
}

fn handle_apply_hold_verification(
    conn: &mut Connection,
    update: &HoldVerificationUpdate,
    now: Timestamp,
) -> Result<HoldVerificationUpdateOutcome, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(mut existing) = load_hold_with_meta_tx(&tx, &update.hold_id)? else {
        return Ok(HoldVerificationUpdateOutcome::NotEligible(None));
    };

    if existing.record.revision != update.revision {
        return Ok(HoldVerificationUpdateOutcome::NotEligible(Some(Box::new(
            existing,
        ))));
    }
    if existing.record.verification.is_superseded() {
        return Ok(HoldVerificationUpdateOutcome::AlreadySuperseded(Box::new(
            existing,
        )));
    }
    let approved_target = update.allow_approved_recheck
        && existing.record.state == HoldState::Approved
        && existing.dispatched_at.is_none();
    if !existing.record.is_open() && !approved_target {
        return Ok(HoldVerificationUpdateOutcome::NotEligible(Some(Box::new(
            existing,
        ))));
    }

    if update.refresh_seq <= existing.registration_seq {
        return Ok(HoldVerificationUpdateOutcome::PreRegistration(Box::new(
            existing,
        )));
    }
    if update.refresh_seq <= existing.last_accepted_refresh_seq {
        return Ok(HoldVerificationUpdateOutcome::OutOfOrder(Box::new(
            existing,
        )));
    }

    // Defensive linearizable check inside BEGIN IMMEDIATE: if a concurrent verifier already
    // latched a readiness fingerprint, a different fresh fingerprint cannot verify this revision.
    let effective_verification = if update.verification == HoldVerification::Verified
        && let Some(latched) = existing.verified_readiness_fingerprint.as_deref()
        && let Some(reason) = classify_readiness_fingerprint_diff_for_action(
            latched,
            update.fresh_readiness_fingerprint.as_deref(),
            existing.record.action_kind,
        ) {
        HoldVerification::Superseded { reason }
    } else {
        update.verification.clone()
    };

    // Latch verified_readiness_fingerprint the first time this revision reaches Verified; never
    // erase or overwrite it on subsequent Offline or MissingEvidence observations.
    let latch_fp = if existing.verified_readiness_fingerprint.is_none()
        && effective_verification == HoldVerification::Verified
    {
        update.fresh_readiness_fingerprint.clone()
    } else {
        None
    };

    let ver_json = serde_json::to_string(&effective_verification)?;
    let rev_i64 = i64::try_from(update.revision)
        .map_err(|_| StoreError::CorruptData("hold revision exceeds i64".to_owned()))?;
    let seq_i64 = i64::try_from(update.refresh_seq)
        .map_err(|_| StoreError::CorruptData("refresh_seq exceeds i64".to_owned()))?;
    let now_nanos = ts_to_nanos(now)?;

    let updated = execute_hold_verification_update_sql(
        &tx,
        &update.hold_id,
        rev_i64,
        &ver_json,
        update.readiness_evidence.as_ref(),
        latch_fp.as_deref(),
        seq_i64,
        now_nanos,
        approved_target,
    )?;

    if updated != 1 {
        return Ok(HoldVerificationUpdateOutcome::NotEligible(Some(Box::new(
            existing,
        ))));
    }

    tx.commit()?;
    existing.record.verification = effective_verification;
    if let Some(ev) = &update.readiness_evidence {
        existing.record.readiness_evidence = Some(ev.clone());
    }
    if existing.verified_readiness_fingerprint.is_none() {
        existing.verified_readiness_fingerprint = latch_fp;
    }
    existing.last_accepted_refresh_seq = update.refresh_seq;
    Ok(HoldVerificationUpdateOutcome::Applied(Box::new(existing)))
}

fn handle_update_hold_verification(
    conn: &mut Connection,
    hold_id: &str,
    revision: u64,
    verification: &HoldVerification,
    readiness_evidence: Option<&HoldReadinessEvidence>,
    now: Timestamp,
) -> Result<bool, StoreError> {
    let refresh_seq = handle_allocate_refresh_seq(conn)?;
    let outcome = handle_apply_hold_verification(
        conn,
        &HoldVerificationUpdate {
            hold_id: hold_id.to_owned(),
            revision,
            refresh_seq,
            verification: verification.clone(),
            readiness_evidence: readiness_evidence.cloned(),
            fresh_readiness_fingerprint: None,
            allow_approved_recheck: false,
        },
        now,
    )?;
    Ok(matches!(outcome, HoldVerificationUpdateOutcome::Applied(_)))
}

#[allow(clippy::too_many_arguments)]
fn handle_confirm_hold_dispatchable(
    conn: &mut Connection,
    hold_id: &str,
    revision: u64,
    session_id: &str,
    pr_key: &PrKey,
    head_sha: &str,
    expected_readiness_fingerprint: Option<&str>,
    cancel: Option<&CancellationToken>,
    now: Timestamp,
) -> Result<HoldDispatchOutcome, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        let _ = mark_hold_gone_in_tx(&tx, hold_id, revision, Some("Interrupted"), now)?;
        tx.commit()?;
        return Ok(HoldDispatchOutcome::Cancelled);
    }

    let Some(stored) = load_hold_with_meta_tx(&tx, hold_id)? else {
        return Ok(HoldDispatchOutcome::Gone {
            reason: Some("Hold record removed".to_owned()),
        });
    };

    match &stored.record.state {
        HoldState::Stale { reason } => {
            return Ok(HoldDispatchOutcome::Stale {
                reason: reason.clone(),
            });
        }
        HoldState::Gone { reason } => {
            return Ok(HoldDispatchOutcome::Gone {
                reason: reason.clone(),
            });
        }
        _ => {}
    }

    if let HoldVerification::Superseded { reason } = &stored.record.verification {
        return Ok(HoldDispatchOutcome::Stale {
            reason: reason.clone(),
        });
    }

    let max_rev_i64: i64 = tx.query_row(
        "SELECT COALESCE(MAX(revision), 0) FROM holds WHERE session_id = ?1",
        params![session_id],
        |r| r.get(0),
    )?;
    let max_rev = u64::try_from(max_rev_i64).unwrap_or(0);
    if stored.record.revision != revision || max_rev != revision {
        return Ok(HoldDispatchOutcome::Stale {
            reason: StaleReason::PlanChanged,
        });
    }

    if stored.record.session_id != session_id
        || &stored.record.pr_key != pr_key
        || !is_valid_full_sha(head_sha)
        || stored.record.head_sha != head_sha
    {
        return Ok(HoldDispatchOutcome::Rejected {
            detail: "Hold identity or commit SHA no longer matches target. Nothing sent."
                .to_owned(),
        });
    }

    if stored.record.state != HoldState::Approved || stored.dispatched_at.is_some() {
        return Ok(HoldDispatchOutcome::Rejected {
            detail: "Hold is no longer awaiting final go-ahead dispatch. Nothing sent.".to_owned(),
        });
    }

    if stored.record.verification != HoldVerification::Verified {
        return Ok(HoldDispatchOutcome::Rejected {
            detail: "Hold is no longer verified for dispatch. Nothing sent.".to_owned(),
        });
    }

    if let Some(latched) = stored.verified_readiness_fingerprint.as_deref()
        && let Some(reason) = classify_readiness_fingerprint_diff_for_action(
            latched,
            expected_readiness_fingerprint,
            stored.record.action_kind,
        )
    {
        return Ok(HoldDispatchOutcome::Stale { reason });
    }

    let rev_i64 = i64::try_from(revision)
        .map_err(|_| StoreError::CorruptData("hold revision exceeds i64".to_owned()))?;
    let now_nanos = ts_to_nanos(now)?;
    let updated = tx.execute(
        "UPDATE holds
         SET dispatched_at = ?1, updated_at = ?1
         WHERE id = ?2 AND revision = ?3 AND session_id = ?4 AND pr_key = ?5
               AND head_sha = ?6 AND state_kind = 'approved' AND dispatched_at IS NULL",
        params![
            now_nanos,
            hold_id,
            rev_i64,
            session_id,
            pr_key.slug(),
            head_sha,
        ],
    )?;

    if updated != 1 {
        return Ok(HoldDispatchOutcome::Rejected {
            detail: "Hold state changed before go-ahead could be confirmed. Nothing sent."
                .to_owned(),
        });
    }

    tx.commit()?;
    Ok(HoldDispatchOutcome::Confirmed)
}

fn decode_hold_row(row: &rusqlite::Row<'_>) -> Result<HoldRecord, StoreError> {
    let id: String = row.get(0)?;
    let revision_i64: i64 = row.get(1)?;
    let session_id: String = row.get(2)?;
    let pr_key_s: String = row.get(3)?;
    let head_sha: String = row.get(4)?;
    let action_kind_json: String = row.get(5)?;
    let review_lines_json: String = row.get(6)?;
    let merge_plan_json: Option<String> = row.get(7)?;
    let impact: Option<String> = row.get(8)?;
    let readiness_json: Option<String> = row.get(9)?;
    let state_json: String = row.get(10)?;
    let verification_json: String = row.get(11)?;
    let heartbeat_nanos: Option<i64> = row.get(12)?;
    let created_nanos: i64 = row.get(13)?;

    let revision = u64::try_from(revision_i64)
        .map_err(|_| StoreError::CorruptData(format!("invalid hold revision {revision_i64}")))?;
    let pr_key = PrKey::parse(&pr_key_s)
        .map_err(|err| StoreError::CorruptData(format!("invalid hold pr_key: {err}")))?;
    let action_kind: HoldActionKind = serde_json::from_str(&action_kind_json)?;
    let review_lines: Vec<String> = serde_json::from_str(&review_lines_json)?;
    let merge_plan: Option<MergePlan> = merge_plan_json
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?;
    let readiness_evidence: Option<HoldReadinessEvidence> = readiness_json
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?;
    let state: HoldState = serde_json::from_str(&state_json)?;
    let verification: HoldVerification = serde_json::from_str(&verification_json)?;

    Ok(HoldRecord {
        id,
        revision,
        session_id,
        pr_key,
        head_sha,
        action_kind,
        review_lines,
        merge_plan,
        impact,
        readiness_evidence,
        state,
        verification,
        created_at: nanos_to_ts(created_nanos)?,
        heartbeat_at: opt_nanos_to_ts(heartbeat_nanos)?,
    })
}

fn decode_stored_hold_row(row: &rusqlite::Row<'_>) -> Result<StoredHold, StoreError> {
    let record = decode_hold_row(row)?;
    let reg_seq_i64: i64 = row.get(14)?;
    let last_seq_i64: i64 = row.get(15)?;
    let verified_readiness_fingerprint: Option<String> = row.get(16)?;
    let dispatched_nanos: Option<i64> = row.get(17)?;

    let registration_seq = u64::try_from(reg_seq_i64)
        .map_err(|_| StoreError::CorruptData(format!("invalid registration_seq {reg_seq_i64}")))?;
    let last_accepted_refresh_seq = u64::try_from(last_seq_i64).map_err(|_| {
        StoreError::CorruptData(format!("invalid last_accepted_refresh_seq {last_seq_i64}"))
    })?;

    Ok(StoredHold {
        record,
        registration_seq,
        last_accepted_refresh_seq,
        verified_readiness_fingerprint,
        dispatched_at: opt_nanos_to_ts(dispatched_nanos)?,
    })
}

fn load_hold_with_meta_tx(
    conn: &Connection,
    hold_id: &str,
) -> Result<Option<StoredHold>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, revision, session_id, pr_key, head_sha, action_kind, review_lines_json,
                merge_plan_json, impact, readiness_evidence_json, state_json, verification_json,
                heartbeat_at, created_at, registration_seq, last_accepted_refresh_seq,
                verified_readiness_fingerprint, dispatched_at
         FROM holds WHERE id = ?1",
    )?;
    let mut rows = stmt.query(params![hold_id])?;
    if let Some(row) = rows.next()? {
        Ok(Some(decode_stored_hold_row(row)?))
    } else {
        Ok(None)
    }
}

fn load_hold_tx(conn: &Connection, hold_id: &str) -> Result<Option<HoldRecord>, StoreError> {
    Ok(load_hold_with_meta_tx(conn, hold_id)?.map(|s| s.record))
}

fn handle_load_hold(conn: &Connection, hold_id: &str) -> Result<Option<HoldRecord>, StoreError> {
    load_hold_tx(conn, hold_id)
}

fn handle_load_hold_with_meta(
    conn: &Connection,
    hold_id: &str,
) -> Result<Option<StoredHold>, StoreError> {
    load_hold_with_meta_tx(conn, hold_id)
}

fn handle_load_open_holds(conn: &Connection) -> Result<Vec<HoldRecord>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, revision, session_id, pr_key, head_sha, action_kind, review_lines_json,
                merge_plan_json, impact, readiness_evidence_json, state_json, verification_json,
                heartbeat_at, created_at
         FROM holds WHERE state_kind = 'open'
         ORDER BY created_at ASC, id ASC",
    )?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(decode_hold_row(row)?);
    }
    Ok(out)
}

fn handle_decide_hold(
    conn: &mut Connection,
    req: &HoldDecisionRequest,
    now: Timestamp,
) -> Result<HoldDecisionOutcome, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(mut record) = load_hold_tx(&tx, &req.hold_id)? else {
        return Ok(HoldDecisionOutcome::Rejected(
            HoldDecisionRejection::NotFound,
        ));
    };

    if record.pr_key != req.pr_key {
        return Ok(HoldDecisionOutcome::Rejected(
            HoldDecisionRejection::PrMismatch,
        ));
    }
    if record.revision != req.revision {
        return Ok(HoldDecisionOutcome::Rejected(
            HoldDecisionRejection::RevisionMismatch {
                expected: req.revision,
                actual: record.revision,
            },
        ));
    }

    let next_state = match &req.decision {
        HoldDecision::Go => {
            if let Err(err) = record.validate_for_go_at(
                &req.hold_id,
                req.revision,
                &req.session_id,
                &req.head_sha,
                now,
            ) {
                return Ok(HoldDecisionOutcome::Rejected(
                    HoldDecisionRejection::Validation(err),
                ));
            }
            HoldState::Approved
        }
        HoldDecision::NotYet { note } => {
            if !record.is_open() {
                return Ok(HoldDecisionOutcome::Rejected(
                    HoldDecisionRejection::Validation(HoldValidationError::NotOpen),
                ));
            }
            if record.session_id != req.session_id {
                return Ok(HoldDecisionOutcome::Rejected(
                    HoldDecisionRejection::Validation(HoldValidationError::IdentityMismatch),
                ));
            }
            if !is_valid_full_sha(&record.head_sha) || !is_valid_full_sha(&req.head_sha) {
                return Ok(HoldDecisionOutcome::Rejected(
                    HoldDecisionRejection::Validation(HoldValidationError::InvalidHeadSha),
                ));
            }
            if record.head_sha != req.head_sha {
                return Ok(HoldDecisionOutcome::Rejected(
                    HoldDecisionRejection::Validation(HoldValidationError::HeadShaMismatch),
                ));
            }
            let cleaned_note = note
                .as_deref()
                .map(clean_multiline)
                .filter(|s| !clean_single_line(s).is_empty());
            HoldState::Deferred { note: cleaned_note }
        }
    };

    let state_kind = hold_state_kind(&next_state);
    let state_json = serde_json::to_string(&next_state)?;
    let rev_i64 = i64::try_from(req.revision)
        .map_err(|_| StoreError::CorruptData("hold revision exceeds i64".to_owned()))?;
    let updated = tx.execute(
        "UPDATE holds
         SET state_kind = ?1, state_json = ?2, updated_at = ?3
         WHERE id = ?4 AND revision = ?5 AND session_id = ?6 AND pr_key = ?7
               AND head_sha = ?8 AND state_kind = 'open'",
        params![
            state_kind,
            state_json,
            ts_to_nanos(now)?,
            req.hold_id,
            rev_i64,
            req.session_id,
            req.pr_key.slug(),
            req.head_sha,
        ],
    )?;

    if updated != 1 {
        return Ok(HoldDecisionOutcome::Rejected(
            HoldDecisionRejection::Validation(HoldValidationError::NotOpen),
        ));
    }

    tx.commit()?;
    record.state = next_state;
    Ok(HoldDecisionOutcome::Accepted(Box::new(record)))
}

fn handle_upsert_question_replacing_open(
    conn: &mut Connection,
    mut question: QuestionRecord,
    now: Timestamp,
) -> Result<QuestionRecord, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now_nanos = ts_to_nanos(now)?;

    let max_rev: i64 = tx.query_row(
        "SELECT COALESCE(MAX(revision), 0) FROM questions WHERE session_id = ?1",
        params![question.session_id],
        |r| r.get(0),
    )?;
    let min_next = u64::try_from(max_rev).unwrap_or(0).saturating_add(1);
    question.revision = question.revision.max(min_next);

    let settled_json = serde_json::to_string(&QuestionState::Settled)?;
    tx.execute(
        "UPDATE questions
         SET state_kind = 'settled', state_json = ?1, updated_at = ?2
         WHERE session_id = ?3 AND state_kind = 'open'",
        params![settled_json, now_nanos, question.session_id],
    )?;

    let rev_i64 = i64::try_from(question.revision)
        .map_err(|_| StoreError::CorruptData("question revision exceeds i64".to_owned()))?;
    let state_json = serde_json::to_string(&question.state)?;
    let options_json = serde_json::to_string(&question.options)?;
    let answer_json = question
        .answer
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;

    tx.execute(
        "INSERT INTO questions (id, revision, session_id, pr_key, state_kind, state_json, prompt,
                                context, options_json, independent_work, answer_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(id) DO UPDATE SET
            revision = excluded.revision,
            session_id = excluded.session_id,
            pr_key = excluded.pr_key,
            state_kind = excluded.state_kind,
            state_json = excluded.state_json,
            prompt = excluded.prompt,
            context = excluded.context,
            options_json = excluded.options_json,
            independent_work = excluded.independent_work,
            answer_json = excluded.answer_json,
            updated_at = excluded.updated_at",
        params![
            question.id,
            rev_i64,
            question.session_id,
            question.pr_key.slug(),
            question_state_kind(question.state),
            state_json,
            question.prompt,
            question.context,
            options_json,
            question.independent_work,
            answer_json,
            ts_to_nanos(question.created_at)?,
            now_nanos,
        ],
    )?;
    tx.commit()?;
    Ok(question)
}

fn decode_question_row(row: &rusqlite::Row<'_>) -> Result<QuestionRecord, StoreError> {
    let id: String = row.get(0)?;
    let revision_i64: i64 = row.get(1)?;
    let session_id: String = row.get(2)?;
    let pr_key_s: String = row.get(3)?;
    let state_json: String = row.get(4)?;
    let prompt: String = row.get(5)?;
    let context: Option<String> = row.get(6)?;
    let options_json: String = row.get(7)?;
    let independent_work: Option<String> = row.get(8)?;
    let answer_json: Option<String> = row.get(9)?;
    let created_nanos: i64 = row.get(10)?;

    let revision = u64::try_from(revision_i64).map_err(|_| {
        StoreError::CorruptData(format!("invalid question revision {revision_i64}"))
    })?;
    let pr_key = PrKey::parse(&pr_key_s)
        .map_err(|err| StoreError::CorruptData(format!("invalid question pr_key: {err}")))?;
    let state: QuestionState = serde_json::from_str(&state_json)?;
    let options: Vec<QuestionOption> = serde_json::from_str(&options_json)?;
    let answer: Option<QuestionAnswer> = answer_json
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?;

    Ok(QuestionRecord {
        id,
        revision,
        session_id,
        pr_key,
        state,
        prompt,
        context,
        options,
        independent_work,
        answer,
        created_at: nanos_to_ts(created_nanos)?,
    })
}

fn load_question_tx(
    conn: &Connection,
    question_id: &str,
) -> Result<Option<QuestionRecord>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, revision, session_id, pr_key, state_json, prompt, context, options_json,
                independent_work, answer_json, created_at
         FROM questions WHERE id = ?1",
    )?;
    let mut rows = stmt.query(params![question_id])?;
    if let Some(row) = rows.next()? {
        Ok(Some(decode_question_row(row)?))
    } else {
        Ok(None)
    }
}

fn handle_load_question(
    conn: &Connection,
    question_id: &str,
) -> Result<Option<QuestionRecord>, StoreError> {
    load_question_tx(conn, question_id)
}

fn handle_load_questions_for_pr(
    conn: &Connection,
    pr_key: &PrKey,
) -> Result<Vec<QuestionRecord>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, revision, session_id, pr_key, state_json, prompt, context, options_json,
                independent_work, answer_json, created_at
         FROM questions
         WHERE pr_key = ?1
         ORDER BY created_at ASC, revision ASC, id ASC",
    )?;
    let mut rows = stmt.query(params![pr_key.slug()])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(decode_question_row(row)?);
    }
    Ok(out)
}

fn handle_load_open_questions(conn: &Connection) -> Result<Vec<QuestionRecord>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, revision, session_id, pr_key, state_json, prompt, context, options_json,
                independent_work, answer_json, created_at
         FROM questions
         WHERE state_kind = 'open'
         ORDER BY created_at ASC, revision ASC, id ASC",
    )?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(decode_question_row(row)?);
    }
    Ok(out)
}

fn handle_load_all_questions(conn: &Connection) -> Result<Vec<QuestionRecord>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, revision, session_id, pr_key, state_json, prompt, context, options_json,
                independent_work, answer_json, created_at
         FROM questions
         ORDER BY created_at ASC, revision ASC, id ASC",
    )?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(decode_question_row(row)?);
    }
    Ok(out)
}

fn handle_settle_question(
    conn: &mut Connection,
    question_id: &str,
    pr_key: &PrKey,
    now: Timestamp,
) -> Result<SettleQuestionOutcome, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(mut record) = load_question_tx(&tx, question_id)? else {
        return Ok(SettleQuestionOutcome::NotFound);
    };
    if &record.pr_key != pr_key {
        return Ok(SettleQuestionOutcome::PrMismatch);
    }
    if record.state == QuestionState::Settled {
        return Ok(SettleQuestionOutcome::AlreadySettled(Box::new(record)));
    }
    let settled_json = serde_json::to_string(&QuestionState::Settled)?;
    tx.execute(
        "UPDATE questions
         SET state_kind = 'settled', state_json = ?1, updated_at = ?2
         WHERE id = ?3 AND pr_key = ?4 AND state_kind IN ('open', 'answered')",
        params![settled_json, ts_to_nanos(now)?, question_id, pr_key.slug()],
    )?;
    tx.commit()?;
    record.state = QuestionState::Settled;
    Ok(SettleQuestionOutcome::Settled(Box::new(record)))
}

fn handle_finish_workflow_for_pr(
    conn: &mut Connection,
    pr_key: &PrKey,
    session_id: Option<&str>,
    now: Timestamp,
) -> Result<DoneCleanupSummary, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let slug = pr_key.slug();
    let now_nanos = ts_to_nanos(now)?;

    // Verify explicit session ownership before clearing seen markers or touching holds/questions.
    if let Some(sid) = session_id {
        let existing_pr: Option<String> = tx
            .query_row(
                "SELECT pr_key FROM sessions WHERE session_id = ?1",
                params![sid],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(actual_pr) = existing_pr
            && actual_pr != slug
        {
            return Err(StoreError::SessionPrMismatch {
                session_id: sid.to_owned(),
                actual_pr,
                expected_pr: slug,
            });
        }
    }

    let cleared_seen = tx.execute("DELETE FROM seen WHERE pr_key = ?1", params![slug])?;

    let gone_state = serde_json::to_string(&HoldState::Gone {
        reason: Some("Workflow completed".to_owned()),
    })?;
    let settled_state = serde_json::to_string(&QuestionState::Settled)?;

    let (closed_holds, settled_questions, stopped_sessions) = if let Some(sid) = session_id {
        let holds = tx.execute(
            "UPDATE holds
             SET state_kind = 'gone', state_json = ?1, updated_at = ?2
             WHERE pr_key = ?3 AND session_id = ?4
                   AND state_kind IN ('open', 'approved') AND dispatched_at IS NULL",
            params![gone_state, now_nanos, slug, sid],
        )?;
        let questions = tx.execute(
            "UPDATE questions
             SET state_kind = 'settled', state_json = ?1, updated_at = ?2
             WHERE pr_key = ?3 AND session_id = ?4 AND state_kind IN ('open', 'answered')",
            params![settled_state, now_nanos, slug, sid],
        )?;
        let pending_cancelled = tx.execute(
            "UPDATE sessions
             SET launch_state = 'cancelling', watching = 0, updated_at = ?1
             WHERE session_id = ?2 AND pr_key = ?3 AND stopped = 0 AND launch_state = 'pending'",
            params![now_nanos, sid, slug],
        )?;
        let active_stopped = tx.execute(
            "UPDATE sessions
             SET watching = 0, stopped = 1, activity_json = NULL, unexpected_exit_at = NULL,
                 state_changed_at = ?1, updated_at = ?1
             WHERE session_id = ?2 AND pr_key = ?3 AND launch_state = 'active'",
            params![now_nanos, sid, slug],
        )?;
        (holds, questions, pending_cancelled + active_stopped)
    } else {
        let holds = tx.execute(
            "UPDATE holds
             SET state_kind = 'gone', state_json = ?1, updated_at = ?2
             WHERE pr_key = ?3 AND state_kind IN ('open', 'approved') AND dispatched_at IS NULL",
            params![gone_state, now_nanos, slug],
        )?;
        let questions = tx.execute(
            "UPDATE questions
             SET state_kind = 'settled', state_json = ?1, updated_at = ?2
             WHERE pr_key = ?3 AND state_kind IN ('open', 'answered')",
            params![settled_state, now_nanos, slug],
        )?;
        let pending_cancelled = tx.execute(
            "UPDATE sessions
             SET launch_state = 'cancelling', watching = 0, updated_at = ?1
             WHERE pr_key = ?2 AND stopped = 0 AND launch_state = 'pending'",
            params![now_nanos, slug],
        )?;
        let active_stopped = tx.execute(
            "UPDATE sessions
             SET watching = 0, stopped = 1, activity_json = NULL, unexpected_exit_at = NULL,
                 state_changed_at = ?1, updated_at = ?1
             WHERE pr_key = ?2 AND launch_state = 'active'
                   AND (watching = 1 OR stopped = 0 OR unexpected_exit_at IS NOT NULL)",
            params![now_nanos, slug],
        )?;
        (holds, questions, pending_cancelled + active_stopped)
    };

    tx.commit()?;
    Ok(DoneCleanupSummary {
        cleared_seen,
        closed_holds,
        settled_questions,
        stopped_sessions,
    })
}

fn handle_answer_question(
    conn: &mut Connection,
    req: &QuestionAnswerRequest,
    now: Timestamp,
) -> Result<QuestionAnswerOutcome, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(mut record) = load_question_tx(&tx, &req.question_id)? else {
        return Ok(QuestionAnswerOutcome::Rejected(
            QuestionAnswerRejection::NotFound,
        ));
    };

    if !record.is_open() {
        return Ok(QuestionAnswerOutcome::Rejected(
            QuestionAnswerRejection::AlreadyClosed,
        ));
    }
    if !record.can_accept_answer(&req.question_id, req.revision, &req.session_id) {
        return Ok(QuestionAnswerOutcome::Rejected(
            QuestionAnswerRejection::StaleIdentity,
        ));
    }

    let cleaned_answer = match &req.answer {
        QuestionAnswer::Option { option_id } => {
            if !record.options.iter().any(|opt| &opt.id == option_id) {
                return Ok(QuestionAnswerOutcome::Rejected(
                    QuestionAnswerRejection::InvalidOption(option_id.clone()),
                ));
            }
            QuestionAnswer::Option {
                option_id: option_id.clone(),
            }
        }
        QuestionAnswer::CustomReply { text } => {
            let cleaned = clean_multiline(text);
            if clean_single_line(&cleaned).is_empty() {
                return Ok(QuestionAnswerOutcome::Rejected(
                    QuestionAnswerRejection::EmptyReply,
                ));
            }
            QuestionAnswer::CustomReply { text: cleaned }
        }
        QuestionAnswer::Delegated => QuestionAnswer::Delegated,
    };

    let state_json = serde_json::to_string(&QuestionState::Answered)?;
    let answer_json = serde_json::to_string(&cleaned_answer)?;
    let rev_i64 = i64::try_from(req.revision)
        .map_err(|_| StoreError::CorruptData("question revision exceeds i64".to_owned()))?;
    let updated = tx.execute(
        "UPDATE questions
         SET state_kind = 'answered', state_json = ?1, answer_json = ?2, updated_at = ?3
         WHERE id = ?4 AND revision = ?5 AND session_id = ?6 AND state_kind = 'open'",
        params![
            state_json,
            answer_json,
            ts_to_nanos(now)?,
            req.question_id,
            rev_i64,
            req.session_id,
        ],
    )?;

    if updated != 1 {
        return Ok(QuestionAnswerOutcome::Rejected(
            QuestionAnswerRejection::AlreadyClosed,
        ));
    }

    tx.commit()?;
    record.state = QuestionState::Answered;
    record.answer = Some(cleaned_answer);
    Ok(QuestionAnswerOutcome::Accepted(Box::new(record)))
}

fn handle_insert_story_event(
    conn: &mut Connection,
    story: &StoredStoryEvent,
) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let event_json = serde_json::to_string(&story.event)?;
    tx.execute(
        "INSERT OR IGNORE INTO stories (event_id, pr_key, occurred_at, event_json)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            story.event.id,
            story.pr_key.slug(),
            ts_to_nanos(story.event.at)?,
            event_json,
        ],
    )?;
    tx.commit()?;
    Ok(())
}

fn handle_insert_story_events_batch(
    conn: &mut Connection,
    stories: &[StoredStoryEvent],
) -> Result<usize, StoreError> {
    if stories.is_empty() {
        return Ok(0);
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut inserted = 0usize;
    {
        let mut stmt = tx.prepare(
            "INSERT OR IGNORE INTO stories (event_id, pr_key, occurred_at, event_json)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        for story in stories {
            let event_json = serde_json::to_string(&story.event)?;
            inserted += stmt.execute(params![
                story.event.id,
                story.pr_key.slug(),
                ts_to_nanos(story.event.at)?,
                event_json,
            ])?;
        }
    }
    tx.commit()?;
    Ok(inserted)
}

fn handle_load_story_events(conn: &Connection, pr_key: &PrKey) -> Result<Vec<PrEvent>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT event_json FROM stories WHERE pr_key = ?1 ORDER BY occurred_at ASC, event_id ASC",
    )?;
    let rows = stmt.query_map(params![pr_key.slug()], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        let json = row?;
        out.push(serde_json::from_str::<PrEvent>(&json)?);
    }
    Ok(out)
}

fn handle_load_all_story_events(
    conn: &Connection,
) -> Result<BTreeMap<PrKey, Vec<PrEvent>>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT pr_key, event_json FROM stories ORDER BY pr_key ASC, occurred_at ASC, event_id ASC",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out: BTreeMap<PrKey, Vec<PrEvent>> = BTreeMap::new();
    for row in rows {
        let (pr_key_s, json) = row?;
        let key = PrKey::parse(&pr_key_s)
            .map_err(|err| StoreError::CorruptData(format!("invalid story pr_key: {err}")))?;
        let ev = serde_json::from_str::<PrEvent>(&json)?;
        out.entry(key).or_default().push(ev);
    }
    Ok(out)
}

fn handle_upsert_past_prs_batch(
    conn: &mut Connection,
    prs: &[(PullRequest, Timestamp)],
) -> Result<usize, StoreError> {
    if prs.is_empty() {
        return Ok(0);
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut affected = 0usize;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO past_prs (pr_key, owner, repo, number, pr_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(pr_key) DO UPDATE SET
                pr_json = excluded.pr_json,
                updated_at = excluded.updated_at
             WHERE excluded.updated_at >= past_prs.updated_at",
        )?;
        for (pr, updated_at) in prs {
            let pr_json = serde_json::to_string(pr)?;
            let number = i64::try_from(pr.key.number())
                .map_err(|_| StoreError::CorruptData("PR number overflow".to_owned()))?;
            affected += stmt.execute(params![
                pr.key.slug(),
                pr.key.owner(),
                pr.key.repo(),
                number,
                pr_json,
                ts_to_nanos(*updated_at)?,
            ])?;
        }
    }
    tx.commit()?;
    Ok(affected)
}

fn handle_load_past_prs(conn: &Connection) -> Result<Vec<PullRequest>, StoreError> {
    let mut stmt =
        conn.prepare("SELECT pr_json FROM past_prs ORDER BY updated_at DESC, pr_key ASC")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        let json = row?;
        out.push(serde_json::from_str::<PullRequest>(&json)?);
    }
    Ok(out)
}

fn handle_upsert_backfill_watermark(
    conn: &mut Connection,
    wm: &BackfillWatermark,
) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO past (owner, backfilled_before, updated_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(owner) DO UPDATE SET
            backfilled_before = excluded.backfilled_before,
            updated_at = excluded.updated_at",
        params![
            wm.owner,
            ts_to_nanos(wm.backfilled_before)?,
            ts_to_nanos(wm.updated_at)?,
        ],
    )?;
    tx.commit()?;
    Ok(())
}

fn handle_load_backfill_watermark(
    conn: &Connection,
    owner: &str,
) -> Result<Option<BackfillWatermark>, StoreError> {
    let row = conn
        .query_row(
            "SELECT owner, backfilled_before, updated_at FROM past WHERE owner = ?1",
            params![owner],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((owner, before, updated)) = row else {
        return Ok(None);
    };
    Ok(Some(BackfillWatermark {
        owner,
        backfilled_before: nanos_to_ts(before)?,
        updated_at: nanos_to_ts(updated)?,
    }))
}

fn handle_load_all_backfill_watermarks(
    conn: &Connection,
) -> Result<Vec<BackfillWatermark>, StoreError> {
    let mut stmt =
        conn.prepare("SELECT owner, backfilled_before, updated_at FROM past ORDER BY owner ASC")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (owner, before, updated) = row?;
        out.push(BackfillWatermark {
            owner,
            backfilled_before: nanos_to_ts(before)?,
            updated_at: nanos_to_ts(updated)?,
        });
    }
    Ok(out)
}

fn handle_upsert_report(conn: &mut Connection, report: &StoredReport) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO reports (iso_week, local_path, sha256_hex, state, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(iso_week) DO UPDATE SET
            local_path = excluded.local_path,
            sha256_hex = excluded.sha256_hex,
            state = excluded.state,
            updated_at = excluded.updated_at",
        params![
            report.iso_week,
            report.local_path,
            report.sha256_hex,
            report.state,
            ts_to_nanos(report.created_at)?,
            ts_to_nanos(report.updated_at)?,
        ],
    )?;
    tx.commit()?;
    Ok(())
}

fn handle_load_report(
    conn: &Connection,
    iso_week: &str,
) -> Result<Option<StoredReport>, StoreError> {
    let row = conn
        .query_row(
            "SELECT iso_week, local_path, sha256_hex, state, created_at, updated_at
             FROM reports WHERE iso_week = ?1",
            params![iso_week],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            },
        )
        .optional()?;
    let Some((iso_week, local_path, sha256_hex, state, created, updated)) = row else {
        return Ok(None);
    };
    Ok(Some(StoredReport {
        iso_week,
        local_path,
        sha256_hex,
        state,
        created_at: nanos_to_ts(created)?,
        updated_at: nanos_to_ts(updated)?,
    }))
}

fn handle_upsert_alert(conn: &mut Connection, alert: &StoredAlert) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let new_seq = allocate_refresh_seq_tx(&tx)?;
    let seq_i64 = i64::try_from(new_seq)
        .map_err(|_| StoreError::CorruptData("refresh_seq exceeds i64".to_owned()))?;
    tx.execute(
        "INSERT INTO alerted (dedup_key, active_since, claimed_seq)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(dedup_key) DO UPDATE SET
            active_since = excluded.active_since,
            claimed_seq = excluded.claimed_seq",
        params![alert.dedup_key, ts_to_nanos(alert.active_since)?, seq_i64],
    )?;
    tx.commit()?;
    Ok(())
}

fn handle_load_alerts(conn: &Connection) -> Result<Vec<StoredAlert>, StoreError> {
    let mut stmt =
        conn.prepare("SELECT dedup_key, active_since FROM alerted ORDER BY active_since ASC")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (dedup_key, active_since) = row?;
        out.push(StoredAlert {
            dedup_key,
            active_since: nanos_to_ts(active_since)?,
        });
    }
    Ok(out)
}

fn handle_load_alert_watermark(conn: &Connection) -> Result<u64, StoreError> {
    let seq_i64: Option<i64> = conn
        .query_row(
            "SELECT current_seq FROM refresh_seq WHERE singleton = 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let raw = seq_i64.unwrap_or(0);
    u64::try_from(raw).map_err(|_| StoreError::CorruptData(format!("invalid refresh_seq {raw}")))
}

fn handle_claim_alerts(
    conn: &mut Connection,
    dedup_keys: &[String],
    now: Timestamp,
) -> Result<Vec<String>, StoreError> {
    if dedup_keys.is_empty() {
        return Ok(Vec::new());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let new_seq = allocate_refresh_seq_tx(&tx)?;
    let seq_i64 = i64::try_from(new_seq)
        .map_err(|_| StoreError::CorruptData("refresh_seq exceeds i64".to_owned()))?;
    let now_nanos = ts_to_nanos(now)?;
    let mut claimed = Vec::new();
    for key in dedup_keys {
        if key.is_empty() {
            continue;
        }
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO alerted (dedup_key, active_since, claimed_seq) VALUES (?1, ?2, ?3)",
            params![key, now_nanos, seq_i64],
        )?;
        if inserted > 0 {
            claimed.push(key.clone());
        }
    }
    tx.commit()?;
    Ok(claimed)
}

fn handle_prune_alerts_except(
    conn: &mut Connection,
    keep_keys: &[String],
    max_claimed_seq: u64,
) -> Result<usize, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let max_seq_i64 = i64::try_from(max_claimed_seq).unwrap_or(i64::MAX);
    let keep_set: std::collections::BTreeSet<&str> = keep_keys.iter().map(String::as_str).collect();
    let existing: Vec<String> = {
        let mut stmt = tx.prepare("SELECT dedup_key FROM alerted WHERE claimed_seq <= ?1")?;
        let rows = stmt.query_map(params![max_seq_i64], |r| r.get::<_, String>(0))?;
        let mut keys = Vec::new();
        for row in rows {
            keys.push(row?);
        }
        keys
    };

    let mut deleted = 0usize;
    for key in existing {
        if !keep_set.contains(key.as_str()) {
            deleted += tx.execute(
                "DELETE FROM alerted WHERE dedup_key = ?1 AND claimed_seq <= ?2",
                params![key, max_seq_i64],
            )?;
        }
    }
    tx.commit()?;
    Ok(deleted)
}

fn handle_reserve_graphql_points(
    conn: &mut Connection,
    now: Timestamp,
    estimated_cost: u32,
    is_hold_verification: bool,
    is_stale_reread: bool,
) -> Result<BudgetDecision, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now_nanos = ts_to_nanos(now)?;
    let cutoff_nanos = now_nanos.saturating_sub(GRAPHQL_BUDGET_WINDOW_SECS * NANOS_PER_SEC);

    tx.execute(
        "DELETE FROM graphql_budget WHERE recorded_at < ?1",
        params![cutoff_nanos],
    )?;

    let used_i64: i64 = tx.query_row(
        "SELECT COALESCE(SUM(COALESCE(actual_points, reserved_points)), 0) FROM graphql_budget",
        [],
        |r| r.get(0),
    )?;
    let rolling_used = u32::try_from(used_i64)
        .map_err(|_| StoreError::CorruptData(format!("invalid graphql_budget sum: {used_i64}")))?;

    if !is_hold_verification {
        if is_stale_reread && rolling_used >= GRAPHQL_STALE_PAUSE_THRESHOLD {
            tx.commit()?;
            return Ok(BudgetDecision::PausedStale {
                rolling_used,
                threshold: GRAPHQL_STALE_PAUSE_THRESHOLD,
            });
        }
        if rolling_used.saturating_add(estimated_cost) > GRAPHQL_SOFT_CAP {
            tx.commit()?;
            return Ok(BudgetDecision::DeferredCap {
                rolling_used,
                estimated_cost,
                cap: GRAPHQL_SOFT_CAP,
            });
        }
    }

    tx.execute(
        "INSERT INTO graphql_budget (recorded_at, reserved_points, actual_points, is_hold_verification)
         VALUES (?1, ?2, NULL, ?3)",
        params![now_nanos, i64::from(estimated_cost), i64::from(is_hold_verification)],
    )?;
    let reservation_id = tx.last_insert_rowid();
    tx.commit()?;

    Ok(BudgetDecision::Reserved(BudgetReservation {
        reservation_id,
        estimated_cost,
        rolling_used_after: rolling_used.saturating_add(estimated_cost),
    }))
}

fn handle_reconcile_graphql_points(
    conn: &mut Connection,
    reservation_id: i64,
    actual_cost: u32,
) -> Result<bool, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let updated = tx.execute(
        "UPDATE graphql_budget SET actual_points = ?1 WHERE id = ?2",
        params![i64::from(actual_cost), reservation_id],
    )?;
    tx.commit()?;
    Ok(updated == 1)
}

fn handle_graphql_budget_used(conn: &Connection, now: Timestamp) -> Result<u32, StoreError> {
    let now_nanos = ts_to_nanos(now)?;
    let cutoff_nanos = now_nanos.saturating_sub(GRAPHQL_BUDGET_WINDOW_SECS * NANOS_PER_SEC);
    let used_i64: i64 = conn.query_row(
        "SELECT COALESCE(SUM(COALESCE(actual_points, reserved_points)), 0)
         FROM graphql_budget WHERE recorded_at >= ?1",
        params![cutoff_nanos],
        |r| r.get(0),
    )?;
    u32::try_from(used_i64)
        .map_err(|_| StoreError::CorruptData(format!("invalid graphql_budget sum: {used_i64}")))
}

#[cfg(test)]
mod tests {
    use riposte_core::agent::MergeMethod;
    use riposte_core::pull::{CheckConclusion, CheckStatus, Mergeability, PrEventKind};

    use super::*;

    fn ts(seconds: i64) -> Timestamp {
        Timestamp::from_second(seconds).expect("valid timestamp")
    }

    fn full_sha() -> String {
        "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned()
    }

    fn sample_pr(slug: &str) -> PullRequest {
        PullRequest {
            key: PrKey::parse(slug).expect("valid PrKey"),
            title: "WEB-311 Mark months held".to_owned(),
            author: "jonas".to_owned(),
            author_is_bot: false,
            overview_viewer_involved: false,
            detail_loaded: true,
            state: PrLifecycleState::Open,
            created_at: ts(1_766_300_000),
            updated_at: ts(1_766_300_600),
            ready_at: Some(ts(1_766_300_000)),
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: full_sha(),
            head_pushed_at: Some(ts(1_766_300_000)),
            checks: Some(vec![CheckStatus::required("ci", CheckConclusion::Passing)]),
            mergeability: Mergeability::Mergeable,
            review_decision: None,
            required_approvals: 1,
            reviews: vec![],
            review_requests: vec![],
            review_requests_total: None,
            review_requests_truncated: false,
            resolved_threads: 3,
            total_threads: 3,
            review_threads: vec![],
            threads_truncated: false,
            reviews_truncated: false,
            repo_merge_methods: None,
            merge_queue_enabled: false,
            in_merge_queue: false,
            viewer_permission: None,
            author_association: None,
            is_cross_repository: false,
            timeline: vec![],
        }
    }

    fn sample_hold(id: &str, session_id: &str, pr_key: PrKey, now: Timestamp) -> HoldRecord {
        HoldRecord {
            id: id.to_owned(),
            revision: 1,
            session_id: session_id.to_owned(),
            pr_key,
            head_sha: full_sha(),
            action_kind: HoldActionKind::ApproveAndMerge,
            review_lines: vec!["Checked release notes and lockfile.".to_owned()],
            merge_plan: Some(MergePlan {
                method: MergeMethod::Squash,
                base_branch: "main".to_owned(),
                summary: Some("Squash package update into main".to_owned()),
            }),
            impact: Some("Updates tokens to 4.2.1".to_owned()),
            readiness_evidence: Some(HoldReadinessEvidence {
                head_sha: full_sha(),
                checks_summary: "Required checks passing".to_owned(),
                checks_passing: true,
                checks_pending: false,
                approvers: vec!["Mina".to_owned()],
                unresolved_points: 0,
                mergeable_clean: true,
                mergeability: Some(Mergeability::Mergeable),
            }),
            state: HoldState::Open,
            verification: HoldVerification::Verified,
            created_at: now,
            heartbeat_at: Some(now),
        }
    }

    fn sample_question(
        id: &str,
        session_id: &str,
        pr_key: PrKey,
        now: Timestamp,
    ) -> QuestionRecord {
        QuestionRecord {
            id: id.to_owned(),
            revision: 1,
            session_id: session_id.to_owned(),
            pr_key,
            state: QuestionState::Open,
            prompt: "Include archives?".to_owned(),
            context: Some("Two integrations depend on the current format.".to_owned()),
            options: vec![
                QuestionOption {
                    id: "opt-1".to_owned(),
                    label: "Leave them out".to_owned(),
                    explanation: Some("Keeps both integrations working.".to_owned()),
                    recommended: true,
                },
                QuestionOption {
                    id: "opt-2".to_owned(),
                    label: "Include them".to_owned(),
                    explanation: Some("Matches Mina's request.".to_owned()),
                    recommended: false,
                },
            ],
            independent_work: Some("Antigravity is testing the export.".to_owned()),
            answer: None,
            created_at: now,
        }
    }

    #[test]
    fn xdg_data_path_resolution_honors_override_xdg_and_home() {
        let explicit = Path::new("/var/riposte/custom.db");
        assert_eq!(
            resolve_db_path_with_env(
                Some(explicit),
                Some(OsStr::new("/xdg-data")),
                Some(OsStr::new("/home/mina"))
            )
            .expect("explicit"),
            explicit
        );
        assert_eq!(
            resolve_db_path_with_env(
                None,
                Some(OsStr::new("/xdg-data")),
                Some(OsStr::new("/home/mina"))
            )
            .expect("xdg"),
            PathBuf::from("/xdg-data/riposte/riposte.db")
        );
        assert_eq!(
            resolve_db_path_with_env(None, None, Some(OsStr::new("/home/mina"))).expect("home"),
            PathBuf::from("/home/mina/.local/share/riposte/riposte.db")
        );
        assert!(resolve_db_path_with_env(None, None, None).is_err());
    }

    #[cfg(unix)]
    fn assert_strict_unix_permissions(data_dir: &Path, db_path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(data_dir)
                .expect("dir meta")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(db_path).expect("db meta").permissions().mode() & 0o777,
            0o600
        );
        for suffix in ["-wal", "-shm"] {
            let mut sidecar = db_path.as_os_str().to_os_string();
            sidecar.push(suffix);
            if Path::new(&sidecar).exists() {
                assert_eq!(
                    fs::metadata(&sidecar)
                        .expect("sidecar meta")
                        .permissions()
                        .mode()
                        & 0o777,
                    0o600
                );
            }
        }
    }

    async fn seed_all_tables(store: &SqliteStore, pr: &PullRequest, now: Timestamp) -> SeenMarker {
        store
            .upsert_snapshot(StoredSnapshot {
                pr: pr.clone(),
                overview_fingerprint: "fp-1".to_owned(),
                updated_at: now,
                detail_refreshed_at: Some(now),
            })
            .await
            .expect("upsert snapshot");
        let marker = SeenMarker::from_pr(pr, now);
        store
            .upsert_seen(pr.key.clone(), Role::Author, marker.clone())
            .await
            .expect("upsert seen");
        store
            .save_refresh_metadata(RefreshMetadata {
                last_complete_refresh_at: Some(now),
                rate_limit_remaining: Some(4_850),
                rate_limit_reset_at: Some(ts(1_766_303_600)),
                offline_since: None,
                viewer_login: Some("mina".to_owned()),
                viewer_teams: vec!["acme/web".to_owned()],
            })
            .await
            .expect("save refresh metadata");
        store
            .insert_story_event(StoredStoryEvent {
                pr_key: pr.key.clone(),
                event: PrEvent {
                    id: "ev-1".to_owned(),
                    at: now,
                    kind: PrEventKind::CommitPushed {
                        sha: full_sha(),
                        author: "jonas".to_owned(),
                    },
                },
            })
            .await
            .expect("insert story");
        store
            .upsert_backfill_watermark(BackfillWatermark {
                owner: "acme".to_owned(),
                backfilled_before: ts(1_760_000_000),
                updated_at: now,
            })
            .await
            .expect("watermark");
        store
            .upsert_report(StoredReport {
                iso_week: "2026-W51".to_owned(),
                local_path: "/home/mina/.local/share/riposte/reports/2026-W51.md".to_owned(),
                sha256_hex: "a".repeat(64),
                state: "draft".to_owned(),
                created_at: now,
                updated_at: now,
            })
            .await
            .expect("report");
        store
            .upsert_alert(StoredAlert {
                dedup_key: "acme/web-app#95:hold".to_owned(),
                active_since: now,
            })
            .await
            .expect("alert");
        marker
    }

    #[tokio::test]
    async fn permissions_migrations_and_round_trips_work_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("riposte");
        let db_path = data_dir.join("riposte.db");

        let store = SqliteStore::open(&db_path).await.expect("open store");
        assert_eq!(
            store.schema_version().await.expect("schema version"),
            LATEST_SCHEMA_VERSION
        );

        let now = ts(1_766_300_000);
        let pr = sample_pr("acme/web-app#95");
        let marker = seed_all_tables(&store, &pr, now).await;

        #[cfg(unix)]
        assert_strict_unix_permissions(&data_dir, &db_path);

        drop(store);
        let reopened = SqliteStore::open(&db_path).await.expect("reopen store");
        assert_eq!(
            reopened.schema_version().await.expect("schema version"),
            LATEST_SCHEMA_VERSION
        );
        assert_eq!(reopened.load_snapshots().await.expect("snapshots").len(), 1);
        assert_eq!(
            reopened
                .load_seen(pr.key.clone(), Role::Author)
                .await
                .expect("seen"),
            Some(marker)
        );
        assert_eq!(
            reopened
                .load_refresh_metadata()
                .await
                .expect("meta")
                .rate_limit_remaining,
            Some(4_850)
        );
        assert_eq!(
            reopened
                .load_story_events(pr.key)
                .await
                .expect("stories")
                .len(),
            1
        );
        assert!(
            reopened
                .load_backfill_watermark("acme".to_owned())
                .await
                .expect("wm")
                .is_some()
        );
        assert!(
            reopened
                .load_report("2026-W51".to_owned())
                .await
                .expect("report")
                .is_some()
        );
        assert_eq!(reopened.load_alerts().await.expect("alerts").len(), 1);
    }

    fn go_req(hold_id: &str, revision: u64, pr_key: PrKey) -> HoldDecisionRequest {
        HoldDecisionRequest {
            hold_id: hold_id.to_owned(),
            revision,
            session_id: "sess-grok".to_owned(),
            pr_key,
            head_sha: full_sha(),
            decision: HoldDecision::Go,
        }
    }

    #[tokio::test]
    async fn hold_replacement_at_same_sha_rejects_old_revision_and_keeps_parts_distinct() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let now = ts(1_766_300_000);
        let pr_key = PrKey::parse("acme/design-kit#64").expect("valid key");

        let h1 = store
            .upsert_hold_replacing_open(
                sample_hold("hold-1", "sess-grok", pr_key.clone(), now),
                now,
            )
            .await
            .expect("insert rev 1");
        assert_eq!(h1.revision, 1);

        // Replace with rev 2 at the EXACT SAME head SHA -> old rev 1 is rejected.
        let mut h2_in = sample_hold(
            "hold-2",
            "sess-grok",
            pr_key.clone(),
            ts(now.as_second() + 5),
        );
        h2_in.review_lines = vec!["Updated review note for tokens 4.2.1.".to_owned()];
        let h2 = store
            .upsert_hold_replacing_open(h2_in, ts(now.as_second() + 5))
            .await
            .expect("insert rev 2");
        assert_eq!(h2.revision, 2);
        assert!(matches!(
            store
                .decide_hold(
                    go_req("hold-1", 1, pr_key.clone()),
                    ts(now.as_second() + 10)
                )
                .await
                .expect("decide old"),
            HoldDecisionOutcome::Rejected(_)
        ));

        let ok_out = store
            .decide_hold(
                go_req("hold-2", 2, pr_key.clone()),
                ts(now.as_second() + 15),
            )
            .await
            .expect("decide rev 2");
        let HoldDecisionOutcome::Accepted(approved) = ok_out else {
            assert!(matches!(ok_out, HoldDecisionOutcome::Accepted(_)));
            return;
        };
        assert_eq!(approved.state, HoldState::Approved);
        assert_eq!(
            approved.review_lines,
            vec!["Updated review note for tokens 4.2.1."]
        );
        assert_eq!(
            approved.merge_plan.as_ref().map(|p| p.base_branch.as_str()),
            Some("main")
        );
        assert!(matches!(
            store
                .decide_hold(go_req("hold-2", 2, pr_key), ts(now.as_second() + 16))
                .await
                .expect("duplicate decide"),
            HoldDecisionOutcome::Rejected(_)
        ));
    }

    #[tokio::test]
    async fn unverified_hold_blocks_go_until_verified() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let now = ts(1_766_300_000);
        let pr_key = PrKey::parse("acme/design-kit#64").expect("valid key");

        let mut h = sample_hold("hold-lag", "sess-grok", pr_key.clone(), now);
        h.verification = HoldVerification::CacheLag;
        let saved = store
            .upsert_hold_replacing_open(h, now)
            .await
            .expect("insert unverified hold");
        assert_eq!(
            store
                .decide_hold(
                    go_req("hold-lag", saved.revision, pr_key.clone()),
                    ts(now.as_second() + 1)
                )
                .await
                .expect("decide cache_lag"),
            HoldDecisionOutcome::Rejected(HoldDecisionRejection::Validation(
                HoldValidationError::NotVerified
            ))
        );
        assert!(
            store
                .update_hold_verification(
                    "hold-lag".to_owned(),
                    saved.revision,
                    HoldVerification::Verified,
                    None,
                    ts(now.as_second() + 2),
                )
                .await
                .expect("verify hold")
        );
        assert!(matches!(
            store
                .decide_hold(
                    go_req("hold-lag", saved.revision, pr_key),
                    ts(now.as_second() + 3)
                )
                .await
                .expect("decide verified"),
            HoldDecisionOutcome::Accepted(_)
        ));
    }

    #[tokio::test]
    async fn replacing_hold_with_same_id_bumps_revision_and_rejects_old_revision() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let now = ts(1_766_300_000);
        let pr_key = PrKey::parse("acme/design-kit#64").expect("valid key");

        let h1 = store
            .upsert_hold_replacing_open(
                sample_hold("hold-same", "sess-grok", pr_key.clone(), now),
                now,
            )
            .await
            .expect("insert rev 1");
        let h2 = store
            .upsert_hold_replacing_open(
                sample_hold(
                    "hold-same",
                    "sess-grok",
                    pr_key.clone(),
                    ts(now.as_second() + 1),
                ),
                ts(now.as_second() + 1),
            )
            .await
            .expect("replace same id -> rev 2");
        assert!(h2.revision > h1.revision);
        assert_eq!(
            store
                .decide_hold(
                    go_req("hold-same", h1.revision, pr_key),
                    ts(now.as_second() + 2)
                )
                .await
                .expect("old rev rejected"),
            HoldDecisionOutcome::Rejected(HoldDecisionRejection::RevisionMismatch {
                expected: h1.revision,
                actual: h2.revision,
            })
        );
    }

    #[tokio::test]
    async fn concurrent_question_answers_from_two_windows_accept_strictly_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("riposte.db");
        let win1 = SqliteStore::open(&db_path).await.expect("open window 1");
        let win2 = SqliteStore::open(&db_path).await.expect("open window 2");

        let now = ts(1_766_300_000);
        let pr_key = PrKey::parse("acme/api#121").expect("valid key");
        let q = win1
            .upsert_question_replacing_open(sample_question("q-1", "sess-agy", pr_key, now), now)
            .await
            .expect("insert question");

        let req1 = QuestionAnswerRequest {
            question_id: q.id.clone(),
            revision: q.revision,
            session_id: q.session_id.clone(),
            answer: QuestionAnswer::Option {
                option_id: "opt-1".to_owned(),
            },
        };
        let req2 = QuestionAnswerRequest {
            question_id: q.id.clone(),
            revision: q.revision,
            session_id: q.session_id.clone(),
            answer: QuestionAnswer::Option {
                option_id: "opt-2".to_owned(),
            },
        };

        let (r1, r2) = tokio::join!(
            win1.answer_question(req1, ts(now.as_second() + 1)),
            win2.answer_question(req2, ts(now.as_second() + 1))
        );
        let o1 = r1.expect("win1 no sql error");
        let o2 = r2.expect("win2 no sql error");

        let accepted_count = usize::from(matches!(o1, QuestionAnswerOutcome::Accepted(_)))
            + usize::from(matches!(o2, QuestionAnswerOutcome::Accepted(_)));
        let rejected_count = usize::from(matches!(
            o1,
            QuestionAnswerOutcome::Rejected(QuestionAnswerRejection::AlreadyClosed)
        )) + usize::from(matches!(
            o2,
            QuestionAnswerOutcome::Rejected(QuestionAnswerRejection::AlreadyClosed)
        ));
        assert_eq!(accepted_count, 1, "strictly one window must succeed");
        assert_eq!(
            rejected_count, 1,
            "second window must receive AlreadyClosed"
        );
    }

    #[tokio::test]
    async fn graphql_budget_enforces_400_stale_pause_500_cap_hold_exception_and_expiry() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let t0 = ts(1_766_300_000);

        // Reserve 398 points -> stale re-read still allowed (bringing to 400).
        let r0 = store
            .reserve_graphql_points(t0, 398, false, false)
            .await
            .expect("reserve 398");
        assert!(matches!(r0, BudgetDecision::Reserved(_)));

        let r_stale_ok = store
            .reserve_graphql_points(t0, 2, false, true)
            .await
            .expect("stale below 400 ok");
        assert!(matches!(r_stale_ok, BudgetDecision::Reserved(_)));

        // At 400 points, stale re-reads MUST pause.
        let r_stale_paused = store
            .reserve_graphql_points(t0, 2, false, true)
            .await
            .expect("stale at 400");
        assert_eq!(
            r_stale_paused,
            BudgetDecision::PausedStale {
                rolling_used: 400,
                threshold: 400,
            }
        );

        // Changed-PR / overview reads still allowed up to 500.
        let r_cap = store
            .reserve_graphql_points(t0, 100, false, false)
            .await
            .expect("up to 500 ok");
        let BudgetDecision::Reserved(cap_res) = r_cap else {
            assert!(matches!(r_cap, BudgetDecision::Reserved(_)));
            return;
        };
        assert_eq!(cap_res.rolling_used_after, 500);

        // Exceeding 500 defers non-essential reads.
        let r_deferred = store
            .reserve_graphql_points(t0, 1, false, false)
            .await
            .expect("over 500 defers");
        assert_eq!(
            r_deferred,
            BudgetDecision::DeferredCap {
                rolling_used: 500,
                estimated_cost: 1,
                cap: 500,
            }
        );

        // Explicit hold-verification read ALWAYS succeeds and reconciles cleanly.
        let r_hold = store
            .reserve_graphql_points(t0, 2, true, false)
            .await
            .expect("hold always allowed");
        let BudgetDecision::Reserved(hold_res) = r_hold else {
            assert!(matches!(r_hold, BudgetDecision::Reserved(_)));
            return;
        };
        assert_eq!(hold_res.rolling_used_after, 502);
        assert!(
            store
                .reconcile_graphql_points(hold_res.reservation_id, 1)
                .await
                .expect("reconcile")
        );
        assert_eq!(store.graphql_budget_used(t0).await.expect("used"), 501);

        // 61 minutes later, old entries prune cleanly.
        let t_later = ts(t0.as_second() + 3_660);
        let r_fresh = store
            .reserve_graphql_points(t_later, 2, false, true)
            .await
            .expect("fresh window");
        let BudgetDecision::Reserved(fresh_res) = r_fresh else {
            assert!(matches!(r_fresh, BudgetDecision::Reserved(_)));
            return;
        };
        assert_eq!(fresh_res.rolling_used_after, 2);
    }

    #[tokio::test]
    async fn cross_connection_data_version_and_concurrent_wal_writes_never_lose_data() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("riposte.db");

        let observer = SqliteStore::open(&db_path).await.expect("open observer");
        let v_before = observer.data_version().await.expect("initial data_version");

        // Spawn 6 independent connections (each on its own OS thread actor) writing 20 events each.
        let mut handles = Vec::new();
        for worker_idx in 0..6u32 {
            let path_clone = db_path.clone();
            handles.push(tokio::spawn(async move {
                let writer = SqliteStore::open(&path_clone).await.expect("open writer");
                let pr_key = PrKey::parse("acme/web-app#95").expect("valid key");
                for seq in 0..20u32 {
                    let event_id = format!("w{worker_idx}-ev{seq}");
                    let at = ts(1_766_300_000 + i64::from(worker_idx * 100 + seq));
                    writer
                        .insert_story_event(StoredStoryEvent {
                            pr_key: pr_key.clone(),
                            event: PrEvent {
                                id: event_id,
                                at,
                                kind: PrEventKind::CommitPushed {
                                    sha: full_sha(),
                                    author: "jonas".to_owned(),
                                },
                            },
                        })
                        .await
                        .expect("concurrent WAL insert must never fail with SQLITE_BUSY");
                }
            }));
        }

        for handle in handles {
            handle.await.expect("worker task finished");
        }

        let v_after = observer.data_version().await.expect("updated data_version");
        assert!(
            v_after > v_before,
            "PRAGMA data_version must advance after external commits ({v_before} -> {v_after})"
        );

        let events = observer
            .load_story_events(PrKey::parse("acme/web-app#95").expect("valid key"))
            .await
            .expect("load all events");
        assert_eq!(
            events.len(),
            120,
            "zero writes may be lost under concurrency"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn explicit_db_path_preserves_existing_parent_mode_while_securing_db_files() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let existing_parent = dir.path().join("shared-workdir");
        fs::create_dir(&existing_parent).expect("create parent");
        fs::set_permissions(&existing_parent, fs::Permissions::from_mode(0o755))
            .expect("set 0755 on existing parent");

        let db_path = existing_parent.join("riposte.db");
        let store = SqliteStore::open(&db_path)
            .await
            .expect("open explicit db path");

        // Trigger WAL + SHM creation via a write.
        let now = ts(1_766_300_000);
        store
            .upsert_alert(StoredAlert {
                dedup_key: "acme/web-app#95:perm".to_owned(),
                active_since: now,
            })
            .await
            .expect("write alert");

        assert_eq!(
            fs::metadata(&existing_parent)
                .expect("parent meta")
                .permissions()
                .mode()
                & 0o777,
            0o755,
            "pre-existing arbitrary parent directory mode must remain untouched"
        );
        assert_eq!(
            fs::metadata(&db_path)
                .expect("db meta")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        for suffix in ["-wal", "-shm"] {
            let mut sidecar = db_path.as_os_str().to_os_string();
            sidecar.push(suffix);
            assert!(
                Path::new(&sidecar).exists(),
                "expected SQLite sidecar {suffix} to exist during open WAL connection"
            );
            assert_eq!(
                fs::metadata(&sidecar)
                    .expect("sidecar meta")
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }

        // Pre-existing permissive (0644) DB file MUST be tightened to 0600 before SQLite opens it.
        let preexisting_db = existing_parent.join("existing-permissive.db");
        fs::write(&preexisting_db, b"").expect("create permissive db file");
        fs::set_permissions(&preexisting_db, fs::Permissions::from_mode(0o644))
            .expect("set permissive 0644");
        assert_eq!(
            fs::metadata(&preexisting_db)
                .expect("meta before")
                .permissions()
                .mode()
                & 0o777,
            0o644
        );
        precreate_db_file_0600(&preexisting_db).expect("precreate tightens existing file");
        assert_eq!(
            fs::metadata(&preexisting_db)
                .expect("meta immediately after precreate")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let _store2 = SqliteStore::open(&preexisting_db)
            .await
            .expect("open tightened preexisting db");
        assert_eq!(
            fs::metadata(&preexisting_db)
                .expect("meta after open")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn default_xdg_app_dir_enforces_0700_and_0600_without_touching_xdg_root() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let xdg_root = dir.path().join("xdg-data");
        fs::create_dir(&xdg_root).expect("create xdg root");
        fs::set_permissions(&xdg_root, fs::Permissions::from_mode(0o755))
            .expect("set 0755 on xdg root");

        // Even when the dedicated riposte app directory already exists with 0755, default open
        // tightens `.../riposte` to 0700 while leaving `$XDG_DATA_HOME` itself at 0755.
        let app_dir = xdg_root.join("riposte");
        fs::create_dir(&app_dir).expect("precreate riposte dir");
        fs::set_permissions(&app_dir, fs::Permissions::from_mode(0o755))
            .expect("set loose mode on riposte dir");

        let store = SqliteStore::open_with_env(None, Some(xdg_root.as_os_str()), None)
            .await
            .expect("open default xdg store");
        let db_path = app_dir.join("riposte.db");
        assert_eq!(store.path(), db_path.as_path());

        let now = ts(1_766_300_000);
        store
            .upsert_alert(StoredAlert {
                dedup_key: "acme/api#121:xdg-perm".to_owned(),
                active_since: now,
            })
            .await
            .expect("write alert");

        assert_eq!(
            fs::metadata(&xdg_root)
                .expect("xdg root meta")
                .permissions()
                .mode()
                & 0o777,
            0o755,
            "XDG_DATA_HOME root itself must not have its permissions altered"
        );
        assert_strict_unix_permissions(&app_dir, &db_path);
    }

    fn sample_session(session_id: &str, pr_key: PrKey, now: Timestamp) -> StoredSession {
        StoredSession {
            session_id: session_id.to_owned(),
            pr_key,
            provider: AgentProvider::Claude,
            role: Role::Author,
            finish_mode: FinishMode::Hold,
            external_session_id: Some("claude-1".to_owned()),
            rex_block_id: None,
            activity: None,
            watching: true,
            terminal_prompt: None,
            stopped: false,
            launch_state: SessionLaunchState::Active,
            unexpected_exit_at: None,
            heartbeat_at: Some(now),
            state_changed_at: now,
            created_at: now,
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn hold_heartbeats_and_post_approval_stale_work_atomically() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let now = ts(1_766_300_000);
        let t30 = ts(now.as_second() + 30);
        let pr_key = PrKey::parse("acme/web-app#95").expect("valid key");

        store
            .upsert_snapshot(StoredSnapshot {
                pr: sample_pr("acme/web-app#95"),
                overview_fingerprint: "fp-95".to_owned(),
                updated_at: now,
                detail_refreshed_at: Some(now),
            })
            .await
            .expect("upsert snapshot");
        assert!(
            store
                .load_snapshot(pr_key.clone())
                .await
                .expect("load")
                .is_some()
        );
        assert!(
            store
                .load_snapshot(PrKey::parse("acme/api#121").expect("key"))
                .await
                .expect("absent")
                .is_none()
        );

        store
            .upsert_session(sample_session("sess-1", pr_key.clone(), now))
            .await
            .expect("upsert session");
        assert!(
            store
                .update_session_heartbeat("sess-1".to_owned(), Some(true), t30)
                .await
                .expect("session heartbeat")
        );
        assert_eq!(
            store.load_sessions().await.expect("sessions")[0].heartbeat_at,
            Some(t30)
        );

        let hold = store
            .upsert_hold_replacing_open(sample_hold("hold-1", "sess-1", pr_key.clone(), now), now)
            .await
            .expect("insert hold");
        assert!(
            store
                .update_hold_heartbeat("hold-1".to_owned(), hold.revision, t30)
                .await
                .expect("update hold heartbeat")
        );
        assert_eq!(
            store
                .load_hold("hold-1".to_owned())
                .await
                .expect("load")
                .expect("exists")
                .heartbeat_at,
            Some(t30)
        );

        let approved = store
            .decide_hold(
                HoldDecisionRequest {
                    hold_id: "hold-1".to_owned(),
                    revision: hold.revision,
                    session_id: "sess-1".to_owned(),
                    pr_key,
                    head_sha: full_sha(),
                    decision: HoldDecision::Go,
                },
                ts(now.as_second() + 35),
            )
            .await
            .expect("approve hold");
        assert!(matches!(approved, HoldDecisionOutcome::Accepted(_)));

        let new_sha: String = std::iter::repeat_n('b', 40).collect();
        assert!(
            store
                .mark_hold_stale(
                    "hold-1".to_owned(),
                    hold.revision,
                    StaleReason::NewCommit {
                        latest_head_sha: Some(new_sha),
                    },
                    ts(now.as_second() + 40),
                )
                .await
                .expect("mark approved hold stale")
        );
        let stale_hold = store
            .load_hold("hold-1".to_owned())
            .await
            .expect("load")
            .expect("exists");
        assert!(matches!(stale_hold.state, HoldState::Stale { .. }));
        assert!(stale_hold.verification.is_superseded());
    }

    #[tokio::test]
    async fn question_settlement_ownership_and_done_cleanup_work_atomically() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let now = ts(1_766_300_000);
        let t30 = ts(now.as_second() + 30);
        let pr_key = PrKey::parse("acme/web-app#95").expect("valid key");
        let other_key = PrKey::parse("acme/api#121").expect("valid key");

        store
            .upsert_session(sample_session("sess-1", pr_key.clone(), now))
            .await
            .expect("upsert session");

        let q = store
            .upsert_question_replacing_open(
                sample_question("q-1", "sess-1", pr_key.clone(), now),
                now,
            )
            .await
            .expect("insert question");
        assert_eq!(
            store
                .settle_question("unknown".to_owned(), pr_key.clone(), t30)
                .await
                .expect("unknown"),
            SettleQuestionOutcome::NotFound
        );
        assert_eq!(
            store
                .settle_question(q.id.clone(), other_key, t30)
                .await
                .expect("wrong pr"),
            SettleQuestionOutcome::PrMismatch
        );
        assert!(matches!(
            store
                .settle_question(q.id.clone(), pr_key.clone(), t30)
                .await
                .expect("settle"),
            SettleQuestionOutcome::Settled(_)
        ));
        assert!(matches!(
            store
                .settle_question(q.id, pr_key.clone(), t30)
                .await
                .expect("idempotent"),
            SettleQuestionOutcome::AlreadySettled(_)
        ));

        store
            .upsert_seen(
                pr_key.clone(),
                Role::Author,
                SeenMarker::from_pr(&sample_pr("acme/web-app#95"), now),
            )
            .await
            .expect("upsert seen");
        let _ = store
            .upsert_hold_replacing_open(sample_hold("hold-2", "sess-1", pr_key.clone(), t30), t30)
            .await
            .expect("open hold 2");
        let _ = store
            .upsert_question_replacing_open(
                sample_question("q-2", "sess-1", pr_key.clone(), t30),
                t30,
            )
            .await
            .expect("open q 2");

        let summary = store
            .finish_workflow_for_pr(
                pr_key.clone(),
                Some("sess-1".to_owned()),
                ts(now.as_second() + 50),
            )
            .await
            .expect("finish workflow");
        assert_eq!(summary.cleared_seen, 1);
        assert_eq!(summary.closed_holds, 1);
        assert_eq!(summary.settled_questions, 1);
        assert_eq!(summary.stopped_sessions, 1);
        assert!(
            store
                .load_seen(pr_key, Role::Author)
                .await
                .expect("seen")
                .is_none()
        );
        assert_eq!(store.load_open_holds().await.expect("open holds").len(), 0);
        let final_sessions = store.load_sessions().await.expect("sessions");
        assert!(!final_sessions[0].watching);
        assert!(final_sessions[0].stopped);
    }

    #[tokio::test]
    async fn migration_v1_to_v2_preserves_existing_records_and_enables_hold_hardening() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("legacy-v1.db");
        let now = ts(1_766_300_000);
        let now_nanos = ts_to_nanos(now).expect("nanos");
        let pr_key = PrKey::parse("acme/web-app#95").expect("valid key");

        // Create a genuine v1 schema database with pre-existing session and hold records.
        {
            let conn = Connection::open(&db_path).expect("open raw v1 db");
            conn.execute_batch(
                "CREATE TABLE schema_migrations (
                    version INTEGER PRIMARY KEY,
                    name TEXT NOT NULL,
                    applied_at INTEGER NOT NULL
                );",
            )
            .expect("create schema_migrations");
            conn.execute_batch(MIGRATIONS[0].sql)
                .expect("apply v1 schema");
            conn.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (1, ?1, ?2)",
                params![MIGRATIONS[0].name, now_nanos],
            )
            .expect("record v1 migration");

            let hold = sample_hold("legacy-hold", "sess-legacy", pr_key.clone(), now);
            conn.execute(
                "INSERT INTO holds (id, revision, session_id, pr_key, head_sha, action_kind,
                                    review_lines_json, merge_plan_json, impact,
                                    readiness_evidence_json, state_kind, state_json,
                                    verification_json, heartbeat_at, created_at, updated_at)
                 VALUES (?1, 1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'open', ?10, ?11, ?12, ?12, ?12)",
                params![
                    hold.id,
                    hold.session_id,
                    hold.pr_key.slug(),
                    hold.head_sha,
                    serde_json::to_string(&hold.action_kind).expect("json"),
                    serde_json::to_string(&hold.review_lines).expect("json"),
                    serde_json::to_string(&hold.merge_plan).expect("json"),
                    hold.impact,
                    serde_json::to_string(&hold.readiness_evidence).expect("json"),
                    serde_json::to_string(&hold.state).expect("json"),
                    serde_json::to_string(&hold.verification).expect("json"),
                    now_nanos,
                ],
            )
            .expect("insert v1 hold");
        }

        let store = SqliteStore::open(&db_path).await.expect("upgrade v1 -> v2");
        assert_eq!(
            store.schema_version().await.expect("version"),
            LATEST_SCHEMA_VERSION
        );

        let loaded = store
            .load_hold_with_meta("legacy-hold".to_owned())
            .await
            .expect("load legacy hold")
            .expect("exists");
        assert_eq!(loaded.record.id, "legacy-hold");
        assert_eq!(loaded.registration_seq, 0);
        assert_eq!(loaded.last_accepted_refresh_seq, 0);
        assert!(loaded.verified_readiness_fingerprint.is_none());
        assert!(loaded.dispatched_at.is_none());

        let s1 = store.allocate_refresh_seq().await.expect("seq 1");
        let s2 = store.allocate_refresh_seq().await.expect("seq 2");
        assert!(s1 >= 1);
        assert!(s2 > s1);

        let replacement = store
            .upsert_hold_replacing_open(
                sample_hold("new-hold", "sess-legacy", pr_key, ts(now.as_second() + 10)),
                ts(now.as_second() + 10),
            )
            .await
            .expect("insert new hold");
        assert_eq!(replacement.revision, 2);
        let meta = store
            .load_hold_with_meta("new-hold".to_owned())
            .await
            .expect("load new")
            .expect("exists");
        assert!(meta.registration_seq > s2);
    }

    #[tokio::test]
    async fn upsert_hold_supersedes_approved_hold_and_confirm_dispatchable_rejects_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let now = ts(1_766_300_000);
        let pr_key = PrKey::parse("acme/web-app#95").expect("valid key");

        let h1 = store
            .upsert_hold_replacing_open(sample_hold("h1", "sess-grok", pr_key.clone(), now), now)
            .await
            .expect("insert h1");
        assert!(matches!(
            store
                .decide_hold(
                    go_req(&h1.id, h1.revision, pr_key.clone()),
                    ts(now.as_second() + 1)
                )
                .await
                .expect("approve h1"),
            HoldDecisionOutcome::Accepted(_)
        ));

        // Register rev 2 at the exact same SHA while h1 is Approved (undispatched).
        let h2 = store
            .upsert_hold_replacing_open(
                sample_hold("h2", "sess-grok", pr_key.clone(), ts(now.as_second() + 2)),
                ts(now.as_second() + 2),
            )
            .await
            .expect("insert h2");
        assert_eq!(h2.revision, 2);

        let h1_after = store
            .load_hold("h1".to_owned())
            .await
            .expect("load h1")
            .expect("exists");
        assert_eq!(
            h1_after.state,
            HoldState::Stale {
                reason: StaleReason::PlanChanged,
            }
        );
        assert!(h1_after.verification.is_superseded());
        assert_eq!(
            store
                .confirm_hold_dispatchable(
                    h1.id,
                    h1.revision,
                    h1.session_id,
                    pr_key.clone(),
                    full_sha(),
                    None,
                    None,
                    ts(now.as_second() + 3),
                )
                .await
                .expect("confirm h1"),
            HoldDispatchOutcome::Stale {
                reason: StaleReason::PlanChanged,
            }
        );

        // Approve h2 -> confirm_hold_dispatchable succeeds once, then rejects duplicate dispatch.
        assert!(matches!(
            store
                .decide_hold(
                    go_req(&h2.id, h2.revision, pr_key.clone()),
                    ts(now.as_second() + 4)
                )
                .await
                .expect("approve h2"),
            HoldDecisionOutcome::Accepted(_)
        ));
        assert_eq!(
            store
                .confirm_hold_dispatchable(
                    h2.id.clone(),
                    h2.revision,
                    h2.session_id.clone(),
                    pr_key.clone(),
                    full_sha(),
                    None,
                    None,
                    ts(now.as_second() + 5),
                )
                .await
                .expect("confirm h2"),
            HoldDispatchOutcome::Confirmed
        );
        assert!(matches!(
            store
                .confirm_hold_dispatchable(
                    h2.id,
                    h2.revision,
                    h2.session_id,
                    pr_key,
                    full_sha(),
                    None,
                    None,
                    ts(now.as_second() + 6),
                )
                .await
                .expect("duplicate confirm"),
            HoldDispatchOutcome::Rejected { .. }
        ));
    }

    #[tokio::test]
    async fn session_upsert_and_done_reject_cross_pr_session_id_without_clobbering() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let now = ts(1_766_300_000);
        let pr_a = PrKey::parse("acme/web-app#95").expect("pr A");
        let pr_b = PrKey::parse("acme/api#121").expect("pr B");

        store
            .upsert_session(sample_session("sess-b", pr_b.clone(), now))
            .await
            .expect("insert sess-b for PR B");
        store
            .upsert_seen(
                pr_a.clone(),
                Role::Author,
                SeenMarker::from_pr(&sample_pr("acme/web-app#95"), now),
            )
            .await
            .expect("seed PR A seen");
        let _ = store
            .upsert_hold_replacing_open(sample_hold("hold-b", "sess-b", pr_b.clone(), now), now)
            .await
            .expect("seed PR B hold");

        // Attempting to move sess-b onto PR A via upsert_session MUST fail.
        let move_err = store
            .upsert_session(sample_session(
                "sess-b",
                pr_a.clone(),
                ts(now.as_second() + 1),
            ))
            .await
            .expect_err("must reject session PR mismatch");
        assert!(matches!(
            move_err,
            StoreError::SessionPrMismatch {
                ref session_id,
                ref actual_pr,
                ref expected_pr,
            } if session_id == "sess-b" && actual_pr == "acme/api#121" && expected_pr == "acme/web-app#95"
        ));

        // Attempting `finish_workflow_for_pr` on PR A with PR B's session_id MUST fail BEFORE
        // deleting PR A's seen markers or touching PR B's session/holds.
        let done_err = store
            .finish_workflow_for_pr(
                pr_a.clone(),
                Some("sess-b".to_owned()),
                ts(now.as_second() + 2),
            )
            .await
            .expect_err("done must reject cross-PR session");
        assert!(matches!(done_err, StoreError::SessionPrMismatch { .. }));

        assert!(
            store
                .load_seen(pr_a, Role::Author)
                .await
                .expect("load PR A seen")
                .is_some(),
            "PR A seen markers must remain intact after rejected done"
        );
        let sessions = store.load_sessions().await.expect("load sessions");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "sess-b");
        assert_eq!(sessions[0].pr_key, pr_b);
        assert!(sessions[0].watching);
        assert!(!sessions[0].stopped);
        assert_eq!(store.load_open_holds().await.expect("open holds").len(), 1);
    }

    #[tokio::test]
    async fn migration_v2_to_v3_deduplicates_active_sessions_and_enforces_partial_unique_index() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("legacy-v2.db");
        let t1 = ts(1_766_300_000);
        let t2 = ts(1_766_300_100);
        let pr_key = PrKey::parse("acme/web-app#95").expect("valid key");

        // Build a real v2 schema database containing duplicate active sessions for the same PR.
        {
            let conn = Connection::open(&db_path).expect("open raw v2 db");
            conn.execute_batch(
                "CREATE TABLE schema_migrations (
                    version INTEGER PRIMARY KEY,
                    name TEXT NOT NULL,
                    applied_at INTEGER NOT NULL
                );",
            )
            .expect("create schema_migrations");
            for m in &MIGRATIONS[..2] {
                conn.execute_batch(m.sql).expect("apply v1/v2");
                conn.execute(
                    "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                    params![m.version, m.name, ts_to_nanos(t1).expect("nanos")],
                )
                .expect("record migration");
            }
            for (sid, updated, stopped) in [
                ("sess-old-active", t1, 0i64),
                ("sess-new-active", t2, 0i64),
                ("sess-prior-stopped-1", t1, 1i64),
                ("sess-prior-stopped-2", t2, 1i64),
            ] {
                let updated_nanos = ts_to_nanos(updated).expect("nanos");
                conn.execute(
                    "INSERT INTO sessions (session_id, pr_key, provider, role, finish_mode,
                                           external_session_id, rex_block_id, activity_json,
                                           watching, terminal_prompt, stopped, heartbeat_at,
                                           state_changed_at, created_at, updated_at)
                     VALUES (?1, ?2, 'claude', 'author', 'hold', NULL, NULL, NULL,
                             1, NULL, ?3, ?4, ?4, ?4, ?4)",
                    params![sid, pr_key.slug(), stopped, updated_nanos],
                )
                .expect("insert legacy session");
            }
        }

        let store = SqliteStore::open(&db_path)
            .await
            .expect("upgrade v2 -> latest");
        assert_eq!(
            store.schema_version().await.expect("version"),
            LATEST_SCHEMA_VERSION
        );
        assert_eq!(LATEST_SCHEMA_VERSION, 6);

        let sessions = store.load_sessions().await.expect("load sessions");
        let active: Vec<&StoredSession> = sessions.iter().filter(|s| !s.stopped).collect();
        assert_eq!(active.len(), 1, "v3 must keep strictly one active session");
        assert_eq!(active[0].session_id, "sess-new-active");

        let demoted = store
            .load_session("sess-old-active".to_owned())
            .await
            .expect("load demoted")
            .expect("exists");
        assert!(demoted.stopped);
        assert!(!demoted.watching);

        // Reserving a new session while sess-new-active is active returns AlreadyActive.
        let res = store
            .reserve_active_session(sample_session(
                "sess-third",
                pr_key.clone(),
                ts(t2.as_second() + 10),
            ))
            .await
            .expect("reserve");
        assert!(matches!(
            res,
            SessionReservation::AlreadyActive(ref s) if s.session_id == "sess-new-active"
        ));
    }

    #[tokio::test]
    async fn concurrent_reserve_active_session_across_two_connections_wins_strictly_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("race.db");
        let conn1 = SqliteStore::open(&db_path).await.expect("open conn1");
        let conn2 = SqliteStore::open(&db_path).await.expect("open conn2");
        let now = ts(1_766_300_000);

        for round in 1u64..=8 {
            let pr_key = PrKey::new("acme", "web-app", round).expect("valid key");
            let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));

            let b1 = barrier.clone();
            let c1 = conn1.clone();
            let s1 = sample_session(&format!("race-a-{round}"), pr_key.clone(), now);
            let t1 = tokio::spawn(async move {
                b1.wait().await;
                c1.reserve_active_session(s1).await
            });

            let b2 = barrier.clone();
            let c2 = conn2.clone();
            let s2 = sample_session(&format!("race-b-{round}"), pr_key.clone(), now);
            let t2 = tokio::spawn(async move {
                b2.wait().await;
                c2.reserve_active_session(s2).await
            });

            let r1 = t1.await.expect("join 1").expect("reserve 1");
            let r2 = t2.await.expect("join 2").expect("reserve 2");

            let (winner, loser_seen) = match (r1, r2) {
                (SessionReservation::Reserved(w), SessionReservation::AlreadyActive(l))
                | (SessionReservation::AlreadyActive(l), SessionReservation::Reserved(w)) => (w, l),
                other => {
                    assert!(
                        matches!(
                            other,
                            (
                                SessionReservation::Reserved(_),
                                SessionReservation::AlreadyActive(_)
                            )
                        ),
                        "round {round}: expected strictly one Reserved and one AlreadyActive, got {other:?}"
                    );
                    return;
                }
            };
            assert_eq!(winner.session_id, loser_seen.session_id);

            // Finalize launch updates external and Rex handles atomically.
            let finalized = match conn1
                .finalize_session_launch(
                    winner.session_id.clone(),
                    pr_key.clone(),
                    Some(format!("ext-{round}")),
                    Some(format!("blk-{round}")),
                    ts(now.as_second() + 1),
                )
                .await
                .expect("finalize")
            {
                FinalizeSessionOutcome::Finalized(session) => session,
                other @ FinalizeSessionOutcome::CancelledWhileLaunching(_) => {
                    assert!(
                        matches!(other, FinalizeSessionOutcome::Finalized(_)),
                        "expected Finalized, got {other:?}"
                    );
                    return;
                }
            };
            assert_eq!(finalized.launch_state, SessionLaunchState::Active);
            assert_eq!(
                finalized.external_session_id.as_deref(),
                Some(format!("ext-{round}").as_str())
            );
            assert_eq!(
                finalized.rex_block_id.as_deref(),
                Some(format!("blk-{round}").as_str())
            );

            // Releasing deletes the exact row so a fresh reservation can succeed.
            assert!(
                conn2
                    .release_session_reservation(winner.session_id, pr_key.clone())
                    .await
                    .expect("release")
            );
            let retry = conn2
                .reserve_active_session(sample_session(
                    &format!("race-retry-{round}"),
                    pr_key,
                    ts(now.as_second() + 2),
                ))
                .await
                .expect("retry reserve");
            assert!(matches!(retry, SessionReservation::Reserved(_)));
        }
    }

    #[tokio::test]
    async fn stopped_session_cannot_be_resurrected_by_upsert_or_heartbeat() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("no-resurrect.db"))
            .await
            .expect("open store");
        let now = ts(1_766_300_000);
        let pr_key = PrKey::parse("acme/web-app#95").expect("valid key");

        let mut sess = sample_session("sess-stop-me", pr_key.clone(), now);
        sess.finish_mode = FinishMode::Auto;
        store.upsert_session(sess.clone()).await.expect("insert");

        let stop_out = store
            .stop_session_matching(
                "sess-stop-me".to_owned(),
                pr_key.clone(),
                ts(now.as_second() + 5),
            )
            .await
            .expect("stop");
        assert!(matches!(stop_out, StopSessionStoreOutcome::Stopped { .. }));

        // Attempting to upsert the stopped session back to stopped = false MUST fail cleanly.
        let mut resurrect = sess;
        resurrect.stopped = false;
        resurrect.updated_at = ts(now.as_second() + 10);
        let err = store
            .upsert_session(resurrect)
            .await
            .expect_err("must reject stopped session resurrection");
        assert!(matches!(
            err,
            StoreError::SessionAlreadyStopped { ref session_id } if session_id == "sess-stop-me"
        ));

        // Heartbeat with watching = Some(true) MUST NOT resurrect a stopped session.
        assert!(
            !store
                .update_session_heartbeat(
                    "sess-stop-me".to_owned(),
                    Some(true),
                    ts(now.as_second() + 15),
                )
                .await
                .expect("heartbeat")
        );

        let reloaded = store
            .load_session("sess-stop-me".to_owned())
            .await
            .expect("load")
            .expect("exists");
        assert!(reloaded.stopped);
        assert!(!reloaded.watching);
    }

    #[tokio::test]
    async fn claim_alerts_is_atomic_across_concurrent_handles_and_prunes_resolved_keys() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("alerts.db");
        let store_a = SqliteStore::open(&db_path).await.expect("open A");
        let store_b = SqliteStore::open(&db_path).await.expect("open B");
        let now = ts(1_774_000_000);

        let keys = vec![
            "new:acme/api#121".to_owned(),
            "needed:acme/web-app#95:sess-1:hold:h-1:1".to_owned(),
        ];
        let (claimed_a, claimed_b) = tokio::join!(
            store_a.claim_alerts(keys.clone(), now),
            store_b.claim_alerts(keys.clone(), now),
        );
        let claimed_a = claimed_a.expect("claim A");
        let claimed_b = claimed_b.expect("claim B");

        // Across two concurrent windows, each key MUST be claimed strictly once.
        assert_eq!(claimed_a.len() + claimed_b.len(), 2);
        for k in &keys {
            assert_ne!(claimed_a.contains(k), claimed_b.contains(k));
        }

        // Subsequent claim returns empty.
        assert_eq!(
            store_a.claim_alerts(keys, now).await.expect("reclaim"),
            Vec::<String>::new()
        );

        // Prune resolved key while retaining active key using the current watermark.
        let watermark = store_a.load_alert_watermark().await.expect("watermark");
        let removed = store_a
            .prune_alerts_except(vec!["new:acme/api#121".to_owned()], watermark)
            .await
            .expect("prune");
        assert_eq!(removed, 1);

        let remaining = store_a.load_alerts().await.expect("load alerts");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].dedup_key, "new:acme/api#121");
    }

    #[tokio::test]
    async fn load_open_questions_returns_only_open_questions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("q.db"))
            .await
            .expect("open");
        let now = ts(1_774_000_000);
        let pr_key = PrKey::parse("acme/api#121").expect("key");

        let q1 = QuestionRecord {
            id: "q-open".to_owned(),
            revision: 1,
            session_id: "sess-1".to_owned(),
            pr_key: pr_key.clone(),
            state: QuestionState::Open,
            prompt: "Include archives?".to_owned(),
            context: None,
            options: vec![
                QuestionOption {
                    id: "opt-1".to_owned(),
                    label: "No".to_owned(),
                    explanation: None,
                    recommended: true,
                },
                QuestionOption {
                    id: "opt-2".to_owned(),
                    label: "Yes".to_owned(),
                    explanation: None,
                    recommended: false,
                },
            ],
            independent_work: None,
            answer: None,
            created_at: now,
        };
        let q2 = QuestionRecord {
            id: "q-settled".to_owned(),
            revision: 1,
            session_id: "sess-2".to_owned(),
            pr_key,
            state: QuestionState::Open,
            prompt: "Another?".to_owned(),
            context: None,
            options: q1.options.clone(),
            independent_work: None,
            answer: None,
            created_at: ts(now.as_second() + 10),
        };
        store
            .upsert_question_replacing_open(q1, now)
            .await
            .expect("q1");
        let saved_q2 = store
            .upsert_question_replacing_open(q2, now)
            .await
            .expect("q2");
        store
            .settle_question(saved_q2.id, saved_q2.pr_key, ts(now.as_second() + 20))
            .await
            .expect("settle");

        let open = store.load_open_questions().await.expect("open questions");
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].id, "q-open");
    }

    #[tokio::test]
    async fn cross_window_alert_pruning_preserves_claims_made_after_watermark() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("alert-watermark.db");
        let window_a = SqliteStore::open(&db_path).await.expect("open Window A");
        let window_b = SqliteStore::open(&db_path).await.expect("open Window B");
        let now = ts(1_774_000_000);

        // 1. Window A claims alert X and captures its pre-rebuild watermark.
        let claimed_x = window_a
            .claim_alerts(vec!["new:acme/web-app#95".to_owned()], now)
            .await
            .expect("claim X");
        assert_eq!(claimed_x, vec!["new:acme/web-app#95"]);
        let watermark_a = window_a.load_alert_watermark().await.expect("watermark A");
        assert!(watermark_a >= 1);

        // 2. Window B concurrently claims alert Y AFTER Window A captured its watermark.
        let claimed_y = window_b
            .claim_alerts(vec!["new:acme/api#121".to_owned()], now)
            .await
            .expect("claim Y");
        assert_eq!(claimed_y, vec!["new:acme/api#121"]);
        let watermark_b = window_b.load_alert_watermark().await.expect("watermark B");
        assert!(watermark_b > watermark_a);

        // 3. Window A finishes rebuilding its older snapshot containing only [X] and prunes
        //    with watermark_a -> MUST NOT delete Y!
        let removed = window_a
            .prune_alerts_except(vec!["new:acme/web-app#95".to_owned()], watermark_a)
            .await
            .expect("prune with watermark A");
        assert_eq!(
            removed, 0,
            "pruning with older watermark must never delete newer concurrent claims"
        );

        let keys_after: Vec<String> = window_a
            .load_alerts()
            .await
            .expect("load alerts")
            .into_iter()
            .map(|a| a.dedup_key)
            .collect();
        assert!(keys_after.contains(&"new:acme/web-app#95".to_owned()));
        assert!(keys_after.contains(&"new:acme/api#121".to_owned()));

        // 4. Subsequent claim of Y MUST return empty (no duplicate fire!).
        let reclaim_y = window_a
            .claim_alerts(vec!["new:acme/api#121".to_owned()], now)
            .await
            .expect("reclaim Y");
        assert_eq!(reclaim_y, Vec::<String>::new());

        // 5. Pruning with a fresh watermark >= watermark_b DOES remove resolved X while keeping Y.
        let removed_x = window_b
            .prune_alerts_except(vec!["new:acme/api#121".to_owned()], watermark_b)
            .await
            .expect("prune resolved X");
        assert_eq!(removed_x, 1);
        let remaining = window_b.load_alerts().await.expect("remaining");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].dedup_key, "new:acme/api#121");
    }

    #[tokio::test]
    async fn schema_v3_upgrades_cleanly_to_v4_preserving_alerts_and_adding_viewer_columns() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("upgrade-v3-v4.db");
        let now = ts(1_774_000_000);

        {
            let conn = Connection::open(&db_path).expect("open raw");
            conn.execute_batch(
                "CREATE TABLE schema_migrations (
                    version INTEGER PRIMARY KEY,
                    name TEXT NOT NULL,
                    applied_at INTEGER NOT NULL
                );",
            )
            .expect("create schema_migrations");
            for m in &MIGRATIONS[..3] {
                conn.execute_batch(m.sql).expect("apply v1..v3");
                conn.execute(
                    "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                    params![m.version, m.name, ts_to_nanos(now).expect("nanos")],
                )
                .expect("record migration");
            }
            conn.execute(
                "INSERT INTO alerted (dedup_key, active_since) VALUES ('legacy:key', ?1)",
                params![ts_to_nanos(now).expect("nanos")],
            )
            .expect("insert legacy alert");
        }

        let store = SqliteStore::open(&db_path)
            .await
            .expect("upgrade v3 -> latest");
        assert_eq!(
            store.schema_version().await.expect("schema version"),
            LATEST_SCHEMA_VERSION
        );

        // Legacy alert row defaults claimed_seq = 0 and remains readable.
        let alerts = store.load_alerts().await.expect("load alerts");
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].dedup_key, "legacy:key");

        // Viewer login and teams persist cleanly in refreshed after migration v4.
        store
            .save_refresh_metadata(RefreshMetadata {
                last_complete_refresh_at: Some(now),
                rate_limit_remaining: Some(4_900),
                rate_limit_reset_at: None,
                offline_since: None,
                viewer_login: Some("Mina".to_owned()),
                viewer_teams: vec!["acme/web".to_owned(), "acme/api".to_owned()],
            })
            .await
            .expect("save viewer metadata");
        let loaded = store.load_refresh_metadata().await.expect("load meta");
        let cached = loaded.cached_viewer().expect("cached viewer");
        assert_eq!(cached.login, "Mina");
        assert!(cached.is_in_team("acme/web"));
        assert!(cached.is_in_team("ACME/API"));
    }

    #[tokio::test]
    async fn upsert_snapshot_refuses_older_timestamp_and_detail_regression() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("snapshot-order.db"))
            .await
            .expect("open store");
        let key = PrKey::parse("acme/web-app#95").expect("key");
        let t_old = ts(1_766_300_000);
        let t_new = ts(1_766_300_060);

        let mut newer_pr = sample_pr("acme/web-app#95");
        newer_pr.title = "Newer title".to_owned();
        store
            .upsert_snapshot(StoredSnapshot {
                pr: newer_pr,
                overview_fingerprint: "fp-new".to_owned(),
                updated_at: t_new,
                detail_refreshed_at: Some(t_new),
            })
            .await
            .expect("upsert newer");

        // Older snapshot arriving out of order MUST NOT regress the stored snapshot.
        let mut older_pr = sample_pr("acme/web-app#95");
        older_pr.title = "Stale title".to_owned();
        store
            .upsert_snapshot(StoredSnapshot {
                pr: older_pr.clone(),
                overview_fingerprint: "fp-old".to_owned(),
                updated_at: t_old,
                detail_refreshed_at: Some(t_old),
            })
            .await
            .expect("upsert older ignored");

        let loaded = store
            .load_snapshot(key.clone())
            .await
            .expect("load")
            .expect("exists");
        assert_eq!(loaded.pr.title, "Newer title");
        assert_eq!(loaded.overview_fingerprint, "fp-new");

        // Even with equal `updated_at`, an older `detail_refreshed_at` must not overwrite newer detail.
        store
            .upsert_snapshot(StoredSnapshot {
                pr: older_pr,
                overview_fingerprint: "fp-old-detail".to_owned(),
                updated_at: t_new,
                detail_refreshed_at: Some(t_old),
            })
            .await
            .expect("upsert older detail ignored");

        let still_newer = store
            .load_snapshot(key)
            .await
            .expect("load")
            .expect("exists");
        assert_eq!(still_newer.pr.title, "Newer title");
        assert_eq!(still_newer.detail_refreshed_at, Some(t_new));
    }

    #[tokio::test]
    async fn past_prs_batch_stories_all_questions_and_watermarks_persist_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("week-history.db"))
            .await
            .expect("open store");
        let now = ts(1_766_300_000);
        let pr1 = sample_pr("acme/web-app#95");
        let pr2 = sample_pr("acme/api#121");

        let count = store
            .upsert_past_prs_batch(vec![(pr1.clone(), now), (pr2.clone(), now)])
            .await
            .expect("upsert past_prs");
        assert_eq!(count, 2);
        let loaded_prs = store.load_past_prs().await.expect("load past_prs");
        assert_eq!(loaded_prs.len(), 2);

        let inserted = store
            .insert_story_events_batch(vec![
                StoredStoryEvent {
                    pr_key: pr1.key.clone(),
                    event: PrEvent {
                        id: "ev-1".to_owned(),
                        at: now,
                        kind: PrEventKind::Merged {
                            by: Some("jonas".to_owned()),
                        },
                    },
                },
                StoredStoryEvent {
                    pr_key: pr1.key.clone(),
                    event: PrEvent {
                        id: "ev-1".to_owned(),
                        at: now,
                        kind: PrEventKind::Merged {
                            by: Some("jonas".to_owned()),
                        },
                    },
                },
            ])
            .await
            .expect("insert stories batch");
        assert_eq!(inserted, 1, "idempotent by event_id");

        let all_stories = store
            .load_all_story_events()
            .await
            .expect("load all stories");
        assert_eq!(all_stories[&pr1.key].len(), 1);

        store
            .upsert_backfill_watermark(BackfillWatermark {
                owner: "acme".to_owned(),
                backfilled_before: ts(1_760_000_000),
                updated_at: now,
            })
            .await
            .expect("watermark");
        let wms = store
            .load_all_backfill_watermarks()
            .await
            .expect("all watermarks");
        assert_eq!(wms.len(), 1);
        assert_eq!(wms[0].owner, "acme");

        let all_q = store
            .load_all_questions()
            .await
            .expect("load all questions");
        assert_eq!(all_q, Vec::new());
    }
}
