//! Frontend-agnostic UI backend contract (`UiBackend`), coherent snapshot model
//! (`DashboardSnapshot`), typed identity-targeted actions (`UserAction`), and live async actor
//! (`LiveBackend`).
//!
//! Zero terminal, TUI, or GUI crate types cross this boundary so `riposte-tui`, CLI commands,
//! and any future native desktop GUI share identical snapshots, action semantics, hold
//! verification, config reloading, and alert routing.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use riposte_core::agent::{
    AgentProvider, AgentSessionState, FinishMode, HoldRecord, HoldState, HoldValidationError,
    HoldVerification, QuestionRecord, SessionSignal, StaleReason, WorkflowKind,
    resolve_session_signal,
};
use riposte_core::alert::{
    AlertEvent, CoalescedAlert, evaluate_alerts, extract_active_alerts, format_tab_title,
};
use riposte_core::board::{
    AttentionGroup, BoardContext, BoardItem, ClassifiedBoard, assign_team, classify_board,
};
use riposte_core::clean::clean_single_line;
use riposte_core::pull::{
    PrEvent, PrEventKind, PrKey, PrLifecycleState, PullRequest, ReviewVerdict, Viewer, count_rounds,
};
use riposte_core::week::{WorkingCalendar, WorkingSchedule};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;
use tracing::debug;

use crate::agent::{
    AgentEnvProbe, AgentError, AttachOutcome, LaunchResolution, ProviderReadiness,
    ProviderReadinessState, RepoFolderDiagnostic, SessionTarget, StartSessionOutcome,
    StartSessionRequest, adapter_for, build_session_view_info, diagnose_repo_folder,
    focus_or_attach_session_by_id, probe_all_providers, resolve_next_launch,
    start_workflow_session, stop_session_by_id,
};
use crate::config::{
    AutoExposure, Config, ConfigDiagnostic, ConfigError, ConfigReloader,
    DEFAULT_RELOAD_POLL_INTERVAL, Keymap, ReloadOutcome, RepoConfig,
};
use crate::flows::{
    FlowError, HoldVerificationTracker, fetch_and_verify_hold_revision,
    fetch_pr_detail_for_workflow, resolve_viewer_budgeted,
};
use crate::github::{
    DetailResponse, EventStreamSupport, GitHubError, GitHubReader, OverviewResponse,
    RecentPrsResponse, RefreshEngine, RefreshOutcome, RefreshTrigger, ViewerResponse,
};
use crate::host::{HostCapabilities, HostError, TerminalHost};
use crate::program::{BoxFuture, Clock, ProgramRunner, ProgramSpec};
use crate::store::{
    HoldDecision, HoldDecisionOutcome, HoldDecisionRejection, HoldDecisionRequest,
    QuestionAnswerOutcome, QuestionAnswerRejection, QuestionAnswerRequest, StoreError, StoreHandle,
    StoredSession,
};

/// Default cross-process SQLite `PRAGMA data_version` polling interval (`500 ms`).
pub const DEFAULT_DATA_VERSION_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Maximum permitted `PRAGMA data_version` polling interval enforcing `<= 500 ms` responsiveness.
pub const MAX_DATA_VERSION_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Default graceful shutdown drain timeout for flushing in-flight decisions (`2 s`).
pub const DEFAULT_SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

const BACKEND_COMMAND_CHANNEL_CAPACITY: usize = 64;

/// Type alias matching the `docs/design.md#backend-handoff` inventory name.
pub type NextLaunchResolution = LaunchResolution;

// ---------------------------------------------------------------------------
// DashboardSnapshot & nested frontend-agnostic view models
// ---------------------------------------------------------------------------

/// Structured configuration reload mistake surfaced while keeping the last valid config active.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigReloadErrorSnapshot {
    /// Path of the invalid configuration file.
    pub file: PathBuf,
    /// Exact 1-based line number of the mistake.
    pub line: usize,
    /// Sanitized diagnostic message.
    pub message: String,
    /// Optional spelling or remediation hint.
    pub suggestion: Option<String>,
}

impl From<&ConfigDiagnostic> for ConfigReloadErrorSnapshot {
    fn from(diag: &ConfigDiagnostic) -> Self {
        Self {
            file: diag.file.clone(),
            line: diag.line,
            message: clean_single_line(&diag.message),
            suggestion: diag.suggestion.as_deref().map(clean_single_line),
        }
    }
}

/// Newly exposed `finish = "auto"` scopes identified on live reload, requiring explicit
/// acknowledgement keyed to `exposure_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoExposureSnapshot {
    /// Strictly monotonic reload exposure identity.
    pub exposure_id: u64,
    /// Team keys newly covered by `finish = "auto"`.
    pub newly_exposed_teams: Vec<String>,
    /// Repository slugs newly covered by `finish = "auto"`.
    pub newly_exposed_repos: Vec<String>,
}

impl From<&AutoExposure> for AutoExposureSnapshot {
    fn from(exp: &AutoExposure) -> Self {
        Self {
            exposure_id: exp.exposure_id,
            newly_exposed_teams: exp.teams.clone(),
            newly_exposed_repos: exp.repos.clone(),
        }
    }
}

/// Active configuration view exposed inside [`DashboardSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigSnapshot {
    /// Ordered configured team keys (`1`–`9` tab order).
    pub team_keys: Vec<String>,
    /// Configured local repository mappings (`[[repo]]`).
    pub repo_mappings: Vec<RepoConfig>,
    /// Effective validated keybindings (`[keys]`).
    pub keymap: Keymap,
    /// Whether fixed 2-cell UI emojis are enabled (`[look].emoji`).
    pub emoji: bool,
    /// Whether group-transition highlights are enabled (`[look].motion`).
    pub motion: bool,
    /// Overdue threshold in working seconds (`[me].respond_within`).
    pub respond_within_secs: u64,
    /// Personal working schedule (`[me]`).
    pub working_schedule: WorkingSchedule,
    /// Latest live-reload syntax/validation mistake (while keeping last valid config active).
    pub reload_error: Option<ConfigReloadErrorSnapshot>,
    /// Unacknowledged newly exposed `finish = "auto"` scopes, if any.
    pub auto_exposure: Option<AutoExposureSnapshot>,
}

impl ConfigSnapshot {
    /// Builds a [`ConfigSnapshot`] from the active config and optional reload/exposure notices.
    pub fn from_config(
        config: &Config,
        reload_error: Option<&ConfigDiagnostic>,
        auto_exposure: Option<&AutoExposure>,
    ) -> Self {
        Self {
            team_keys: config.team_keys(),
            repo_mappings: config.repos.clone(),
            keymap: config.keys.clone(),
            emoji: config.look.emoji,
            motion: config.look.motion,
            respond_within_secs: config.me.respond_within_secs,
            working_schedule: config.me.working_schedule(),
            reload_error: reload_error.map(ConfigReloadErrorSnapshot::from),
            auto_exposure: auto_exposure.map(AutoExposureSnapshot::from),
        }
    }
}

/// Refresh freshness, connectivity, auth, and GitHub rate-limit status.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshSnapshot {
    /// `true` when cached snapshots or a completed refresh exist locally.
    pub has_cache: bool,
    /// Timestamp of the last completed refresh cycle (`None` before first complete refresh).
    pub last_complete_refresh_at: Option<Timestamp>,
    /// `true` while a GitHub refresh request is currently executing.
    pub refreshing: bool,
    /// Timestamp when connectivity was lost, cleared on next successful read.
    pub offline_since: Option<Timestamp>,
    /// `true` when GitHub CLI authentication is missing or expired (`gh auth login`).
    pub signed_out: bool,
    /// `true` when GitHub rate limit is exhausted or backed off.
    pub rate_limited: bool,
    /// Known rate-limit reset/retry timestamp when throttled.
    pub rate_limit_retry_at: Option<Timestamp>,
    /// Remaining hourly GitHub GraphQL quota points, when known.
    pub rate_limit_remaining: Option<u32>,
    /// Authenticated GitHub viewer login, when resolved.
    pub viewer_login: Option<String>,
}

/// Strictly observed per-PR completion/progress summary counts (never guessed).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedPrCounts {
    /// Observed completed review rounds.
    pub rounds: u32,
    /// Observed non-author approvals.
    pub approvals: u32,
    /// Observed dismissed-approval resets.
    pub approval_resets: u32,
    /// Working seconds from ready-for-review to merge when merged and observed.
    pub merged_elapsed_secs: Option<u64>,
}

/// Active linked coding agent session details attached to a [`PrDetailSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    /// Persisted local session record.
    pub session: StoredSession,
    /// Resolved session signal (`PermissionRequired`, `Question`, `Hold`, `Active`, etc.).
    pub signal: SessionSignal,
    /// Whether focusing or attaching is available.
    pub can_attach: bool,
    /// Whether stopping the session is available (`!session.stopped`).
    pub can_stop: bool,
    /// Rex session/block or native background destination label, if known.
    pub host_destination: Option<String>,
    /// Plain-English hint when direct focus is unavailable.
    pub fallback_hint: Option<String>,
}

/// Per-PR detail snapshot keyed by [`PrKey`] inside [`DashboardSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrDetailSnapshot {
    /// Validated GitHub pull request identifier.
    pub pr_key: PrKey,
    /// Timestamp when full details were last fetched (`None` if overview-only).
    pub detail_refreshed_at: Option<Timestamp>,
    /// Sanitized pull request metadata (full head SHA, checks, reviews, mergeability, branches).
    pub pull_request: PullRequest,
    /// Sanitized timeline events ordered strictly **newest-first**.
    pub history: Vec<PrEvent>,
    /// Strictly observed rounds, approvals, approval resets, and merged elapsed working seconds.
    pub observed: ObservedPrCounts,
    /// Open calling-you-in question for this PR, if any.
    pub open_question: Option<QuestionRecord>,
    /// Open commit-pinned hold for this PR, if any.
    pub open_hold: Option<HoldRecord>,
    /// Backend verification state for `open_hold` (`Verified` is the sole go-ahead gate).
    pub hold_verification: Option<HoldVerification>,
    /// Active linked agent session details, if any.
    pub session: Option<SessionSnapshot>,
    /// Independent next-launch provider resolution and ordered fallbacks.
    pub next_launch: NextLaunchResolution,
    /// Local repository mapping and clone directory diagnostic.
    pub repo_diagnostic: RepoFolderDiagnostic,
}

/// Alert status and dynamic terminal title state carried in [`DashboardSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertsSnapshot {
    /// Total unfiltered `Needs you` count across `All` teams.
    pub needs_you_count: usize,
    /// Safe dynamic terminal tab title derived strictly from `(needs_you_count, emoji)`.
    pub tab_title: String,
    /// `true` while current local time falls inside `[alerts].quiet`.
    pub quiet_active: bool,
    /// Number of unseen alert conditions currently deferred for post-quiet summary.
    pub deferred_count: usize,
    /// Most recently emitted coalesced alert, if any.
    pub last_alert: Option<CoalescedAlert>,
}

/// Category of a completed user action outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionOutcomeKind {
    /// Action succeeded locally.
    Accepted,
    /// Action was refused due to unmet prerequisite or policy (surfaced in place).
    Refused,
    /// Action targeted a superseded hold, answered question, ended session, or old exposure.
    Stale,
    /// Action failed with a runtime error.
    Failed,
    /// Action requests interactive child handoff outside Rex.
    InteractiveHandoff,
    /// Action focused an external Rex pane or opened a validated browser URL.
    FocusedExternal,
}

/// Recorded outcome of the most recent user action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionOutcomeRecord {
    /// Monotonic action identifier.
    pub action_id: u64,
    /// Result category.
    pub kind: ActionOutcomeKind,
    /// Sanitized plain-English feedback sentence.
    pub message: String,
    /// Completion timestamp.
    pub completed_at: Timestamp,
}

/// Pending and latest completed action status for UI feedback and quit-drain handling.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionStateSnapshot {
    /// Identifier of a currently executing action, if any.
    pub pending_action_id: Option<u64>,
    /// Outcome of the most recently completed action, if any.
    pub last_outcome: Option<ActionOutcomeRecord>,
}

/// Trend direction paired with weekly flow metrics (`#17` handoff).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrendDirection {
    /// Statistically faster than baseline (>= 3 PRs and >= 20% improvement).
    Faster,
    /// Within baseline range.
    Steady,
    /// Statistically slower than baseline (>= 3 PRs and >= 20% regression).
    Slower,
}

/// Eight-week ordered metric series (`docs/design.md#week`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricSeriesSnapshot {
    /// Eight ordered weekly samples oldest-to-newest (`None` renders `·`).
    pub samples: [Option<u64>; 8],
    /// Formatted latest value (`"6"`, `"4.2h"`, `"1.5"`, or `None` for dash).
    pub latest_display: Option<String>,
    /// Sample size contributing to the selected week.
    pub sample_size: usize,
    /// Formatted median value when applicable.
    pub median_display: Option<String>,
    /// Optional trend label (`faster`, `steady`, `slower`).
    pub trend: Option<TrendDirection>,
}

/// Per-provider weekly participation counts in canonical picker order (`#17`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderWeekShare {
    /// Coding agent provider.
    pub provider: AgentProvider,
    /// Review rounds handled by this provider.
    pub rounds: u32,
    /// Distinct PRs worked by this provider.
    pub distinct_prs: u32,
}

/// Open PR quiet for too long surfaced in Week's Stuck section (`#17`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StuckPrSnapshot {
    /// Pull request identifier.
    pub pr_key: PrKey,
    /// Sanitized pull request title.
    pub title: String,
    /// Idle working duration in seconds.
    pub idle_secs: u64,
    /// Sanitized plain-English wait/blocker sentence.
    pub waiting_summary: String,
}

/// Historical eight-week backfill status (`#17`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackfillState {
    /// Backfill has not started yet.
    #[default]
    Idle,
    /// Backfill is currently loading historical pull requests.
    Loading {
        /// Estimated remaining duration in seconds.
        estimated_secs: u32,
    },
    /// Backfill deferred because remaining GitHub quota fell below 1,000 points.
    DeferredLowQuota,
    /// Backfill completed for the eight-week window.
    Complete,
}

/// Extensible weekly flow summary matching `docs/design.md#backend-handoff` (`#17`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeekSnapshot {
    /// Selected ISO week identifier (for example `"2026-W12"`).
    pub iso_week: String,
    /// Formatted local date range label (for example `"16–22 Mar 2026"`).
    pub date_range_label: String,
    /// Whether an older neighbor week can be navigated to.
    pub has_previous_week: bool,
    /// Whether a newer neighbor week (up to current week) can be navigated to.
    pub has_next_week: bool,
    /// Current historical backfill status.
    pub backfill_state: BackfillState,
    /// Merged PR counts per team in configured team order.
    pub team_merged_counts: Vec<(String, u32)>,
    /// Merged PR count series.
    pub merged_series: MetricSeriesSnapshot,
    /// Ready-to-merged working duration series.
    pub ready_to_merged_series: MetricSeriesSnapshot,
    /// Time to first human review series.
    pub first_human_review_series: MetricSeriesSnapshot,
    /// Review rounds until merge series.
    pub rounds_series: MetricSeriesSnapshot,
    /// Reviews given series.
    pub reviews_given_series: MetricSeriesSnapshot,
    /// Direct review-request response time series.
    pub review_response_series: MetricSeriesSnapshot,
    /// Rounds handled while an agent session was active.
    pub handled_rounds: u32,
    /// Total rounds observed across the week.
    pub total_rounds: u32,
    /// Distinct PRs handled with an active agent session.
    pub handled_prs: u32,
    /// Total distinct merged PRs across the week.
    pub total_prs: u32,
    /// Number of times an agent called the user in (`ask`).
    pub interventions: u32,
    /// Per-provider participation rows in canonical picker order.
    pub provider_shares: Vec<ProviderWeekShare>,
    /// Stuck open PRs quiet for too long.
    pub stuck: Vec<StuckPrSnapshot>,
}

impl WeekSnapshot {
    /// Creates an empty baseline week snapshot for `iso_week` (populated fully by `#17`).
    pub fn empty_for(iso_week: String, date_range_label: String, team_keys: &[String]) -> Self {
        Self {
            iso_week,
            date_range_label,
            has_previous_week: true,
            has_next_week: false,
            backfill_state: BackfillState::Idle,
            team_merged_counts: team_keys.iter().map(|k| (k.clone(), 0)).collect(),
            merged_series: MetricSeriesSnapshot::default(),
            ready_to_merged_series: MetricSeriesSnapshot::default(),
            first_human_review_series: MetricSeriesSnapshot::default(),
            rounds_series: MetricSeriesSnapshot::default(),
            reviews_given_series: MetricSeriesSnapshot::default(),
            review_response_series: MetricSeriesSnapshot::default(),
            handled_rounds: 0,
            total_rounds: 0,
            handled_prs: 0,
            total_prs: 0,
            interventions: 0,
            provider_shares: AgentProvider::ALL
                .into_iter()
                .map(|provider| ProviderWeekShare {
                    provider,
                    rounds: 0,
                    distinct_prs: 0,
                })
                .collect(),
            stuck: Vec::new(),
        }
    }
}

/// Weekly report lifecycle state (`#18`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReportStatus {
    /// No report drafted yet for this week.
    #[default]
    Absent,
    /// Report draft is currently being generated locally.
    Writing,
    /// Fact-checked draft saved locally.
    Draft,
    /// Draft saved with one or more claims flagged for manual review.
    NeedsReview,
    /// Agent unavailable or timed out; clean deterministic facts file saved.
    FactsOnly,
    /// Local write failed.
    Failed {
        /// Sanitized error summary.
        reason: String,
    },
}

/// Extensible weekly report state matching `docs/design.md#backend-handoff` (`#18`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportSnapshot {
    /// Target ISO week key (`YYYY-WNN`).
    pub iso_week: String,
    /// `true` when the Friday-afternoon (3 h before end of last working day) reminder is due.
    pub reminder_due: bool,
    /// Configured report agent (`[agent].report`).
    pub provider: AgentProvider,
    /// Report generation/save state.
    pub status: ReportStatus,
    /// Saved local Markdown path, when present.
    pub local_path: Option<PathBuf>,
    /// Whether `Open report` is available.
    pub can_open: bool,
}

/// Complete coherent dashboard state published atomically through `watch::Receiver`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardSnapshot {
    /// Strictly monotonic snapshot version (`1, 2, 3, ...`).
    pub generation: u64,
    /// Explicit timestamp when this snapshot was built.
    pub captured_at: Timestamp,
    /// Active configuration, reload mistakes, and unacknowledged auto-exposure notices.
    pub config: ConfigSnapshot,
    /// Cache presence, freshness, connectivity, auth, and GitHub rate-limit telemetry.
    pub refresh: RefreshSnapshot,
    /// Full pre-filtered board classification and unfiltered per-team `Needs you` counts.
    pub board: ClassifiedBoard,
    /// Per-PR details keyed by validated [`PrKey`].
    pub pr_details: BTreeMap<PrKey, PrDetailSnapshot>,
    /// Readiness diagnostics for all four coding agents in canonical picker order.
    pub provider_readiness: Vec<ProviderReadiness>,
    /// Unfiltered `Needs you` count, safe tab title, quiet status, and latest emitted alert.
    pub alerts: AlertsSnapshot,
    /// Pending action ID and latest completed outcome.
    pub action_state: ActionStateSnapshot,
    /// Probed terminal and OS host capabilities.
    pub host: HostCapabilities,
    /// Weekly metrics snapshot (`#17`).
    pub week: WeekSnapshot,
    /// Weekly report snapshot (`#18`).
    pub report: ReportSnapshot,
    /// `true` when produced by offline deterministic `DemoBackend`.
    pub is_demo: bool,
}

impl DashboardSnapshot {
    /// Convenience view of `Done today` items in deterministic merge-recency order.
    pub fn done_today(&self) -> Vec<&BoardItem> {
        self.board
            .items_in_group(AttentionGroup::DoneToday)
            .collect()
    }

    /// Convenience view of open active items (`Needs you`, `With agent`, `Waiting`) in board order.
    pub fn active_items(&self) -> Vec<&BoardItem> {
        self.board
            .items
            .iter()
            .filter(|item| item.group != AttentionGroup::DoneToday)
            .collect()
    }
}

// ---------------------------------------------------------------------------
// UserAction, ActionOutcome, BackendError, and UiBackend trait
// ---------------------------------------------------------------------------

/// Frontend-agnostic user intents targeting stable identities (never row indices).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserAction {
    /// Trigger an immediate refresh (full board or targeted single pull request).
    Refresh {
        /// Optional specific pull request to refresh immediately.
        force_pr: Option<PrKey>,
    },
    /// Notify backend whether the dashboard window currently has user focus.
    SetFocused {
        /// `true` when focused, `false` when unfocused.
        focused: bool,
    },
    /// Acknowledge a newly exposed `finish = "auto"` warning by its monotonic `exposure_id`.
    AcknowledgeAutoExposure {
        /// Exact `exposure_id` displayed to the user.
        exposure_id: u64,
    },
    /// Launch a workflow on a pull request (focusing any existing active session instead of
    /// duplicating).
    StartWorkflow {
        /// Validated target pull request.
        pr_key: PrKey,
        /// Workflow skill (`attack`, `defend`, or `fleche`).
        workflow: WorkflowKind,
        /// Optional one-shot provider override from the Agent Picker.
        provider_override: Option<AgentProvider>,
        /// Optional explicit finish mode override (`Hold` for lowercase, `Auto` for uppercase).
        finish_override: Option<FinishMode>,
    },
    /// Stop a specific linked session identified by `(session_id, pr_key)`.
    StopSession {
        /// Exact displayed session identity.
        target: SessionTarget,
    },
    /// Focus or attach to a specific linked session identified by `(session_id, pr_key)`.
    AttachSession {
        /// Exact displayed session identity.
        target: SessionTarget,
    },
    /// Open a pull request in the user's browser exclusively via `PrKey::github_url()`.
    OpenBrowser {
        /// Validated pull request identifier.
        pr_key: PrKey,
    },
    /// Answer an open calling-you-in question by exact `(question_id, revision, session_id)`.
    AnswerQuestion {
        /// Conditional answer request targeting the exact displayed question revision.
        request: QuestionAnswerRequest,
    },
    /// Submit `Go` or `NotYet` against a verified commit-pinned hold by exact identity and SHA.
    DecideHold {
        /// Conditional decision request targeting the exact displayed hold revision and SHA.
        request: HoldDecisionRequest,
    },
    /// Load or switch the selected ISO week (`None` returns to the current week).
    LoadWeek {
        /// Target ISO week (`YYYY-WNN`), or `None` for current week.
        iso_week: Option<String>,
    },
    /// Generate a local fact-checked weekly report draft for `iso_week`.
    WriteReport {
        /// Target ISO week (`YYYY-WNN`).
        iso_week: String,
    },
    /// Open a saved local weekly report file.
    OpenReport {
        /// Target ISO week (`YYYY-WNN`).
        iso_week: String,
        /// Path of the saved local report.
        path: PathBuf,
    },
}

/// Structured result of dispatching a [`UserAction`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionOutcome {
    /// Action succeeded locally.
    Accepted {
        /// Sanitized plain-English status feedback.
        message: String,
    },
    /// Action was refused cleanly due to unmet prerequisite or rule.
    Refused {
        /// Sanitized plain-English explanation shown in place.
        message: String,
    },
    /// Target record changed, ended, or was superseded before dispatch.
    Stale {
        /// Sanitized plain-English explanation.
        message: String,
    },
    /// Frontend should suspend any TUI and execute this interactive child [`ProgramSpec`].
    InteractiveHandoff {
        /// Target active session.
        session: Box<StoredSession>,
        /// Shell-free argv spec to run interactively.
        spec: ProgramSpec,
    },
    /// Action focused an external Rex pane or opened the validated browser URL.
    FocusedExternal {
        /// Sanitized plain-English status feedback.
        message: String,
    },
}

impl ActionOutcome {
    fn record_kind_and_message(&self) -> (ActionOutcomeKind, String) {
        match self {
            Self::Accepted { message } => (ActionOutcomeKind::Accepted, clean_single_line(message)),
            Self::Refused { message } => (ActionOutcomeKind::Refused, clean_single_line(message)),
            Self::Stale { message } => (ActionOutcomeKind::Stale, clean_single_line(message)),
            Self::InteractiveHandoff { session, .. } => (
                ActionOutcomeKind::InteractiveHandoff,
                format!(
                    "Opening {} on {}...",
                    session.provider.display_name(),
                    session.pr_key.slug()
                ),
            ),
            Self::FocusedExternal { message } => (
                ActionOutcomeKind::FocusedExternal,
                clean_single_line(message),
            ),
        }
    }
}

/// Error returned by [`UiBackend`] operations.
#[derive(Debug, Error)]
pub enum BackendError {
    /// Local SQLite store error.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// Configuration loading or validation error.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// Strictly read-only GitHub client error.
    #[error(transparent)]
    GitHub(#[from] GitHubError),
    /// Multi-agent session management error.
    #[error(transparent)]
    Agent(#[from] AgentError),
    /// Terminal or OS host integration error.
    #[error(transparent)]
    Host(#[from] HostError),
    /// Skill workflow / hold verification flow error.
    #[error(transparent)]
    Flow(#[from] FlowError),
    /// Backend is shutting down and can no longer accept new actions.
    #[error("backend is shutting down")]
    ShuttingDown,
    /// Backend actor task terminated unexpectedly.
    #[error("backend actor is no longer running")]
    ActorClosed,
}

/// Frontend-agnostic backend boundary shared by `riposte-tui`, CLI commands, and future GUI.
pub trait UiBackend: fmt::Debug + Send + Sync {
    /// Subscribes to coherent [`DashboardSnapshot`] updates (immediately containing the latest
    /// published snapshot).
    fn subscribe(&self) -> watch::Receiver<Arc<DashboardSnapshot>>;

    /// Dispatches one identity-targeted [`UserAction`] and awaits its structured [`ActionOutcome`].
    fn dispatch(&self, action: UserAction) -> BoxFuture<'_, Result<ActionOutcome, BackendError>>;

    /// Resolves focusing or interactive child handoff for a specific active [`SessionTarget`].
    fn attach_handoff<'a>(
        &'a self,
        target: &'a SessionTarget,
    ) -> BoxFuture<'a, Result<AttachOutcome, BackendError>>;

    /// Gracefully drains in-flight decision/answer actions (up to 2 s) and stops background tasks.
    fn shutdown(&self) -> BoxFuture<'_, ()>;
}

// ---------------------------------------------------------------------------
// LiveBackend configuration & actor implementation
// ---------------------------------------------------------------------------

/// Dependency injection bundle for constructing a [`LiveBackend`].
#[allow(clippy::struct_excessive_bools)]
pub struct LiveBackendConfig {
    /// Local SQLite WAL store handle.
    pub store: StoreHandle,
    /// Live configuration reloader (already validated against initial `config.toml`).
    pub config_reloader: ConfigReloader,
    /// Strictly read-only GitHub client (`GhCliReader` or `FixtureReader`).
    pub reader: Arc<dyn GitHubReader>,
    /// Single sanctioned subprocess runner (`SystemProgramRunner` or fake runner).
    pub runner: Arc<dyn ProgramRunner>,
    /// Environment probe for agent binary/folder/Rex discovery.
    pub agent_env: Arc<dyn AgentEnvProbe>,
    /// Single-channel terminal and OS host (`SystemTerminalHost`, `RecordingHost`, or `NoopHost`).
    pub host: Arc<dyn TerminalHost>,
    /// Explicit wall-clock and monotonic time source (`SystemClock` or `FakeClock`).
    pub clock: Arc<dyn Clock>,
    /// Explicit local timezone for working-hours, Done today, and quiet-hours rules.
    pub time_zone: TimeZone,
    /// Initial GitHub viewer identity (may have empty login until first GitHub overview/viewer read).
    pub initial_viewer: Viewer,
    /// Initial dashboard focus state (`true` suppresses startup alert noise while marking seen).
    pub initial_focused: bool,
    /// SQLite `PRAGMA data_version` polling interval (clamped to `<= 500 ms`).
    pub data_version_poll_interval: Duration,
    /// `config.toml` reload polling interval.
    pub config_poll_interval: Duration,
    /// Whether to run periodic and initial background GitHub refreshes automatically.
    pub auto_start_network_refresh: bool,
    /// Maximum drain wait during [`UiBackend::shutdown`] (defaults to `2 s`).
    pub shutdown_flush_timeout: Duration,
}

impl fmt::Debug for LiveBackendConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveBackendConfig")
            .field("initial_viewer", &self.initial_viewer)
            .field("initial_focused", &self.initial_focused)
            .field(
                "data_version_poll_interval",
                &self.data_version_poll_interval,
            )
            .field("config_poll_interval", &self.config_poll_interval)
            .field(
                "auto_start_network_refresh",
                &self.auto_start_network_refresh,
            )
            .field("shutdown_flush_timeout", &self.shutdown_flush_timeout)
            .finish_non_exhaustive()
    }
}

impl LiveBackendConfig {
    /// Constructs a [`LiveBackendConfig`] with standard production defaults (`500 ms` SQLite
    /// change polling, `500 ms` config reload polling, `2 s` shutdown drain, focused startup).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: StoreHandle,
        config_reloader: ConfigReloader,
        reader: Arc<dyn GitHubReader>,
        runner: Arc<dyn ProgramRunner>,
        agent_env: Arc<dyn AgentEnvProbe>,
        host: Arc<dyn TerminalHost>,
        clock: Arc<dyn Clock>,
        time_zone: TimeZone,
    ) -> Self {
        Self {
            store,
            config_reloader,
            reader,
            runner,
            agent_env,
            host,
            clock,
            time_zone,
            initial_viewer: Viewer::new(String::new()),
            initial_focused: true,
            data_version_poll_interval: DEFAULT_DATA_VERSION_POLL_INTERVAL,
            config_poll_interval: DEFAULT_RELOAD_POLL_INTERVAL,
            auto_start_network_refresh: true,
            shutdown_flush_timeout: DEFAULT_SHUTDOWN_FLUSH_TIMEOUT,
        }
    }
}

/// Live actor-backed [`UiBackend`] integrating SQLite WAL, read-only GitHub refresh, automatic
/// hold verification, live config reload, multi-agent adapters, and single-channel alert routing.
#[derive(Clone)]
pub struct LiveBackend {
    snapshot_rx: watch::Receiver<Arc<DashboardSnapshot>>,
    cmd_tx: mpsc::Sender<ActorCommand>,
    cancel: CancellationToken,
    shutdown_flush_timeout: Duration,
}

impl fmt::Debug for LiveBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveBackend")
            .field("generation", &self.snapshot_rx.borrow().generation)
            .field("shutdown_flush_timeout", &self.shutdown_flush_timeout)
            .finish_non_exhaustive()
    }
}

enum ActorCommand {
    Dispatch {
        action: UserAction,
        reply: oneshot::Sender<Result<ActionOutcome, BackendError>>,
    },
    AttachHandoff {
        target: SessionTarget,
        reply: oneshot::Sender<Result<AttachOutcome, BackendError>>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
}

/// Newtype adapting `Arc<dyn GitHubReader>` to [`GitHubReader`] for [`RefreshEngine`].
#[derive(Debug, Clone)]
struct DynReader(Arc<dyn GitHubReader>);

impl GitHubReader for DynReader {
    fn fetch_viewer(&self) -> BoxFuture<'_, Result<ViewerResponse, GitHubError>> {
        self.0.fetch_viewer()
    }

    fn fetch_overview<'a>(
        &'a self,
        owners: &'a [String],
        update_bots: &'a [String],
    ) -> BoxFuture<'a, Result<OverviewResponse, GitHubError>> {
        self.0.fetch_overview(owners, update_bots)
    }

    fn fetch_details_batch<'a>(
        &'a self,
        keys: &'a [PrKey],
    ) -> BoxFuture<'a, Result<DetailResponse, GitHubError>> {
        self.0.fetch_details_batch(keys)
    }

    fn fetch_recent_prs_90d<'a>(
        &'a self,
        since_date: &'a str,
    ) -> BoxFuture<'a, Result<RecentPrsResponse, GitHubError>> {
        self.0.fetch_recent_prs_90d(since_date)
    }

    fn detect_event_stream_support(&self) -> BoxFuture<'_, EventStreamSupport> {
        self.0.detect_event_stream_support()
    }
}

/// Newtype adapting `Arc<dyn Clock>` to [`Clock`] for [`RefreshEngine`].
#[derive(Debug, Clone)]
struct DynClock(Arc<dyn Clock>);

impl Clock for DynClock {
    fn now(&self) -> Timestamp {
        self.0.now()
    }

    fn monotonic_now(&self) -> Instant {
        self.0.monotonic_now()
    }
}

impl LiveBackend {
    /// Starts the [`LiveBackend`] actor, immediately building and publishing generation `1` from
    /// cached SQLite state BEFORE performing any GitHub network calls.
    ///
    /// # Errors
    /// Returns [`BackendError::Store`] if initial SQLite cache reads fail.
    pub async fn start(cfg: LiveBackendConfig) -> Result<Self, BackendError> {
        let data_poll = cfg
            .data_version_poll_interval
            .clamp(Duration::from_millis(10), MAX_DATA_VERSION_POLL_INTERVAL);
        let config_poll = cfg
            .config_poll_interval
            .clamp(Duration::from_millis(50), Duration::from_secs(1));
        let shutdown_flush_timeout = cfg.shutdown_flush_timeout;

        let refresh_engine = RefreshEngine::new(
            DynReader(cfg.reader.clone()),
            cfg.store.clone(),
            DynClock(cfg.clock.clone()),
        );

        let initial_data_version = cfg.store.data_version().await?;
        let now = cfg.clock.now();
        let initial_iso_week = current_iso_week(now, &cfg.time_zone);
        let initial_readiness = baseline_provider_readiness(cfg.agent_env.as_ref());

        let mut actor = LiveActor {
            store: cfg.store,
            config_reloader: cfg.config_reloader,
            reader: cfg.reader,
            runner: cfg.runner,
            agent_env: cfg.agent_env,
            host: cfg.host,
            clock: cfg.clock,
            time_zone: cfg.time_zone,
            refresh_engine,
            hold_tracker: HoldVerificationTracker::new(),
            viewer: cfg.initial_viewer,
            focused: cfg.initial_focused,
            generation: 0,
            next_action_id: 1,
            pending_action_id: None,
            last_outcome: None,
            refreshing: false,
            signed_out: false,
            rate_limited: false,
            provider_readiness: initial_readiness,
            deferred_alerts: Vec::new(),
            last_alert: None,
            last_quiet_active: false,
            last_tab_title: None,
            selected_iso_week: initial_iso_week,
            last_data_version: initial_data_version,
            verified_hold_revisions: BTreeSet::new(),
            auto_start_network_refresh: cfg.auto_start_network_refresh,
            next_scheduled_delay: crate::github::FOCUSED_CADENCE,
        };

        // Immediately build generation 1 from SQLite cache with ZERO network calls.
        let initial_snapshot = actor.rebuild_and_evaluate_alerts(false).await?;
        let (snapshot_tx, snapshot_rx) = watch::channel(Arc::new(initial_snapshot));
        let (cmd_tx, cmd_rx) = mpsc::channel(BACKEND_COMMAND_CHANNEL_CAPACITY);
        let cancel = CancellationToken::new();

        let actor_cancel = cancel.clone();
        tokio::spawn(async move {
            actor
                .run(snapshot_tx, cmd_rx, actor_cancel, data_poll, config_poll)
                .await;
        });

        Ok(Self {
            snapshot_rx,
            cmd_tx,
            cancel,
            shutdown_flush_timeout,
        })
    }
}

impl UiBackend for LiveBackend {
    fn subscribe(&self) -> watch::Receiver<Arc<DashboardSnapshot>> {
        self.snapshot_rx.clone()
    }

    fn dispatch(&self, action: UserAction) -> BoxFuture<'_, Result<ActionOutcome, BackendError>> {
        Box::pin(async move {
            if self.cancel.is_cancelled() {
                return Err(BackendError::ShuttingDown);
            }
            let (reply_tx, reply_rx) = oneshot::channel();
            self.cmd_tx
                .send(ActorCommand::Dispatch {
                    action,
                    reply: reply_tx,
                })
                .await
                .map_err(|_| BackendError::ActorClosed)?;
            reply_rx.await.map_err(|_| BackendError::ActorClosed)?
        })
    }

    fn attach_handoff<'a>(
        &'a self,
        target: &'a SessionTarget,
    ) -> BoxFuture<'a, Result<AttachOutcome, BackendError>> {
        let target = target.clone();
        Box::pin(async move {
            if self.cancel.is_cancelled() {
                return Err(BackendError::ShuttingDown);
            }
            let (reply_tx, reply_rx) = oneshot::channel();
            self.cmd_tx
                .send(ActorCommand::AttachHandoff {
                    target,
                    reply: reply_tx,
                })
                .await
                .map_err(|_| BackendError::ActorClosed)?;
            reply_rx.await.map_err(|_| BackendError::ActorClosed)?
        })
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            if self
                .cmd_tx
                .send(ActorCommand::Shutdown { reply: reply_tx })
                .await
                .is_ok()
            {
                let _ = tokio::time::timeout(self.shutdown_flush_timeout, reply_rx).await;
            }
            self.cancel.cancel();
        })
    }
}

#[allow(clippy::struct_excessive_bools)]
struct LiveActor {
    store: StoreHandle,
    config_reloader: ConfigReloader,
    reader: Arc<dyn GitHubReader>,
    runner: Arc<dyn ProgramRunner>,
    agent_env: Arc<dyn AgentEnvProbe>,
    host: Arc<dyn TerminalHost>,
    clock: Arc<dyn Clock>,
    time_zone: TimeZone,
    refresh_engine: RefreshEngine<DynReader, DynClock>,
    hold_tracker: HoldVerificationTracker,
    viewer: Viewer,
    focused: bool,
    generation: u64,
    next_action_id: u64,
    pending_action_id: Option<u64>,
    last_outcome: Option<ActionOutcomeRecord>,
    refreshing: bool,
    signed_out: bool,
    rate_limited: bool,
    provider_readiness: Vec<ProviderReadiness>,
    deferred_alerts: Vec<AlertEvent>,
    last_alert: Option<CoalescedAlert>,
    last_quiet_active: bool,
    last_tab_title: Option<(usize, bool)>,
    selected_iso_week: String,
    last_data_version: u64,
    verified_hold_revisions: BTreeSet<(String, u64)>,
    auto_start_network_refresh: bool,
    next_scheduled_delay: Duration,
}

impl LiveActor {
    #[allow(clippy::too_many_lines)]
    async fn run(
        mut self,
        snapshot_tx: watch::Sender<Arc<DashboardSnapshot>>,
        mut cmd_rx: mpsc::Receiver<ActorCommand>,
        cancel: CancellationToken,
        data_poll: Duration,
        config_poll: Duration,
    ) {
        let mut data_ticker = tokio::time::interval(data_poll);
        data_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        data_ticker.tick().await;

        let mut config_ticker = tokio::time::interval(config_poll);
        config_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        config_ticker.tick().await;

        let mut scheduled_deadline = if self.auto_start_network_refresh {
            Some(tokio::time::Instant::now())
        } else {
            None
        };

        // Run initial asynchronous provider readiness check without blocking cached startup.
        let mut readiness_handle = Some(spawn_readiness_probe(
            self.runner.clone(),
            self.agent_env.clone(),
        ));

        // Verify any open CacheLag holds already present at startup if network refresh is active.
        if self.auto_start_network_refresh
            && self.verify_pending_holds().await
            && let Ok(snap) = self.rebuild_and_evaluate_alerts(true).await
        {
            let _ = snapshot_tx.send(Arc::new(snap));
        }

        loop {
            let readiness_fut = async {
                match readiness_handle.as_mut() {
                    Some(handle) => handle.await.ok(),
                    None => std::future::pending().await,
                }
            };
            let scheduled_fut = async {
                match scheduled_deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };

            tokio::select! {
                biased;

                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(ActorCommand::Dispatch { action, reply }) => {
                            let res = self.handle_dispatch(action, &snapshot_tx).await;
                            let _ = reply.send(res);
                        }
                        Some(ActorCommand::AttachHandoff { target, reply }) => {
                            let res = self.handle_attach_handoff(&target).await;
                            let _ = reply.send(res);
                        }
                        Some(ActorCommand::Shutdown { reply }) => {
                            // Drain any commands already buffered before acknowledging shutdown.
                            while let Ok(buffered) = cmd_rx.try_recv() {
                                match buffered {
                                    ActorCommand::Dispatch { action, reply: r } => {
                                        let res = self.handle_dispatch(action, &snapshot_tx).await;
                                        let _ = r.send(res);
                                    }
                                    ActorCommand::AttachHandoff { target, reply: r } => {
                                        let res = self.handle_attach_handoff(&target).await;
                                        let _ = r.send(res);
                                    }
                                    ActorCommand::Shutdown { reply: r } => {
                                        let _ = r.send(());
                                    }
                                }
                            }
                            let _ = reply.send(());
                            break;
                        }
                        None => break,
                    }
                }

                () = cancel.cancelled() => {
                    break;
                }

                probed = readiness_fut => {
                    readiness_handle = None;
                    if let Some(readiness) = probed {
                        self.provider_readiness = readiness.to_vec();
                        if let Ok(snap) = self.rebuild_and_evaluate_alerts(false).await {
                            let _ = snapshot_tx.send(Arc::new(snap));
                        }
                    }
                }

                _ = data_ticker.tick() => {
                    let data_changed = match self.store.data_version().await {
                        Ok(ver) if ver != self.last_data_version => {
                            self.last_data_version = ver;
                            true
                        }
                        _ => false,
                    };

                    let quiet_now = self
                        .config_reloader
                        .active_config()
                        .alerts
                        .quiet
                        .is_some_and(|w| w.is_quiet_at(self.clock.now(), &self.time_zone));
                    let quiet_ended = self.last_quiet_active && !quiet_now;

                    if data_changed {
                        let _ = self.verify_pending_holds().await;
                        if let Ok(snap) = self.rebuild_and_evaluate_alerts(true).await {
                            let _ = snapshot_tx.send(Arc::new(snap));
                        }
                    } else if quiet_ended && !self.deferred_alerts.is_empty() {
                        if let Ok(snap) = self.rebuild_and_evaluate_alerts(true).await {
                            let _ = snapshot_tx.send(Arc::new(snap));
                        }
                    } else {
                        self.last_quiet_active = quiet_now;
                    }
                }

                _ = config_ticker.tick() => {
                    let outcome = self.config_reloader.poll_reload();
                    if !matches!(outcome, ReloadOutcome::Unchanged) {
                        if matches!(outcome, ReloadOutcome::Reloaded { .. }) {
                            readiness_handle = Some(spawn_readiness_probe(
                                self.runner.clone(),
                                self.agent_env.clone(),
                            ));
                        }
                        if let Ok(snap) = self.rebuild_and_evaluate_alerts(true).await {
                            let _ = snapshot_tx.send(Arc::new(snap));
                        }
                    }
                }

                () = scheduled_fut => {
                    self.run_refresh_cycle(RefreshTrigger::Scheduled, &snapshot_tx)
                        .await;
                    scheduled_deadline = Some(tokio::time::Instant::now() + self.next_scheduled_delay);
                }
            }
        }
    }

    async fn handle_attach_handoff(
        &self,
        target: &SessionTarget,
    ) -> Result<AttachOutcome, BackendError> {
        let cfg = self.config_reloader.active_config();
        focus_or_attach_session_by_id(
            &self.store,
            Some(cfg),
            target,
            self.runner.as_ref(),
            self.agent_env.as_ref(),
        )
        .await
        .map_err(BackendError::from)
    }

    #[allow(clippy::too_many_lines)]
    async fn handle_dispatch(
        &mut self,
        action: UserAction,
        snapshot_tx: &watch::Sender<Arc<DashboardSnapshot>>,
    ) -> Result<ActionOutcome, BackendError> {
        let action_id = self.next_action_id;
        self.next_action_id = self.next_action_id.saturating_add(1);
        self.pending_action_id = Some(action_id);

        let result = match action {
            UserAction::Refresh { force_pr } => self.dispatch_refresh(force_pr, snapshot_tx).await,
            UserAction::SetFocused { focused } => {
                let became_focused = !self.focused && focused;
                self.focused = focused;
                if became_focused && self.auto_start_network_refresh {
                    self.run_refresh_cycle(RefreshTrigger::Immediate, snapshot_tx)
                        .await;
                }
                Ok(ActionOutcome::Accepted {
                    message: if focused {
                        "Dashboard focused.".to_owned()
                    } else {
                        "Dashboard unfocused.".to_owned()
                    },
                })
            }
            UserAction::AcknowledgeAutoExposure { exposure_id } => {
                if self.config_reloader.acknowledge_auto_exposure(exposure_id) {
                    Ok(ActionOutcome::Accepted {
                        message: "Auto-finish warning acknowledged.".to_owned(),
                    })
                } else {
                    Ok(ActionOutcome::Stale {
                        message: "Auto-finish warning changed or already dismissed.".to_owned(),
                    })
                }
            }
            UserAction::StartWorkflow {
                pr_key,
                workflow,
                provider_override,
                finish_override,
            } => {
                self.dispatch_start_workflow(pr_key, workflow, provider_override, finish_override)
                    .await
            }
            UserAction::StopSession { target } => self.dispatch_stop_session(&target).await,
            UserAction::AttachSession { target } => self.dispatch_attach_session(&target).await,
            UserAction::OpenBrowser { pr_key } => match self.host.open_pr_url(&pr_key).await {
                Ok(url) => Ok(ActionOutcome::FocusedExternal {
                    message: format!("Opened {url}"),
                }),
                Err(HostError::BrowserFailed(msg)) => Ok(ActionOutcome::Refused {
                    message: clean_single_line(&msg),
                }),
                Err(err) => Err(BackendError::Host(err)),
            },
            UserAction::AnswerQuestion { request } => self.dispatch_answer_question(request).await,
            UserAction::DecideHold { request } => self.dispatch_decide_hold(request).await,
            UserAction::LoadWeek { iso_week } => {
                self.selected_iso_week = iso_week
                    .map(|w| clean_single_line(&w))
                    .filter(|w| !w.is_empty())
                    .unwrap_or_else(|| current_iso_week(self.clock.now(), &self.time_zone));
                Ok(ActionOutcome::Accepted {
                    message: format!("Loaded {}.", self.selected_iso_week),
                })
            }
            UserAction::WriteReport { iso_week } => Ok(ActionOutcome::Refused {
                message: format!(
                    "Weekly report drafting for {} is not yet enabled in this milestone.",
                    clean_single_line(&iso_week)
                ),
            }),
            UserAction::OpenReport { iso_week, path } => Ok(ActionOutcome::Refused {
                message: format!(
                    "No weekly report editor configured for {} ({}).",
                    clean_single_line(&iso_week),
                    clean_single_line(&path.to_string_lossy())
                ),
            }),
        };

        self.pending_action_id = None;
        let completed_at = self.clock.now();
        match &result {
            Ok(outcome) => {
                let (kind, message) = outcome.record_kind_and_message();
                self.last_outcome = Some(ActionOutcomeRecord {
                    action_id,
                    kind,
                    message,
                    completed_at,
                });
            }
            Err(err) => {
                self.last_outcome = Some(ActionOutcomeRecord {
                    action_id,
                    kind: ActionOutcomeKind::Failed,
                    message: clean_single_line(&err.to_string()),
                    completed_at,
                });
            }
        }

        if let Ok(ver) = self.store.data_version().await {
            self.last_data_version = ver;
        }
        if let Ok(snap) = self.rebuild_and_evaluate_alerts(true).await {
            let _ = snapshot_tx.send(Arc::new(snap));
        }
        result
    }

    async fn dispatch_refresh(
        &mut self,
        force_pr: Option<PrKey>,
        snapshot_tx: &watch::Sender<Arc<DashboardSnapshot>>,
    ) -> Result<ActionOutcome, BackendError> {
        if let Some(pr_key) = force_pr {
            self.refreshing = true;
            if let Ok(snap) = self.rebuild_and_evaluate_alerts(false).await {
                let _ = snapshot_tx.send(Arc::new(snap));
            }
            let open_holds = self.store.load_open_holds().await?;
            let matching_hold = open_holds.into_iter().find(|h| h.pr_key == pr_key);
            if let Some(hold) = matching_hold {
                let res = fetch_and_verify_hold_revision(
                    self.reader.as_ref(),
                    &self.store,
                    self.clock.as_ref(),
                    &hold,
                    &self.hold_tracker,
                )
                .await;
                self.refreshing = false;
                match res {
                    Ok(_) => {
                        self.signed_out = false;
                        return Ok(ActionOutcome::Accepted {
                            message: format!("Refreshed {}.", pr_key.slug()),
                        });
                    }
                    Err(FlowError::AuthRequired(msg)) => {
                        self.signed_out = true;
                        return Ok(ActionOutcome::Refused {
                            message: format!(
                                "Signed out. Run `gh auth login`. ({})",
                                clean_single_line(&msg)
                            ),
                        });
                    }
                    Err(err) => return Err(BackendError::Flow(err)),
                }
            }

            let fetch_res = fetch_pr_detail_for_workflow(
                self.reader.as_ref(),
                &self.store,
                self.clock.as_ref(),
                &pr_key,
            )
            .await;
            self.refreshing = false;
            return match fetch_res {
                Ok(_) => {
                    self.signed_out = false;
                    Ok(ActionOutcome::Accepted {
                        message: format!("Refreshed {}.", pr_key.slug()),
                    })
                }
                Err(FlowError::AuthRequired(_)) => {
                    self.signed_out = true;
                    Ok(ActionOutcome::Refused {
                        message: "Signed out. Run `gh auth login`.".to_owned(),
                    })
                }
                Err(err) => Err(BackendError::Flow(err)),
            };
        }

        self.run_refresh_cycle(RefreshTrigger::Immediate, snapshot_tx)
            .await;
        let readiness =
            probe_all_providers(self.runner.as_ref(), self.agent_env.as_ref(), None).await;
        self.provider_readiness = readiness.to_vec();

        if self.signed_out {
            Ok(ActionOutcome::Refused {
                message: "Signed out. Run `gh auth login`.".to_owned(),
            })
        } else {
            Ok(ActionOutcome::Accepted {
                message: "Refreshed pull requests.".to_owned(),
            })
        }
    }

    async fn dispatch_start_workflow(
        &self,
        pr_key: PrKey,
        workflow: WorkflowKind,
        provider_override: Option<AgentProvider>,
        finish_override: Option<FinishMode>,
    ) -> Result<ActionOutcome, BackendError> {
        let config = self.config_reloader.active_config().clone();
        let cached_pr = self
            .store
            .load_snapshot(pr_key.clone())
            .await?
            .map(|s| s.pr);
        let team_key = cached_pr.as_ref().and_then(|pr| {
            let rules = config.team_rules();
            assign_team(&pr.key, &pr.title, &rules)
        });
        let viewer =
            (!clean_single_line(&self.viewer.login).is_empty()).then(|| self.viewer.clone());

        let req = StartSessionRequest {
            pr_key,
            workflow,
            picker_override: provider_override,
            finish_override,
            team_key,
            pull_request: cached_pr,
            viewer,
            skills_override: None,
        };

        match start_workflow_session(
            req,
            &config,
            &self.store,
            self.runner.as_ref(),
            self.agent_env.as_ref(),
            self.clock.as_ref(),
        )
        .await
        {
            Ok(StartSessionOutcome::StartedInRex {
                session,
                rex_session,
                ..
            }) => Ok(ActionOutcome::Accepted {
                message: format!(
                    "Started {} on {} in Rex {}.",
                    session.provider.display_name(),
                    session.pr_key.slug(),
                    clean_single_line(&rex_session),
                ),
            }),
            Ok(StartSessionOutcome::StartedBackground { session }) => Ok(ActionOutcome::Accepted {
                message: format!(
                    "Started {} on {} in background.",
                    session.provider.display_name(),
                    session.pr_key.slug(),
                ),
            }),
            Ok(StartSessionOutcome::FocusedExisting { attach, .. }) => Ok(match attach {
                AttachOutcome::FocusedRex {
                    session,
                    destination,
                } => ActionOutcome::FocusedExternal {
                    message: format!(
                        "Focused {} on {} (Rex {}).",
                        session.provider.display_name(),
                        session.pr_key.slug(),
                        clean_single_line(&destination),
                    ),
                },
                AttachOutcome::InteractiveHandoff { session, spec } => {
                    ActionOutcome::InteractiveHandoff { session, spec }
                }
                AttachOutcome::FallbackHint { hint, .. } => ActionOutcome::Refused {
                    message: clean_single_line(&hint),
                },
            }),
            Ok(StartSessionOutcome::InteractiveHandoff { session, spec }) => {
                Ok(ActionOutcome::InteractiveHandoff { session, spec })
            }
            Err(
                AgentError::IneligibleWorkflow(msg)
                | AgentError::RepoUnavailable { remedy: msg, .. }
                | AgentError::LaunchFailed(msg),
            ) => Ok(ActionOutcome::Refused {
                message: clean_single_line(&msg),
            }),
            Err(AgentError::ProviderNotReady { readiness }) => Ok(ActionOutcome::Refused {
                message: format!(
                    "{}: {}",
                    clean_single_line(&readiness.reason),
                    clean_single_line(&readiness.remedy)
                ),
            }),
            Err(err) => Err(BackendError::Agent(err)),
        }
    }

    async fn dispatch_stop_session(
        &self,
        target: &SessionTarget,
    ) -> Result<ActionOutcome, BackendError> {
        match stop_session_by_id(
            &self.store,
            target,
            self.runner.as_ref(),
            self.agent_env.as_ref(),
            self.clock.as_ref(),
        )
        .await
        {
            Ok(outcome) => Ok(ActionOutcome::Accepted {
                message: format!(
                    "Stopped {} on {}.",
                    outcome.session.provider.display_name(),
                    outcome.session.pr_key.slug()
                ),
            }),
            Err(AgentError::SessionStaleOrEnded(_) | AgentError::NoActiveSession { .. }) => {
                Ok(ActionOutcome::Stale {
                    message: "Session ended. Nothing stopped.".to_owned(),
                })
            }
            Err(AgentError::StopFailed(msg)) => Ok(ActionOutcome::Refused {
                message: clean_single_line(&msg),
            }),
            Err(err) => Err(BackendError::Agent(err)),
        }
    }

    async fn dispatch_attach_session(
        &self,
        target: &SessionTarget,
    ) -> Result<ActionOutcome, BackendError> {
        match self.handle_attach_handoff(target).await {
            Ok(AttachOutcome::FocusedRex {
                session,
                destination,
            }) => Ok(ActionOutcome::FocusedExternal {
                message: format!(
                    "Focused {} on {} (Rex {}).",
                    session.provider.display_name(),
                    session.pr_key.slug(),
                    clean_single_line(&destination)
                ),
            }),
            Ok(AttachOutcome::InteractiveHandoff { session, spec }) => {
                Ok(ActionOutcome::InteractiveHandoff { session, spec })
            }
            Ok(AttachOutcome::FallbackHint { hint, .. }) => Ok(ActionOutcome::Refused {
                message: clean_single_line(&hint),
            }),
            Err(BackendError::Agent(
                AgentError::SessionStaleOrEnded(_) | AgentError::NoActiveSession { .. },
            )) => Ok(ActionOutcome::Stale {
                message: "Session ended.".to_owned(),
            }),
            Err(err) => Err(err),
        }
    }

    async fn dispatch_answer_question(
        &self,
        request: QuestionAnswerRequest,
    ) -> Result<ActionOutcome, BackendError> {
        match self
            .store
            .answer_question(request, self.clock.now())
            .await?
        {
            QuestionAnswerOutcome::Accepted(_) => Ok(ActionOutcome::Accepted {
                message: "Reply sent.".to_owned(),
            }),
            QuestionAnswerOutcome::Rejected(
                QuestionAnswerRejection::NotFound
                | QuestionAnswerRejection::AlreadyClosed
                | QuestionAnswerRejection::StaleIdentity,
            ) => Ok(ActionOutcome::Stale {
                message: "Already answered. Close to return.".to_owned(),
            }),
            QuestionAnswerOutcome::Rejected(
                err @ (QuestionAnswerRejection::InvalidOption(_)
                | QuestionAnswerRejection::EmptyReply),
            ) => Ok(ActionOutcome::Refused {
                message: clean_single_line(&err.to_string()),
            }),
        }
    }

    async fn dispatch_decide_hold(
        &self,
        request: HoldDecisionRequest,
    ) -> Result<ActionOutcome, BackendError> {
        let is_go = matches!(request.decision, HoldDecision::Go);
        let hold_id = request.hold_id.clone();
        let session_id = request.session_id.clone();
        let provider_name = self
            .store
            .load_session(session_id)
            .await?
            .map_or("Agent", |s| s.provider.display_name());

        match self.store.decide_hold(request, self.clock.now()).await? {
            HoldDecisionOutcome::Accepted(_) => {
                let message = if is_go {
                    format!("Decision sent to {provider_name}.")
                } else {
                    format!("{provider_name} will wait.")
                };
                Ok(ActionOutcome::Accepted { message })
            }
            HoldDecisionOutcome::Rejected(rejection) => {
                let current = self.store.load_hold(hold_id).await?;
                Ok(classify_hold_rejection(rejection, current.as_ref()))
            }
        }
    }

    async fn run_refresh_cycle(
        &mut self,
        trigger: RefreshTrigger,
        snapshot_tx: &watch::Sender<Arc<DashboardSnapshot>>,
    ) {
        let config = self.config_reloader.active_config().clone();
        self.refreshing = true;
        if let Ok(snap) = self.rebuild_and_evaluate_alerts(false).await {
            let _ = snapshot_tx.send(Arc::new(snap));
        }

        // Resolve viewer identity once if still empty.
        if clean_single_line(&self.viewer.login).is_empty() {
            match resolve_viewer_budgeted(
                self.reader.as_ref(),
                &self.store,
                self.clock.as_ref(),
                &self.viewer,
            )
            .await
            {
                Ok(crate::flows::BudgetedViewerResolve::Resolved(resolved)) => {
                    self.viewer = resolved;
                    self.signed_out = false;
                }
                Ok(crate::flows::BudgetedViewerResolve::BudgetDeferred) => {}
                Err(FlowError::AuthRequired(_)) => {
                    self.signed_out = true;
                }
                Err(err) => {
                    debug!(error = %err, "viewer lookup failed before refresh");
                }
            }
        }

        match self
            .refresh_engine
            .refresh(&config.owners, &config.update_bots, trigger, self.focused)
            .await
        {
            Ok(
                RefreshOutcome::Completed { next_delay, .. }
                | RefreshOutcome::Partial { next_delay, .. },
            ) => {
                self.signed_out = false;
                self.rate_limited = false;
                self.next_scheduled_delay = next_delay;
            }
            Ok(RefreshOutcome::Coalesced { .. }) => {}
            Ok(RefreshOutcome::DeferredByBudget { next_delay, .. }) => {
                self.rate_limited = true;
                self.next_scheduled_delay = next_delay;
            }
            Err(GitHubError::AuthRequired(_)) => {
                self.signed_out = true;
            }
            Err(GitHubError::RateLimited {
                remaining,
                reset_at,
                ..
            }) => {
                self.rate_limited = true;
                let mut meta = self.store.load_refresh_metadata().await.unwrap_or_default();
                meta.rate_limit_remaining = Some(remaining);
                meta.rate_limit_reset_at = reset_at;
                let _ = self.store.save_refresh_metadata(meta).await;
                self.next_scheduled_delay = self
                    .refresh_engine
                    .next_refresh_delay(self.focused, Some(remaining));
            }
            Err(err) => {
                debug!(error = %err, "refresh cycle failed; keeping cached snapshots");
            }
        }

        self.refreshing = false;
        let _ = self.verify_pending_holds().await;
        if let Ok(ver) = self.store.data_version().await {
            self.last_data_version = ver;
        }
        if let Ok(snap) = self.rebuild_and_evaluate_alerts(true).await {
            let _ = snapshot_tx.send(Arc::new(snap));
        }
    }

    async fn verify_pending_holds(&mut self) -> bool {
        let Ok(open_holds) = self.store.load_open_holds().await else {
            return false;
        };
        let mut changed = false;

        for hold in open_holds {
            let key = (hold.id.clone(), hold.revision);
            let needs_verify = matches!(
                hold.verification,
                HoldVerification::CacheLag | HoldVerification::Offline
            ) || !self.verified_hold_revisions.contains(&key);
            if !needs_verify || hold.verification.is_superseded() {
                continue;
            }
            match fetch_and_verify_hold_revision(
                self.reader.as_ref(),
                &self.store,
                self.clock.as_ref(),
                &hold,
                &self.hold_tracker,
            )
            .await
            {
                Ok(outcome) => {
                    if outcome.verification.can_confirm() || outcome.verification.is_superseded() {
                        self.verified_hold_revisions.insert(key);
                    }
                    if outcome.persisted {
                        changed = true;
                    }
                }
                Err(FlowError::AuthRequired(_)) => {
                    self.signed_out = true;
                    changed = true;
                }
                Err(err) => {
                    debug!(error = %err, hold_id = %hold.id, "automatic hold verification failed");
                }
            }
        }

        if changed && let Ok(ver) = self.store.data_version().await {
            self.last_data_version = ver;
        }
        changed
    }

    #[allow(clippy::too_many_lines)]
    async fn rebuild_and_evaluate_alerts(
        &mut self,
        allow_prune_alerts: bool,
    ) -> Result<DashboardSnapshot, BackendError> {
        let now = self.clock.now();
        let config_state = self.config_reloader.snapshot();
        let config = &config_state.active;

        let stored_snapshots = self.store.load_snapshots().await?;
        let refresh_meta = self.store.load_refresh_metadata().await?;
        let stored_sessions = self.store.load_sessions().await?;
        let open_holds = self.store.load_open_holds().await?;
        let open_questions = self.store.load_open_questions().await?;

        let mut open_hold_by_session: BTreeMap<String, HoldRecord> = BTreeMap::new();
        let mut open_hold_by_pr: BTreeMap<PrKey, HoldRecord> = BTreeMap::new();
        for hold in open_holds {
            open_hold_by_session.insert(hold.session_id.clone(), hold.clone());
            open_hold_by_pr.insert(hold.pr_key.clone(), hold);
        }

        let mut open_question_by_session: BTreeMap<String, QuestionRecord> = BTreeMap::new();
        let mut open_question_by_pr: BTreeMap<PrKey, QuestionRecord> = BTreeMap::new();
        for question in open_questions {
            open_question_by_session.insert(question.session_id.clone(), question.clone());
            open_question_by_pr.insert(question.pr_key.clone(), question);
        }

        let active_sessions: Vec<StoredSession> =
            stored_sessions.into_iter().filter(|s| !s.stopped).collect();

        let mut agent_states: Vec<AgentSessionState> = Vec::with_capacity(active_sessions.len());
        let mut session_by_pr: BTreeMap<PrKey, StoredSession> = BTreeMap::new();
        for sess in &active_sessions {
            let q = open_question_by_session.get(&sess.session_id).cloned();
            let h = open_hold_by_session.get(&sess.session_id).cloned();
            agent_states.push(sess.clone().into_agent_state(q, h));
            session_by_pr
                .entry(sess.pr_key.clone())
                .or_insert_with(|| sess.clone());
        }

        let prs: Vec<PullRequest> = stored_snapshots.iter().map(|s| s.pr.clone()).collect();
        let team_rules = config.team_rules();
        let calendar = WorkingCalendar::new(config.me.working_schedule(), self.time_zone.clone());
        let board_ctx = BoardContext {
            viewer: &self.viewer,
            teams: &team_rules,
            update_bots: &config.update_bots,
            calendar: &calendar,
            respond_within_secs: config.me.respond_within_secs,
            now,
        };
        let board = classify_board(&prs, &agent_states, &board_ctx);

        // Build per-PR detail snapshots (newest-first history, observed counts, hold/question,
        // session view, independent next-launch resolution, repo folder diagnostic).
        let mut pr_details = BTreeMap::new();
        for snap in &stored_snapshots {
            let pr = &snap.pr;
            let story_events = self
                .store
                .load_story_events(pr.key.clone())
                .await
                .unwrap_or_default();
            let history = merge_newest_first_history(&pr.timeline, &story_events);
            let observed = compute_observed_pr_counts(pr, &history, &calendar);

            let open_hold = open_hold_by_pr.get(&pr.key).cloned();
            let hold_verification = open_hold.as_ref().map(|h| h.verification.clone());
            let open_question = open_question_by_pr.get(&pr.key).cloned();

            let session = session_by_pr.get(&pr.key).map(|stored| {
                let q = open_question_by_session.get(&stored.session_id).cloned();
                let h = open_hold_by_session.get(&stored.session_id).cloned();
                let view = build_session_view_info(
                    stored.clone(),
                    Some(config),
                    self.agent_env.as_ref(),
                    now,
                );
                let signal = resolve_session_signal(&stored.clone().into_agent_state(q, h), now);
                SessionSnapshot {
                    session: view.session,
                    signal,
                    can_attach: view.can_attach,
                    can_stop: view.can_stop,
                    host_destination: view.host_destination,
                    fallback_hint: view.fallback_hint,
                }
            });

            let team_key = assign_team(&pr.key, &pr.title, &team_rules);
            let next_launch = resolve_next_launch(config, &pr.key, team_key.as_deref(), None);
            let repo_diagnostic = diagnose_repo_folder(config, &pr.key, self.agent_env.as_ref());

            pr_details.insert(
                pr.key.clone(),
                PrDetailSnapshot {
                    pr_key: pr.key.clone(),
                    detail_refreshed_at: snap.detail_refreshed_at,
                    pull_request: pr.clone(),
                    history,
                    observed,
                    open_question,
                    open_hold,
                    hold_verification,
                    session,
                    next_launch,
                    repo_diagnostic,
                },
            );
        }

        // Evaluate alerts against SQLite `alerted` table, quiet hours, and focus state.
        let alert_cfg = config.alerts.to_core_alert_config();
        let active_events = extract_active_alerts(&board, &prs, &agent_states, &self.viewer, now);
        let stored_alerts = self.store.load_alerts().await?;
        let already_alerted: BTreeSet<String> =
            stored_alerts.into_iter().map(|a| a.dedup_key).collect();

        let eval = evaluate_alerts(
            &active_events,
            &already_alerted,
            &self.deferred_alerts,
            &alert_cfg,
            self.focused,
            now,
            &self.time_zone,
        );
        self.deferred_alerts = eval.deferred_events;
        self.last_quiet_active = eval.quiet_active;

        if let Some(coalesced) = eval.emit {
            let claimed = self
                .store
                .claim_alerts(coalesced.dedup_keys.clone(), now)
                .await?;
            if !claimed.is_empty() {
                let claimed_set: BTreeSet<&str> = claimed.iter().map(String::as_str).collect();
                let to_send = if claimed.len() == coalesced.dedup_keys.len() {
                    Some(coalesced)
                } else {
                    let filtered: Vec<AlertEvent> = coalesced
                        .events
                        .into_iter()
                        .filter(|ev| claimed_set.contains(ev.dedup_key.as_str()))
                        .collect();
                    riposte_core::alert::coalesce_alerts(&filtered, coalesced.from_quiet_summary)
                };
                if let Some(final_alert) = to_send {
                    if let Err(err) = self.host.dispatch_alert(&final_alert, alert_cfg).await {
                        debug!(error = %err, "alert host dispatch failed");
                    }
                    self.last_alert = Some(final_alert);
                }
            }
        } else if !eval.mark_seen_keys.is_empty() {
            let _ = self.store.claim_alerts(eval.mark_seen_keys, now).await?;
        }

        if allow_prune_alerts
            && (!stored_snapshots.is_empty() || refresh_meta.last_complete_refresh_at.is_some())
        {
            let keep: Vec<String> = eval.active_keys.into_iter().collect();
            let _ = self.store.prune_alerts_except(keep).await?;
        }

        let needs_you_count = board.all_needs_you_count;
        let tab_title = format_tab_title(needs_you_count, config.look.emoji);
        if self.last_tab_title != Some((needs_you_count, config.look.emoji)) {
            let _ = self.host.set_tab_title(needs_you_count, config.look.emoji);
            self.last_tab_title = Some((needs_you_count, config.look.emoji));
        }

        // Build Week and Report snapshots (reading cached report row if present).
        let stored_report = self
            .store
            .load_report(self.selected_iso_week.clone())
            .await
            .unwrap_or(None);
        let report_snapshot = build_report_snapshot(
            &self.selected_iso_week,
            config.agent.report,
            stored_report.as_ref(),
        );
        let week_snapshot = WeekSnapshot::empty_for(
            self.selected_iso_week.clone(),
            self.selected_iso_week.clone(),
            &config.team_keys(),
        );

        let has_cache =
            !stored_snapshots.is_empty() || refresh_meta.last_complete_refresh_at.is_some();
        let viewer_login = (!clean_single_line(&self.viewer.login).is_empty())
            .then(|| clean_single_line(&self.viewer.login));

        self.generation = self.generation.saturating_add(1);
        Ok(DashboardSnapshot {
            generation: self.generation,
            captured_at: now,
            config: ConfigSnapshot::from_config(
                config,
                config_state.reload_error.as_ref(),
                config_state.pending_auto_exposure.as_ref(),
            ),
            refresh: RefreshSnapshot {
                has_cache,
                last_complete_refresh_at: refresh_meta.last_complete_refresh_at,
                refreshing: self.refreshing,
                offline_since: refresh_meta.offline_since,
                signed_out: self.signed_out,
                rate_limited: self.rate_limited
                    || refresh_meta
                        .rate_limit_remaining
                        .is_some_and(|rem| rem == 0),
                rate_limit_retry_at: refresh_meta.rate_limit_reset_at,
                rate_limit_remaining: refresh_meta.rate_limit_remaining,
                viewer_login,
            },
            board,
            pr_details,
            provider_readiness: self.provider_readiness.clone(),
            alerts: AlertsSnapshot {
                needs_you_count,
                tab_title,
                quiet_active: self.last_quiet_active,
                deferred_count: self.deferred_alerts.len(),
                last_alert: self.last_alert.clone(),
            },
            action_state: ActionStateSnapshot {
                pending_action_id: self.pending_action_id,
                last_outcome: self.last_outcome.clone(),
            },
            host: self.host.capabilities().clone(),
            week: week_snapshot,
            report: report_snapshot,
            is_demo: false,
        })
    }
}

fn spawn_readiness_probe(
    runner: Arc<dyn ProgramRunner>,
    agent_env: Arc<dyn AgentEnvProbe>,
) -> tokio::task::JoinHandle<[ProviderReadiness; 4]> {
    tokio::spawn(
        async move { probe_all_providers(runner.as_ref(), agent_env.as_ref(), None).await },
    )
}

/// Fast synchronous baseline readiness array (always 4 providers in canonical picker order)
/// before the async auth probe finishes.
pub fn baseline_provider_readiness(env: &dyn AgentEnvProbe) -> Vec<ProviderReadiness> {
    AgentProvider::ALL
        .into_iter()
        .map(|provider| {
            let adapter = adapter_for(provider);
            let binary = adapter.binary().to_owned();
            let capabilities = adapter.capabilities(env);
            if env.has_binary_on_path(&binary) {
                ProviderReadiness {
                    provider,
                    binary,
                    capabilities,
                    state: ProviderReadinessState::Ready,
                    reason: "Ready".to_owned(),
                    remedy: String::new(),
                }
            } else {
                ProviderReadiness {
                    provider,
                    binary: binary.clone(),
                    capabilities,
                    state: ProviderReadinessState::MissingBinary,
                    reason: format!("Missing {binary}"),
                    remedy: format!("Install {binary} on PATH or pick another agent"),
                }
            }
        })
        .collect()
}

/// Merges snapshot and stored historical events, deduplicating by `id` and sorting **newest-first**.
pub fn merge_newest_first_history(
    snapshot_events: &[PrEvent],
    stored_events: &[PrEvent],
) -> Vec<PrEvent> {
    let mut by_id: BTreeMap<String, PrEvent> = BTreeMap::new();
    for ev in stored_events {
        by_id.insert(ev.id.clone(), ev.clone());
    }
    for ev in snapshot_events {
        by_id.insert(ev.id.clone(), ev.clone());
    }
    let mut events: Vec<PrEvent> = by_id.into_values().collect();
    events.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.id.cmp(&a.id)));
    events
}

/// Computes strictly observed counts (`rounds`, `approvals`, `approval_resets`,
/// `merged_elapsed_secs`) from sanitized PR metadata and timeline events.
pub fn compute_observed_pr_counts(
    pr: &PullRequest,
    newest_first_history: &[PrEvent],
    calendar: &WorkingCalendar,
) -> ObservedPrCounts {
    let mut combined = pr.clone();
    if combined.timeline.is_empty() && !newest_first_history.is_empty() {
        combined.timeline = newest_first_history.to_vec();
    }
    let rounds = count_rounds(&combined);

    let mut approvals = 0u32;
    let mut approval_resets = 0u32;
    for ev in newest_first_history {
        match &ev.kind {
            PrEventKind::ReviewSubmitted {
                verdict: ReviewVerdict::Approved,
                ..
            } => approvals = approvals.saturating_add(1),
            PrEventKind::ReviewDismissed {
                previous_verdict: Some(ReviewVerdict::Approved),
                ..
            } => approval_resets = approval_resets.saturating_add(1),
            _ => {}
        }
    }
    if approvals == 0 {
        let from_reviews = pr
            .reviews
            .iter()
            .filter(|r| {
                !r.author.eq_ignore_ascii_case(&pr.author) && r.verdict == ReviewVerdict::Approved
            })
            .count();
        approvals = u32::try_from(from_reviews).unwrap_or(u32::MAX);
    }

    let merged_elapsed_secs = if pr.state == PrLifecycleState::Merged {
        let start = pr.ready_at.unwrap_or(pr.created_at);
        pr.merged_at
            .map(|end| calendar.working_seconds_between(start, end))
    } else {
        None
    };

    ObservedPrCounts {
        rounds,
        approvals,
        approval_resets,
        merged_elapsed_secs,
    }
}

fn classify_hold_rejection(
    rejection: HoldDecisionRejection,
    current_hold: Option<&HoldRecord>,
) -> ActionOutcome {
    if let Some(hold) = current_hold {
        if let HoldVerification::Superseded { reason } = &hold.verification {
            return ActionOutcome::Stale {
                message: reason.sentence().to_owned(),
            };
        }
        if let HoldState::Stale { reason } = &hold.state {
            return ActionOutcome::Stale {
                message: reason.sentence().to_owned(),
            };
        }
        if matches!(hold.verification, HoldVerification::CacheLag) {
            return ActionOutcome::Refused {
                message: "Latest checks and approvals are still loading for this commit."
                    .to_owned(),
            };
        }
        if matches!(hold.verification, HoldVerification::Offline) {
            return ActionOutcome::Refused {
                message: "Offline. Cannot confirm while connectivity is unavailable.".to_owned(),
            };
        }
        if matches!(hold.verification, HoldVerification::MissingEvidence) {
            return ActionOutcome::Refused {
                message: "Incomplete checks or approval evidence for this commit.".to_owned(),
            };
        }
    }

    match rejection {
        HoldDecisionRejection::NotFound
        | HoldDecisionRejection::PrMismatch
        | HoldDecisionRejection::RevisionMismatch { .. }
        | HoldDecisionRejection::Validation(
            HoldValidationError::NotOpen | HoldValidationError::IdentityMismatch,
        ) => ActionOutcome::Stale {
            message: StaleReason::PlanChanged.sentence().to_owned(),
        },
        HoldDecisionRejection::Validation(HoldValidationError::HeadShaMismatch) => {
            ActionOutcome::Stale {
                message: StaleReason::NewCommit {
                    latest_head_sha: None,
                }
                .sentence()
                .to_owned(),
            }
        }
        HoldDecisionRejection::Validation(err) => ActionOutcome::Refused {
            message: clean_single_line(&err.to_string()),
        },
    }
}

fn build_report_snapshot(
    iso_week: &str,
    provider: AgentProvider,
    stored: Option<&crate::store::StoredReport>,
) -> ReportSnapshot {
    let Some(report) = stored else {
        return ReportSnapshot {
            iso_week: iso_week.to_owned(),
            reminder_due: false,
            provider,
            status: ReportStatus::Absent,
            local_path: None,
            can_open: false,
        };
    };
    let status = match report.state.as_str() {
        "writing" => ReportStatus::Writing,
        "draft" => ReportStatus::Draft,
        "needs_review" => ReportStatus::NeedsReview,
        "facts_only" => ReportStatus::FactsOnly,
        other => ReportStatus::Failed {
            reason: clean_single_line(other),
        },
    };
    let path = PathBuf::from(&report.local_path);
    ReportSnapshot {
        iso_week: report.iso_week.clone(),
        reminder_due: false,
        provider,
        status,
        local_path: Some(path),
        can_open: true,
    }
}

fn current_iso_week(now: Timestamp, tz: &TimeZone) -> String {
    let date = tz.to_datetime(now).date();
    let iw = date.iso_week_date();
    format!("{:04}-W{:02}", iw.year(), iw.week())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Mutex;

    use riposte_core::agent::{
        HoldActionKind, MergeMethod, MergePlan, QuestionAnswer, QuestionOption, QuestionState, Role,
    };
    use riposte_core::pull::{CheckConclusion, CheckStatus, Mergeability, Review};

    use super::*;
    use crate::github::{FixtureReader, OverviewItem, OverviewResponse, RateLimitInfo};
    use crate::host::{HostPlatform, RecordingHost};
    use crate::program::{FakeClock, ProgramError, ProgramOutput, ProgramStream};
    use crate::store::{SessionLaunchState, SqliteStore, StoredSnapshot};

    #[derive(Debug, Default)]
    struct StubAgentEnv {
        home: Option<PathBuf>,
        binaries: Vec<String>,
        dirs: Vec<PathBuf>,
    }

    impl AgentEnvProbe for StubAgentEnv {
        fn home_dir(&self) -> Option<PathBuf> {
            self.home.clone()
        }

        fn codex_home(&self) -> Option<PathBuf> {
            None
        }

        fn xdg_data_home(&self) -> Option<PathBuf> {
            None
        }

        fn is_dir(&self, path: &Path) -> bool {
            self.dirs.iter().any(|d| d == path) || path.is_dir()
        }

        fn is_executable_file(&self, _path: &Path) -> bool {
            false
        }

        fn has_binary_on_path(&self, binary: &str) -> bool {
            self.binaries.iter().any(|b| b == binary)
        }

        fn env_var(&self, _key: &str) -> Option<String> {
            None
        }
    }

    #[derive(Debug, Default)]
    struct QuietFakeRunner {
        calls: Mutex<Vec<ProgramSpec>>,
    }

    impl ProgramRunner for QuietFakeRunner {
        fn run<'a>(
            &'a self,
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            Box::pin(async move {
                if let Ok(mut guard) = self.calls.lock() {
                    guard.push(spec.clone());
                }
                Ok(ProgramOutput {
                    status_code: 0,
                    stdout: b"logged in".to_vec(),
                    stderr: Vec::new(),
                })
            })
        }

        fn run_cancellable<'a>(
            &'a self,
            spec: &'a ProgramSpec,
            _cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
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
        ) -> BoxFuture<'a, Result<i32, ProgramError>> {
            Box::pin(async { Ok(0) })
        }
    }

    fn ts(s: &str) -> Timestamp {
        s.parse::<Timestamp>().expect("valid timestamp")
    }

    fn key(slug: &str) -> PrKey {
        PrKey::parse(slug).expect("valid pr key")
    }

    fn sample_pr(slug: &str, title: &str, author: &str, now: Timestamp) -> PullRequest {
        PullRequest {
            key: key(slug),
            title: title.to_owned(),
            author: author.to_owned(),
            author_is_bot: false,
            state: PrLifecycleState::Open,
            created_at: Timestamp::from_second(now.as_second() - 7_200).expect("ts"),
            updated_at: Timestamp::from_second(now.as_second() - 1_800).expect("ts"),
            ready_at: Some(Timestamp::from_second(now.as_second() - 7_200).expect("ts")),
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
            head_pushed_at: Some(Timestamp::from_second(now.as_second() - 1_800).expect("ts")),
            checks: Some(vec![CheckStatus::required(
                "ci/build",
                CheckConclusion::Passing,
            )]),
            mergeability: Mergeability::Mergeable,
            required_approvals: 1,
            reviews: vec![Review {
                author: "mina".to_owned(),
                verdict: ReviewVerdict::Approved,
                submitted_at: Timestamp::from_second(now.as_second() - 900).expect("ts"),
                is_bot: false,
                commit_sha: Some("3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned()),
            }],
            review_requests: Vec::new(),
            resolved_threads: 2,
            total_threads: 2,
            timeline: vec![
                PrEvent {
                    id: "ev-1".to_owned(),
                    at: Timestamp::from_second(now.as_second() - 3_600).expect("ts"),
                    kind: PrEventKind::CommitPushed {
                        sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
                        author: "jonas".to_owned(),
                    },
                },
                PrEvent {
                    id: "ev-2".to_owned(),
                    at: Timestamp::from_second(now.as_second() - 900).expect("ts"),
                    kind: PrEventKind::ReviewSubmitted {
                        author: "mina".to_owned(),
                        verdict: ReviewVerdict::Approved,
                        is_bot: false,
                        points_raised: 0,
                    },
                },
            ],
        }
    }

    fn write_test_config(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("config.toml");
        std::fs::write(&path, body).expect("write config");
        path
    }

    async fn wait_for_snapshot<F>(
        rx: &mut watch::Receiver<Arc<DashboardSnapshot>>,
        mut pred: F,
    ) -> Arc<DashboardSnapshot>
    where
        F: FnMut(&DashboardSnapshot) -> bool,
    {
        for _ in 0..30 {
            let snap = rx.borrow_and_update().clone();
            if pred(&snap) {
                return snap;
            }
            if rx.changed().await.is_err() {
                break;
            }
        }
        rx.borrow().clone()
    }

    #[tokio::test(start_paused = true)]
    #[allow(clippy::too_many_lines)]
    async fn startup_publishes_cached_snapshot_immediately_and_verifies_external_hold() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(
            dir.path(),
            r#"
owners = ["acme"]

[[team]]
key = "WEB"
repos = ["acme/web-app"]
finish = "hold"

[[team]]
key = "API"
repos = ["acme/api"]
finish = "hold"
"#,
        );
        let db_path = dir.path().join("riposte.db");
        let store = SqliteStore::open(&db_path).await.expect("open store");
        let now = ts("2026-03-18T14:30:00Z");

        let pr = sample_pr("acme/web-app#95", "WEB-311 Mark months held", "jonas", now);
        store
            .upsert_snapshot(StoredSnapshot {
                pr: pr.clone(),
                overview_fingerprint: "fp-1".to_owned(),
                updated_at: now,
                detail_refreshed_at: Some(now),
            })
            .await
            .expect("seed cache");

        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        reader.set_detail(pr.clone());
        let host = Arc::new(RecordingHost::new(HostCapabilities {
            platform: HostPlatform::MacOs,
            ..HostCapabilities::default()
        }));
        let clock = Arc::new(FakeClock::new(now));

        let mut backend_cfg = LiveBackendConfig::new(
            store.clone(),
            ConfigReloader::load(&cfg_path).expect("load cfg"),
            reader.clone(),
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv {
                home: Some(dir.path().to_path_buf()),
                binaries: vec!["claude".to_owned()],
                dirs: Vec::new(),
            }),
            host.clone(),
            clock.clone(),
            TimeZone::UTC,
        );
        backend_cfg.initial_viewer = Viewer::new("jonas");
        backend_cfg.auto_start_network_refresh = false;
        backend_cfg.data_version_poll_interval = Duration::from_millis(100);

        let backend = LiveBackend::start(backend_cfg)
            .await
            .expect("start backend");
        let mut rx = backend.subscribe();

        // Generation 1 is published immediately from cache with ZERO GitHub requests!
        let snap1 = rx.borrow().clone();
        assert_eq!(snap1.generation, 1);
        assert!(snap1.refresh.has_cache);
        assert_eq!(snap1.board.items.len(), 1);
        assert_eq!(snap1.provider_readiness.len(), 4);
        assert_eq!(reader.overview_calls(), 0);
        let detail = snap1
            .pr_details
            .get(&key("acme/web-app#95"))
            .expect("detail present");
        // Newest-first history ordering.
        assert_eq!(detail.history[0].id, "ev-2");
        assert_eq!(detail.history[1].id, "ev-1");

        // External process (simulated via second SQLite handle) registers a session + open hold in CacheLag.
        let external_store = SqliteStore::open(&db_path).await.expect("external handle");
        external_store
            .upsert_session(StoredSession {
                session_id: "sess-95".to_owned(),
                pr_key: key("acme/web-app#95"),
                provider: AgentProvider::Claude,
                role: Role::Author,
                finish_mode: FinishMode::Hold,
                external_session_id: None,
                rex_block_id: None,
                activity: None,
                watching: false,
                terminal_prompt: None,
                stopped: false,
                launch_state: SessionLaunchState::Active,
                heartbeat_at: Some(now),
                state_changed_at: now,
                created_at: now,
                updated_at: now,
            })
            .await
            .expect("external session");

        let hold = HoldRecord {
            id: "hold-95".to_owned(),
            revision: 1,
            session_id: "sess-95".to_owned(),
            pr_key: key("acme/web-app#95"),
            head_sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
            action_kind: HoldActionKind::Merge,
            review_lines: Vec::new(),
            merge_plan: Some(MergePlan {
                method: MergeMethod::Squash,
                base_branch: "main".to_owned(),
                summary: Some("Squash into main".to_owned()),
            }),
            impact: Some("Deploys web-app after merge".to_owned()),
            readiness_evidence: None,
            state: HoldState::Open,
            verification: HoldVerification::CacheLag,
            created_at: now,
            heartbeat_at: Some(now),
        };
        let saved_hold = external_store
            .upsert_hold_replacing_open(hold, now)
            .await
            .expect("external hold");

        // Advance fake wall clock past hold creation; paused runtime auto-advances data_ticker.
        clock.advance(Duration::from_secs(5));
        let snap_verified = wait_for_snapshot(&mut rx, |s| {
            s.pr_details
                .get(&key("acme/web-app#95"))
                .and_then(|d| d.hold_verification.as_ref())
                .is_some_and(HoldVerification::can_confirm)
        })
        .await;
        assert!(
            snap_verified
                .pr_details
                .get(&key("acme/web-app#95"))
                .and_then(|d| d.hold_verification.as_ref())
                .is_some_and(HoldVerification::can_confirm),
            "LiveBackend must auto-verify newly observed open hold"
        );

        // Now Go ahead decision succeeds cleanly!
        let outcome = backend
            .dispatch(UserAction::DecideHold {
                request: HoldDecisionRequest {
                    hold_id: saved_hold.id,
                    revision: saved_hold.revision,
                    session_id: "sess-95".to_owned(),
                    pr_key: key("acme/web-app#95"),
                    head_sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
                    decision: HoldDecision::Go,
                },
            })
            .await
            .expect("decide hold");
        assert!(matches!(outcome, ActionOutcome::Accepted { .. }));

        backend.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    #[allow(clippy::too_many_lines)]
    async fn config_reload_keeps_last_valid_config_and_monotonic_auto_exposure_id() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(
            dir.path(),
            r#"
owners = ["acme"]

[[team]]
key = "WEB"
repos = ["acme/web-app"]
finish = "hold"

[[team]]
key = "API"
repos = ["acme/api"]
finish = "hold"
"#,
        );
        let store = SqliteStore::open(dir.path().join("cfg.db"))
            .await
            .expect("store");
        let now = ts("2026-03-18T14:30:00Z");

        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            Arc::new(FixtureReader::new(Viewer::new("jonas"))),
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(RecordingHost::default()),
            Arc::new(FakeClock::new(now)),
            TimeZone::UTC,
        );
        cfg.auto_start_network_refresh = false;
        cfg.config_poll_interval = Duration::from_millis(50);

        let backend = LiveBackend::start(cfg).await.expect("start");
        let mut rx = backend.subscribe();

        // Reload 1: enable auto on API -> exposure_id = 1.
        write_test_config(
            dir.path(),
            r#"
owners = ["acme"]

[[team]]
key = "WEB"
repos = ["acme/web-app"]
finish = "hold"

[[team]]
key = "API"
repos = ["acme/api"]
finish = "auto"
"#,
        );
        let snap_exp1 = wait_for_snapshot(&mut rx, |s| {
            s.config
                .auto_exposure
                .as_ref()
                .is_some_and(|e| e.exposure_id == 1)
        })
        .await;
        let exp1 = snap_exp1.config.auto_exposure.clone().expect("exposure 1");
        assert_eq!(exp1.exposure_id, 1);
        assert_eq!(exp1.newly_exposed_teams, vec!["API"]);

        // Reload 2: enable auto on WEB too -> exposure_id = 2.
        write_test_config(
            dir.path(),
            r#"
owners = ["acme"]

[[team]]
key = "WEB"
repos = ["acme/web-app"]
finish = "auto"

[[team]]
key = "API"
repos = ["acme/api"]
finish = "auto"
"#,
        );
        let snap_exp2 = wait_for_snapshot(&mut rx, |s| {
            s.config
                .auto_exposure
                .as_ref()
                .is_some_and(|e| e.exposure_id == 2)
        })
        .await;
        let exp2 = snap_exp2.config.auto_exposure.clone().expect("exposure 2");
        assert_eq!(exp2.exposure_id, 2);

        // Acknowledging older exposure_id 1 MUST NOT silence exposure_id 2!
        let stale_ack = backend
            .dispatch(UserAction::AcknowledgeAutoExposure { exposure_id: 1 })
            .await
            .expect("dispatch stale ack");
        assert!(matches!(stale_ack, ActionOutcome::Stale { .. }));
        assert_eq!(
            rx.borrow()
                .config
                .auto_exposure
                .as_ref()
                .map(|e| e.exposure_id),
            Some(2)
        );

        // Acknowledging current exposure_id 2 clears it.
        let ok_ack = backend
            .dispatch(UserAction::AcknowledgeAutoExposure { exposure_id: 2 })
            .await
            .expect("dispatch ok ack");
        assert!(matches!(ok_ack, ActionOutcome::Accepted { .. }));
        assert!(rx.borrow().config.auto_exposure.is_none());

        // Reload 3: write invalid TOML -> reload_error appears while last valid teams stay active!
        write_test_config(
            dir.path(),
            "owners = [\"acme\"]\n[me]\nrespond_witin = \"8h\"\n",
        );
        let snap_err = wait_for_snapshot(&mut rx, |s| s.config.reload_error.is_some()).await;
        assert!(snap_err.config.reload_error.is_some());
        assert_eq!(snap_err.config.team_keys, vec!["WEB", "API"]);

        backend.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    #[allow(clippy::too_many_lines)]
    async fn live_backend_alerts_honor_quiet_hours_and_post_quiet_summary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(
            dir.path(),
            r#"
owners = ["acme"]

[alerts]
notify = true
sound = true
quiet = "18:00-08:30"
"#,
        );
        let store = SqliteStore::open(dir.path().join("alerts.db"))
            .await
            .expect("store");
        let night = ts("2026-03-18T21:00:00Z");

        let teammate_pr = sample_pr("acme/api#121", "API-408 Export history", "mina", night);
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: vec![OverviewItem {
                key: teammate_pr.key.clone(),
                title: teammate_pr.title.clone(),
                author: teammate_pr.author.clone(),
                author_is_bot: false,
                state: PrLifecycleState::Open,
                created_at: teammate_pr.created_at,
                updated_at: teammate_pr.updated_at,
                merged_at: None,
                base_branch: "main".to_owned(),
                default_branch: "main".to_owned(),
                head_sha: teammate_pr.head_sha.clone(),
                check_rollup_state: Some("SUCCESS".to_owned()),
                review_decision: None,
                review_count: 0,
                thread_count: 0,
                comment_count: 0,
            }],
            rate_limit: RateLimitInfo {
                cost: 1,
                remaining: 4_900,
                reset_at: None,
            },
        });
        reader.set_detail(teammate_pr);

        let host = Arc::new(RecordingHost::new(HostCapabilities {
            osc7501_supported: true,
            ..HostCapabilities::default()
        }));
        let clock = Arc::new(FakeClock::new(night));

        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader,
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            host.clone(),
            clock.clone(),
            TimeZone::UTC,
        );
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.initial_focused = false;
        cfg.auto_start_network_refresh = false;
        cfg.data_version_poll_interval = Duration::from_millis(100);

        let backend = LiveBackend::start(cfg).await.expect("start");
        let mut rx = backend.subscribe();

        // Trigger refresh during quiet hours (21:00 UTC) while unfocused -> deferred, zero emits!
        let _ = backend
            .dispatch(UserAction::Refresh { force_pr: None })
            .await
            .expect("refresh");
        assert!(rx.borrow().alerts.quiet_active);
        assert_eq!(rx.borrow().alerts.deferred_count, 1);
        assert_eq!(host.recorded_alerts(), Vec::new());

        // Move wall clock past quiet-hours end (08:30 UTC next day) -> post-quiet summary fires!
        clock.set_wall(ts("2026-03-19T08:30:00Z"));
        let _ = wait_for_snapshot(&mut rx, |s| {
            !s.alerts.quiet_active && s.alerts.last_alert.is_some()
        })
        .await;

        let recorded = host.recorded_alerts();
        assert_eq!(recorded.len(), 1);
        assert!(recorded[0].alert.from_quiet_summary);
        assert_eq!(recorded[0].alert.pr_keys, vec![key("acme/api#121")]);

        // Answer-question stale check & browser open.
        let stale_q = backend
            .dispatch(UserAction::AnswerQuestion {
                request: QuestionAnswerRequest {
                    question_id: "missing-q".to_owned(),
                    revision: 1,
                    session_id: "s-1".to_owned(),
                    answer: QuestionAnswer::Delegated,
                },
            })
            .await
            .expect("stale q");
        assert!(matches!(stale_q, ActionOutcome::Stale { .. }));

        let open_res = backend
            .dispatch(UserAction::OpenBrowser {
                pr_key: key("acme/api#121"),
            })
            .await
            .expect("open browser");
        assert!(matches!(open_res, ActionOutcome::FocusedExternal { .. }));
        assert_eq!(host.recorded_opened_prs(), vec![key("acme/api#121")]);

        backend.shutdown().await;
    }

    #[tokio::test]
    async fn live_backend_answer_question_accepts_once_then_rejects_stale() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(dir.path(), "owners = [\"acme\"]\n");
        let store = SqliteStore::open(dir.path().join("q.db"))
            .await
            .expect("store");
        let now = ts("2026-03-18T14:30:00Z");

        let q = QuestionRecord {
            id: "q-121".to_owned(),
            revision: 1,
            session_id: "sess-121".to_owned(),
            pr_key: key("acme/api#121"),
            state: QuestionState::Open,
            prompt: "Include archives?".to_owned(),
            context: None,
            options: vec![
                QuestionOption {
                    id: "opt-1".to_owned(),
                    label: "Leave them out".to_owned(),
                    explanation: None,
                    recommended: true,
                },
                QuestionOption {
                    id: "opt-2".to_owned(),
                    label: "Include them".to_owned(),
                    explanation: None,
                    recommended: false,
                },
            ],
            independent_work: None,
            answer: None,
            created_at: now,
        };
        store
            .upsert_question_replacing_open(q, now)
            .await
            .expect("insert q");

        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            Arc::new(FixtureReader::new(Viewer::new("jonas"))),
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(RecordingHost::default()),
            Arc::new(FakeClock::new(now)),
            TimeZone::UTC,
        );
        cfg.auto_start_network_refresh = false;
        let backend = LiveBackend::start(cfg).await.expect("start");

        let req = QuestionAnswerRequest {
            question_id: "q-121".to_owned(),
            revision: 1,
            session_id: "sess-121".to_owned(),
            answer: QuestionAnswer::Option {
                option_id: "opt-1".to_owned(),
            },
        };
        let first = backend
            .dispatch(UserAction::AnswerQuestion {
                request: req.clone(),
            })
            .await
            .expect("first answer");
        assert!(matches!(first, ActionOutcome::Accepted { .. }));

        let second = backend
            .dispatch(UserAction::AnswerQuestion { request: req })
            .await
            .expect("second answer");
        assert!(matches!(second, ActionOutcome::Stale { .. }));

        backend.shutdown().await;
    }

    #[tokio::test]
    async fn live_backend_shutdown_flushes_in_flight_question_answer() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(dir.path(), "owners = [\"acme\"]\n");
        let store = SqliteStore::open(dir.path().join("drain.db"))
            .await
            .expect("store");
        let now = ts("2026-03-18T14:30:00Z");

        let q = QuestionRecord {
            id: "q-drain".to_owned(),
            revision: 1,
            session_id: "sess-drain".to_owned(),
            pr_key: key("acme/api#121"),
            state: QuestionState::Open,
            prompt: "Flush on quit?".to_owned(),
            context: None,
            options: vec![
                QuestionOption {
                    id: "opt-1".to_owned(),
                    label: "Yes".to_owned(),
                    explanation: None,
                    recommended: true,
                },
                QuestionOption {
                    id: "opt-2".to_owned(),
                    label: "No".to_owned(),
                    explanation: None,
                    recommended: false,
                },
            ],
            independent_work: None,
            answer: None,
            created_at: now,
        };
        store
            .upsert_question_replacing_open(q, now)
            .await
            .expect("insert q");

        let mut cfg = LiveBackendConfig::new(
            store.clone(),
            ConfigReloader::load(&cfg_path).expect("reloader"),
            Arc::new(FixtureReader::new(Viewer::new("jonas"))),
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(RecordingHost::default()),
            Arc::new(FakeClock::new(now)),
            TimeZone::UTC,
        );
        cfg.auto_start_network_refresh = false;
        let backend = LiveBackend::start(cfg).await.expect("start");

        let req = QuestionAnswerRequest {
            question_id: "q-drain".to_owned(),
            revision: 1,
            session_id: "sess-drain".to_owned(),
            answer: QuestionAnswer::Option {
                option_id: "opt-1".to_owned(),
            },
        };
        let (dispatch_res, ()) = tokio::join!(
            backend.dispatch(UserAction::AnswerQuestion { request: req }),
            backend.shutdown(),
        );
        assert!(matches!(
            dispatch_res.expect("flushed"),
            ActionOutcome::Accepted { .. }
        ));
        let persisted = store
            .load_question("q-drain".to_owned())
            .await
            .expect("reload")
            .expect("exists");
        assert_eq!(persisted.state, QuestionState::Answered);
    }
}
