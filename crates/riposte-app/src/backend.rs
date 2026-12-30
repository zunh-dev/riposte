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
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use riposte_core::agent::{
    AgentProvider, AgentSessionState, FinishMode, HoldRecord, HoldState, HoldValidationError,
    HoldVerification, MergeMethod, QuestionRecord, Role, SessionSignal, StaleReason, WorkflowKind,
    is_valid_full_sha, resolve_session_signal,
};
use riposte_core::alert::{
    AlertEvent, CoalescedAlert, evaluate_alerts, extract_active_alerts, format_tab_title,
};
use riposte_core::board::{
    AttentionGroup, BoardContext, BoardItem, ClassifiedBoard, assign_team, classify_board,
};
use riposte_core::clean::clean_single_line;
use riposte_core::pull::{
    LandingOwner, PrEvent, PrEventKind, PrKey, PrLifecycleState, PullRequest, ReviewVerdict,
    Viewer, count_rounds, has_effective_approval, is_direct_merge_eligible, is_merge_ready,
    landing_owner, primary_role, should_clamp_default_finish_to_hold, viewer_can_land,
};
use riposte_core::version::ReleaseVersion;
pub use riposte_core::week::TrendDirection;
use riposte_core::week::{
    IsoWeek, WeekChartWindow, WeeklyMetricSeries, WeeklyMetrics, WorkingCalendar, WorkingSchedule,
    anchored_chart_window, is_report_reminder_due,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;
use tracing::debug;

use crate::agent::{
    AgentEnvProbe, AgentError, AttachOutcome, LaunchResolution, NativeAgentStatus,
    ProviderReadiness, ProviderReadinessState, RepoFolderDiagnostic, SessionHost, SessionTarget,
    StartSessionOutcome, StartSessionRequest, adapter_for, build_session_view_info,
    diagnose_repo_folder, focus_or_attach_session_by_id, probe_all_providers,
    probe_claude_native_status, probe_rex_live_blocks, resolve_next_launch,
    start_workflow_session_on, stop_session_by_id,
};
use crate::config::{
    AlertsConfig, AutoExposure, Config, ConfigDiagnostic, ConfigError, ConfigReloader,
    DEFAULT_REFRESH_FOCUSED_SECS, DEFAULT_REFRESH_UNFOCUSED_SECS, DEFAULT_RELOAD_POLL_INTERVAL,
    Keymap, ReloadOutcome, RepoConfig, WatchConfig,
};
use crate::flows::{
    BudgetedPrDetail, FlowError, HoldReadObservation, HoldReadResult, HoldVerificationTracker,
    fetch_and_verify_hold_revision_with_maintainers, fetch_pr_detail_for_merge_verification,
    fetch_pr_detail_for_workflow, resolve_viewer_budgeted, verify_hold_revision_with_maintainers,
};
use crate::github::{
    BackfillOutcome, BackfillPrHistoryResponse, BackfillResponse, BackfillSearchPageRequest,
    DetailResponse, EventStreamSupport, GitHubError, GitHubReader, OverviewResponse,
    RecentPrsResponse, RefreshCadence, RefreshEngine, RefreshOutcome, RefreshTrigger,
    ViewerResponse, run_historical_backfill,
};
use crate::host::{HostCapabilities, HostError, TerminalHost};
use crate::merge::{GhCliMerger, GitHubMerger, MergeError};
use crate::program::{BoxFuture, Clock, ProgramRunner, ProgramSpec};
use crate::report::{
    ReportError, SavedReport, build_weekly_report_facts, compute_weekly_metrics_from_store,
    generate_weekly_report, open_saved_report, open_saved_report_with_env, resolve_reports_dir,
    save_weekly_report_local,
};
use crate::store::{
    HoldDecision, HoldDecisionOutcome, HoldDecisionRejection, HoldDecisionRequest,
    QuestionAnswerOutcome, QuestionAnswerRejection, QuestionAnswerRequest, RefreshMetadata,
    StoreError, StoreHandle, StoredSession,
};

/// Default cross-process SQLite `PRAGMA data_version` polling interval (`500 ms`).
pub const DEFAULT_DATA_VERSION_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Default periodic live session liveness polling interval (`30 s`).
pub const DEFAULT_LIVENESS_POLL_INTERVAL: Duration = Duration::from_secs(30);

/// Minimum elapsed seconds between two consecutive complete Rex inventories confirming a block
/// disappearance (`30 s`).
const REX_DISAPPEARANCE_CONFIRM_SECS: i64 = 30;

const fn default_true() -> bool {
    true
}

const fn default_refresh_focused_secs() -> u64 {
    DEFAULT_REFRESH_FOCUSED_SECS
}

const fn default_refresh_unfocused_secs() -> u64 {
    DEFAULT_REFRESH_UNFOCUSED_SECS
}

/// Maximum permitted `PRAGMA data_version` polling interval enforcing `<= 500 ms` responsiveness.
pub const MAX_DATA_VERSION_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Default graceful shutdown drain timeout for flushing in-flight decisions (`2 s`).
pub const DEFAULT_SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

const BACKEND_COMMAND_CHANNEL_CAPACITY: usize = 64;

/// Type alias matching the `docs/design.md#backend-handoff` inventory name.
pub type NextLaunchResolution = LaunchResolution;

/// Type alias for [`LiveBackendConfig`] options controlling live actor behavior.
pub type LiveBackendOptions = LiveBackendConfig;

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
#[allow(clippy::struct_excessive_bools)]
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
    /// Whether repository owner is included in new agent tab names (`[look].agent_tab_owner`).
    #[serde(default = "default_true")]
    pub agent_tab_owner: bool,
    /// Whether automatic 24-hour desktop release checks are enabled (`[updates].check`).
    #[serde(default = "default_true")]
    pub updates_check: bool,
    /// Steady-state refresh interval in seconds while focused (`[refresh].focused`).
    #[serde(default = "default_refresh_focused_secs")]
    pub refresh_focused_secs: u64,
    /// Steady-state refresh interval in seconds while unfocused (`[refresh].unfocused`).
    #[serde(default = "default_refresh_unfocused_secs")]
    pub refresh_unfocused_secs: u64,
    /// Watch polling and burst-settling configuration (`[watch]`).
    #[serde(default)]
    pub watch: WatchConfig,
    /// Notification and alert preferences (`[alerts]`).
    #[serde(default)]
    pub alerts: AlertsConfig,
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
    /// Returns the case-insensitively deduplicated `[[repo]].name` entries marked
    /// `maintainer = true`, preserving configuration order.
    pub fn maintainer_repos(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for repo in &self.repo_mappings {
            if repo.maintainer && seen.insert(repo.name.to_ascii_lowercase()) {
                out.push(repo.name.clone());
            }
        }
        out
    }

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
            agent_tab_owner: config.look.agent_tab_owner,
            updates_check: config.updates.check,
            refresh_focused_secs: config.refresh.focused_secs,
            refresh_unfocused_secs: config.refresh.unfocused_secs,
            watch: config.watch,
            alerts: config.alerts,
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

/// Maximum number of recent claimed PR alert events retained on [`AlertsSnapshot::alert_feed`].
///
/// Kept above the 50-item desktop Notification Center history capacity so a single refresh can
/// surface a full window of alerts without dropping entries before publication.
const MAX_SNAPSHOT_ALERT_FEED: usize = 64;

/// One sequence-numbered alert event observed by the backend for synchronized in-app display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertFeedItem {
    /// Strictly monotonic backend alert sequence number.
    pub seq: u64,
    /// Monotonic backend claim batch identifier correlating OS delivery and in-app feed entries.
    #[serde(default)]
    pub batch_id: u64,
    /// Sanitized alert event that triggered this entry.
    pub event: AlertEvent,
    /// Host timestamp when Riposte discovered and claimed this alert event.
    pub recorded_at: Timestamp,
}

/// Explicit summary emitted when a single refresh claims more distinct PRs than fit in
/// [`MAX_SNAPSHOT_ALERT_FEED`], ensuring lower-priority overflow is surfaced rather than dropped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertFeedOverflow {
    /// Monotonic claim batch identifier of the overflowing refresh.
    pub batch_id: u64,
    /// Number of lower-priority PR alerts omitted beyond the retained highest-priority entries.
    pub omitted_count: usize,
    /// Host timestamp when the overflowing batch was claimed.
    pub recorded_at: Timestamp,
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
    /// Bounded monotonic feed of newly claimed PR alert events (both focused and unfocused).
    #[serde(default)]
    pub alert_feed: Vec<AlertFeedItem>,
    /// Explicit overflow summary when a single batch exceeds [`MAX_SNAPSHOT_ALERT_FEED`].
    #[serde(default)]
    pub alert_feed_overflow: Option<AlertFeedOverflow>,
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

impl From<&WeeklyMetricSeries> for MetricSeriesSnapshot {
    fn from(s: &WeeklyMetricSeries) -> Self {
        Self {
            samples: s.samples,
            latest_display: s.latest_display.clone(),
            sample_size: s.sample_size,
            median_display: s.median_display.clone(),
            trend: s.trend,
        }
    }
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

/// Anchored 8-week bar chart window for interactive Week browsing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeekChartSnapshot {
    /// Ordered 8 ISO week identifiers (`"YYYY-WNN"`) shown by the chart bars, oldest to newest.
    pub weeks: [String; 8],
    /// Index (`0..8`) of the selected week inside `weeks`.
    pub selected_index: usize,
    /// Merged PR counts for each week in `weeks`.
    pub merged: [Option<u64>; 8],
    /// Median ready-to-merged working seconds for each week in `weeks`.
    pub ready_to_merged: [Option<u64>; 8],
    /// Median first-human-review working seconds for each week in `weeks`.
    pub first_human_review: [Option<u64>; 8],
    /// Median review rounds (in tenths) for each week in `weeks`.
    pub rounds: [Option<u64>; 8],
    /// Reviews given counts for each week in `weeks`.
    pub reviews_given: [Option<u64>; 8],
    /// Median direct review-request response working seconds for each week in `weeks`.
    pub review_response: [Option<u64>; 8],
}

impl Default for WeekChartSnapshot {
    fn default() -> Self {
        Self {
            weeks: std::array::from_fn(|_| String::new()),
            selected_index: 7,
            merged: [None; 8],
            ready_to_merged: [None; 8],
            first_human_review: [None; 8],
            rounds: [None; 8],
            reviews_given: [None; 8],
            review_response: [None; 8],
        }
    }
}

impl From<&WeekChartWindow> for WeekChartSnapshot {
    fn from(chart: &WeekChartWindow) -> Self {
        Self {
            weeks: chart.weeks.map(|w| w.to_string()),
            selected_index: chart.selected_index,
            merged: chart.merged,
            ready_to_merged: chart.ready_to_merged,
            first_human_review: chart.first_human_review,
            rounds: chart.rounds,
            reviews_given: chart.reviews_given,
            review_response: chart.review_response,
        }
    }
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
    /// Anchored 8-week bar chart window (`weeks`, `selected_index`, and per-metric bar values).
    #[serde(default)]
    pub chart: WeekChartSnapshot,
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
    /// Builds a [`WeekSnapshot`] directly from pure [`WeeklyMetrics`] and the current
    /// [`BackfillState`].
    pub fn from_metrics(metrics: &WeeklyMetrics, backfill_state: BackfillState) -> Self {
        Self {
            iso_week: metrics.selected_week.to_string(),
            date_range_label: metrics.date_range_label.clone(),
            has_previous_week: metrics.has_previous_week,
            has_next_week: metrics.has_next_week,
            backfill_state,
            team_merged_counts: metrics.team_merged_counts.clone(),
            merged_series: MetricSeriesSnapshot::from(&metrics.merged_series),
            ready_to_merged_series: MetricSeriesSnapshot::from(&metrics.ready_to_merged_series),
            first_human_review_series: MetricSeriesSnapshot::from(
                &metrics.first_human_review_series,
            ),
            rounds_series: MetricSeriesSnapshot::from(&metrics.rounds_series),
            reviews_given_series: MetricSeriesSnapshot::from(&metrics.reviews_given_series),
            review_response_series: MetricSeriesSnapshot::from(&metrics.review_response_series),
            chart: WeekChartSnapshot::from(&metrics.chart),
            handled_rounds: metrics.handled_rounds,
            total_rounds: metrics.total_rounds,
            handled_prs: metrics.handled_prs,
            total_prs: metrics.total_prs,
            interventions: metrics.interventions,
            provider_shares: metrics
                .provider_shares
                .iter()
                .map(|p| ProviderWeekShare {
                    provider: p.provider,
                    rounds: p.rounds,
                    distinct_prs: p.distinct_prs,
                })
                .collect(),
            stuck: metrics
                .stuck
                .iter()
                .map(|s| StuckPrSnapshot {
                    pr_key: s.pr_key.clone(),
                    title: s.title.clone(),
                    idle_secs: s.idle_secs,
                    waiting_summary: s.waiting_summary.clone(),
                })
                .collect(),
        }
    }

    /// Creates an empty baseline week snapshot for `iso_week`.
    pub fn empty_for(iso_week: String, date_range_label: String, team_keys: &[String]) -> Self {
        let chart = IsoWeek::parse(&iso_week).map_or_else(
            |_| WeekChartSnapshot::default(),
            |wk| WeekChartSnapshot {
                weeks: wk.rolling_eight_weeks().map(|w| w.to_string()),
                ..WeekChartSnapshot::default()
            },
        );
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
            chart,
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

    /// Convenience view of open active items (`Needs you`, `Delegated`, `Waiting`) in board order.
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

/// Explicitly user-confirmed, commit-pinned direct merge request for an idle author-owned PR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectMergeRequest {
    /// Validated pull request identifier.
    pub pr_key: PrKey,
    /// Exact 40-character lowercase hexadecimal head commit SHA displayed to the user.
    pub head_sha: String,
    /// Target base branch displayed to the user.
    pub base_branch: String,
    /// Chosen merge method (`None` only when targeting a branch requiring a merge queue).
    pub method: Option<MergeMethod>,
}

/// Frontend-agnostic user intents targeting stable identities (never row indices).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserAction {
    /// Trigger an immediate refresh (full board or targeted single pull request).
    Refresh {
        /// Optional specific pull request to refresh immediately.
        force_pr: Option<PrKey>,
    },
    /// Re-probe coding agent binaries, authentication, and installed skill versions without
    /// querying GitHub.
    RefreshProviderReadiness,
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
    /// Close a desktop terminal. An attachment to another host never owns its session.
    EmbeddedClosed {
        /// Exact identity returned in the interactive handoff.
        target: SessionTarget,
        /// A failed spawn or unrequested exit should leave a recovery hint.
        unexpected: bool,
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
    /// Open a pull request commit in the user's browser exclusively via
    /// `PrKey::github_commit_url()`.
    OpenCommit {
        /// Validated pull request identifier.
        pr_key: PrKey,
        /// Commit SHA validated before constructing the GitHub commit URL.
        sha: String,
    },
    /// Open a Riposte release page in the user's browser exclusively via
    /// `ReleaseVersion::github_release_url()`.
    OpenRelease {
        /// Validated release version.
        version: ReleaseVersion,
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
    /// Execute an explicitly confirmed, commit-pinned direct `gh pr merge` for an idle ready
    /// author-owned pull request.
    MergePullRequest {
        /// Verified commit-pinned merge target and strategy.
        request: DirectMergeRequest,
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

/// Frontend-agnostic backend boundary shared by `riposte-tui`, CLI commands, and the desktop Inbox.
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

    /// Opens the current configuration on a blocking worker.
    ///
    /// # Errors
    /// Returns a diagnostic if editing is unsupported or the file cannot be read safely.
    fn open_settings(&self) -> Result<crate::settings::SettingsDocument, String> {
        Err("Settings unavailable".into())
    }

    /// Commits an explicit edit on a blocking worker.
    ///
    /// # Errors
    /// Refuses invalid, stale or unsupported edits.
    fn save_settings(
        &self,
        _original: &crate::settings::SettingsDocument,
        _text: &str,
    ) -> Result<(), String> {
        Err("Settings unavailable".into())
    }

    /// Returns a saved in-memory draft for hosts without files. Live reports
    /// stay on disk and use the validated `OpenReport` action exclusively.
    fn report_preview(&self, _iso_week: &str) -> Option<String> {
        None
    }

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
    /// Guarded direct merge executor (`GhCliMerger` or test stub).
    pub merger: Arc<dyn GitHubMerger>,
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
    /// Periodic live session liveness polling interval (defaults to `30 s`).
    pub liveness_poll_interval: Duration,
    /// Whether live session liveness polling runs at startup and periodically (`true` for
    /// interactive dashboard sessions, `false` for one-shot CLI reads).
    pub liveness_polling_enabled: bool,
    /// Whether to run periodic and initial background GitHub refreshes automatically.
    pub auto_start_network_refresh: bool,
    /// Whether this backend evaluates, claims, prunes, and dispatches alerts (`true` for
    /// interactive dashboard sessions, `false` for one-shot CLI reads like `riposte list`).
    pub alerts_enabled: bool,
    /// Whether this backend emits terminal escape sequences (`OSC 0` tab titles and `OSC 7577`
    /// resume/clear) (`true` for interactive dashboard sessions, `false` for one-shot CLI reads).
    pub emit_terminal_escapes: bool,
    /// Host for new workflow launches. Defaults to the CLI/TUI routing policy.
    pub session_host: SessionHost,
    /// Maximum drain wait during [`UiBackend::shutdown`] (defaults to `2 s`).
    pub shutdown_flush_timeout: Duration,
    /// Optional explicit reports directory override (defaults to `$XDG_DATA_HOME/riposte/reports`).
    pub reports_dir: Option<PathBuf>,
    #[cfg(test)]
    report_phase2_entered: Option<Arc<tokio::sync::Notify>>,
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
            .field("alerts_enabled", &self.alerts_enabled)
            .field("session_host", &self.session_host)
            .field("emit_terminal_escapes", &self.emit_terminal_escapes)
            .field("shutdown_flush_timeout", &self.shutdown_flush_timeout)
            .finish_non_exhaustive()
    }
}

impl LiveBackendConfig {
    /// Constructs a [`LiveBackendConfig`] with standard production defaults (`500 ms` SQLite
    /// change polling, `500 ms` config reload polling, `2 s` shutdown drain, focused startup,
    /// alerts and terminal escapes enabled).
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
        let merger = Arc::new(GhCliMerger::new(runner.clone()));
        Self {
            store,
            config_reloader,
            reader,
            merger,
            runner,
            agent_env,
            host,
            clock,
            time_zone,
            initial_viewer: Viewer::new(String::new()),
            initial_focused: true,
            data_version_poll_interval: DEFAULT_DATA_VERSION_POLL_INTERVAL,
            config_poll_interval: DEFAULT_RELOAD_POLL_INTERVAL,
            liveness_poll_interval: DEFAULT_LIVENESS_POLL_INTERVAL,
            liveness_polling_enabled: true,
            auto_start_network_refresh: true,
            alerts_enabled: true,
            emit_terminal_escapes: true,
            session_host: SessionHost::System,
            shutdown_flush_timeout: DEFAULT_SHUTDOWN_FLUSH_TIMEOUT,
            reports_dir: None,
            #[cfg(test)]
            report_phase2_entered: None,
        }
    }
}

/// Restores a persisted [`Viewer`] from cached [`RefreshMetadata`] whenever the explicit initial
/// viewer login is empty, while preserving any explicitly provided viewer login or team overrides.
pub fn restore_viewer_from_metadata(explicit: &Viewer, meta: &RefreshMetadata) -> Viewer {
    let explicit_login = clean_single_line(&explicit.login);
    if !explicit_login.is_empty() {
        let mut teams: Vec<String> = Vec::new();
        for team in &explicit.teams {
            let cleaned = clean_single_line(team);
            if !cleaned.is_empty()
                && !teams
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(&cleaned))
            {
                teams.push(cleaned);
            }
        }
        if teams.is_empty()
            && meta.viewer_login.as_deref().is_some_and(|cached| {
                clean_single_line(cached).eq_ignore_ascii_case(&explicit_login)
            })
        {
            for team in &meta.viewer_teams {
                let cleaned = clean_single_line(team);
                if !cleaned.is_empty()
                    && !teams
                        .iter()
                        .any(|existing| existing.eq_ignore_ascii_case(&cleaned))
                {
                    teams.push(cleaned);
                }
            }
        }
        return Viewer::with_teams(explicit_login, teams);
    }

    if let Some(mut cached) = meta.cached_viewer() {
        for team in &explicit.teams {
            let cleaned = clean_single_line(team);
            if !cleaned.is_empty() && !cached.is_in_team(&cleaned) {
                cached.teams.push(cleaned);
            }
        }
        return cached;
    }

    explicit.clone()
}

/// Live actor-backed [`UiBackend`] integrating SQLite WAL, read-only GitHub refresh, automatic
/// hold verification, live config reload, multi-agent adapters, and single-channel alert routing.
#[derive(Clone)]
pub struct LiveBackend {
    config_path: std::path::PathBuf,
    snapshot_rx: watch::Receiver<Arc<DashboardSnapshot>>,
    cmd_tx: mpsc::Sender<ActorCommand>,
    shutting_down: Arc<AtomicBool>,
    network_cancel: CancellationToken,
    actor_cancel: CancellationToken,
    actor_join: Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    in_flight_report_task: Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    in_flight_direct_merge_tasks:
        Arc<tokio::sync::Mutex<BTreeMap<u64, tokio::task::JoinHandle<()>>>>,
    host: Arc<dyn TerminalHost>,
    emit_terminal_escapes: bool,
    resume_cleared: Arc<AtomicBool>,
    shutdown_flush_timeout: Duration,
}

impl fmt::Debug for LiveBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveBackend")
            .field("generation", &self.snapshot_rx.borrow().generation)
            .field("emit_terminal_escapes", &self.emit_terminal_escapes)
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

struct RefreshWaiter {
    action_id: u64,
    reply: oneshot::Sender<Result<ActionOutcome, BackendError>>,
}

struct ForcePrWaiter {
    action_id: u64,
    reply: oneshot::Sender<Result<ActionOutcome, BackendError>>,
}

struct DirectMergeWaiter {
    action_id: u64,
    reply: oneshot::Sender<Result<ActionOutcome, BackendError>>,
}

struct ReportWriteWaiter {
    action_id: u64,
    reply: oneshot::Sender<Result<ActionOutcome, BackendError>>,
}

enum ActorEvent {
    Readiness {
        readiness: Box<[ProviderReadiness; 4]>,
    },
    Refresh {
        engine: Box<RefreshEngine<DynReader, DynClock>>,
        resolved_viewer: Option<Viewer>,
        signed_out_from_viewer: bool,
        result: Result<RefreshOutcome, GitHubError>,
        probed_readiness: Option<Box<[ProviderReadiness; 4]>>,
        next_delay_override: Option<Duration>,
    },
    ForcePr {
        request_id: u64,
        verified_hold_key: Option<(String, u64)>,
        verified_hold_terminal: bool,
        signed_out: bool,
        result: Result<ActionOutcome, BackendError>,
    },
    DirectMerge {
        request_id: u64,
        pr_key: PrKey,
        signed_out: bool,
        result: Result<ActionOutcome, BackendError>,
    },
    HoldVerification {
        hold_id: String,
        revision: u64,
        result: Box<Result<crate::flows::HoldVerificationOutcome, FlowError>>,
    },
    Backfill {
        result: Result<BackfillOutcome, GitHubError>,
    },
    ReportWritten {
        iso_week: IsoWeek,
        result: Result<SavedReport, ReportError>,
    },
    LivenessProbeResult {
        rex_blocks: Option<BTreeSet<String>>,
        claude_statuses: Option<Vec<NativeAgentStatus>>,
        observed_at: Timestamp,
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
        configured_repos: &'a [String],
        maintainer_repos: &'a [String],
    ) -> BoxFuture<'a, Result<OverviewResponse, GitHubError>> {
        self.0
            .fetch_overview(owners, update_bots, configured_repos, maintainer_repos)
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

    fn fetch_backfill_prs_page<'a>(
        &'a self,
        owner: &'a str,
        since_date: &'a str,
        page: &'a BackfillSearchPageRequest,
    ) -> BoxFuture<'a, Result<BackfillResponse, GitHubError>> {
        self.0.fetch_backfill_prs_page(owner, since_date, page)
    }

    fn fetch_backfill_pr_history<'a>(
        &'a self,
        key: &'a PrKey,
        reviews_after: Option<&'a str>,
        timeline_after: Option<&'a str>,
    ) -> BoxFuture<'a, Result<BackfillPrHistoryResponse, GitHubError>> {
        self.0
            .fetch_backfill_pr_history(key, reviews_after, timeline_after)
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
    #[allow(clippy::too_many_lines)]
    pub async fn start(cfg: LiveBackendConfig) -> Result<Self, BackendError> {
        let config_path = cfg.config_reloader.path().to_owned();
        let data_poll = cfg
            .data_version_poll_interval
            .clamp(Duration::from_millis(10), MAX_DATA_VERSION_POLL_INTERVAL);
        let config_poll = cfg
            .config_poll_interval
            .clamp(Duration::from_millis(50), Duration::from_secs(1));
        let liveness_poll = cfg.liveness_poll_interval.max(Duration::from_millis(10));
        let liveness_polling_enabled = cfg.liveness_polling_enabled;
        let shutdown_flush_timeout = cfg.shutdown_flush_timeout;
        let emit_terminal_escapes = cfg.emit_terminal_escapes;
        let host_handle = cfg.host.clone();

        let initial_refresh = cfg.config_reloader.active_config().refresh;
        let mut refresh_engine = RefreshEngine::new(
            DynReader(cfg.reader.clone()),
            cfg.store.clone(),
            DynClock(cfg.clock.clone()),
        );
        refresh_engine.set_cadence(RefreshCadence {
            focused: initial_refresh.focused_duration(),
            unfocused: initial_refresh.unfocused_duration(),
        });
        let initial_scheduled_delay = if cfg.initial_focused {
            initial_refresh.focused_duration()
        } else {
            initial_refresh.unfocused_duration()
        };

        let initial_data_version = cfg.store.data_version().await?;
        let initial_meta = cfg.store.load_refresh_metadata().await?;
        let initial_viewer = restore_viewer_from_metadata(&cfg.initial_viewer, &initial_meta);
        let now = cfg.clock.now();
        let initial_iso_week = IsoWeek::from_timestamp_in_tz(now, &cfg.time_zone);
        let initial_readiness = baseline_provider_readiness(cfg.agent_env.as_ref());

        // Emit signed OSC 7577 resume metadata on interactive dashboard startup when enabled.
        if emit_terminal_escapes {
            let argv: Vec<String> = {
                let raw: Vec<String> = std::env::args().collect();
                if raw.is_empty() {
                    vec!["riposte".to_owned()]
                } else {
                    raw
                }
            };
            let cwd = std::env::current_dir().ok();
            let _ = host_handle.emit_resume(std::process::id(), &argv, cwd.as_deref());
        }

        let network_cancel = CancellationToken::new();
        let actor_cancel = CancellationToken::new();
        let in_flight_report_task: Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>> =
            Arc::new(tokio::sync::Mutex::new(None));
        let in_flight_direct_merge_tasks: Arc<
            tokio::sync::Mutex<BTreeMap<u64, tokio::task::JoinHandle<()>>>,
        > = Arc::new(tokio::sync::Mutex::new(BTreeMap::new()));

        // Spawn a dedicated FIFO background alert dispatcher gated on `network_cancel` so slow
        // native notification / audio subprocesses (up to 5 s each) NEVER block actor polling,
        // queued decisions, or the 2 s shutdown budget, while preserving sequential single-channel
        // delivery.
        let (alert_tx, mut alert_rx) =
            mpsc::channel::<(CoalescedAlert, riposte_core::alert::AlertConfig)>(64);
        let alert_host = host_handle.clone();
        let alert_cancel = network_cancel.child_token();
        tokio::spawn(async move {
            loop {
                let item = tokio::select! {
                    biased;
                    () = alert_cancel.cancelled() => break,
                    maybe = alert_rx.recv() => match maybe {
                        Some(item) => item,
                        None => break,
                    },
                };
                let (alert, alert_cfg) = item;
                tokio::select! {
                    biased;
                    () = alert_cancel.cancelled() => break,
                    res = alert_host.dispatch_alert(&alert, alert_cfg) => {
                        if let Err(err) = res {
                            debug!(error = %err, "alert host dispatch failed");
                        }
                    }
                }
            }
        });

        let mut actor = LiveActor {
            store: cfg.store,
            config_reloader: cfg.config_reloader,
            reader: cfg.reader,
            merger: cfg.merger,
            runner: cfg.runner,
            agent_env: cfg.agent_env,
            host: cfg.host,
            clock: cfg.clock,
            time_zone: cfg.time_zone,
            refresh_engine: Some(refresh_engine),
            refresh_gate: Arc::new(tokio::sync::Mutex::new(())),
            hold_tracker: Arc::new(HoldVerificationTracker::new()),
            explicit_viewer: cfg.initial_viewer,
            viewer: initial_viewer,
            focused: cfg.initial_focused,
            generation: 0,
            next_action_id: 1,
            pending_action_id: None,
            last_outcome: None,
            // Reflect the immediate startup refresh in generation 1 so cold-start frontends render
            // loading feedback instead of flashing an idle refresh prompt before the actor starts it.
            refreshing: cfg.auto_start_network_refresh,
            signed_out: false,
            rate_limited: false,
            provider_readiness: initial_readiness,
            deferred_alerts: Vec::new(),
            last_alert: None,
            next_alert_feed_seq: 1,
            next_alert_batch_id: 1,
            alert_feed: Vec::new(),
            alert_feed_overflow: None,
            startup_alerts_seeded: false,
            last_quiet_active: false,
            last_tab_title: None,
            selected_iso_week: initial_iso_week,
            reports_dir: cfg.reports_dir,
            backfill_state: BackfillState::Idle,
            backfill_in_flight: false,
            pending_backfill_week: None,
            writing_report_week: None,
            failed_report_week: None,
            cleared_reminder_weeks: BTreeSet::new(),
            pending_report_waiter: None,
            in_flight_report_task: in_flight_report_task.clone(),
            #[cfg(test)]
            report_phase2_entered: cfg.report_phase2_entered,
            last_data_version: initial_data_version,
            verified_hold_revisions: BTreeSet::new(),
            in_flight_hold_verifications: BTreeMap::new(),
            hold_retry_after: BTreeMap::new(),
            pending_refresh_waiters: Vec::new(),
            next_force_pr_request_id: 1,
            pending_force_pr_waiters: BTreeMap::new(),
            next_direct_merge_request_id: 1,
            pending_direct_merges: BTreeMap::new(),
            in_flight_direct_merge_prs: BTreeSet::new(),
            in_flight_direct_merge_tasks: in_flight_direct_merge_tasks.clone(),
            alert_tx,
            network_cancel: network_cancel.clone(),
            alerts_enabled: cfg.alerts_enabled,
            emit_terminal_escapes,
            session_host: cfg.session_host,
            embedded: BTreeMap::new(),
            auto_start_network_refresh: cfg.auto_start_network_refresh,
            liveness_polling_enabled,
            liveness_probe_in_flight: false,
            rex_missing_first_seen: BTreeMap::new(),
            next_scheduled_delay: initial_scheduled_delay,
            last_rate_limit_remaining: initial_meta.rate_limit_remaining,
            scheduled_deadline: None,
        };

        // Immediately build generation 1 from SQLite cache with ZERO network calls.
        let initial_snapshot = actor.rebuild_and_evaluate_alerts(false, None).await?;
        let (snapshot_tx, snapshot_rx) = watch::channel(Arc::new(initial_snapshot));
        let (cmd_tx, cmd_rx) = mpsc::channel(BACKEND_COMMAND_CHANNEL_CAPACITY);

        let actor_cancel_clone = actor_cancel.clone();
        let actor_join = tokio::spawn(async move {
            actor
                .run(
                    snapshot_tx,
                    cmd_rx,
                    actor_cancel_clone,
                    data_poll,
                    config_poll,
                    liveness_poll,
                )
                .await;
        });

        Ok(Self {
            config_path,
            snapshot_rx,
            cmd_tx,
            shutting_down: Arc::new(AtomicBool::new(false)),
            network_cancel,
            actor_cancel,
            actor_join: Arc::new(tokio::sync::Mutex::new(Some(actor_join))),
            in_flight_report_task,
            in_flight_direct_merge_tasks,
            host: host_handle,
            emit_terminal_escapes,
            resume_cleared: Arc::new(AtomicBool::new(false)),
            shutdown_flush_timeout,
        })
    }
}

impl UiBackend for LiveBackend {
    fn open_settings(&self) -> Result<crate::settings::SettingsDocument, String> {
        crate::settings::SettingsDocument::open(&self.config_path)
    }

    fn save_settings(
        &self,
        original: &crate::settings::SettingsDocument,
        text: &str,
    ) -> Result<(), String> {
        original.save(&self.config_path, text)
    }

    fn subscribe(&self) -> watch::Receiver<Arc<DashboardSnapshot>> {
        self.snapshot_rx.clone()
    }

    fn dispatch(&self, action: UserAction) -> BoxFuture<'_, Result<ActionOutcome, BackendError>> {
        Box::pin(async move {
            if self.shutting_down.load(Ordering::Acquire) || self.actor_cancel.is_cancelled() {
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
            if self.shutting_down.load(Ordering::Acquire) || self.actor_cancel.is_cancelled() {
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
            self.shutting_down.store(true, Ordering::Release);
            // Cancel all background network tasks immediately so stalled GitHub reads never
            // delay local SQLite command draining or actor exit.
            self.network_cancel.cancel();

            let shutdown_seq = async {
                let (reply_tx, reply_rx) = oneshot::channel();
                if self
                    .cmd_tx
                    .send(ActorCommand::Shutdown { reply: reply_tx })
                    .await
                    .is_ok()
                {
                    let _ = reply_rx.await;
                }
                let handle = self.actor_join.lock().await.take();
                if let Some(join_handle) = handle {
                    let _ = join_handle.await;
                }
            };

            let _ = tokio::time::timeout(self.shutdown_flush_timeout, shutdown_seq).await;
            self.actor_cancel.cancel();

            // Always drain any already-started shielded report persistence OUTSIDE the bounded 2 s
            // network shutdown timeout: Phase 1 (generation/network) is already cancelled by
            // `network_cancel.cancel()` and exits immediately, while Phase 2 (atomic local file
            // write + SQLite `upsert_report`) MUST finish before `shutdown()` returns so runtime
            // teardown can never abandon a half-committed report save.
            let report_handle = self.in_flight_report_task.lock().await.take();
            if let Some(handle) = report_handle {
                let _ = handle.await;
            }

            // Also drain any already-started direct merges outside the bounded shutdown timeout:
            // pre-flight verification and post-merge refresh already honor `network_cancel`, while
            // an in-flight `gh pr merge` subprocess finishes cleanly instead of being torn down
            // mid-HTTP request.
            let merge_handles: Vec<tokio::task::JoinHandle<()>> = {
                let mut tasks = self.in_flight_direct_merge_tasks.lock().await;
                std::mem::take(&mut *tasks).into_values().collect()
            };
            for handle in merge_handles {
                let _ = handle.await;
            }

            if self.emit_terminal_escapes && !self.resume_cleared.swap(true, Ordering::AcqRel) {
                let _ = self.host.clear_resume();
            }
        })
    }
}

#[allow(clippy::struct_excessive_bools)]
struct LiveActor {
    store: StoreHandle,
    config_reloader: ConfigReloader,
    reader: Arc<dyn GitHubReader>,
    merger: Arc<dyn GitHubMerger>,
    runner: Arc<dyn ProgramRunner>,
    agent_env: Arc<dyn AgentEnvProbe>,
    host: Arc<dyn TerminalHost>,
    clock: Arc<dyn Clock>,
    time_zone: TimeZone,
    refresh_engine: Option<RefreshEngine<DynReader, DynClock>>,
    refresh_gate: Arc<tokio::sync::Mutex<()>>,
    hold_tracker: Arc<HoldVerificationTracker>,
    explicit_viewer: Viewer,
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
    next_alert_feed_seq: u64,
    next_alert_batch_id: u64,
    alert_feed: Vec<AlertFeedItem>,
    alert_feed_overflow: Option<AlertFeedOverflow>,
    startup_alerts_seeded: bool,
    last_quiet_active: bool,
    last_tab_title: Option<(usize, bool)>,
    selected_iso_week: IsoWeek,
    reports_dir: Option<PathBuf>,
    backfill_state: BackfillState,
    backfill_in_flight: bool,
    pending_backfill_week: Option<IsoWeek>,
    writing_report_week: Option<IsoWeek>,
    failed_report_week: Option<(IsoWeek, String)>,
    cleared_reminder_weeks: BTreeSet<IsoWeek>,
    pending_report_waiter: Option<ReportWriteWaiter>,
    in_flight_report_task: Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    #[cfg(test)]
    report_phase2_entered: Option<Arc<tokio::sync::Notify>>,
    last_data_version: u64,
    verified_hold_revisions: BTreeSet<(String, u64)>,
    in_flight_hold_verifications: BTreeMap<String, (u64, CancellationToken)>,
    hold_retry_after: BTreeMap<(String, u64), tokio::time::Instant>,
    pending_refresh_waiters: Vec<RefreshWaiter>,
    next_force_pr_request_id: u64,
    pending_force_pr_waiters: BTreeMap<u64, ForcePrWaiter>,
    next_direct_merge_request_id: u64,
    pending_direct_merges: BTreeMap<u64, DirectMergeWaiter>,
    in_flight_direct_merge_prs: BTreeSet<PrKey>,
    in_flight_direct_merge_tasks:
        Arc<tokio::sync::Mutex<BTreeMap<u64, tokio::task::JoinHandle<()>>>>,
    alert_tx: mpsc::Sender<(CoalescedAlert, riposte_core::alert::AlertConfig)>,
    network_cancel: CancellationToken,
    alerts_enabled: bool,
    emit_terminal_escapes: bool,
    session_host: SessionHost,
    embedded: BTreeMap<String, PrKey>,
    auto_start_network_refresh: bool,
    liveness_polling_enabled: bool,
    liveness_probe_in_flight: bool,
    rex_missing_first_seen: BTreeMap<String, (Timestamp, Option<Timestamp>)>,
    next_scheduled_delay: Duration,
    last_rate_limit_remaining: Option<u32>,
    scheduled_deadline: Option<tokio::time::Instant>,
}

impl LiveActor {
    /// Records one claim batch into [`Self::alert_feed`], keeping the highest-priority event per
    /// PR and never draining higher-priority entries from the front of an oversized batch.
    fn record_alert_feed_events(&mut self, events: &[AlertEvent], now: Timestamp) -> u64 {
        let batch_id = self.next_alert_batch_id;
        self.next_alert_batch_id = self.next_alert_batch_id.saturating_add(1);

        // Ensure highest-priority reasons (`PersonNeeded` > `New` > `Merged`) lead each batch and
        // emit at most one highest-priority event per PR within the same claim batch.
        let ordered =
            riposte_core::alert::coalesce_alerts(events, false).map_or_default(|c| c.events);
        let mut seen_prs = BTreeSet::new();
        let mut deduped = Vec::new();
        for event in ordered {
            if seen_prs.insert(event.pr_key.clone()) {
                deduped.push(event);
            }
        }

        if deduped.len() > MAX_SNAPSHOT_ALERT_FEED {
            let omitted_count = deduped.len() - MAX_SNAPSHOT_ALERT_FEED;
            self.alert_feed.clear();
            for event in deduped.into_iter().take(MAX_SNAPSHOT_ALERT_FEED) {
                let seq = self.next_alert_feed_seq;
                self.next_alert_feed_seq = self.next_alert_feed_seq.saturating_add(1);
                self.alert_feed.push(AlertFeedItem {
                    seq,
                    batch_id,
                    event,
                    recorded_at: now,
                });
            }
            self.alert_feed_overflow = Some(AlertFeedOverflow {
                batch_id,
                omitted_count,
                recorded_at: now,
            });
            return batch_id;
        }

        for event in deduped {
            let seq = self.next_alert_feed_seq;
            self.next_alert_feed_seq = self.next_alert_feed_seq.saturating_add(1);
            self.alert_feed.push(AlertFeedItem {
                seq,
                batch_id,
                event,
                recorded_at: now,
            });
        }
        if self.alert_feed.len() > MAX_SNAPSHOT_ALERT_FEED {
            let excess = self.alert_feed.len() - MAX_SNAPSHOT_ALERT_FEED;
            self.alert_feed.drain(..excess);
        }
        batch_id
    }

    const fn active_refresh_cadence(&self) -> RefreshCadence {
        let refresh = self.config_reloader.active_config().refresh;
        RefreshCadence {
            focused: refresh.focused_duration(),
            unfocused: refresh.unfocused_duration(),
        }
    }

    const fn compute_scheduled_delay(&self, remaining_quota: Option<u32>) -> Duration {
        let cadence = self.active_refresh_cadence();
        let base = if self.focused {
            cadence.focused
        } else {
            cadence.unfocused
        };
        match remaining_quota {
            Some(rem) if rem < 100 => base.saturating_mul(4),
            Some(rem) if rem < crate::github::LOW_QUOTA_BACKOFF_THRESHOLD => base.saturating_mul(2),
            _ => base,
        }
    }

    fn reschedule_if_sooner(&mut self) {
        let cadence = self.active_refresh_cadence();
        if let Some(engine) = self.refresh_engine.as_mut() {
            engine.set_cadence(cadence);
        }
        let target_delay = self.compute_scheduled_delay(self.last_rate_limit_remaining);
        self.next_scheduled_delay = target_delay;
        if !self.auto_start_network_refresh {
            return;
        }
        let target_deadline = tokio::time::Instant::now() + target_delay;
        if let Some(existing) = self.scheduled_deadline
            && target_deadline < existing
        {
            self.scheduled_deadline = Some(target_deadline);
        }
    }
    fn is_refreshing(&self) -> bool {
        self.refresh_engine.is_none() || !self.pending_force_pr_waiters.is_empty()
    }

    fn update_pending_action_id(&mut self) {
        self.pending_action_id = self
            .pending_direct_merges
            .values()
            .last()
            .map(|w| w.action_id)
            .or_else(|| self.pending_refresh_waiters.last().map(|w| w.action_id))
            .or_else(|| {
                self.pending_force_pr_waiters
                    .values()
                    .last()
                    .map(|w| w.action_id)
            })
            .or_else(|| self.pending_report_waiter.as_ref().map(|w| w.action_id));
    }

    fn has_skill_readiness_issue(&self) -> bool {
        self.provider_readiness.iter().any(|r| {
            matches!(
                r.state,
                ProviderReadinessState::SkillsMismatch { .. }
                    | ProviderReadinessState::SkillsMissing
                    | ProviderReadinessState::SkillsCheckFailed { .. }
            )
        })
    }

    fn has_recoverable_readiness_issue(&self) -> bool {
        self.provider_readiness.iter().any(|r| {
            matches!(
                r.state,
                ProviderReadinessState::SkillsMismatch { .. }
                    | ProviderReadinessState::SkillsMissing
                    | ProviderReadinessState::SkillsCheckFailed { .. }
                    | ProviderReadinessState::NotSignedIn
                    | ProviderReadinessState::AuthCheckFailed { .. }
            )
        })
    }

    fn spawn_readiness_probe_bg(&self, bg_tx: &mpsc::Sender<ActorEvent>) {
        if self.network_cancel.is_cancelled() {
            return;
        }
        let runner = self.runner.clone();
        let agent_env = self.agent_env.clone();
        let cancel = self.network_cancel.child_token();
        let tx = bg_tx.clone();
        tokio::spawn(async move {
            let readiness = tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                res = probe_all_providers(runner.as_ref(), agent_env.as_ref(), None) => res,
            };
            tokio::select! {
                biased;
                () = cancel.cancelled() => {}
                _ = tx.send(ActorEvent::Readiness {
                    readiness: Box::new(readiness),
                }) => {}
            }
        });
    }

    async fn spawn_liveness_probe_bg(&mut self, bg_tx: &mpsc::Sender<ActorEvent>) {
        if !self.liveness_polling_enabled
            || self.liveness_probe_in_flight
            || self.network_cancel.is_cancelled()
        {
            return;
        }
        let Ok(sessions) = self.store.load_sessions().await else {
            return;
        };
        let active: Vec<StoredSession> = sessions
            .into_iter()
            .filter(|s| !s.stopped && s.launch_state == crate::store::SessionLaunchState::Active)
            .collect();
        if active.is_empty() {
            self.rex_missing_first_seen.clear();
            return;
        }

        let rex_bin = active
            .iter()
            .any(|s| s.rex_block_id.is_some())
            .then(|| self.agent_env.resolve_rex_binary())
            .flatten();
        let probe_claude = active
            .iter()
            .any(|s| s.provider == AgentProvider::Claude && s.external_session_id.is_some())
            && self.agent_env.has_binary_on_path("claude");

        if rex_bin.is_none() && !probe_claude {
            return;
        }

        self.liveness_probe_in_flight = true;
        let runner = self.runner.clone();
        let clock = self.clock.clone();
        let cancel = self.network_cancel.child_token();
        let tx = bg_tx.clone();

        tokio::spawn(async move {
            let rex_blocks = if let Some(ref bin) = rex_bin {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    res = probe_rex_live_blocks(runner.as_ref(), bin) => res,
                }
            } else {
                None
            };
            let claude_statuses = if probe_claude {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    res = probe_claude_native_status(runner.as_ref(), None) => res,
                }
            } else {
                None
            };
            let observed_at = clock.now();
            tokio::select! {
                biased;
                () = cancel.cancelled() => {}
                _ = tx.send(ActorEvent::LivenessProbeResult {
                    rex_blocks,
                    claude_statuses,
                    observed_at,
                }) => {}
            }
        });
    }

    #[allow(clippy::too_many_lines)]
    async fn handle_liveness_probe_result(
        &mut self,
        rex_blocks: Option<BTreeSet<String>>,
        claude_statuses: Option<Vec<NativeAgentStatus>>,
        observed_at: Timestamp,
        snapshot_tx: &watch::Sender<Arc<DashboardSnapshot>>,
        bg_tx: &mpsc::Sender<ActorEvent>,
    ) {
        self.liveness_probe_in_flight = false;
        let Ok(sessions) = self.store.load_sessions().await else {
            return;
        };
        let active: Vec<StoredSession> = sessions
            .into_iter()
            .filter(|s| !s.stopped && s.launch_state == crate::store::SessionLaunchState::Active)
            .collect();
        let active_ids: BTreeSet<&str> = active.iter().map(|s| s.session_id.as_str()).collect();
        self.rex_missing_first_seen
            .retain(|sid, _| active_ids.contains(sid.as_str()));

        let claude_by_id: BTreeMap<&str, &NativeAgentStatus> = claude_statuses
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|entry| (entry.external_session_id.as_str(), entry))
            .collect();

        let mut any_change = false;

        for sess in active {
            let native = (sess.provider == AgentProvider::Claude)
                .then(|| {
                    sess.external_session_id
                        .as_deref()
                        .and_then(|id| claude_by_id.get(id).copied())
                })
                .flatten();

            let rex_alive = sess
                .rex_block_id
                .as_deref()
                .and_then(|blk| rex_blocks.as_ref().map(|set| set.contains(blk)));

            // 1. Live native Claude observation refreshes activity/prompt and vetoes Rex-only exit.
            if let Some(status) = native
                && (status.busy || status.terminal_prompt.is_some())
            {
                self.rex_missing_first_seen.remove(&sess.session_id);
                let next_activity = status.activity.clone().or_else(|| {
                    status
                        .busy
                        .then_some(riposte_core::agent::AgentActivity::Working)
                });
                let visible_changed = next_activity != sess.activity
                    || status.terminal_prompt != sess.terminal_prompt;
                if self
                    .store
                    .update_session_live_observation(
                        sess.session_id.clone(),
                        sess.pr_key.clone(),
                        next_activity,
                        status.terminal_prompt,
                        observed_at,
                    )
                    .await
                    .unwrap_or(false)
                    && visible_changed
                {
                    any_change = true;
                }
                continue;
            }

            // 2. Explicit native terminal exit confirms unexpected stop when not contradicted by
            //    a live Rex block.
            if let Some(status) = native
                && status.stopped
                && rex_alive != Some(true)
            {
                self.rex_missing_first_seen.remove(&sess.session_id);
                if self
                    .store
                    .mark_session_unexpectedly_stopped(
                        sess.session_id.clone(),
                        sess.pr_key.clone(),
                        observed_at,
                    )
                    .await
                    .unwrap_or(false)
                {
                    any_change = true;
                }
                continue;
            }

            // 3. Complete Rex block inventory: require two consecutive complete misses >= 30s
            //    apart with no intervening positive heartbeat before confirming unexpected exit.
            match rex_alive {
                Some(true) | None => {
                    self.rex_missing_first_seen.remove(&sess.session_id);
                }
                Some(false) => {
                    let confirm_exit = if let Some(&(first_miss_at, prev_hb)) =
                        self.rex_missing_first_seen.get(&sess.session_id)
                    {
                        let intervening_heartbeat = sess.heartbeat_at != prev_hb
                            && sess.heartbeat_at.is_some_and(|hb| hb > first_miss_at);
                        if intervening_heartbeat {
                            self.rex_missing_first_seen
                                .insert(sess.session_id.clone(), (observed_at, sess.heartbeat_at));
                            false
                        } else {
                            observed_at
                                .as_second()
                                .saturating_sub(first_miss_at.as_second())
                                >= REX_DISAPPEARANCE_CONFIRM_SECS
                        }
                    } else {
                        self.rex_missing_first_seen
                            .insert(sess.session_id.clone(), (observed_at, sess.heartbeat_at));
                        false
                    };
                    if confirm_exit {
                        self.rex_missing_first_seen.remove(&sess.session_id);
                        if self
                            .store
                            .mark_session_unexpectedly_stopped(
                                sess.session_id.clone(),
                                sess.pr_key.clone(),
                                observed_at,
                            )
                            .await
                            .unwrap_or(false)
                        {
                            any_change = true;
                        }
                    }
                }
            }
        }

        if any_change {
            if let Ok(ver) = self.store.data_version().await {
                self.last_data_version = ver;
            }
            if let Ok(snap) = self.rebuild_and_evaluate_alerts(true, Some(bg_tx)).await {
                let _ = snapshot_tx.send(Arc::new(snap));
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn run(
        mut self,
        snapshot_tx: watch::Sender<Arc<DashboardSnapshot>>,
        mut cmd_rx: mpsc::Receiver<ActorCommand>,
        cancel: CancellationToken,
        data_poll: Duration,
        config_poll: Duration,
        liveness_poll: Duration,
    ) {
        let (bg_tx, mut bg_rx) = mpsc::channel::<ActorEvent>(BACKEND_COMMAND_CHANNEL_CAPACITY);

        let mut data_ticker = tokio::time::interval(data_poll);
        data_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        data_ticker.tick().await;

        let mut config_ticker = tokio::time::interval(config_poll);
        config_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        config_ticker.tick().await;

        let mut liveness_ticker = tokio::time::interval(liveness_poll);
        liveness_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        liveness_ticker.tick().await;

        self.scheduled_deadline = if self.auto_start_network_refresh {
            Some(tokio::time::Instant::now())
        } else {
            None
        };

        // Run initial asynchronous provider readiness check without blocking cached startup.
        self.spawn_readiness_probe_bg(&bg_tx);

        // Poll active session liveness at startup when enabled (no-op if no active sessions exist).
        self.spawn_liveness_probe_bg(&bg_tx).await;

        // Scan any open CacheLag holds already present at startup on non-blocking child tasks
        // when background network refreshes are active.
        if self.auto_start_network_refresh
            && let Ok(open_holds) = self.store.load_open_holds().await
        {
            self.schedule_pending_hold_verifications(&open_holds, &bg_tx);
        }

        loop {
            let scheduled_deadline = self.scheduled_deadline;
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
                            self.handle_dispatch(action, reply, &snapshot_tx, Some(&bg_tx))
                                .await;
                        }
                        Some(ActorCommand::AttachHandoff { target, reply }) => {
                            let res = self.handle_attach_handoff(&target).await;
                            let _ = reply.send(res);
                        }
                        Some(ActorCommand::Shutdown { reply }) => {
                            self.network_cancel.cancel();
                            for waiter in self.pending_refresh_waiters.drain(..) {
                                let _ = waiter.reply.send(Err(BackendError::ShuttingDown));
                            }
                            for (_, waiter) in std::mem::take(&mut self.pending_force_pr_waiters) {
                                let _ = waiter.reply.send(Err(BackendError::ShuttingDown));
                            }
                            if let Some(waiter) = self.pending_report_waiter.take() {
                                let _ = waiter.reply.send(Err(BackendError::ShuttingDown));
                            }
                            for (_, waiter) in std::mem::take(&mut self.pending_direct_merges) {
                                let _ = waiter.reply.send(Err(BackendError::ShuttingDown));
                            }
                            // Drain any local commands already buffered before acknowledging shutdown.
                            while let Ok(buffered) = cmd_rx.try_recv() {
                                match buffered {
                                    ActorCommand::Dispatch { action, reply: r } => {
                                        if matches!(
                                            action,
                                            UserAction::Refresh { .. }
                                                | UserAction::WriteReport { .. }
                                                | UserAction::MergePullRequest { .. }
                                        ) {
                                            let _ = r.send(Err(BackendError::ShuttingDown));
                                        } else {
                                            self.handle_dispatch(action, r, &snapshot_tx, None)
                                                .await;
                                        }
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
                    self.network_cancel.cancel();
                    break;
                }

                bg_event = bg_rx.recv() => {
                    if let Some(event) = bg_event {
                        self.handle_bg_event(event, &snapshot_tx, &bg_tx).await;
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
                    let quiet_ended =
                        self.alerts_enabled && self.last_quiet_active && !quiet_now;

                    if data_changed {
                        self.hold_retry_after.clear();
                        if let Ok(snap) = self
                            .rebuild_and_evaluate_alerts(true, Some(&bg_tx))
                            .await
                        {
                            let _ = snapshot_tx.send(Arc::new(snap));
                        }
                    } else if quiet_ended && !self.deferred_alerts.is_empty() {
                        if let Ok(snap) = self
                            .rebuild_and_evaluate_alerts(true, Some(&bg_tx))
                            .await
                        {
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
                            self.reschedule_if_sooner();
                            self.spawn_readiness_probe_bg(&bg_tx);
                        }
                        if let Ok(snap) = self
                            .rebuild_and_evaluate_alerts(true, Some(&bg_tx))
                            .await
                        {
                            let _ = snapshot_tx.send(Arc::new(snap));
                        }
                    }
                }

                _ = liveness_ticker.tick(), if self.liveness_polling_enabled => {
                    self.spawn_liveness_probe_bg(&bg_tx).await;
                }

                () = scheduled_fut => {
                    self.scheduled_deadline = None;
                    let probe_readiness = self.has_skill_readiness_issue();
                    self.spawn_background_refresh(
                        RefreshTrigger::Scheduled,
                        probe_readiness,
                        None,
                        &snapshot_tx,
                        &bg_tx,
                    )
                    .await;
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
        reply: oneshot::Sender<Result<ActionOutcome, BackendError>>,
        snapshot_tx: &watch::Sender<Arc<DashboardSnapshot>>,
        bg_tx: Option<&mpsc::Sender<ActorEvent>>,
    ) {
        let action_id = self.next_action_id;
        self.next_action_id = self.next_action_id.saturating_add(1);

        // Network-bound Refresh actions spawn onto child tasks and reply on completion via bg_rx
        // so the actor event loop NEVER blocks polling, local actions, or shutdown.
        if let UserAction::Refresh { force_pr } = action {
            let Some(tx) = bg_tx else {
                let _ = reply.send(Err(BackendError::ShuttingDown));
                return;
            };
            self.hold_retry_after.clear();
            match force_pr {
                Some(pr_key) => {
                    self.spawn_force_pr_refresh(action_id, pr_key, reply, snapshot_tx, tx)
                        .await;
                }
                None => {
                    self.spawn_background_refresh(
                        RefreshTrigger::Immediate,
                        true,
                        Some(RefreshWaiter { action_id, reply }),
                        snapshot_tx,
                        tx,
                    )
                    .await;
                }
            }
            return;
        }

        if let UserAction::WriteReport { iso_week } = action {
            let Some(tx) = bg_tx else {
                let _ = reply.send(Err(BackendError::ShuttingDown));
                return;
            };
            self.spawn_write_report(action_id, iso_week, reply, snapshot_tx, tx)
                .await;
            return;
        }

        if let UserAction::MergePullRequest { request } = action {
            let Some(tx) = bg_tx else {
                let _ = reply.send(Err(BackendError::ShuttingDown));
                return;
            };
            self.spawn_direct_merge(action_id, request, reply, snapshot_tx, tx)
                .await;
            return;
        }

        self.pending_action_id = Some(action_id);

        let result = match action {
            UserAction::Refresh { .. }
            | UserAction::WriteReport { .. }
            | UserAction::MergePullRequest { .. } => {
                // Handled above without blocking the actor loop.
                Err(BackendError::ShuttingDown)
            }
            UserAction::RefreshProviderReadiness => {
                if let Some(tx) = bg_tx {
                    self.spawn_readiness_probe_bg(tx);
                }
                Ok(ActionOutcome::Accepted {
                    message: "Refreshed agent readiness.".to_owned(),
                })
            }
            UserAction::SetFocused { focused } => {
                let became_focused = !self.focused && focused;
                self.focused = focused;
                if became_focused {
                    self.reschedule_if_sooner();
                    if self.has_recoverable_readiness_issue()
                        && let Some(tx) = bg_tx
                    {
                        self.spawn_readiness_probe_bg(tx);
                    }
                    if self.auto_start_network_refresh
                        && let Some(tx) = bg_tx
                    {
                        self.spawn_background_refresh(
                            RefreshTrigger::Immediate,
                            false,
                            None,
                            snapshot_tx,
                            tx,
                        )
                        .await;
                    }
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
                let out = self
                    .dispatch_start_workflow(pr_key, workflow, provider_override, finish_override)
                    .await;
                if matches!(
                    out,
                    Ok(ActionOutcome::Accepted { .. }
                        | ActionOutcome::InteractiveHandoff { .. }
                        | ActionOutcome::FocusedExternal { .. })
                ) && self.has_recoverable_readiness_issue()
                    && let Some(tx) = bg_tx
                {
                    self.spawn_readiness_probe_bg(tx);
                }
                out
            }
            UserAction::EmbeddedClosed { target, unexpected } => {
                if self.owns_terminal(&target) {
                    self.finish_embedded(target, unexpected).await
                } else {
                    Ok(ActionOutcome::Accepted {
                        message: "Terminal detached. Reopen the linked session to reconnect."
                            .to_owned(),
                    })
                }
            }
            UserAction::StopSession { target } if self.owns_terminal(&target) => {
                self.finish_embedded(target, false).await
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
            UserAction::OpenCommit { pr_key, sha } => {
                match self.host.open_commit_url(&pr_key, &sha).await {
                    Ok(url) => Ok(ActionOutcome::FocusedExternal {
                        message: format!("Opened {url}"),
                    }),
                    Err(HostError::BrowserFailed(msg)) => Ok(ActionOutcome::Refused {
                        message: clean_single_line(&msg),
                    }),
                    Err(err) => Err(BackendError::Host(err)),
                }
            }
            UserAction::OpenRelease { version } => {
                match self.host.open_release_url(&version).await {
                    Ok(url) => Ok(ActionOutcome::FocusedExternal {
                        message: format!("Opened {url}"),
                    }),
                    Err(HostError::BrowserFailed(msg)) => Ok(ActionOutcome::Refused {
                        message: clean_single_line(&msg),
                    }),
                    Err(err) => Err(BackendError::Host(err)),
                }
            }
            UserAction::AnswerQuestion { request } => self.dispatch_answer_question(request).await,
            UserAction::DecideHold { request } => self.dispatch_decide_hold(request).await,
            UserAction::LoadWeek { iso_week } => {
                let now = self.clock.now();
                let current_week = IsoWeek::from_timestamp_in_tz(now, &self.time_zone);
                let target_week = iso_week.map_or(Ok(current_week), |raw| {
                    let clean = clean_single_line(&raw);
                    if clean.is_empty() {
                        Ok(current_week)
                    } else {
                        match IsoWeek::parse(&clean) {
                            Ok(parsed) if parsed > current_week => {
                                Err("Cannot navigate past the current week.".to_owned())
                            }
                            Ok(parsed) => Ok(parsed),
                            Err(_) => {
                                Err(format!("Invalid ISO week {clean:?}; expected YYYY-WNN."))
                            }
                        }
                    }
                });
                match target_week {
                    Ok(week) => {
                        self.selected_iso_week = week;
                        // Visiting Week clears the Friday afternoon reminder for that exact week.
                        self.cleared_reminder_weeks.insert(week);
                        if self.auto_start_network_refresh
                            && let Some(tx) = bg_tx
                        {
                            self.spawn_background_backfill(week, tx).await;
                        }
                        Ok(ActionOutcome::Accepted {
                            message: format!("Loaded {week}."),
                        })
                    }
                    Err(msg) => Ok(ActionOutcome::Refused { message: msg }),
                }
            }
            UserAction::OpenReport { iso_week, path } => {
                match resolve_reports_dir(self.reports_dir.as_deref()) {
                    Ok(reports_dir) => {
                        let open_result = if let Some(host_env) = self.host.host_env() {
                            open_saved_report_with_env(
                                &reports_dir,
                                &path,
                                self.runner.as_ref(),
                                host_env,
                            )
                            .await
                        } else {
                            open_saved_report(
                                &reports_dir,
                                &path,
                                self.runner.as_ref(),
                                self.host.capabilities().platform,
                            )
                            .await
                        };
                        match open_result {
                            Ok(_) => Ok(ActionOutcome::FocusedExternal {
                                message: format!("Opened {} report.", clean_single_line(&iso_week)),
                            }),
                            Err(err) => Ok(ActionOutcome::Refused {
                                message: clean_single_line(&err.to_string()),
                            }),
                        }
                    }
                    Err(err) => Ok(ActionOutcome::Refused {
                        message: clean_single_line(&err.to_string()),
                    }),
                }
            }
        };

        self.update_pending_action_id();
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
        if let Ok(snap) = self.rebuild_and_evaluate_alerts(true, bg_tx).await {
            let _ = snapshot_tx.send(Arc::new(snap));
        }
        let _ = reply.send(result);
    }

    #[allow(clippy::too_many_lines)]
    async fn spawn_background_refresh(
        &mut self,
        trigger: RefreshTrigger,
        probe_readiness: bool,
        waiter: Option<RefreshWaiter>,
        snapshot_tx: &watch::Sender<Arc<DashboardSnapshot>>,
        bg_tx: &mpsc::Sender<ActorEvent>,
    ) {
        if self.network_cancel.is_cancelled() {
            if let Some(w) = waiter {
                let _ = w.reply.send(Err(BackendError::ShuttingDown));
            }
            return;
        }

        if let Some(w) = waiter {
            self.pending_refresh_waiters.push(w);
            self.update_pending_action_id();
        }

        // Deduplicate concurrent full refreshes: if one is already running, reuse it.
        let Some(mut engine) = self.refresh_engine.take() else {
            return;
        };
        engine.set_cadence(self.active_refresh_cadence());

        self.refreshing = self.is_refreshing();
        self.scheduled_deadline = None;
        if let Ok(snap) = self.rebuild_and_evaluate_alerts(false, Some(bg_tx)).await {
            let _ = snapshot_tx.send(Arc::new(snap));
        }

        let config = self.config_reloader.active_config().clone();
        let reader = self.reader.clone();
        let store = self.store.clone();
        let clock = self.clock.clone();
        let runner = self.runner.clone();
        let agent_env = self.agent_env.clone();
        let explicit_viewer = self.explicit_viewer.clone();
        let viewer = self.viewer.clone();
        let focused = self.focused;
        let refresh_gate = self.refresh_gate.clone();
        let hold_tracker = self.hold_tracker.clone();
        let cancel = self.network_cancel.child_token();
        let tx = bg_tx.clone();

        tokio::spawn(async move {
            let work = async move {
                // Serialize full and targeted refreshes so an earlier overview/detail response can
                // never race and overwrite a fresher targeted PR refresh.
                let _gate_guard = refresh_gate.lock_owned().await;

                let mut resolved_viewer = None;
                let mut signed_out_from_viewer = false;
                let has_explicit_override = !clean_single_line(&explicit_viewer.login).is_empty();
                if !has_explicit_override && clean_single_line(&viewer.login).is_empty() {
                    match resolve_viewer_budgeted(reader.as_ref(), &store, clock.as_ref(), &viewer)
                        .await
                    {
                        Ok(crate::flows::BudgetedViewerResolve::Resolved(resolved)) => {
                            resolved_viewer = Some(resolved);
                        }
                        Ok(crate::flows::BudgetedViewerResolve::BudgetDeferred) => {}
                        Err(FlowError::AuthRequired(_)) => {
                            signed_out_from_viewer = true;
                        }
                        Err(err) => {
                            debug!(error = %err, "viewer lookup failed before refresh");
                        }
                    }
                }

                let configured_repos = config.configured_repos();
                let maintainer_repos = config.maintainer_repos();
                // Allocate the monotonic sequence before network reads so any hold registered
                // while this refresh is in flight safely rejects it as pre-registration.
                let refresh_started_at = clock.now();
                let hold_refresh_seq = store.allocate_refresh_seq().await.ok();
                let result = engine
                    .refresh_with_maintainers(
                        &config.owners,
                        &config.update_bots,
                        &configured_repos,
                        &maintainer_repos,
                        trigger,
                        focused,
                    )
                    .await;

                if let Some(refresh_seq) = hold_refresh_seq
                    && matches!(
                        result,
                        Ok(RefreshOutcome::Completed { .. } | RefreshOutcome::Partial { .. })
                    )
                    && let Ok(open_holds) = store.load_open_holds().await
                {
                    for hold in open_holds {
                        if hold.verification.is_superseded() {
                            continue;
                        }
                        if let Ok(Some(snap)) = store.load_snapshot(hold.pr_key.clone()).await
                            && snap.pr.detail_loaded
                            && snap
                                .detail_refreshed_at
                                .is_some_and(|t| t >= refresh_started_at)
                        {
                            let observed_at = clock.now();
                            let obs = HoldReadObservation {
                                refresh_seq,
                                read_started_at: refresh_started_at,
                                is_cached: false,
                                result: HoldReadResult::Detail(Some(Box::new(snap.pr))),
                            };
                            let _ = verify_hold_revision_with_maintainers(
                                &store,
                                &hold,
                                obs,
                                Some(hold_tracker.as_ref()),
                                &maintainer_repos,
                                observed_at,
                            )
                            .await;
                        }
                    }
                }

                let next_delay_override = match &result {
                    Err(GitHubError::RateLimited {
                        remaining,
                        reset_at,
                        ..
                    }) => {
                        let mut meta = store.load_refresh_metadata().await.unwrap_or_default();
                        meta.rate_limit_remaining = Some(*remaining);
                        meta.rate_limit_reset_at = *reset_at;
                        let _ = store.save_refresh_metadata(meta).await;
                        Some(engine.next_refresh_delay(focused, Some(*remaining)))
                    }
                    _ => None,
                };

                // Always adopt the latest authenticated viewer from overview metadata when no
                // explicit viewer override was supplied, so switching GitHub accounts (`gh auth
                // switch`) never leaves a stale cached identity active.
                if !has_explicit_override
                    && matches!(
                        result,
                        Ok(RefreshOutcome::Completed { .. } | RefreshOutcome::Partial { .. })
                    )
                    && let Ok(meta) = store.load_refresh_metadata().await
                {
                    let refreshed = restore_viewer_from_metadata(&explicit_viewer, &meta);
                    let refreshed_login = clean_single_line(&refreshed.login);
                    if !refreshed_login.is_empty() {
                        let login_changed = !refreshed_login
                            .eq_ignore_ascii_case(&clean_single_line(&viewer.login));
                        if login_changed && refreshed.teams.is_empty() {
                            match resolve_viewer_budgeted(
                                reader.as_ref(),
                                &store,
                                clock.as_ref(),
                                &explicit_viewer,
                            )
                            .await
                            {
                                Ok(crate::flows::BudgetedViewerResolve::Resolved(full)) => {
                                    resolved_viewer = Some(full);
                                }
                                _ => {
                                    resolved_viewer = Some(refreshed);
                                }
                            }
                        } else {
                            resolved_viewer = Some(refreshed);
                        }
                    }
                }

                let readiness_snapshot = if probe_readiness {
                    Some(Box::new(
                        probe_all_providers(runner.as_ref(), agent_env.as_ref(), None).await,
                    ))
                } else {
                    None
                };

                ActorEvent::Refresh {
                    engine: Box::new(engine),
                    resolved_viewer,
                    signed_out_from_viewer,
                    result,
                    probed_readiness: readiness_snapshot,
                    next_delay_override,
                }
            };

            let event = tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                ev = work => ev,
            };
            tokio::select! {
                biased;
                () = cancel.cancelled() => {}
                _ = tx.send(event) => {}
            }
        });
    }

    #[allow(clippy::too_many_lines)]
    async fn spawn_force_pr_refresh(
        &mut self,
        action_id: u64,
        pr_key: PrKey,
        reply: oneshot::Sender<Result<ActionOutcome, BackendError>>,
        snapshot_tx: &watch::Sender<Arc<DashboardSnapshot>>,
        bg_tx: &mpsc::Sender<ActorEvent>,
    ) {
        if self.network_cancel.is_cancelled() {
            let _ = reply.send(Err(BackendError::ShuttingDown));
            return;
        }

        let open_holds = match self.store.load_open_holds().await {
            Ok(holds) => holds,
            Err(err) => {
                let _ = reply.send(Err(BackendError::Store(err)));
                return;
            }
        };
        let matching_hold = open_holds.into_iter().find(|h| h.pr_key == pr_key);

        let request_id = self.next_force_pr_request_id;
        self.next_force_pr_request_id = self.next_force_pr_request_id.saturating_add(1);
        self.pending_force_pr_waiters
            .insert(request_id, ForcePrWaiter { action_id, reply });
        self.update_pending_action_id();
        self.refreshing = self.is_refreshing();
        if let Ok(snap) = self.rebuild_and_evaluate_alerts(false, Some(bg_tx)).await {
            let _ = snapshot_tx.send(Arc::new(snap));
        }

        let reader = self.reader.clone();
        let store = self.store.clone();
        let clock = self.clock.clone();
        let tracker = self.hold_tracker.clone();
        let maintainer_repos = self.config_reloader.active_config().maintainer_repos();
        let refresh_gate = self.refresh_gate.clone();
        let cancel = self.network_cancel.child_token();
        let tx = bg_tx.clone();

        tokio::spawn(async move {
            let work = async move {
                let _gate_guard = refresh_gate.lock_owned().await;
                if let Some(hold) = matching_hold {
                    let hold_key = (hold.id.clone(), hold.revision);
                    match fetch_and_verify_hold_revision_with_maintainers(
                        reader.as_ref(),
                        &store,
                        clock.as_ref(),
                        &hold,
                        tracker.as_ref(),
                        &maintainer_repos,
                    )
                    .await
                    {
                        Ok(outcome) => ActorEvent::ForcePr {
                            request_id,
                            verified_hold_key: Some(hold_key),
                            verified_hold_terminal: outcome.verification.can_confirm()
                                || outcome.verification.is_superseded(),
                            signed_out: false,
                            result: Ok(ActionOutcome::Accepted {
                                message: format!("Refreshed {}.", pr_key.slug()),
                            }),
                        },
                        Err(FlowError::AuthRequired(msg)) => ActorEvent::ForcePr {
                            request_id,
                            verified_hold_key: None,
                            verified_hold_terminal: false,
                            signed_out: true,
                            result: Ok(ActionOutcome::Refused {
                                message: format!(
                                    "Signed out. Run `gh auth login`. ({})",
                                    clean_single_line(&msg)
                                ),
                            }),
                        },
                        Err(err) => ActorEvent::ForcePr {
                            request_id,
                            verified_hold_key: None,
                            verified_hold_terminal: false,
                            signed_out: false,
                            result: Err(BackendError::Flow(err)),
                        },
                    }
                } else {
                    match fetch_pr_detail_for_workflow(
                        reader.as_ref(),
                        &store,
                        clock.as_ref(),
                        &pr_key,
                    )
                    .await
                    {
                        Ok(_) => ActorEvent::ForcePr {
                            request_id,
                            verified_hold_key: None,
                            verified_hold_terminal: false,
                            signed_out: false,
                            result: Ok(ActionOutcome::Accepted {
                                message: format!("Refreshed {}.", pr_key.slug()),
                            }),
                        },
                        Err(FlowError::AuthRequired(_)) => ActorEvent::ForcePr {
                            request_id,
                            verified_hold_key: None,
                            verified_hold_terminal: false,
                            signed_out: true,
                            result: Ok(ActionOutcome::Refused {
                                message: "Signed out. Run `gh auth login`.".to_owned(),
                            }),
                        },
                        Err(err) => ActorEvent::ForcePr {
                            request_id,
                            verified_hold_key: None,
                            verified_hold_terminal: false,
                            signed_out: false,
                            result: Err(BackendError::Flow(err)),
                        },
                    }
                }
            };

            let event = tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                ev = work => ev,
            };
            tokio::select! {
                biased;
                () = cancel.cancelled() => {}
                _ = tx.send(event) => {}
            }
        });
    }

    #[allow(clippy::too_many_lines)]
    async fn spawn_direct_merge(
        &mut self,
        action_id: u64,
        request: DirectMergeRequest,
        reply: oneshot::Sender<Result<ActionOutcome, BackendError>>,
        snapshot_tx: &watch::Sender<Arc<DashboardSnapshot>>,
        bg_tx: &mpsc::Sender<ActorEvent>,
    ) {
        if self.network_cancel.is_cancelled() {
            let _ = reply.send(Err(BackendError::ShuttingDown));
            return;
        }

        let finish_immediate =
            |this: &mut Self,
             outcome: ActionOutcome,
             reply: oneshot::Sender<Result<ActionOutcome, BackendError>>| {
                let (kind, message) = outcome.record_kind_and_message();
                this.last_outcome = Some(ActionOutcomeRecord {
                    action_id,
                    kind,
                    message,
                    completed_at: this.clock.now(),
                });
                let _ = reply.send(Ok(outcome));
            };

        if !is_valid_full_sha(&request.head_sha) {
            finish_immediate(
                self,
                ActionOutcome::Refused {
                    message: "Cannot merge without a verified 40-character commit SHA.".to_owned(),
                },
                reply,
            );
            return;
        }

        if self.in_flight_direct_merge_prs.contains(&request.pr_key) {
            finish_immediate(
                self,
                ActionOutcome::Refused {
                    message: "A merge is already in progress for this pull request.".to_owned(),
                },
                reply,
            );
            return;
        }

        if self.network_cancel.is_cancelled() {
            let _ = reply.send(Err(BackendError::ShuttingDown));
            return;
        }

        let cached_pr = match self.store.load_snapshot(request.pr_key.clone()).await {
            Ok(snap) => snap.map(|s| s.pr),
            Err(err) => {
                finish_immediate(
                    self,
                    ActionOutcome::Refused {
                        message: format!(
                            "Could not verify local session state: {}",
                            clean_single_line(&err.to_string())
                        ),
                    },
                    reply,
                );
                return;
            }
        };

        match has_active_workflow_or_decision(
            &self.store,
            &request.pr_key,
            cached_pr.as_ref(),
            self.clock.now(),
        )
        .await
        {
            Ok(true) => {
                finish_immediate(
                    self,
                    ActionOutcome::Refused {
                        message: "An active agent session is already handling this pull request."
                            .to_owned(),
                    },
                    reply,
                );
                return;
            }
            Err(err) => {
                finish_immediate(
                    self,
                    ActionOutcome::Refused {
                        message: format!(
                            "Could not verify local session state: {}",
                            clean_single_line(&err.to_string())
                        ),
                    },
                    reply,
                );
                return;
            }
            Ok(false) => {}
        }

        let request_id = self.next_direct_merge_request_id;
        self.next_direct_merge_request_id = self.next_direct_merge_request_id.saturating_add(1);
        self.in_flight_direct_merge_prs
            .insert(request.pr_key.clone());
        self.pending_direct_merges
            .insert(request_id, DirectMergeWaiter { action_id, reply });
        self.update_pending_action_id();
        if let Ok(snap) = self.rebuild_and_evaluate_alerts(false, Some(bg_tx)).await {
            let _ = snapshot_tx.send(Arc::new(snap));
        }

        let reader = self.reader.clone();
        let merger = self.merger.clone();
        let store = self.store.clone();
        let clock = self.clock.clone();
        let viewer = self.viewer.clone();
        let active_cfg = self.config_reloader.active_config();
        let maintainer_repos = active_cfg.maintainer_repos();
        let update_bots = active_cfg.update_bots.clone();
        let refresh_gate = self.refresh_gate.clone();
        let cancel = self.network_cancel.child_token();
        let tx = bg_tx.clone();

        let handle = tokio::spawn(async move {
            let pr_key = request.pr_key.clone();
            let preflight = async {
                let gate_guard = refresh_gate.lock_owned().await;

                // Ensure viewer login is known before verifying authorship.
                let active_viewer = if clean_single_line(&viewer.login).is_empty() {
                    match resolve_viewer_budgeted(reader.as_ref(), &store, clock.as_ref(), &viewer)
                        .await
                    {
                        Ok(crate::flows::BudgetedViewerResolve::Resolved(resolved)) => resolved,
                        Ok(crate::flows::BudgetedViewerResolve::BudgetDeferred) => viewer,
                        Err(FlowError::AuthRequired(_)) => {
                            return Err((
                                true,
                                ActionOutcome::Refused {
                                    message: "Signed out. Run `gh auth login`.".to_owned(),
                                },
                            ));
                        }
                        Err(err) => {
                            return Err((
                                false,
                                ActionOutcome::Refused {
                                    message: clean_single_line(&err.to_string()),
                                },
                            ));
                        }
                    }
                } else {
                    viewer
                };

                // Mandatory fresh read-only GitHub detail verification before executing `gh pr merge`.
                let fresh_pr = match fetch_pr_detail_for_merge_verification(
                    reader.as_ref(),
                    &store,
                    clock.as_ref(),
                    &pr_key,
                )
                .await
                {
                    Ok(BudgetedPrDetail::Fetched(Some(pr))) => *pr,
                    Ok(BudgetedPrDetail::Fetched(None)) => {
                        return Err((
                            false,
                            ActionOutcome::Stale {
                                message: "Pull request is no longer available.".to_owned(),
                            },
                        ));
                    }
                    Ok(BudgetedPrDetail::BudgetDeferred) => {
                        return Err((
                            false,
                            ActionOutcome::Refused {
                                message: "Could not verify latest GitHub state. Try again shortly."
                                    .to_owned(),
                            },
                        ));
                    }
                    Err(FlowError::AuthRequired(_)) => {
                        return Err((
                            true,
                            ActionOutcome::Refused {
                                message: "Signed out. Run `gh auth login`.".to_owned(),
                            },
                        ));
                    }
                    Err(err) => {
                        return Err((
                            false,
                            ActionOutcome::Refused {
                                message: clean_single_line(&err.to_string()),
                            },
                        ));
                    }
                };

                // Re-check local sessions/decisions after the network round-trip so a session
                // launched concurrently never races with direct merge. Fail closed on store errors.
                match has_active_workflow_or_decision(&store, &pr_key, Some(&fresh_pr), clock.now())
                    .await
                {
                    Ok(true) => {
                        return Err((
                            false,
                            ActionOutcome::Refused {
                                message:
                                    "An active agent session is already handling this pull request."
                                        .to_owned(),
                            },
                        ));
                    }
                    Err(err) => {
                        return Err((
                            false,
                            ActionOutcome::Refused {
                                message: format!(
                                    "Could not verify local session state: {}",
                                    clean_single_line(&err.to_string())
                                ),
                            },
                        ));
                    }
                    Ok(false) => {}
                }

                if clean_single_line(&active_viewer.login).is_empty() {
                    return Err((
                        false,
                        ActionOutcome::Refused {
                            message: "Could not verify your GitHub login. Refresh and try again."
                                .to_owned(),
                        },
                    ));
                }
                let role = primary_role(&fresh_pr, &active_viewer, &update_bots);
                match role {
                    Role::Lander => {
                        return Err((
                            false,
                            ActionOutcome::Refused {
                                message: "Use Flèche to review and merge bot package updates."
                                    .to_owned(),
                            },
                        ));
                    }
                    Role::Author => {
                        if !viewer_can_land(&fresh_pr, Role::Author, &maintainer_repos) {
                            return Err((
                                false,
                                ActionOutcome::Refused {
                                    message: "You do not have merge permission on this repository."
                                        .to_owned(),
                                },
                            ));
                        }
                    }
                    Role::Reviewer => {
                        if landing_owner(&fresh_pr, Role::Reviewer, &maintainer_repos)
                            != LandingOwner::Maintainer
                        {
                            return Err((
                                false,
                                ActionOutcome::Refused {
                                    message: "Direct merge is only available for your own or maintainer-landed pull requests."
                                        .to_owned(),
                                },
                            ));
                        }
                        if !viewer_can_land(&fresh_pr, Role::Reviewer, &maintainer_repos) {
                            return Err((
                                false,
                                ActionOutcome::Refused {
                                    message: "You do not have merge permission on this repository."
                                        .to_owned(),
                                },
                            ));
                        }
                    }
                }

                match fresh_pr.state {
                    PrLifecycleState::Merged => {
                        return Err((
                            false,
                            ActionOutcome::Stale {
                                message: "Pull request is already merged.".to_owned(),
                            },
                        ));
                    }
                    PrLifecycleState::Closed => {
                        return Err((
                            false,
                            ActionOutcome::Stale {
                                message: "Pull request is closed. Nothing merged.".to_owned(),
                            },
                        ));
                    }
                    PrLifecycleState::Draft => {
                        return Err((
                            false,
                            ActionOutcome::Stale {
                                message: "Pull request is a draft. Nothing merged.".to_owned(),
                            },
                        ));
                    }
                    PrLifecycleState::Open => {}
                }

                if fresh_pr.head_sha != request.head_sha {
                    return Err((
                        false,
                        ActionOutcome::Stale {
                            message: "New commit pushed. Nothing merged.".to_owned(),
                        },
                    ));
                }
                if fresh_pr.base_branch != request.base_branch {
                    return Err((
                        false,
                        ActionOutcome::Stale {
                            message: "Target branch changed. Nothing merged.".to_owned(),
                        },
                    ));
                }
                if fresh_pr.in_merge_queue {
                    return Err((
                        false,
                        ActionOutcome::Stale {
                            message: "Pull request is already in the merge queue.".to_owned(),
                        },
                    ));
                }
                if !is_merge_ready(&fresh_pr) {
                    return Err((
                        false,
                        ActionOutcome::Stale {
                            message: "Pull request is no longer ready to merge. Nothing merged."
                                .to_owned(),
                        },
                    ));
                }
                if role == Role::Reviewer && !has_effective_approval(&fresh_pr) {
                    return Err((
                        false,
                        ActionOutcome::Refused {
                            message: "Approve this pull request before merging.".to_owned(),
                        },
                    ));
                }
                if !is_direct_merge_eligible(
                    &fresh_pr,
                    role,
                    &maintainer_repos,
                    false,
                    false,
                    false,
                ) {
                    return Err((
                        false,
                        ActionOutcome::Refused {
                            message: "Pull request is not eligible for direct merge.".to_owned(),
                        },
                    ));
                }
                if fresh_pr.merge_queue_enabled {
                    if request.method.is_some() {
                        return Err((
                            false,
                            ActionOutcome::Stale {
                                message:
                                    "Target branch requires a merge queue. Reopen merge confirmation."
                                        .to_owned(),
                            },
                        ));
                    }
                } else {
                    let Some(method) = request.method else {
                        return Err((
                            false,
                            ActionOutcome::Refused {
                                message: "Choose a merge method before confirming.".to_owned(),
                            },
                        ));
                    };
                    let Some(allowed) = fresh_pr.repo_merge_methods else {
                        return Err((
                            false,
                            ActionOutcome::Refused {
                                message:
                                    "Repository merge settings could not be verified. Refresh and try again."
                                        .to_owned(),
                            },
                        ));
                    };
                    if !allowed.allows(method) {
                        return Err((
                            false,
                            ActionOutcome::Stale {
                                message: "Selected merge method is not allowed by this repository."
                                    .to_owned(),
                            },
                        ));
                    }
                }

                Ok((gate_guard, fresh_pr))
            };

            // Pre-flight verification honors cancellation; once `gh pr merge` starts, allow it
            // to complete cleanly rather than killing it mid-request.
            let preflight_res = tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                res = preflight => res,
            };
            if cancel.is_cancelled() {
                return;
            }

            let (signed_out, outcome) = match preflight_res {
                Err((signed_out, outcome)) => (signed_out, outcome),
                Ok((_gate_guard, fresh_pr)) => {
                    let target_base = clean_single_line(&fresh_pr.base_branch);
                    match merger
                        .merge_pr(&pr_key, &request.head_sha, request.method)
                        .await
                    {
                        Ok(()) => {
                            tokio::select! {
                                biased;
                                () = cancel.cancelled() => {}
                                _ = fetch_pr_detail_for_merge_verification(
                                    reader.as_ref(),
                                    &store,
                                    clock.as_ref(),
                                    &pr_key,
                                ) => {}
                            }
                            let msg = if fresh_pr.merge_queue_enabled {
                                format!(
                                    "Added {} to the merge queue for {target_base}.",
                                    pr_key.slug()
                                )
                            } else {
                                format!("Merged {} into {target_base}.", pr_key.slug())
                            };
                            (false, ActionOutcome::Accepted { message: msg })
                        }
                        Err(MergeError::AuthRequired(_)) => (
                            true,
                            ActionOutcome::Refused {
                                message: "Signed out. Run `gh auth login`.".to_owned(),
                            },
                        ),
                        Err(MergeError::HeadChanged(_)) => {
                            tokio::select! {
                                biased;
                                () = cancel.cancelled() => {}
                                _ = fetch_pr_detail_for_merge_verification(
                                    reader.as_ref(),
                                    &store,
                                    clock.as_ref(),
                                    &pr_key,
                                ) => {}
                            }
                            (
                                false,
                                ActionOutcome::Stale {
                                    message: "New commit pushed. Nothing merged.".to_owned(),
                                },
                            )
                        }
                        Err(err) => {
                            tokio::select! {
                                biased;
                                () = cancel.cancelled() => {}
                                _ = fetch_pr_detail_for_merge_verification(
                                    reader.as_ref(),
                                    &store,
                                    clock.as_ref(),
                                    &pr_key,
                                ) => {}
                            }
                            (
                                false,
                                ActionOutcome::Refused {
                                    message: clean_single_line(&err.to_string()),
                                },
                            )
                        }
                    }
                }
            };

            tokio::select! {
                biased;
                () = cancel.cancelled() => {}
                _ = tx.send(ActorEvent::DirectMerge {
                    request_id,
                    pr_key,
                    signed_out,
                    result: Ok(outcome),
                }) => {}
            }
        });
        self.in_flight_direct_merge_tasks
            .lock()
            .await
            .insert(request_id, handle);
    }

    #[allow(clippy::too_many_lines)]
    async fn handle_bg_event(
        &mut self,
        event: ActorEvent,
        snapshot_tx: &watch::Sender<Arc<DashboardSnapshot>>,
        bg_tx: &mpsc::Sender<ActorEvent>,
    ) {
        match event {
            ActorEvent::Readiness { readiness } => {
                self.provider_readiness = readiness.to_vec();
                if let Ok(snap) = self.rebuild_and_evaluate_alerts(false, Some(bg_tx)).await {
                    let _ = snapshot_tx.send(Arc::new(snap));
                }
            }
            ActorEvent::LivenessProbeResult {
                rex_blocks,
                claude_statuses,
                observed_at,
            } => {
                self.handle_liveness_probe_result(
                    rex_blocks,
                    claude_statuses,
                    observed_at,
                    snapshot_tx,
                    bg_tx,
                )
                .await;
            }
            ActorEvent::Refresh {
                engine,
                resolved_viewer,
                signed_out_from_viewer,
                result,
                probed_readiness,
                next_delay_override,
            } => {
                let mut engine = *engine;
                engine.set_cadence(self.active_refresh_cadence());
                self.refresh_engine = Some(engine);
                if let Some(viewer) = resolved_viewer {
                    let login_changed = !clean_single_line(&viewer.login)
                        .eq_ignore_ascii_case(&clean_single_line(&self.viewer.login));
                    if login_changed {
                        self.deferred_alerts.clear();
                    }
                    self.viewer = viewer;
                }
                if signed_out_from_viewer {
                    self.signed_out = true;
                }

                match result {
                    Ok(
                        RefreshOutcome::Completed { rate_limit, .. }
                        | RefreshOutcome::Partial { rate_limit, .. },
                    ) => {
                        self.signed_out = false;
                        self.rate_limited = false;
                        if let Some(rl) = rate_limit {
                            self.last_rate_limit_remaining = Some(rl.remaining);
                        }
                    }
                    Ok(RefreshOutcome::Coalesced { .. }) => {}
                    Ok(RefreshOutcome::DeferredByBudget { .. }) => {
                        self.rate_limited = true;
                    }
                    Err(GitHubError::AuthRequired(_)) => {
                        self.signed_out = true;
                    }
                    Err(GitHubError::RateLimited { remaining, .. }) => {
                        self.rate_limited = true;
                        self.last_rate_limit_remaining = Some(remaining);
                    }
                    Err(err) => {
                        debug!(error = %err, "refresh cycle failed; keeping cached snapshots");
                    }
                }

                // Always derive the next scheduled delay from the actor's CURRENT focus and
                // active `[refresh]` config so coalesced focus-gain refreshes or focus/config
                // changes during an in-flight refresh never retain a stale unfocused timer.
                let _ = next_delay_override;
                self.next_scheduled_delay =
                    self.compute_scheduled_delay(self.last_rate_limit_remaining);

                if let Some(readiness) = probed_readiness {
                    self.provider_readiness = readiness.to_vec();
                }

                self.refreshing = self.is_refreshing();
                if self.auto_start_network_refresh {
                    self.scheduled_deadline =
                        Some(tokio::time::Instant::now() + self.next_scheduled_delay);
                }

                let waiters = std::mem::take(&mut self.pending_refresh_waiters);
                let waiter_outcome = if waiters.is_empty() {
                    None
                } else {
                    let outcome = if self.signed_out {
                        ActionOutcome::Refused {
                            message: "Signed out. Run `gh auth login`.".to_owned(),
                        }
                    } else {
                        ActionOutcome::Accepted {
                            message: "Refreshed pull requests.".to_owned(),
                        }
                    };
                    if let Some(last) = waiters.last() {
                        let (kind, message) = outcome.record_kind_and_message();
                        self.last_outcome = Some(ActionOutcomeRecord {
                            action_id: last.action_id,
                            kind,
                            message,
                            completed_at: self.clock.now(),
                        });
                    }
                    Some(outcome)
                };
                self.update_pending_action_id();
                self.hold_retry_after.clear();

                if let Ok(ver) = self.store.data_version().await {
                    self.last_data_version = ver;
                }
                if let Ok(snap) = self.rebuild_and_evaluate_alerts(true, Some(bg_tx)).await {
                    let _ = snapshot_tx.send(Arc::new(snap));
                }

                if let Some(outcome) = waiter_outcome {
                    for waiter in waiters {
                        let _ = waiter.reply.send(Ok(outcome.clone()));
                    }
                }
            }
            ActorEvent::ForcePr {
                request_id,
                verified_hold_key,
                verified_hold_terminal,
                signed_out,
                result,
            } => {
                let waiter = self.pending_force_pr_waiters.remove(&request_id);
                self.refreshing = self.is_refreshing();
                self.update_pending_action_id();

                if signed_out {
                    self.signed_out = true;
                } else if result.is_ok() {
                    self.signed_out = false;
                }

                if let Some(hold_key) = verified_hold_key
                    && verified_hold_terminal
                {
                    self.verified_hold_revisions.insert(hold_key.clone());
                    self.hold_retry_after.remove(&hold_key);
                }

                if let Some(w) = waiter {
                    let completed_at = self.clock.now();
                    match &result {
                        Ok(outcome) => {
                            let (kind, message) = outcome.record_kind_and_message();
                            self.last_outcome = Some(ActionOutcomeRecord {
                                action_id: w.action_id,
                                kind,
                                message,
                                completed_at,
                            });
                        }
                        Err(err) => {
                            self.last_outcome = Some(ActionOutcomeRecord {
                                action_id: w.action_id,
                                kind: ActionOutcomeKind::Failed,
                                message: clean_single_line(&err.to_string()),
                                completed_at,
                            });
                        }
                    }

                    if let Ok(ver) = self.store.data_version().await {
                        self.last_data_version = ver;
                    }
                    if let Ok(snap) = self.rebuild_and_evaluate_alerts(true, Some(bg_tx)).await {
                        let _ = snapshot_tx.send(Arc::new(snap));
                    }
                    let _ = w.reply.send(result);
                }
            }
            ActorEvent::DirectMerge {
                request_id,
                pr_key,
                signed_out,
                result,
            } => {
                self.in_flight_direct_merge_prs.remove(&pr_key);
                let _ = self
                    .in_flight_direct_merge_tasks
                    .lock()
                    .await
                    .remove(&request_id);
                let waiter = self.pending_direct_merges.remove(&request_id);
                self.update_pending_action_id();

                if signed_out {
                    self.signed_out = true;
                } else if matches!(result, Ok(ActionOutcome::Accepted { .. })) {
                    self.signed_out = false;
                }

                if let Some(w) = waiter {
                    let completed_at = self.clock.now();
                    match &result {
                        Ok(outcome) => {
                            let (kind, message) = outcome.record_kind_and_message();
                            self.last_outcome = Some(ActionOutcomeRecord {
                                action_id: w.action_id,
                                kind,
                                message,
                                completed_at,
                            });
                        }
                        Err(err) => {
                            self.last_outcome = Some(ActionOutcomeRecord {
                                action_id: w.action_id,
                                kind: ActionOutcomeKind::Failed,
                                message: clean_single_line(&err.to_string()),
                                completed_at,
                            });
                        }
                    }

                    if let Ok(ver) = self.store.data_version().await {
                        self.last_data_version = ver;
                    }
                    if let Ok(snap) = self.rebuild_and_evaluate_alerts(true, Some(bg_tx)).await {
                        let _ = snapshot_tx.send(Arc::new(snap));
                    }
                    let _ = w.reply.send(result);
                }
            }
            ActorEvent::HoldVerification {
                hold_id,
                revision,
                result,
            } => {
                // Ignore stale completion if a newer revision already superseded this hold.
                let is_current = self
                    .in_flight_hold_verifications
                    .get(&hold_id)
                    .is_some_and(|(rev, _)| *rev == revision);
                if !is_current {
                    return;
                }
                self.in_flight_hold_verifications.remove(&hold_id);

                let key = (hold_id.clone(), revision);
                let mut should_rebuild = false;
                match *result {
                    Ok(outcome) => {
                        if outcome.verification.can_confirm()
                            || outcome.verification.is_superseded()
                        {
                            self.verified_hold_revisions.insert(key.clone());
                            self.hold_retry_after.remove(&key);
                        } else {
                            self.hold_retry_after
                                .insert(key, tokio::time::Instant::now() + Duration::from_secs(5));
                        }
                        if outcome.persisted {
                            should_rebuild = true;
                        }
                    }
                    Err(FlowError::AuthRequired(_)) => {
                        self.signed_out = true;
                        self.hold_retry_after
                            .insert(key, tokio::time::Instant::now() + Duration::from_secs(5));
                        should_rebuild = true;
                    }
                    Err(err) => {
                        debug!(
                            error = %err,
                            hold_id = %hold_id,
                            revision,
                            "automatic hold verification failed"
                        );
                        self.hold_retry_after
                            .insert(key, tokio::time::Instant::now() + Duration::from_secs(5));
                    }
                }

                if should_rebuild {
                    if let Ok(ver) = self.store.data_version().await {
                        self.last_data_version = ver;
                    }
                    if let Ok(snap) = self.rebuild_and_evaluate_alerts(true, Some(bg_tx)).await {
                        let _ = snapshot_tx.send(Arc::new(snap));
                    }
                }
            }
            ActorEvent::Backfill { result } => {
                self.backfill_in_flight = false;
                let _queued_week = self.pending_backfill_week.take();
                match result {
                    Ok(BackfillOutcome::Completed { .. } | BackfillOutcome::AlreadyCurrent) => {
                        // Re-evaluate watermark coverage against the CURRENTLY selected week's
                        // 8-week window before ever publishing `Complete`; if the user navigated
                        // to an older week while the earlier backfill was in flight, immediately
                        // launch the follow-up backfill and keep `Loading`.
                        let target_week = self.selected_iso_week;
                        if self.auto_start_network_refresh {
                            self.spawn_background_backfill(target_week, bg_tx).await;
                        } else {
                            self.backfill_state = BackfillState::Complete;
                        }
                    }
                    Ok(BackfillOutcome::DeferredLowQuota { .. }) => {
                        self.backfill_state = BackfillState::DeferredLowQuota;
                    }
                    Ok(BackfillOutcome::DeferredByBudget { .. }) => {
                        self.backfill_state = BackfillState::Idle;
                    }
                    Err(GitHubError::AuthRequired(_)) => {
                        self.signed_out = true;
                        self.backfill_state = BackfillState::Idle;
                    }
                    Err(err) => {
                        debug!(error = %err, "historical week backfill failed; keeping cached metrics");
                        self.backfill_state = BackfillState::Idle;
                    }
                }
                if let Ok(ver) = self.store.data_version().await {
                    self.last_data_version = ver;
                }
                if let Ok(snap) = self.rebuild_and_evaluate_alerts(false, Some(bg_tx)).await {
                    let _ = snapshot_tx.send(Arc::new(snap));
                }
            }
            ActorEvent::ReportWritten { iso_week, result } => {
                self.writing_report_week = None;
                let _ = self.in_flight_report_task.lock().await.take();
                let waiter = self.pending_report_waiter.take();
                self.update_pending_action_id();

                let outcome = match result {
                    Ok(saved) => {
                        if matches!(saved.status, ReportStatus::Failed { .. }) {
                            if let ReportStatus::Failed { ref reason } = saved.status {
                                self.failed_report_week =
                                    Some((iso_week, clean_single_line(reason)));
                            }
                        } else {
                            // Clear reminder strictly for the target `iso_week` ONLY after
                            // report generation and local persistence succeed.
                            self.cleared_reminder_weeks.insert(iso_week);
                            if self
                                .failed_report_week
                                .as_ref()
                                .is_some_and(|(w, _)| *w == iso_week)
                            {
                                self.failed_report_week = None;
                            }
                        }
                        let name = saved
                            .path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map_or_else(|| format!("{iso_week}.md"), clean_single_line);
                        let msg = match saved.status {
                            ReportStatus::Draft => format!("Draft saved ({name})."),
                            ReportStatus::NeedsReview => format!("Check marked claims ({name})."),
                            ReportStatus::FactsOnly => {
                                format!("Agent unavailable. Facts saved ({name}).")
                            }
                            ReportStatus::Failed { reason } => reason,
                            ReportStatus::Absent | ReportStatus::Writing => {
                                format!("Saved {name}.")
                            }
                        };
                        Ok(ActionOutcome::Accepted { message: msg })
                    }
                    Err(err) => {
                        let reason = clean_single_line(&err.to_string());
                        self.failed_report_week = Some((iso_week, reason.clone()));
                        Ok(ActionOutcome::Refused { message: reason })
                    }
                };

                if let Some(w) = waiter {
                    let completed_at = self.clock.now();
                    if let Ok(ref out) = outcome {
                        let (kind, message) = out.record_kind_and_message();
                        self.last_outcome = Some(ActionOutcomeRecord {
                            action_id: w.action_id,
                            kind,
                            message,
                            completed_at,
                        });
                    }
                    if let Ok(ver) = self.store.data_version().await {
                        self.last_data_version = ver;
                    }
                    if let Ok(snap) = self.rebuild_and_evaluate_alerts(false, Some(bg_tx)).await {
                        let _ = snapshot_tx.send(Arc::new(snap));
                    }
                    let _ = w.reply.send(outcome);
                } else if let Ok(snap) = self.rebuild_and_evaluate_alerts(false, Some(bg_tx)).await
                {
                    let _ = snapshot_tx.send(Arc::new(snap));
                }
            }
        }
    }

    async fn spawn_background_backfill(
        &mut self,
        selected_week: IsoWeek,
        bg_tx: &mpsc::Sender<ActorEvent>,
    ) {
        if self.network_cancel.is_cancelled() {
            return;
        }
        if self.backfill_in_flight {
            // Track the latest requested week so completion re-checks coverage and launches a
            // follow-up backfill rather than silently discarding navigation to an older week.
            self.pending_backfill_week = Some(selected_week);
            return;
        }
        self.pending_backfill_week = None;
        let config = self.config_reloader.active_config().clone();
        if config.owners.is_empty() {
            return;
        }
        let rolling = selected_week.rolling_eight_weeks();
        let current_week = IsoWeek::from_timestamp_in_tz(self.clock.now(), &self.time_zone);
        let (chart_weeks, _) = anchored_chart_window(selected_week, current_week);
        let window_start = rolling[0]
            .min(chart_weeks[0])
            .start_timestamp(&self.time_zone);

        // Skip spawning when every configured owner already covers the requested window.
        let watermarks = self
            .store
            .load_all_backfill_watermarks()
            .await
            .unwrap_or_default();
        let already_covered = config.owners.iter().all(|owner| {
            watermarks.iter().any(|wm| {
                wm.owner.eq_ignore_ascii_case(owner) && wm.backfilled_before <= window_start
            })
        });
        if already_covered {
            self.backfill_state = BackfillState::Complete;
            return;
        }

        // Check low-quota guard eagerly so UI surfaces DeferredLowQuota immediately.
        if let Ok(meta) = self.store.load_refresh_metadata().await
            && RefreshEngine::<DynReader, DynClock>::should_defer_backfill(
                meta.rate_limit_remaining,
            )
        {
            self.backfill_state = BackfillState::DeferredLowQuota;
            return;
        }

        self.backfill_in_flight = true;
        self.backfill_state = BackfillState::Loading { estimated_secs: 18 };

        let reader = self.reader.clone();
        let store = self.store.clone();
        let clock = self.clock.clone();
        let tz = self.time_zone.clone();
        let owners = config.owners;
        let cancel = self.network_cancel.child_token();
        let tx = bg_tx.clone();

        tokio::spawn(async move {
            let res = tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                r = run_historical_backfill(reader.as_ref(), &store, clock.as_ref(), &owners, window_start, &tz) => r,
            };
            tokio::select! {
                biased;
                () = cancel.cancelled() => {}
                _ = tx.send(ActorEvent::Backfill { result: res }) => {}
            }
        });
    }

    #[allow(clippy::too_many_lines)]
    async fn spawn_write_report(
        &mut self,
        action_id: u64,
        raw_iso_week: String,
        reply: oneshot::Sender<Result<ActionOutcome, BackendError>>,
        snapshot_tx: &watch::Sender<Arc<DashboardSnapshot>>,
        bg_tx: &mpsc::Sender<ActorEvent>,
    ) {
        if self.network_cancel.is_cancelled() {
            let _ = reply.send(Err(BackendError::ShuttingDown));
            return;
        }
        let now = self.clock.now();
        let current_week = IsoWeek::from_timestamp_in_tz(now, &self.time_zone);
        let clean = clean_single_line(&raw_iso_week);
        let target_week = match IsoWeek::parse(&clean) {
            Ok(w) if w <= current_week => w,
            Ok(_) => {
                let outcome = ActionOutcome::Refused {
                    message: "Cannot draft a weekly report for a future week.".to_owned(),
                };
                let (kind, message) = outcome.record_kind_and_message();
                self.last_outcome = Some(ActionOutcomeRecord {
                    action_id,
                    kind,
                    message,
                    completed_at: now,
                });
                let _ = reply.send(Ok(outcome));
                return;
            }
            Err(_) => {
                let outcome = ActionOutcome::Refused {
                    message: format!("Invalid ISO week {clean:?}; expected YYYY-WNN."),
                };
                let (kind, message) = outcome.record_kind_and_message();
                self.last_outcome = Some(ActionOutcomeRecord {
                    action_id,
                    kind,
                    message,
                    completed_at: now,
                });
                let _ = reply.send(Ok(outcome));
                return;
            }
        };

        if self.writing_report_week.is_some() {
            let _ = reply.send(Ok(ActionOutcome::Refused {
                message: "Weekly report is already writing locally.".to_owned(),
            }));
            return;
        }

        let reports_dir = match resolve_reports_dir(self.reports_dir.as_deref()) {
            Ok(dir) => dir,
            Err(err) => {
                let _ = reply.send(Ok(ActionOutcome::Refused {
                    message: clean_single_line(&err.to_string()),
                }));
                return;
            }
        };

        self.selected_iso_week = target_week;
        self.writing_report_week = Some(target_week);
        if self
            .failed_report_week
            .as_ref()
            .is_some_and(|(w, _)| *w == target_week)
        {
            self.failed_report_week = None;
        }
        self.pending_report_waiter = Some(ReportWriteWaiter { action_id, reply });
        self.update_pending_action_id();

        // Publish `ReportStatus::Writing` immediately so the UI shows `"Writing locally"`.
        if let Ok(snap) = self.rebuild_and_evaluate_alerts(false, Some(bg_tx)).await {
            let _ = snapshot_tx.send(Arc::new(snap));
        }

        let store = self.store.clone();
        let config = self.config_reloader.active_config().clone();
        let viewer = self.viewer.clone();
        let runner = self.runner.clone();
        let agent_env = self.agent_env.clone();
        let clock = self.clock.clone();
        let tz = self.time_zone.clone();
        let cancel = self.network_cancel.child_token();
        let tx = bg_tx.clone();
        #[cfg(test)]
        let phase2_entered = self.report_phase2_entered.clone();

        if self.network_cancel.is_cancelled() {
            self.writing_report_week = None;
            if let Some(waiter) = self.pending_report_waiter.take() {
                let _ = waiter.reply.send(Err(BackendError::ShuttingDown));
            }
            self.update_pending_action_id();
            return;
        }

        let handle = tokio::spawn(async move {
            // Phase 1 (cancellable on shutdown): load facts and run optional print-mode agent.
            let work_cancel = cancel.clone();
            let prepared = tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                res = async {
                    let loaded = compute_weekly_metrics_from_store(
                        &store,
                        &config,
                        &viewer,
                        target_week,
                        current_week,
                        clock.now(),
                        &tz,
                    )
                    .await?;
                    let facts = build_weekly_report_facts(
                        loaded.metrics,
                        &loaded.prs,
                        &viewer.login,
                        &config,
                        &tz,
                    );
                    let generated = generate_weekly_report(
                        &facts,
                        config.agent.report,
                        runner.as_ref(),
                        agent_env.as_ref(),
                        &work_cancel,
                    )
                    .await;
                    Ok::<_, crate::report::ReportError>(generated)
                } => res,
            };
            if cancel.is_cancelled() {
                return;
            }

            // Phase 2 (shielded atomic local persistence): never abort mid-write on shutdown so
            // disk bytes and SQLite report metadata always settle atomically under both locks.
            #[cfg(test)]
            if let Some(notify) = phase2_entered {
                notify.notify_one();
            }
            let res = match prepared {
                Ok(generated) => {
                    save_weekly_report_local(
                        &reports_dir,
                        target_week,
                        &generated.markdown,
                        generated.status,
                        &store,
                        clock.as_ref(),
                    )
                    .await
                }
                Err(err) => Err(err),
            };
            tokio::select! {
                biased;
                () = cancel.cancelled() => {}
                _ = tx.send(ActorEvent::ReportWritten {
                    iso_week: target_week,
                    result: res,
                }) => {}
            }
        });
        *self.in_flight_report_task.lock().await = Some(handle);
    }

    fn schedule_pending_hold_verifications(
        &mut self,
        open_holds: &[HoldRecord],
        bg_tx: &mpsc::Sender<ActorEvent>,
    ) {
        if self.network_cancel.is_cancelled() {
            return;
        }

        let active_revisions: BTreeMap<&str, u64> = open_holds
            .iter()
            .map(|h| (h.id.as_str(), h.revision))
            .collect();

        // Cancel any in-flight verification whose hold closed or moved to a newer revision.
        let stale_ids: Vec<String> = self
            .in_flight_hold_verifications
            .iter()
            .filter_map(|(id, (rev, _))| {
                if active_revisions.get(id.as_str()) == Some(rev) {
                    None
                } else {
                    Some(id.clone())
                }
            })
            .collect();
        for id in stale_ids {
            if let Some((_, token)) = self.in_flight_hold_verifications.remove(&id) {
                token.cancel();
            }
        }

        self.hold_retry_after
            .retain(|(id, rev), _| active_revisions.get(id.as_str()) == Some(rev));

        let now_instant = tokio::time::Instant::now();
        let now_wall = self.clock.now();
        for hold in open_holds {
            let key = (hold.id.clone(), hold.revision);
            if hold.verification.can_confirm() || hold.verification.is_superseded() {
                self.verified_hold_revisions.insert(key);
                continue;
            }
            if !hold.is_heartbeat_fresh(now_wall) {
                continue;
            }
            if !matches!(
                hold.verification,
                HoldVerification::CacheLag | HoldVerification::Offline
            ) {
                continue;
            }
            if self.verified_hold_revisions.contains(&key) {
                continue;
            }
            if self
                .in_flight_hold_verifications
                .get(&hold.id)
                .is_some_and(|(rev, _)| *rev == hold.revision)
            {
                continue;
            }
            if self
                .hold_retry_after
                .get(&key)
                .is_some_and(|until| now_instant < *until)
            {
                continue;
            }

            let child_cancel = self.network_cancel.child_token();
            self.in_flight_hold_verifications
                .insert(hold.id.clone(), (hold.revision, child_cancel.clone()));

            let hold_clone = hold.clone();
            let reader = self.reader.clone();
            let store = self.store.clone();
            let clock = self.clock.clone();
            let tracker = self.hold_tracker.clone();
            let maintainer_repos = self.config_reloader.active_config().maintainer_repos();
            let tx = bg_tx.clone();

            tokio::spawn(async move {
                let res = tokio::select! {
                    biased;
                    () = child_cancel.cancelled() => return,
                    outcome = fetch_and_verify_hold_revision_with_maintainers(
                        reader.as_ref(),
                        &store,
                        clock.as_ref(),
                        &hold_clone,
                        tracker.as_ref(),
                        &maintainer_repos,
                    ) => outcome,
                };
                let event = ActorEvent::HoldVerification {
                    hold_id: hold_clone.id,
                    revision: hold_clone.revision,
                    result: Box::new(res),
                };
                tokio::select! {
                    biased;
                    () = child_cancel.cancelled() => {}
                    _ = tx.send(event) => {}
                }
            });
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn dispatch_start_workflow(
        &mut self,
        pr_key: PrKey,
        workflow: WorkflowKind,
        provider_override: Option<AgentProvider>,
        finish_override: Option<FinishMode>,
    ) -> Result<ActionOutcome, BackendError> {
        if self.in_flight_direct_merge_prs.contains(&pr_key) {
            return Ok(ActionOutcome::Refused {
                message: "A merge is already in progress for this pull request.".to_owned(),
            });
        }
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

        match start_workflow_session_on(
            req,
            &config,
            &self.store,
            self.runner.as_ref(),
            self.agent_env.as_ref(),
            self.clock.as_ref(),
            self.session_host,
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
                // A fresh launch owns the process. A resume or attach above is only a client.
                if self.session_host == SessionHost::Embedded {
                    self.embedded
                        .insert(session.session_id.clone(), session.pr_key.clone());
                }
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

    fn owns_terminal(&self, target: &SessionTarget) -> bool {
        self.embedded.get(&target.session_id) == Some(&target.pr_key)
    }

    // Only the owning host closes its PTY. Running the provider's background stop
    // command here would target a different kind of session.
    async fn finish_embedded(
        &mut self,
        target: SessionTarget,
        unexpected: bool,
    ) -> Result<ActionOutcome, BackendError> {
        let id = target.session_id;
        let now = self.clock.now();
        let changed = if unexpected {
            self.store
                .mark_session_unexpectedly_stopped(id.clone(), target.pr_key, now)
                .await?
        } else {
            matches!(
                self.store
                    .stop_session_matching(id.clone(), target.pr_key, now)
                    .await?,
                crate::store::StopSessionStoreOutcome::Stopped { .. }
            )
        };
        self.embedded.remove(&id);
        if changed {
            return Ok(ActionOutcome::Accepted {
                message: if unexpected {
                    "Session exited. Start a new workflow to continue."
                } else {
                    "Session stopped."
                }
                .to_owned(),
            });
        }
        Ok(ActionOutcome::Stale {
            message: "Session already ended.".to_owned(),
        })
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

    #[allow(clippy::too_many_lines)]
    async fn rebuild_and_evaluate_alerts(
        &mut self,
        allow_prune_alerts: bool,
        bg_tx: Option<&mpsc::Sender<ActorEvent>>,
    ) -> Result<DashboardSnapshot, BackendError> {
        let now = self.clock.now();
        let config_state = self.config_reloader.snapshot();
        let config = &config_state.active;

        // Capture alert sequence watermark BEFORE reading snapshots/sessions/holds/questions so
        // cross-window pruning never deletes alerts claimed concurrently after this snapshot view.
        let alert_watermark = if self.alerts_enabled {
            Some(self.store.load_alert_watermark().await?)
        } else {
            None
        };

        let stored_snapshots = self.store.load_snapshots().await?;
        let refresh_meta = self.store.load_refresh_metadata().await?;
        let stored_sessions = self.store.load_sessions().await?;
        let open_holds = self.store.load_open_holds().await?;
        let open_questions = self.store.load_open_questions().await?;

        if clean_single_line(&self.viewer.login).is_empty()
            && refresh_meta.cached_viewer().is_some()
        {
            self.viewer = restore_viewer_from_metadata(&self.viewer, &refresh_meta);
        }

        let session_by_id: BTreeMap<&str, &StoredSession> = stored_sessions
            .iter()
            .map(|s| (s.session_id.as_str(), s))
            .collect();
        let pr_by_key: BTreeMap<&PrKey, &PullRequest> = stored_snapshots
            .iter()
            .map(|s| (&s.pr.key, &s.pr))
            .collect();

        // Scan every live open hold on EVERY snapshot rebuild (including after unrelated
        // UserActions) and schedule prioritized non-blocking background verification when needed.
        if let Some(tx) = bg_tx {
            let live_holds: Vec<HoldRecord> = open_holds
                .iter()
                .filter(|hold| {
                    is_live_open_hold(
                        hold,
                        pr_by_key.get(&hold.pr_key).copied(),
                        session_by_id.get(hold.session_id.as_str()).copied(),
                        now,
                    )
                })
                .cloned()
                .collect();
            self.schedule_pending_hold_verifications(&live_holds, tx);
        }

        let mut open_hold_by_session: BTreeMap<String, HoldRecord> = BTreeMap::new();
        let mut open_hold_by_pr: BTreeMap<PrKey, HoldRecord> = BTreeMap::new();
        for hold in open_holds {
            let pr = pr_by_key.get(&hold.pr_key).copied();
            let sess = session_by_id.get(hold.session_id.as_str()).copied();
            let hold_still_relevant = hold.is_open()
                && !hold.verification.is_superseded()
                && pr.is_none_or(|p| p.state == PrLifecycleState::Open)
                && sess.is_none_or(|s| !s.stopped && !s.watching);
            if hold_still_relevant {
                open_hold_by_session.insert(hold.session_id.clone(), hold.clone());
            }
            if is_live_open_hold(&hold, pr, sess, now) {
                open_hold_by_pr.insert(hold.pr_key.clone(), hold);
            }
        }

        let mut open_question_by_session: BTreeMap<String, QuestionRecord> = BTreeMap::new();
        let mut open_question_by_pr: BTreeMap<PrKey, QuestionRecord> = BTreeMap::new();
        for question in open_questions {
            open_question_by_session.insert(question.session_id.clone(), question.clone());
            open_question_by_pr.insert(question.pr_key.clone(), question);
        }

        let mut active_pr_keys: BTreeSet<PrKey> = BTreeSet::new();
        let mut visible_sessions: Vec<StoredSession> = Vec::new();
        for sess in &stored_sessions {
            if !sess.stopped {
                active_pr_keys.insert(sess.pr_key.clone());
                visible_sessions.push(sess.clone());
            }
        }
        // Surface the latest unresolved unexpected exit per PR when no active replacement exists
        // so confirmed stops remain visible until dismissed, replaced, completed, or PR closed.
        let mut seen_unexpected_prs: BTreeSet<PrKey> = BTreeSet::new();
        for sess in &stored_sessions {
            if sess.stopped
                && sess.unexpected_exit_at.is_some()
                && !active_pr_keys.contains(&sess.pr_key)
                && seen_unexpected_prs.insert(sess.pr_key.clone())
            {
                visible_sessions.push(sess.clone());
            }
        }

        let mut agent_states: Vec<AgentSessionState> = Vec::with_capacity(visible_sessions.len());
        let mut session_by_pr: BTreeMap<PrKey, StoredSession> = BTreeMap::new();
        for sess in &visible_sessions {
            let q = open_question_by_session.get(&sess.session_id).cloned();
            let h = open_hold_by_session.get(&sess.session_id).cloned();
            agent_states.push(sess.clone().into_agent_state(q, h));
            session_by_pr
                .entry(sess.pr_key.clone())
                .or_insert_with(|| sess.clone());
        }

        let prs: Vec<PullRequest> = stored_snapshots.iter().map(|s| s.pr.clone()).collect();
        let team_rules = config.team_rules();
        let configured_repos = config.configured_repos();
        let maintainer_repos = config.maintainer_repos();
        let calendar = WorkingCalendar::new(config.me.working_schedule(), self.time_zone.clone());
        let board_ctx = BoardContext {
            viewer: &self.viewer,
            teams: &team_rules,
            configured_repos: &configured_repos,
            maintainer_repos: &maintainer_repos,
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
            let mut next_launch = resolve_next_launch(config, &pr.key, team_key.as_deref(), None);
            if should_clamp_default_finish_to_hold(pr, &self.viewer, &config.update_bots) {
                next_launch.effective_finish = FinishMode::Hold;
            }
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

        // Evaluate alerts ONLY when alerts are enabled AND viewer identity is resolved; deferring
        // evaluation/claiming/pruning when viewer is unresolved prevents alerting on the user's
        // own cached PRs before first viewer lookup.
        let alert_cfg = config.alerts.to_core_alert_config();
        let viewer_resolved = !clean_single_line(&self.viewer.login).is_empty();
        let quiet_now = alert_cfg
            .quiet
            .is_some_and(|w| w.is_quiet_at(now, &self.time_zone));

        if self.alerts_enabled && viewer_resolved {
            let active_events =
                extract_active_alerts(&board, &prs, &agent_states, &self.viewer, now);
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
                        riposte_core::alert::coalesce_alerts(
                            &filtered,
                            coalesced.from_quiet_summary,
                        )
                    };
                    if let Some(mut final_alert) = to_send {
                        let batch_id = self.record_alert_feed_events(&final_alert.events, now);
                        final_alert.claim_id = Some(batch_id);
                        if let Err(err) = self.alert_tx.try_send((final_alert.clone(), alert_cfg)) {
                            debug!(error = %err, "alert dispatcher queue full or closed");
                        }
                        self.last_alert = Some(final_alert);
                    }
                }
            } else if !eval.mark_seen_keys.is_empty() {
                let claimed = self.store.claim_alerts(eval.mark_seen_keys, now).await?;
                if self.startup_alerts_seeded && !claimed.is_empty() {
                    let claimed_set: BTreeSet<&str> = claimed.iter().map(String::as_str).collect();
                    let newly_claimed: Vec<AlertEvent> = active_events
                        .iter()
                        .filter(|ev| claimed_set.contains(ev.dedup_key.as_str()))
                        .cloned()
                        .collect();
                    let _ = self.record_alert_feed_events(&newly_claimed, now);
                }
            }

            if !self.startup_alerts_seeded
                && (!stored_snapshots.is_empty() || refresh_meta.last_complete_refresh_at.is_some())
            {
                self.startup_alerts_seeded = true;
            }

            if allow_prune_alerts
                && let Some(watermark) = alert_watermark
                && (!stored_snapshots.is_empty() || refresh_meta.last_complete_refresh_at.is_some())
            {
                let keep: Vec<String> = eval.active_keys.into_iter().collect();
                let _ = self.store.prune_alerts_except(keep, watermark).await?;
            }
        } else {
            self.last_quiet_active = quiet_now;
        }

        let needs_you_count = board.all_needs_you_count;
        let tab_title = format_tab_title(needs_you_count, config.look.emoji);
        if self.emit_terminal_escapes
            && self.last_tab_title != Some((needs_you_count, config.look.emoji))
        {
            let _ = self.host.set_tab_title(needs_you_count, config.look.emoji);
            self.last_tab_title = Some((needs_you_count, config.look.emoji));
        }

        // Build live Week and Report snapshots purely from SQLite raw tables (never derived
        // caches), including holiday-aware last-working-day reminder state.
        let current_week = IsoWeek::from_timestamp_in_tz(now, &self.time_zone);
        let selected_week = self.selected_iso_week.min(current_week);
        let loaded_week = compute_weekly_metrics_from_store(
            &self.store,
            config,
            &self.viewer,
            selected_week,
            current_week,
            now,
            &self.time_zone,
        )
        .await?;

        let effective_backfill = if self.backfill_in_flight {
            BackfillState::Loading { estimated_secs: 18 }
        } else if loaded_week.backfill_covers_window {
            BackfillState::Complete
        } else if self.backfill_state == BackfillState::DeferredLowQuota {
            BackfillState::DeferredLowQuota
        } else {
            BackfillState::Idle
        };
        let week_snapshot = WeekSnapshot::from_metrics(&loaded_week.metrics, effective_backfill);

        let selected_week_str = selected_week.to_string();
        let stored_report = self
            .store
            .load_report(selected_week_str.clone())
            .await
            .unwrap_or(None);
        let current_week_report_succeeded = if selected_week == current_week {
            stored_report.as_ref().is_some_and(is_saved_report_success)
        } else {
            self.store
                .load_report(current_week.to_string())
                .await
                .unwrap_or(None)
                .as_ref()
                .is_some_and(is_saved_report_success)
        };
        let reminder_cleared =
            current_week_report_succeeded || self.cleared_reminder_weeks.contains(&current_week);
        let reminder_due = is_report_reminder_due(now, &calendar, reminder_cleared);

        let mut report_snapshot = build_report_snapshot(
            &selected_week_str,
            config.agent.report,
            stored_report.as_ref(),
            reminder_due,
        );
        if self.writing_report_week == Some(selected_week) {
            report_snapshot.status = ReportStatus::Writing;
        } else if stored_report.is_none()
            && let Some((failed_week, reason)) = &self.failed_report_week
            && *failed_week == selected_week
        {
            report_snapshot.status = ReportStatus::Failed {
                reason: reason.clone(),
            };
        }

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
                alert_feed: self.alert_feed.clone(),
                alert_feed_overflow: self.alert_feed_overflow.clone(),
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

fn is_live_open_hold(
    hold: &HoldRecord,
    pr: Option<&PullRequest>,
    session: Option<&StoredSession>,
    now: Timestamp,
) -> bool {
    if !hold.is_open() || !hold.is_heartbeat_fresh(now) || hold.verification.is_superseded() {
        return false;
    }
    if pr.is_some_and(|p| {
        p.state != PrLifecycleState::Open
            || (hold.verification.can_confirm()
                && !p.head_sha.is_empty()
                && p.head_sha != hold.head_sha)
    }) {
        return false;
    }
    if session.is_some_and(|s| s.stopped || s.watching) {
        return false;
    }
    true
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
        HoldDecisionRejection::Validation(HoldValidationError::Expired) => ActionOutcome::Stale {
            message: "Hold expired. Nothing sent.".to_owned(),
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

fn is_saved_report_success(stored: &crate::store::StoredReport) -> bool {
    matches!(
        stored.state.as_str(),
        "draft" | "needs_review" | "facts_only"
    )
}

fn build_report_snapshot(
    iso_week: &str,
    provider: AgentProvider,
    stored: Option<&crate::store::StoredReport>,
    reminder_due: bool,
) -> ReportSnapshot {
    let Some(report) = stored else {
        return ReportSnapshot {
            iso_week: iso_week.to_owned(),
            reminder_due,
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
    let can_open = !matches!(status, ReportStatus::Absent | ReportStatus::Failed { .. });
    ReportSnapshot {
        iso_week: report.iso_week.clone(),
        reminder_due,
        provider,
        status,
        local_path: Some(path),
        can_open,
    }
}

async fn has_active_workflow_or_decision(
    store: &StoreHandle,
    pr_key: &PrKey,
    pr: Option<&PullRequest>,
    now: Timestamp,
) -> Result<bool, StoreError> {
    let sessions = store.load_sessions().await?;
    if sessions.iter().any(|s| s.pr_key == *pr_key && !s.stopped) {
        return Ok(true);
    }
    let session_by_id: BTreeMap<&str, &StoredSession> = sessions
        .iter()
        .map(|s| (s.session_id.as_str(), s))
        .collect();
    if store.load_open_holds().await?.iter().any(|h| {
        h.pr_key == *pr_key
            && is_live_open_hold(
                h,
                pr,
                session_by_id.get(h.session_id.as_str()).copied(),
                now,
            )
    }) {
        return Ok(true);
    }
    if store.load_open_questions().await?.iter().any(|q| {
        q.pr_key == *pr_key
            && q.is_open()
            && session_by_id
                .get(q.session_id.as_str())
                .is_none_or(|s| !s.stopped)
    }) {
        return Ok(true);
    }
    Ok(false)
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
            overview_viewer_involved: false,
            detail_loaded: true,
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
            review_decision: None,
            required_approvals: 1,
            reviews: vec![Review {
                author: "mina".to_owned(),
                verdict: ReviewVerdict::Approved,
                submitted_at: Timestamp::from_second(now.as_second() - 900).expect("ts"),
                is_bot: false,
                commit_sha: Some("3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned()),
            }],
            review_requests: Vec::new(),
            review_requests_total: None,
            review_requests_truncated: false,
            resolved_threads: 2,
            total_threads: 2,
            review_threads: Vec::new(),
            threads_truncated: false,
            reviews_truncated: false,
            repo_merge_methods: None,
            merge_queue_enabled: false,
            in_merge_queue: false,
            viewer_permission: None,
            author_association: None,
            is_cross_repository: false,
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
                unexpected_exit_at: None,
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
                viewer_involved: true,
                state: PrLifecycleState::Open,
                created_at: teammate_pr.created_at,
                updated_at: teammate_pr.updated_at,
                merged_at: None,
                base_branch: "main".to_owned(),
                default_branch: "main".to_owned(),
                head_sha: teammate_pr.head_sha.clone(),
                check_rollup_state: Some("SUCCESS".to_owned()),
                merge_state_status: Some("CLEAN".to_owned()),
                review_decision: None,
                review_count: 0,
                thread_count: 0,
                comment_count: 0,
                author_association: None,
                is_cross_repository: false,
            }],
            rate_limit: RateLimitInfo {
                cost: 1,
                remaining: 4_900,
                reset_at: None,
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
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

        let deadline = Instant::now() + Duration::from_millis(500);
        while host.recorded_alerts().is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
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

        let commit_ok = backend
            .dispatch(UserAction::OpenCommit {
                pr_key: key("acme/api#121"),
                sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
            })
            .await
            .expect("open valid commit");
        assert!(matches!(
            commit_ok,
            ActionOutcome::FocusedExternal { ref message }
                if message.contains(
                    "https://github.com/acme/api/pull/121/commits/3f9c2ab49786adc0a21b56c0a556ea2193eb5d10"
                )
        ));
        let commit_bad = backend
            .dispatch(UserAction::OpenCommit {
                pr_key: key("acme/api#121"),
                sha: "../../evil".to_owned(),
            })
            .await
            .expect("reject malformed commit");
        assert!(matches!(commit_bad, ActionOutcome::Refused { .. }));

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

    #[tokio::test]
    async fn unresolved_viewer_on_unfocused_cached_startup_defers_alerts_for_own_pr() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(dir.path(), "owners = [\"acme\"]\n");
        let store = SqliteStore::open(dir.path().join("unresolved-viewer.db"))
            .await
            .expect("store");
        let now = ts("2026-03-18T14:30:00Z");

        // Cached PR authored by "jonas", with NO persisted viewer_login in RefreshMetadata.
        let own_pr = sample_pr("acme/web-app#95", "WEB-311 Mark months held", "jonas", now);
        store
            .upsert_snapshot(StoredSnapshot {
                pr: own_pr,
                overview_fingerprint: "fp-own".to_owned(),
                updated_at: now,
                detail_refreshed_at: Some(now),
            })
            .await
            .expect("seed own pr");

        let host = Arc::new(RecordingHost::new(HostCapabilities {
            osc7501_supported: true,
            ..HostCapabilities::default()
        }));

        let mut cfg = LiveBackendConfig::new(
            store.clone(),
            ConfigReloader::load(&cfg_path).expect("reloader"),
            Arc::new(FixtureReader::new(Viewer::new("jonas"))),
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            host.clone(),
            Arc::new(FakeClock::new(now)),
            TimeZone::UTC,
        );
        // Unresolved viewer + unfocused startup MUST emit zero alerts and write zero alerted rows.
        cfg.initial_viewer = Viewer::new("");
        cfg.initial_focused = false;
        cfg.auto_start_network_refresh = false;

        let backend = LiveBackend::start(cfg).await.expect("start");
        assert!(
            host.recorded_alerts().is_empty(),
            "unresolved viewer must not alert on user's own cached PR"
        );
        assert!(
            store.load_alerts().await.expect("alerts").is_empty(),
            "unresolved viewer must not write rows into alerted"
        );
        backend.shutdown().await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn external_hold_written_before_unrelated_action_still_verifies() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(
            dir.path(),
            r#"
owners = ["acme"]

[[team]]
key = "WEB"
repos = ["acme/web-app"]
finish = "hold"
"#,
        );
        let db_path = dir.path().join("hold-after-action.db");
        let store = SqliteStore::open(&db_path).await.expect("store");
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
            .expect("seed pr");

        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        reader.set_detail(pr);
        let clock = Arc::new(FakeClock::new(now));

        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader,
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(RecordingHost::default()),
            clock.clone(),
            TimeZone::UTC,
        );
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.auto_start_network_refresh = false;
        // Use maximum data_version poll interval so we prove the unrelated UserAction itself
        // triggers hold scanning/verification even after advancing last_data_version.
        cfg.data_version_poll_interval = MAX_DATA_VERSION_POLL_INTERVAL;

        let backend = LiveBackend::start(cfg).await.expect("start");
        let mut rx = backend.subscribe();

        // External process writes session + CacheLag hold right BEFORE an unrelated UserAction.
        let external_store = SqliteStore::open(&db_path).await.expect("external");
        external_store
            .upsert_session(StoredSession {
                session_id: "sess-ext-95".to_owned(),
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
                unexpected_exit_at: None,
                heartbeat_at: Some(now),
                state_changed_at: now,
                created_at: now,
                updated_at: now,
            })
            .await
            .expect("external session");
        external_store
            .upsert_hold_replacing_open(
                HoldRecord {
                    id: "hold-ext-95".to_owned(),
                    revision: 1,
                    session_id: "sess-ext-95".to_owned(),
                    pr_key: key("acme/web-app#95"),
                    head_sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
                    action_kind: HoldActionKind::Merge,
                    review_lines: Vec::new(),
                    merge_plan: Some(MergePlan {
                        method: MergeMethod::Squash,
                        base_branch: "main".to_owned(),
                        summary: Some("Squash into main".to_owned()),
                    }),
                    impact: Some("Deploys web-app".to_owned()),
                    readiness_evidence: None,
                    state: HoldState::Open,
                    verification: HoldVerification::CacheLag,
                    created_at: now,
                    heartbeat_at: Some(now),
                },
                now,
            )
            .await
            .expect("external hold");

        clock.advance(Duration::from_secs(2));
        // Dispatch an unrelated UserAction (SetFocused) before data_ticker fires.
        let res = backend
            .dispatch(UserAction::SetFocused { focused: false })
            .await
            .expect("set focused");
        assert!(matches!(res, ActionOutcome::Accepted { .. }));

        // Hold MUST still transition from CacheLag to Verified via background scan!
        let verified_snap = tokio::time::timeout(
            Duration::from_secs(2),
            wait_for_snapshot(&mut rx, |s| {
                s.pr_details
                    .get(&key("acme/web-app#95"))
                    .and_then(|d| d.hold_verification.as_ref())
                    .is_some_and(HoldVerification::can_confirm)
            }),
        )
        .await
        .expect("hold must verify promptly after unrelated UserAction");
        assert!(
            verified_snap
                .pr_details
                .get(&key("acme/web-app#95"))
                .and_then(|d| d.hold_verification.as_ref())
                .is_some_and(HoldVerification::can_confirm)
        );

        backend.shutdown().await;
    }

    #[derive(Debug)]
    struct GatedStalledReader {
        overview_entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        viewer: Viewer,
    }

    impl GitHubReader for GatedStalledReader {
        fn fetch_viewer(&self) -> BoxFuture<'_, Result<ViewerResponse, GitHubError>> {
            let viewer = self.viewer.clone();
            Box::pin(async move {
                Ok(ViewerResponse {
                    viewer,
                    cost: 1,
                    rate_limit: None,
                })
            })
        }

        fn fetch_overview<'a>(
            &'a self,
            _owners: &'a [String],
            _update_bots: &'a [String],
            _configured_repos: &'a [String],
            _maintainer_repos: &'a [String],
        ) -> BoxFuture<'a, Result<OverviewResponse, GitHubError>> {
            let entered = self.overview_entered.clone();
            let release = self.release.clone();
            let viewer = self.viewer.clone();
            Box::pin(async move {
                entered.notify_waiters();
                release.notified().await;
                Ok(OverviewResponse {
                    viewer,
                    items: Vec::new(),
                    rate_limit: RateLimitInfo {
                        cost: 1,
                        remaining: 4_900,
                        reset_at: None,
                    },
                    maintainer_next_cursor: None,
                    maintainer_discovery_incomplete: false,
                })
            })
        }

        fn fetch_details_batch<'a>(
            &'a self,
            _keys: &'a [PrKey],
        ) -> BoxFuture<'a, Result<DetailResponse, GitHubError>> {
            Box::pin(async {
                Ok(DetailResponse {
                    pull_requests: Vec::new(),
                    rate_limit: RateLimitInfo {
                        cost: 1,
                        remaining: 4_900,
                        reset_at: None,
                    },
                })
            })
        }

        fn fetch_recent_prs_90d<'a>(
            &'a self,
            _since_date: &'a str,
        ) -> BoxFuture<'a, Result<RecentPrsResponse, GitHubError>> {
            let viewer = self.viewer.clone();
            Box::pin(async move {
                Ok(RecentPrsResponse {
                    viewer,
                    items: Vec::new(),
                    rate_limit: RateLimitInfo {
                        cost: 1,
                        remaining: 4_900,
                        reset_at: None,
                    },
                })
            })
        }

        fn detect_event_stream_support(&self) -> BoxFuture<'_, EventStreamSupport> {
            Box::pin(async {
                EventStreamSupport::PollingFallback {
                    interval: Duration::from_secs(90),
                }
            })
        }
    }

    #[tokio::test]
    async fn stalled_network_refresh_does_not_block_polling_or_shutdown() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(dir.path(), "owners = [\"acme\"]\n");
        let db_path = dir.path().join("stalled-net.db");
        let store = SqliteStore::open(&db_path).await.expect("store");
        let now = ts("2026-03-18T14:30:00Z");

        let overview_entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let entered_wait = overview_entered.notified();
        let reader = Arc::new(GatedStalledReader {
            overview_entered: overview_entered.clone(),
            release,
            viewer: Viewer::new("jonas"),
        });

        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader,
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(RecordingHost::default()),
            Arc::new(FakeClock::new(now)),
            TimeZone::UTC,
        );
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.auto_start_network_refresh = true;
        cfg.data_version_poll_interval = Duration::from_millis(50);

        let backend = LiveBackend::start(cfg).await.expect("start");
        let mut rx = backend.subscribe();

        // Wait until the background network refresh is actively stalled inside fetch_overview.
        tokio::time::timeout(Duration::from_secs(2), entered_wait)
            .await
            .expect("refresh must enter stalled fetch_overview");

        // While the network refresh is permanently stalled, write a new PR via external handle:
        // subscribe() MUST observe the SQLite change within <= 500 ms!
        let external_store = SqliteStore::open(&db_path).await.expect("external");
        let write_started = Instant::now();
        external_store
            .upsert_snapshot(StoredSnapshot {
                pr: sample_pr("acme/api#121", "API-408 Export history", "mina", now),
                overview_fingerprint: "fp-ext".to_owned(),
                updated_at: now,
                detail_refreshed_at: Some(now),
            })
            .await
            .expect("external snapshot write");

        let updated = tokio::time::timeout(
            Duration::from_millis(500),
            wait_for_snapshot(&mut rx, |s| s.pr_details.contains_key(&key("acme/api#121"))),
        )
        .await
        .expect("PRAGMA data_version polling must update subscribe() within <= 500 ms while network is stalled");
        assert!(updated.pr_details.contains_key(&key("acme/api#121")));
        assert!(write_started.elapsed() <= Duration::from_millis(500));

        // Shutdown MUST complete well within 2 s even while fetch_overview remains permanently stalled!
        let shutdown_started = Instant::now();
        backend.shutdown().await;
        assert!(
            shutdown_started.elapsed() < Duration::from_secs(1),
            "shutdown must abort stalled network tasks promptly (took {:?})",
            shutdown_started.elapsed()
        );
    }

    #[tokio::test]
    async fn live_backend_emits_and_clears_osc7577_resume_only_when_escapes_enabled() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(dir.path(), "owners = [\"acme\"]\n");
        let now = ts("2026-03-18T14:30:00Z");

        // 1. Interactive backend (emit_terminal_escapes = true) emits resume on start and clears on shutdown.
        let host_interactive = Arc::new(RecordingHost::new(HostCapabilities {
            osc7577_enabled: true,
            ..HostCapabilities::default()
        }));
        let store1 = SqliteStore::open(dir.path().join("resume1.db"))
            .await
            .expect("store 1");
        let mut cfg1 = LiveBackendConfig::new(
            store1,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            Arc::new(FixtureReader::new(Viewer::new("jonas"))),
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            host_interactive.clone(),
            Arc::new(FakeClock::new(now)),
            TimeZone::UTC,
        );
        cfg1.auto_start_network_refresh = false;
        cfg1.emit_terminal_escapes = true;

        let backend1 = LiveBackend::start(cfg1).await.expect("start 1");
        assert_eq!(host_interactive.recorded_resumes().len(), 1);
        assert_eq!(host_interactive.clear_resume_count(), 0);
        backend1.shutdown().await;
        assert_eq!(host_interactive.clear_resume_count(), 1);
        // Second shutdown is idempotent and does not emit duplicate clear=1.
        backend1.shutdown().await;
        assert_eq!(host_interactive.clear_resume_count(), 1);

        // 2. Non-escape backend (emit_terminal_escapes = false) emits neither resume nor tab title.
        let host_silent = Arc::new(RecordingHost::new(HostCapabilities {
            osc7577_enabled: true,
            ..HostCapabilities::default()
        }));
        let store2 = SqliteStore::open(dir.path().join("resume2.db"))
            .await
            .expect("store 2");
        let mut cfg2 = LiveBackendConfig::new(
            store2,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            Arc::new(FixtureReader::new(Viewer::new("jonas"))),
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            host_silent.clone(),
            Arc::new(FakeClock::new(now)),
            TimeZone::UTC,
        );
        cfg2.auto_start_network_refresh = false;
        cfg2.emit_terminal_escapes = false;
        cfg2.alerts_enabled = false;

        let backend2 = LiveBackend::start(cfg2).await.expect("start 2");
        backend2.shutdown().await;
        assert_eq!(host_silent.recorded_resumes(), Vec::new());
        assert_eq!(host_silent.clear_resume_count(), 0);
        assert_eq!(host_silent.recorded_tab_titles(), Vec::new());
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn account_switch_updates_cached_viewer_while_preserving_explicit_override() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(dir.path(), "owners = [\"acme\"]\n");
        let now = ts("2026-03-18T14:30:00Z");

        // 1. Seed SQLite with cached viewer "jonas", then switch authenticated GitHub account to
        //    "mina" with Mina's own PR. Without an explicit override, refresh MUST adopt "mina"
        //    so Mina's own PR classifies as Author and emits zero `New` alerts!
        let db1 = dir.path().join("switch.db");
        let store1 = SqliteStore::open(&db1).await.expect("store 1");
        store1
            .save_refresh_metadata(RefreshMetadata {
                last_complete_refresh_at: Some(ts("2026-03-18T14:00:00Z")),
                rate_limit_remaining: Some(4_900),
                rate_limit_reset_at: None,
                offline_since: None,
                viewer_login: Some("jonas".to_owned()),
                viewer_teams: vec!["acme/old-team".to_owned()],
            })
            .await
            .expect("seed old cached viewer");

        let mut mina_pr = sample_pr("acme/web-app#210", "WEB-210 Mina feature", "mina", now);
        mina_pr
            .review_requests
            .push(riposte_core::pull::ReviewRequest::Direct {
                login: "aiko".to_owned(),
                requested_at: Some(now),
            });
        let reader1 = Arc::new(FixtureReader::new(Viewer::with_teams(
            "mina",
            vec!["acme/web".to_owned()],
        )));
        reader1.set_overview(OverviewResponse {
            viewer: Viewer::with_teams("mina", vec!["acme/web".to_owned()]),
            items: vec![OverviewItem {
                key: mina_pr.key.clone(),
                title: mina_pr.title.clone(),
                author: mina_pr.author.clone(),
                author_is_bot: false,
                viewer_involved: true,
                state: PrLifecycleState::Open,
                created_at: mina_pr.created_at,
                updated_at: now,
                merged_at: None,
                base_branch: "main".to_owned(),
                default_branch: "main".to_owned(),
                head_sha: mina_pr.head_sha.clone(),
                check_rollup_state: Some("SUCCESS".to_owned()),
                merge_state_status: Some("CLEAN".to_owned()),
                review_decision: None,
                review_count: 0,
                thread_count: 0,
                comment_count: 0,
                author_association: None,
                is_cross_repository: false,
            }],
            rate_limit: RateLimitInfo {
                cost: 1,
                remaining: 4_890,
                reset_at: None,
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });
        reader1.set_detail(mina_pr.clone());

        let host1 = Arc::new(RecordingHost::new(HostCapabilities::default()));
        let mut cfg1 = LiveBackendConfig::new(
            store1,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader1.clone(),
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            host1.clone(),
            Arc::new(FakeClock::new(now)),
            TimeZone::UTC,
        );
        cfg1.initial_focused = false;
        cfg1.auto_start_network_refresh = false;
        let backend1 = LiveBackend::start(cfg1).await.expect("start 1");
        let rx1 = backend1.subscribe();
        assert_eq!(rx1.borrow().refresh.viewer_login.as_deref(), Some("jonas"));

        let _ = backend1
            .dispatch(UserAction::Refresh { force_pr: None })
            .await
            .expect("refresh");
        let snap1 = rx1.borrow().clone();
        assert_eq!(
            snap1.refresh.viewer_login.as_deref(),
            Some("mina"),
            "overview refresh must update stale cached viewer after account switch"
        );
        let item = snap1
            .board
            .items
            .iter()
            .find(|i| i.key == mina_pr.key)
            .expect("mina PR present");
        assert_eq!(item.role, Role::Author);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            host1.recorded_alerts().is_empty(),
            "own PR must not emit a `New` alert after account switch"
        );
        backend1.shutdown().await;

        // 2. Explicit viewer override (`initial_viewer = Viewer::new("aiko")`) MUST be preserved.
        let store2 = SqliteStore::open(dir.path().join("override.db"))
            .await
            .expect("store 2");
        let mut cfg2 = LiveBackendConfig::new(
            store2,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader1,
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(crate::host::NoopHost::default()),
            Arc::new(FakeClock::new(now)),
            TimeZone::UTC,
        );
        cfg2.initial_viewer = Viewer::new("aiko");
        cfg2.auto_start_network_refresh = false;
        let backend2 = LiveBackend::start(cfg2).await.expect("start 2");
        let _ = backend2
            .dispatch(UserAction::Refresh { force_pr: None })
            .await
            .expect("refresh 2");
        assert_eq!(
            backend2
                .subscribe()
                .borrow()
                .refresh
                .viewer_login
                .as_deref(),
            Some("aiko"),
            "explicit viewer override must remain intact after refresh"
        );
        backend2.shutdown().await;
    }

    #[derive(Debug)]
    struct StalledAlertHost {
        caps: HostCapabilities,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }

    impl TerminalHost for StalledAlertHost {
        fn capabilities(&self) -> &HostCapabilities {
            &self.caps
        }

        fn dispatch_alert<'a>(
            &'a self,
            _alert: &'a CoalescedAlert,
            _config: riposte_core::alert::AlertConfig,
        ) -> BoxFuture<'a, Result<crate::host::AlertDeliveryChannel, HostError>> {
            let entered = self.entered.clone();
            let release = self.release.clone();
            Box::pin(async move {
                entered.notify_waiters();
                release.notified().await;
                Ok(crate::host::AlertDeliveryChannel::OsNative { with_sound: true })
            })
        }

        fn set_tab_title(&self, _needs_you: usize, _emoji: bool) -> Result<(), HostError> {
            Ok(())
        }

        fn emit_resume(
            &self,
            _pid: u32,
            _argv: &[String],
            _cwd: Option<&Path>,
        ) -> Result<bool, HostError> {
            Ok(false)
        }

        fn clear_resume(&self) -> Result<bool, HostError> {
            Ok(false)
        }

        fn open_pr_url<'a>(
            &'a self,
            pr_key: &'a PrKey,
        ) -> BoxFuture<'a, Result<String, HostError>> {
            let url = pr_key.github_url();
            Box::pin(async move { Ok(url) })
        }

        fn open_commit_url<'a>(
            &'a self,
            pr_key: &'a PrKey,
            sha: &'a str,
        ) -> BoxFuture<'a, Result<String, HostError>> {
            let res = pr_key.github_commit_url(sha).ok_or_else(|| {
                HostError::BrowserFailed("Invalid commit SHA for GitHub link.".to_owned())
            });
            Box::pin(async move { res })
        }

        fn open_release_url<'a>(
            &'a self,
            version: &'a ReleaseVersion,
        ) -> BoxFuture<'a, Result<String, HostError>> {
            let url = version.github_release_url();
            Box::pin(async move { Ok(url) })
        }
    }

    #[tokio::test]
    async fn stalled_native_alert_delivery_does_not_block_polling_or_shutdown() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(dir.path(), "owners = [\"acme\"]\n");
        let db_path = dir.path().join("stalled-alert.db");
        let store = SqliteStore::open(&db_path).await.expect("store");
        let now = ts("2026-03-18T14:30:00Z");

        // Pre-seed a teammate PR that will fire an unfocused `New` alert immediately on startup.
        let pr = sample_pr("acme/web-app#301", "WEB-301 Alert trigger", "mina", now);
        store
            .upsert_snapshot(StoredSnapshot {
                pr,
                overview_fingerprint: "fp-301".to_owned(),
                updated_at: now,
                detail_refreshed_at: Some(now),
            })
            .await
            .expect("seed pr");

        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let host = Arc::new(StalledAlertHost {
            caps: HostCapabilities::default(),
            entered: entered.clone(),
            release: release.clone(),
        });

        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            Arc::new(FixtureReader::new(Viewer::new("jonas"))),
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            host,
            Arc::new(FakeClock::new(now)),
            TimeZone::UTC,
        );
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.initial_focused = false;
        cfg.auto_start_network_refresh = false;
        cfg.data_version_poll_interval = Duration::from_millis(50);

        let entered_wait = entered.notified();
        let backend = LiveBackend::start(cfg).await.expect("start");
        let mut rx = backend.subscribe();

        tokio::time::timeout(Duration::from_secs(2), entered_wait)
            .await
            .expect("background alert dispatcher must enter dispatch_alert");

        // While native alert delivery is permanently stalled, PRAGMA data_version polling MUST
        // still observe external SQLite writes within <= 500 ms!
        let external = SqliteStore::open(&db_path).await.expect("external");
        external
            .upsert_snapshot(StoredSnapshot {
                pr: sample_pr("acme/api#302", "API-302 External write", "aiko", now),
                overview_fingerprint: "fp-302".to_owned(),
                updated_at: now,
                detail_refreshed_at: Some(now),
            })
            .await
            .expect("external write");

        let snap = tokio::time::timeout(
            Duration::from_millis(500),
            wait_for_snapshot(&mut rx, |s| s.pr_details.contains_key(&key("acme/api#302"))),
        )
        .await
        .expect("polling must stay <= 500 ms while native alert delivery is stalled");
        assert!(snap.pr_details.contains_key(&key("acme/api#302")));

        // Shutdown MUST complete promptly without waiting for the stalled native alert subprocess.
        let shutdown_started = Instant::now();
        backend.shutdown().await;
        assert!(
            shutdown_started.elapsed() < Duration::from_secs(1),
            "shutdown must cancel stalled alert delivery promptly (took {:?})",
            shutdown_started.elapsed()
        );
    }

    #[derive(Debug)]
    struct GatedFullRefreshReader {
        inner: FixtureReader,
        entered_first_detail: Arc<tokio::sync::Notify>,
        release_first_detail: Arc<tokio::sync::Notify>,
        detail_calls: std::sync::atomic::AtomicUsize,
        second_detail_pr: PullRequest,
    }

    impl GitHubReader for GatedFullRefreshReader {
        fn fetch_viewer(&self) -> BoxFuture<'_, Result<ViewerResponse, GitHubError>> {
            self.inner.fetch_viewer()
        }

        fn fetch_overview<'a>(
            &'a self,
            owners: &'a [String],
            update_bots: &'a [String],
            configured_repos: &'a [String],
            maintainer_repos: &'a [String],
        ) -> BoxFuture<'a, Result<OverviewResponse, GitHubError>> {
            self.inner
                .fetch_overview(owners, update_bots, configured_repos, maintainer_repos)
        }

        fn fetch_details_batch<'a>(
            &'a self,
            keys: &'a [PrKey],
        ) -> BoxFuture<'a, Result<DetailResponse, GitHubError>> {
            let call_num = self.detail_calls.fetch_add(1, Ordering::SeqCst);
            let entered = self.entered_first_detail.clone();
            let release = self.release_first_detail.clone();
            let second_pr = self.second_detail_pr.clone();
            Box::pin(async move {
                if call_num == 0 {
                    // First call (full refresh) returns old_pr after waiting at the gate.
                    let res = self.inner.fetch_details_batch(keys).await;
                    entered.notify_waiters();
                    release.notified().await;
                    res
                } else {
                    // Second call (targeted refresh) returns fresh detail.
                    Ok(DetailResponse {
                        pull_requests: vec![second_pr],
                        rate_limit: RateLimitInfo {
                            cost: 1,
                            remaining: 4_899,
                            reset_at: None,
                        },
                    })
                }
            })
        }

        fn fetch_recent_prs_90d<'a>(
            &'a self,
            since_date: &'a str,
        ) -> BoxFuture<'a, Result<RecentPrsResponse, GitHubError>> {
            self.inner.fetch_recent_prs_90d(since_date)
        }

        fn detect_event_stream_support(&self) -> BoxFuture<'_, EventStreamSupport> {
            self.inner.detect_event_stream_support()
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn serialized_full_and_targeted_refreshes_preserve_newest_pr_detail() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(dir.path(), "owners = [\"acme\"]\n");
        let store = SqliteStore::open(dir.path().join("serialized.db"))
            .await
            .expect("store");
        let now = ts("2026-03-18T14:30:00Z");

        let pr_key = key("acme/web-app#401");
        let old_pr = sample_pr("acme/web-app#401", "Old detail title", "mina", now);
        let new_pr = sample_pr("acme/web-app#401", "Fresh targeted title", "mina", now);

        let inner = FixtureReader::new(Viewer::new("jonas"));
        inner.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: vec![OverviewItem {
                key: pr_key.clone(),
                title: old_pr.title.clone(),
                author: "mina".to_owned(),
                author_is_bot: false,
                viewer_involved: true,
                state: PrLifecycleState::Open,
                created_at: old_pr.created_at,
                updated_at: now,
                merged_at: None,
                base_branch: "main".to_owned(),
                default_branch: "main".to_owned(),
                head_sha: old_pr.head_sha.clone(),
                check_rollup_state: Some("SUCCESS".to_owned()),
                merge_state_status: Some("CLEAN".to_owned()),
                review_decision: None,
                review_count: 0,
                thread_count: 0,
                comment_count: 0,
                author_association: None,
                is_cross_repository: false,
            }],
            rate_limit: RateLimitInfo {
                cost: 1,
                remaining: 4_900,
                reset_at: None,
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });
        inner.set_detail(old_pr);

        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let reader = Arc::new(GatedFullRefreshReader {
            inner,
            entered_first_detail: entered.clone(),
            release_first_detail: release.clone(),
            detail_calls: std::sync::atomic::AtomicUsize::new(0),
            second_detail_pr: new_pr,
        });

        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader.clone(),
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(crate::host::NoopHost::default()),
            Arc::new(FakeClock::new(now)),
            TimeZone::UTC,
        );
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.auto_start_network_refresh = false;
        let backend = LiveBackend::start(cfg).await.expect("start");

        // 1. Start a full refresh that pauses mid-detail with `old_pr` while holding `refresh_gate`.
        let entered_wait = entered.notified();
        let b1 = backend.clone();
        let full_task =
            tokio::spawn(async move { b1.dispatch(UserAction::Refresh { force_pr: None }).await });
        tokio::time::timeout(Duration::from_secs(2), entered_wait)
            .await
            .expect("full refresh entered detail batch");

        // 2. Dispatch a targeted PR refresh concurrently while the full refresh is still paused.
        //    Because `refresh_gate` serializes them, the targeted refresh MUST wait until the
        //    earlier full refresh completes rather than racing and being overwritten by `old_pr`.
        let b2 = backend.clone();
        let key_clone = pr_key.clone();
        let force_task = tokio::spawn(async move {
            b2.dispatch(UserAction::Refresh {
                force_pr: Some(key_clone),
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(
            reader.detail_calls.load(Ordering::SeqCst),
            1,
            "targeted refresh must wait for the in-flight full refresh gate rather than overlapping"
        );

        release.notify_waiters();
        let _ = full_task.await.expect("join full").expect("full ok");
        let _ = force_task.await.expect("join force").expect("force ok");

        assert_eq!(reader.detail_calls.load(Ordering::SeqCst), 2);
        let final_snap = backend.subscribe().borrow().clone();
        let item = final_snap
            .board
            .items
            .iter()
            .find(|i| i.key == pr_key)
            .expect("pr present");
        assert_eq!(
            item.title, "Fresh targeted title",
            "newer targeted detail must not be overwritten by the earlier full refresh"
        );
        backend.shutdown().await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn live_backend_handles_week_reminder_clearance_nonblocking_report_write_and_safe_open() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[agent]\nreport = \"codex\"\n[[team]]\nkey = \"WEB\"\nrepos = [\"acme/web-app\"]\n",
        )
        .expect("write cfg");
        let store = SqliteStore::open(dir.path().join("week-live.db"))
            .await
            .expect("open store");
        let reports_dir = dir.path().join("reports");

        // Friday 2026-12-18 14:30 UTC -> inside last-working-day 3h reminder window (14:00..17:00)!
        let now = ts("2026-12-18T14:30:00Z");
        let pr = PullRequest {
            key: key("acme/web-app#95"),
            title: "WEB-311 Shipped this week".to_owned(),
            author: "jonas".to_owned(),
            author_is_bot: false,
            overview_viewer_involved: false,
            detail_loaded: true,
            state: PrLifecycleState::Merged,
            created_at: ts("2026-12-18T09:00:00Z"),
            updated_at: ts("2026-12-18T12:00:00Z"),
            ready_at: Some(ts("2026-12-18T09:00:00Z")),
            merged_at: Some(ts("2026-12-18T12:00:00Z")),
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
            head_pushed_at: Some(ts("2026-12-18T11:00:00Z")),
            checks: None,
            mergeability: Mergeability::Mergeable,
            review_decision: None,
            required_approvals: 1,
            reviews: Vec::new(),
            review_requests: Vec::new(),
            review_requests_total: None,
            review_requests_truncated: false,
            resolved_threads: 0,
            total_threads: 0,
            review_threads: Vec::new(),
            threads_truncated: false,
            reviews_truncated: false,
            repo_merge_methods: None,
            merge_queue_enabled: false,
            in_merge_queue: false,
            viewer_permission: None,
            author_association: None,
            is_cross_repository: false,
            timeline: Vec::new(),
        };
        let _ = store
            .upsert_past_prs_batch(vec![(pr, now)])
            .await
            .expect("seed past pr");

        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let runner = Arc::new(QuietFakeRunner::default());
        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader,
            runner.clone(),
            Arc::new(StubAgentEnv::default()),
            Arc::new(RecordingHost::new(HostCapabilities {
                platform: HostPlatform::MacOs,
                ..HostCapabilities::default()
            })),
            Arc::new(FakeClock::new(now)),
            TimeZone::UTC,
        );
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.auto_start_network_refresh = false;
        cfg.reports_dir = Some(reports_dir.clone());

        let backend = LiveBackend::start(cfg).await.expect("start");
        let rx = backend.subscribe();

        // 1. Friday 14:30 reminder MUST be due initially, and live Week metrics reflect merged PR!
        {
            let snap = rx.borrow().clone();
            assert_eq!(snap.week.iso_week, "2026-W51");
            assert_eq!(snap.week.merged_series.latest_display.as_deref(), Some("1"));
            assert_eq!(snap.week.team_merged_counts, vec![("WEB".to_owned(), 1)]);
            assert!(snap.report.reminder_due);
            assert_eq!(snap.report.status, ReportStatus::Absent);
        }

        // 2. Visiting Week (`LoadWeek`) clears the Friday reminder!
        let loaded = backend
            .dispatch(UserAction::LoadWeek { iso_week: None })
            .await
            .expect("load week");
        assert!(matches!(loaded, ActionOutcome::Accepted { .. }));
        assert!(!rx.borrow().report.reminder_due);

        // 3. Future week navigation is cleanly refused.
        let future = backend
            .dispatch(UserAction::LoadWeek {
                iso_week: Some("2099-W01".to_owned()),
            })
            .await
            .expect("future refused");
        assert!(matches!(future, ActionOutcome::Refused { .. }));

        // 4. WriteReport with Codex (`supports_print_report == false`) saves FactsOnly locally!
        let wrote = backend
            .dispatch(UserAction::WriteReport {
                iso_week: "2026-W51".to_owned(),
            })
            .await
            .expect("write report");
        assert!(matches!(wrote, ActionOutcome::Accepted { .. }));
        let saved_path = {
            let snap = rx.borrow().clone();
            assert_eq!(snap.report.status, ReportStatus::FactsOnly);
            assert!(snap.report.can_open);
            snap.report.local_path.clone().expect("saved local path")
        };
        assert!(saved_path.exists());

        // 5. OpenReport rejects escaping traversal and opens valid local report cleanly!
        let bad_open = backend
            .dispatch(UserAction::OpenReport {
                iso_week: "2026-W51".to_owned(),
                path: reports_dir.join("..").join("config.toml"),
            })
            .await
            .expect("bad open refused");
        assert!(matches!(bad_open, ActionOutcome::Refused { .. }));

        let ok_open = backend
            .dispatch(UserAction::OpenReport {
                iso_week: "2026-W51".to_owned(),
                path: saved_path,
            })
            .await
            .expect("valid open");
        assert!(matches!(ok_open, ActionOutcome::FocusedExternal { .. }));
        backend.shutdown().await;
    }

    #[derive(Debug)]
    struct GatedBackfillReader {
        entered_first: Arc<tokio::sync::Notify>,
        release_first: Arc<tokio::sync::Notify>,
        entered_second: Arc<tokio::sync::Notify>,
        release_second: Arc<tokio::sync::Notify>,
        since_dates: Mutex<Vec<String>>,
    }

    impl GitHubReader for GatedBackfillReader {
        fn fetch_viewer(&self) -> BoxFuture<'_, Result<ViewerResponse, GitHubError>> {
            Box::pin(async {
                Ok(ViewerResponse {
                    viewer: Viewer::new("jonas"),
                    rate_limit: Some(RateLimitInfo {
                        cost: 1,
                        remaining: 4_900,
                        reset_at: None,
                    }),
                    cost: 1,
                })
            })
        }
        fn fetch_overview<'a>(
            &'a self,
            _owners: &'a [String],
            _update_bots: &'a [String],
            _configured_repos: &'a [String],
            _maintainer_repos: &'a [String],
        ) -> BoxFuture<'a, Result<OverviewResponse, GitHubError>> {
            Box::pin(async {
                Ok(OverviewResponse {
                    viewer: Viewer::new("jonas"),
                    items: Vec::new(),
                    rate_limit: RateLimitInfo {
                        cost: 1,
                        remaining: 4_900,
                        reset_at: None,
                    },
                    maintainer_next_cursor: None,
                    maintainer_discovery_incomplete: false,
                })
            })
        }
        fn fetch_details_batch<'a>(
            &'a self,
            _keys: &'a [PrKey],
        ) -> BoxFuture<'a, Result<DetailResponse, GitHubError>> {
            Box::pin(async {
                Ok(DetailResponse {
                    pull_requests: Vec::new(),
                    rate_limit: RateLimitInfo {
                        cost: 1,
                        remaining: 4_900,
                        reset_at: None,
                    },
                })
            })
        }
        fn fetch_backfill_prs_page<'a>(
            &'a self,
            _owner: &'a str,
            since_date: &'a str,
            _page: &'a BackfillSearchPageRequest,
        ) -> BoxFuture<'a, Result<BackfillResponse, GitHubError>> {
            let since = since_date.to_owned();
            Box::pin(async move {
                let call_idx = {
                    let mut dates = self.since_dates.lock().expect("dates lock");
                    dates.push(since);
                    dates.len()
                };
                if call_idx == 1 {
                    self.entered_first.notify_one();
                    self.release_first.notified().await;
                } else if call_idx == 2 {
                    self.entered_second.notify_one();
                    self.release_second.notified().await;
                }
                Ok(BackfillResponse {
                    viewer: Viewer::new("jonas"),
                    pull_requests: Vec::new(),
                    authored_page: crate::github::PageCursor::default(),
                    reviewed_page: crate::github::PageCursor::default(),
                    pr_cursors: BTreeMap::new(),
                    rate_limit: RateLimitInfo {
                        cost: 1,
                        remaining: 4_850,
                        reset_at: None,
                    },
                })
            })
        }
        fn detect_event_stream_support(&self) -> BoxFuture<'_, EventStreamSupport> {
            Box::pin(async {
                EventStreamSupport::PollingFallback {
                    interval: Duration::from_secs(90),
                }
            })
        }
    }

    #[tokio::test]
    async fn week_navigation_during_in_flight_backfill_runs_follow_up_before_complete() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(dir.path(), "owners = [\"acme\"]\n");
        let store = SqliteStore::open(dir.path().join("backfill-queue.db"))
            .await
            .expect("store");
        let now = ts("2026-12-18T14:30:00Z");

        let entered_first = Arc::new(tokio::sync::Notify::new());
        let release_first = Arc::new(tokio::sync::Notify::new());
        let entered_second = Arc::new(tokio::sync::Notify::new());
        let release_second = Arc::new(tokio::sync::Notify::new());
        let reader = Arc::new(GatedBackfillReader {
            entered_first: entered_first.clone(),
            release_first: release_first.clone(),
            entered_second: entered_second.clone(),
            release_second: release_second.clone(),
            since_dates: Mutex::new(Vec::new()),
        });

        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader.clone(),
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(crate::host::NoopHost::default()),
            Arc::new(FakeClock::new(now)),
            TimeZone::UTC,
        );
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.auto_start_network_refresh = true;
        let backend = LiveBackend::start(cfg).await.expect("start");
        let mut rx = backend.subscribe();

        // 1. Trigger backfill for Week A (`2026-W51`) and suspend it in flight.
        let first_wait = entered_first.notified();
        let _ = backend
            .dispatch(UserAction::LoadWeek {
                iso_week: Some("2026-W51".to_owned()),
            })
            .await
            .expect("load W51");
        tokio::time::timeout(Duration::from_secs(2), first_wait)
            .await
            .expect("week A backfill started");
        assert!(matches!(
            rx.borrow().week.backfill_state,
            BackfillState::Loading { .. }
        ));

        // 2. While Week A is suspended, navigate to older Week B (`2026-W47`).
        let _ = backend
            .dispatch(UserAction::LoadWeek {
                iso_week: Some("2026-W47".to_owned()),
            })
            .await
            .expect("load W47");
        assert_eq!(rx.borrow().week.iso_week, "2026-W47");
        assert!(matches!(
            rx.borrow().week.backfill_state,
            BackfillState::Loading { .. }
        ));

        // 3. Release Week A -> backend MUST launch follow-up backfill for Week B and keep
        //    `BackfillState::Loading` (NEVER falsely publishing `Complete`)!
        let second_wait = entered_second.notified();
        release_first.notify_one();
        tokio::time::timeout(Duration::from_secs(2), second_wait)
            .await
            .expect("follow-up backfill for older week B started");
        assert!(
            matches!(
                rx.borrow().week.backfill_state,
                BackfillState::Loading { .. }
            ),
            "must remain Loading while follow-up backfill for Week B runs, got {:?}",
            rx.borrow().week.backfill_state
        );

        // 4. Release Week B -> NOW Week B's 8-week window is genuinely covered -> `Complete`!
        release_second.notify_one();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if rx.borrow().week.backfill_state == BackfillState::Complete {
                    break;
                }
                if rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await
        .expect("backfill reaches Complete once Week B window is covered");

        let dates = reader.since_dates.lock().expect("dates lock").clone();
        assert_eq!(dates.len(), 2);
        assert!(
            dates[1] < dates[0],
            "follow-up backfill must fetch an earlier since_date for Week B: {dates:?}"
        );
        backend.shutdown().await;
    }

    #[tokio::test]
    async fn historical_and_failed_report_writes_do_not_clear_current_week_reminder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[agent]\nreport = \"codex\"\n",
        )
        .expect("write cfg");
        let store = SqliteStore::open(dir.path().join("reminder-scope.db"))
            .await
            .expect("open store");
        let reports_dir = dir.path().join("reports");

        // Friday 2026-12-18 14:30 UTC (2026-W51) -> Friday reminder is due!
        let now = ts("2026-12-18T14:30:00Z");
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader,
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(crate::host::NoopHost::default()),
            Arc::new(FakeClock::new(now)),
            TimeZone::UTC,
        );
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.auto_start_network_refresh = false;
        cfg.reports_dir = Some(reports_dir.clone());

        let backend = LiveBackend::start(cfg).await.expect("start");
        let rx = backend.subscribe();
        assert!(rx.borrow().report.reminder_due);

        // 1. Writing a report for an older week (`2026-W49`) MUST NOT clear `2026-W51`'s reminder!
        let older = backend
            .dispatch(UserAction::WriteReport {
                iso_week: "2026-W49".to_owned(),
            })
            .await
            .expect("write W49");
        assert!(matches!(older, ActionOutcome::Accepted { .. }));
        assert!(reports_dir.join("2026-W49.md").exists());
        assert!(
            rx.borrow().report.reminder_due,
            "writing an older week (2026-W49) must leave current week (2026-W51) reminder_due == true"
        );

        // 2. Failing a report write for the current week (`2026-W51`) MUST NOT clear `reminder_due`!
        //    Create a regular file at `reports_dir/2026-W51.md`? No, a symlink at `2026-W51.md`
        //    triggers `ReportError::UnsafePath` deterministically on Unix!
        #[cfg(unix)]
        {
            let outside = dir.path().join("outside.md");
            std::fs::write(&outside, "outside").expect("write outside");
            let bad_link = reports_dir.join("2026-W51.md");
            std::os::unix::fs::symlink(&outside, &bad_link).expect("symlink");

            let failed = backend
                .dispatch(UserAction::WriteReport {
                    iso_week: "2026-W51".to_owned(),
                })
                .await
                .expect("dispatch failing write");
            assert!(matches!(failed, ActionOutcome::Refused { .. }));
            assert!(
                rx.borrow().report.reminder_due,
                "failed report write for current week must leave reminder_due == true"
            );
            assert!(matches!(
                rx.borrow().report.status,
                ReportStatus::Failed { .. }
            ));

            std::fs::remove_file(&bad_link).expect("remove symlink");
        }

        // 3. Succeeding a report write for `2026-W51` clears `reminder_due` to `false`!
        let ok = backend
            .dispatch(UserAction::WriteReport {
                iso_week: "2026-W51".to_owned(),
            })
            .await
            .expect("write W51");
        assert!(matches!(ok, ActionOutcome::Accepted { .. }));
        assert!(reports_dir.join("2026-W51.md").exists());
        assert!(
            !rx.borrow().report.reminder_due,
            "successful report write for current week must clear reminder_due"
        );
        backend.shutdown().await;
    }

    #[tokio::test]
    async fn shutdown_drains_shielded_report_persistence_past_flush_timeout() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(
            &cfg_path,
            r#"
owners = ["acme"]

[agent]
default = "antigravity"
report = "antigravity"

[[team]]
key = "WEB"
"#,
        )
        .expect("write cfg");
        let store = SqliteStore::open(dir.path().join("shutdown-drain.db"))
            .await
            .expect("open store");
        let reports_dir = dir.path().join("reports");
        std::fs::create_dir_all(&reports_dir).expect("create reports dir");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&reports_dir, std::fs::Permissions::from_mode(0o700))
                .expect("chmod reports dir");
        }

        // Hold the exact sibling OS lock for `2026-W51` so Phase 2 shielded persistence blocks
        // past `shutdown_flush_timeout` (40 ms).
        let lock_path = reports_dir.join(".2026-W51.md.riposte.lock");
        let held_lock = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .expect("open lock file");
        held_lock.lock().expect("acquire sibling lock");

        let now = ts("2026-12-18T14:30:00Z");
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let mut cfg = LiveBackendConfig::new(
            store.clone(),
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader,
            Arc::new(QuietFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(crate::host::NoopHost::default()),
            Arc::new(FakeClock::new(now)),
            TimeZone::UTC,
        );
        let phase2_entered = Arc::new(tokio::sync::Notify::new());
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.auto_start_network_refresh = false;
        cfg.reports_dir = Some(reports_dir.clone());
        cfg.shutdown_flush_timeout = Duration::from_millis(40);
        cfg.report_phase2_entered = Some(phase2_entered.clone());

        let backend = LiveBackend::start(cfg).await.expect("start");

        // Start WriteReport and wait deterministically for actual Phase 2 entry (after Phase 1
        // completes and `cancel.is_cancelled()` has passed), where Phase 2 blocks on `held_lock`.
        let backend_for_write = backend.clone();
        let write_task = tokio::spawn(async move {
            backend_for_write
                .dispatch(UserAction::WriteReport {
                    iso_week: "2026-W51".to_owned(),
                })
                .await
        });
        phase2_entered.notified().await;

        // Trigger shutdown while Phase 2 is blocked on `held_lock`.
        let backend_for_shutdown = backend.clone();
        let shutdown_task = tokio::spawn(async move {
            backend_for_shutdown.shutdown().await;
        });

        // Wait STRICTLY past `shutdown_flush_timeout` (40 ms): shutdown MUST NOT abandon Phase 2!
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(
            !shutdown_task.is_finished(),
            "shutdown MUST wait for already-started shielded report persistence past shutdown_flush_timeout"
        );

        // Release the OS lock so Phase 2 finishes its atomic disk write and SQLite upsert.
        held_lock.unlock().expect("unlock sibling lock");
        drop(held_lock);

        shutdown_task.await.expect("join shutdown");
        let _ = write_task.await;

        let report_path = reports_dir.join("2026-W51.md");
        let on_disk = std::fs::read(&report_path).expect("report saved to disk");
        let stored = store
            .load_report("2026-W51".to_owned())
            .await
            .expect("load report from sqlite")
            .expect("SQLite report row MUST be committed before shutdown returns");
        assert_eq!(stored.local_path, report_path.to_string_lossy());
        assert_eq!(
            stored.sha256_hex,
            crate::skills::sha256_hex(&on_disk),
            "on-disk report bytes and SQLite digest MUST match after shutdown drain"
        );
    }

    #[derive(Debug)]
    struct LivenessFakeRunner {
        rex_blocks_json: std::sync::Mutex<Result<String, ()>>,
        claude_status_json: std::sync::Mutex<Result<String, ()>>,
    }

    impl Default for LivenessFakeRunner {
        fn default() -> Self {
            Self {
                rex_blocks_json: std::sync::Mutex::new(Ok("{\"blocks\":[]}".to_owned())),
                claude_status_json: std::sync::Mutex::new(Ok("[]".to_owned())),
            }
        }
    }

    impl LivenessFakeRunner {
        fn set_rex_blocks(&self, blocks: &[&str]) {
            let entries: Vec<serde_json::Value> = blocks
                .iter()
                .map(|b| serde_json::json!({ "block_id": b, "window_id": "window:w1" }))
                .collect();
            *self.rex_blocks_json.lock().expect("lock") =
                Ok(serde_json::json!({ "blocks": entries }).to_string());
        }

        fn fail_rex(&self) {
            *self.rex_blocks_json.lock().expect("lock") = Err(());
        }

        fn set_claude_status(&self, body: &str) {
            *self.claude_status_json.lock().expect("lock") = Ok(body.to_owned());
        }
    }

    impl ProgramRunner for LivenessFakeRunner {
        fn run<'a>(
            &'a self,
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<crate::program::ProgramOutput, crate::program::ProgramError>>
        {
            Box::pin(async move {
                if spec.program == "rex" {
                    let args: Vec<&str> = spec.args.iter().map(String::as_str).collect();
                    if args == ["ls", "--json"] {
                        let res = self.rex_blocks_json.lock().expect("lock").is_ok();
                        if !res {
                            return Ok(crate::program::ProgramOutput {
                                status_code: 1,
                                stdout: Vec::new(),
                                stderr: b"ipc error".to_vec(),
                            });
                        }
                        return Ok(crate::program::ProgramOutput {
                            status_code: 0,
                            stdout: br#"{"sessions":[{"id":"session:s1","name":"web-app"}]}"#
                                .to_vec(),
                            stderr: Vec::new(),
                        });
                    }
                    if args.starts_with(&["block", "ls"]) {
                        let guard = self.rex_blocks_json.lock().expect("lock").clone();
                        return match guard {
                            Ok(body) => Ok(crate::program::ProgramOutput {
                                status_code: 0,
                                stdout: body.into_bytes(),
                                stderr: Vec::new(),
                            }),
                            Err(()) => Ok(crate::program::ProgramOutput {
                                status_code: 1,
                                stdout: Vec::new(),
                                stderr: b"timeout".to_vec(),
                            }),
                        };
                    }
                }
                if spec.program == "claude"
                    && spec.args.first().map(String::as_str) == Some("agents")
                {
                    let guard = self.claude_status_json.lock().expect("lock").clone();
                    return match guard {
                        Ok(body) => Ok(crate::program::ProgramOutput {
                            status_code: 0,
                            stdout: body.into_bytes(),
                            stderr: Vec::new(),
                        }),
                        Err(()) => Ok(crate::program::ProgramOutput {
                            status_code: 1,
                            stdout: Vec::new(),
                            stderr: b"error".to_vec(),
                        }),
                    };
                }
                Ok(crate::program::ProgramOutput {
                    status_code: 1,
                    stdout: Vec::new(),
                    stderr: b"unsupported".to_vec(),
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

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn liveness_polling_requires_two_consecutive_rex_misses_and_expired_hold_fails_closed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(
            dir.path(),
            r#"
owners = ["acme"]

[[team]]
key = "WEB"
repos = ["acme/web-app"]
finish = "hold"
"#,
        );
        let db_path = dir.path().join("liveness.db");
        let store = SqliteStore::open(&db_path).await.expect("open store");
        let t0 = ts("2026-03-18T14:30:00Z");

        let pr = sample_pr("acme/web-app#95", "WEB-311 Mark months held", "jonas", t0);
        store
            .upsert_snapshot(StoredSnapshot {
                pr: pr.clone(),
                overview_fingerprint: "fp-1".to_owned(),
                updated_at: t0,
                detail_refreshed_at: Some(t0),
            })
            .await
            .expect("seed snapshot");

        let sess = StoredSession {
            session_id: "sess-live-95".to_owned(),
            pr_key: pr.key.clone(),
            provider: AgentProvider::Claude,
            role: Role::Author,
            finish_mode: FinishMode::Hold,
            external_session_id: Some("ext-95".to_owned()),
            rex_block_id: Some("block:b95".to_owned()),
            activity: Some(riposte_core::agent::AgentActivity::Working),
            watching: false,
            terminal_prompt: None,
            stopped: false,
            launch_state: SessionLaunchState::Active,
            unexpected_exit_at: None,
            heartbeat_at: Some(t0),
            state_changed_at: t0,
            created_at: t0,
            updated_at: t0,
        };
        store.upsert_session(sess).await.expect("seed session");

        // Also seed a verified hold whose heartbeat is already 90s old -> must fail closed!
        let expired_hold = HoldRecord {
            id: "hold-exp-95".to_owned(),
            revision: 1,
            session_id: "sess-live-95".to_owned(),
            pr_key: pr.key.clone(),
            head_sha: pr.head_sha.clone(),
            action_kind: HoldActionKind::Merge,
            review_lines: Vec::new(),
            merge_plan: Some(MergePlan {
                method: MergeMethod::Squash,
                base_branch: "main".to_owned(),
                summary: Some("Squash".to_owned()),
            }),
            impact: None,
            readiness_evidence: Some(riposte_core::agent::HoldReadinessEvidence {
                head_sha: pr.head_sha.clone(),
                checks_summary: "Required checks passing".to_owned(),
                checks_passing: true,
                checks_pending: false,
                approvers: vec!["mina".to_owned()],
                unresolved_points: 0,
                mergeable_clean: true,
                mergeability: Some(Mergeability::Mergeable),
            }),
            state: HoldState::Open,
            verification: HoldVerification::Verified,
            created_at: Timestamp::from_second(t0.as_second() - 120).expect("ts"),
            heartbeat_at: Some(Timestamp::from_second(t0.as_second() - 90).expect("ts")),
        };
        store
            .upsert_hold_replacing_open(expired_hold, t0)
            .await
            .expect("upsert expired hold");

        let runner = Arc::new(LivenessFakeRunner::default());
        // First observation: block absent from Rex, Claude returns empty array (not stopped).
        runner.set_rex_blocks(&[]);
        runner.set_claude_status("[]");

        let clock = Arc::new(FakeClock::new(t0));
        let host = Arc::new(RecordingHost::new(HostCapabilities {
            platform: HostPlatform::MacOs,
            ..HostCapabilities::default()
        }));
        let mut cfg = LiveBackendConfig::new(
            store.clone(),
            ConfigReloader::load(&cfg_path).expect("reloader"),
            Arc::new(FixtureReader::new(Viewer::new("jonas"))),
            runner.clone(),
            Arc::new(StubAgentEnv {
                home: Some(dir.path().to_path_buf()),
                binaries: vec!["claude".to_owned(), "rex".to_owned()],
                dirs: Vec::new(),
            }),
            host,
            clock.clone(),
            TimeZone::UTC,
        );
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.initial_focused = false;
        cfg.auto_start_network_refresh = false;
        cfg.liveness_poll_interval = Duration::from_millis(25);
        cfg.data_version_poll_interval = Duration::from_millis(25);

        let backend = LiveBackend::start(cfg).await.expect("start");
        let mut rx = backend.subscribe();

        // Expired hold must NOT appear in `PrDetailSnapshot.open_hold`, while direct `DecideHold`
        // still fails closed with exact expired copy.
        assert!(
            rx.borrow()
                .pr_details
                .get(&pr.key)
                .expect("detail present")
                .open_hold
                .is_none(),
            "expired hold must be hidden from detail open_hold"
        );

        // Expired verified hold fails closed with exact copy.
        let dec = backend
            .dispatch(UserAction::DecideHold {
                request: HoldDecisionRequest {
                    hold_id: "hold-exp-95".to_owned(),
                    revision: 1,
                    session_id: "sess-live-95".to_owned(),
                    pr_key: pr.key.clone(),
                    head_sha: pr.head_sha.clone(),
                    decision: HoldDecision::Go,
                },
            })
            .await
            .expect("dispatch decide");
        assert!(
            matches!(dec, ActionOutcome::Stale { ref message } if message == "Hold expired. Nothing sent."),
            "expected expired hold rejection, got {dec:?}"
        );

        // Wait for first startup probe + another tick at t0 (< 30s elapsed): must NOT mark stopped.
        tokio::time::sleep(Duration::from_millis(80)).await;
        let still_alive = store
            .load_session("sess-live-95".to_owned())
            .await
            .expect("load")
            .expect("exists");
        assert!(
            !still_alive.stopped && still_alive.unexpected_exit_at.is_none(),
            "single Rex miss or <30s interval must NOT confirm unexpected stop"
        );

        // Failed probe in between must not confirm exit either.
        runner.fail_rex();
        clock.advance(Duration::from_secs(35));
        tokio::time::sleep(Duration::from_millis(70)).await;
        let after_fail = store
            .load_session("sess-live-95".to_owned())
            .await
            .expect("load")
            .expect("exists");
        assert!(
            !after_fail.stopped,
            "failed Rex probe must reset consecutive miss confirmation"
        );

        // Now two consecutive complete misses >= 30s apart confirm unexpected exit!
        runner.set_rex_blocks(&[]);
        tokio::time::sleep(Duration::from_millis(60)).await; // miss 1 at t0+35
        clock.advance(Duration::from_secs(30)); // now t0+65
        let snap = wait_for_snapshot(&mut rx, |s| {
            s.board
                .items
                .iter()
                .any(|i| i.key == pr.key && i.status_sentence == "Claude stopped")
        })
        .await;
        let item = snap
            .board
            .items
            .iter()
            .find(|i| i.key == pr.key)
            .expect("pr present");
        assert_eq!(item.group, AttentionGroup::NeedsYou);
        assert_eq!(item.status_sentence, "Claude stopped");

        let detail = snap.pr_details.get(&pr.key).expect("detail present");
        let sess_snap = detail.session.as_ref().expect("unexpected exit visible");
        assert!(sess_snap.session.unexpected_exit_at.is_some());
        assert!(!sess_snap.can_attach);
        assert!(sess_snap.can_stop);

        backend.shutdown().await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn routine_refresh_reverify_supersedes_verified_hold_on_manual_approval() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n\n[[team]]\nkey = \"WEB\"\nrepos = [\"acme/web-app\"]\n",
        )
        .expect("write config");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let t0 = Timestamp::from_second(1_766_300_000).expect("ts");
        let head = "1111111111111111111111111111111111111111".to_owned();
        let pr_key = PrKey::parse("acme/web-app#95").expect("key");

        let mut pr = sample_pr("acme/web-app#95", "WEB-95 Review PR", "Mina", t0);
        pr.head_sha = head.clone();
        pr.reviews.clear();
        pr.required_approvals = 1;
        pr.mergeability = Mergeability::Mergeable;
        pr.checks = Some(vec![riposte_core::pull::CheckStatus::required(
            "ci/test",
            riposte_core::pull::CheckConclusion::Passing,
        )]);

        store
            .upsert_snapshot(StoredSnapshot {
                pr: pr.clone(),
                overview_fingerprint: "fp-before".to_owned(),
                detail_refreshed_at: Some(t0),
                updated_at: t0,
            })
            .await
            .expect("upsert pr");
        store
            .upsert_session(StoredSession {
                session_id: "sess-agy-95".to_owned(),
                pr_key: pr_key.clone(),
                provider: AgentProvider::Antigravity,
                role: Role::Reviewer,
                finish_mode: FinishMode::Hold,
                rex_block_id: None,
                external_session_id: None,
                watching: false,
                activity: None,
                terminal_prompt: None,
                stopped: false,
                launch_state: SessionLaunchState::Active,
                unexpected_exit_at: None,
                heartbeat_at: Some(t0),
                state_changed_at: t0,
                created_at: t0,
                updated_at: t0,
            })
            .await
            .expect("upsert session");

        let hold = HoldRecord {
            id: "hold-approve-95".to_owned(),
            revision: 1,
            session_id: "sess-agy-95".to_owned(),
            pr_key: pr_key.clone(),
            head_sha: head.clone(),
            action_kind: HoldActionKind::Approve,
            review_lines: vec!["Looks good.".to_owned()],
            merge_plan: None,
            impact: Some("Posts approval.".to_owned()),
            readiness_evidence: None,
            state: HoldState::Open,
            verification: HoldVerification::CacheLag,
            created_at: t0,
            heartbeat_at: Some(t0),
        };
        let saved = store
            .upsert_hold_replacing_open(hold, t0)
            .await
            .expect("upsert hold");

        // Latch Verified before manual approval arrives.
        let seq1 = store.allocate_refresh_seq().await.expect("seq1");
        let verified = crate::flows::verify_hold_revision(
            &store,
            &saved,
            HoldReadObservation {
                refresh_seq: seq1,
                read_started_at: Timestamp::from_second(t0.as_second() + 5).expect("ts"),
                is_cached: false,
                result: HoldReadResult::Detail(Some(Box::new(pr.clone()))),
            },
            None,
            Timestamp::from_second(t0.as_second() + 5).expect("ts"),
        )
        .await
        .expect("verify initial");
        assert_eq!(verified.verification, HoldVerification::Verified);

        // Now viewer manually approves on GitHub; routine Refresh fetches fresh detail.
        let t1 = Timestamp::from_second(t0.as_second() + 20).expect("ts");
        let mut pr_approved = pr.clone();
        pr_approved.updated_at = t1;
        pr_approved.reviews = vec![riposte_core::pull::Review {
            author: "jonas".to_owned(),
            verdict: riposte_core::pull::ReviewVerdict::Approved,
            submitted_at: t1,
            is_bot: false,
            commit_sha: Some(head.clone()),
        }];

        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: vec![OverviewItem {
                key: pr_approved.key.clone(),
                title: pr_approved.title.clone(),
                author: pr_approved.author.clone(),
                author_is_bot: false,
                viewer_involved: true,
                state: PrLifecycleState::Open,
                created_at: pr_approved.created_at,
                updated_at: pr_approved.updated_at,
                merged_at: None,
                base_branch: "main".to_owned(),
                default_branch: "main".to_owned(),
                head_sha: pr_approved.head_sha.clone(),
                check_rollup_state: Some("SUCCESS".to_owned()),
                merge_state_status: Some("CLEAN".to_owned()),
                review_decision: Some("APPROVED".to_owned()),
                review_count: 1,
                thread_count: 0,
                comment_count: 0,
                author_association: None,
                is_cross_repository: false,
            }],
            rate_limit: RateLimitInfo {
                cost: 1,
                remaining: 4_900,
                reset_at: None,
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });
        reader.set_detail(pr_approved);

        let clock = Arc::new(FakeClock::new(t1));
        let mut cfg = LiveBackendConfig::new(
            store.clone(),
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader,
            Arc::new(LivenessFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(RecordingHost::new(HostCapabilities::default())),
            clock,
            TimeZone::UTC,
        );
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.auto_start_network_refresh = false;

        let backend = LiveBackend::start(cfg).await.expect("start");
        let rx = backend.subscribe();
        assert!(
            rx.borrow()
                .pr_details
                .get(&pr_key)
                .expect("detail")
                .open_hold
                .is_some(),
            "fresh verified hold should initially appear"
        );

        let out = backend
            .dispatch(UserAction::Refresh { force_pr: None })
            .await
            .expect("refresh");
        assert!(matches!(out, ActionOutcome::Accepted { .. }));

        let updated_hold = store
            .load_hold("hold-approve-95".to_owned())
            .await
            .expect("load hold")
            .expect("exists");
        assert_eq!(
            updated_hold.verification,
            HoldVerification::Superseded {
                reason: StaleReason::ReviewsChanged,
            }
        );
        assert!(
            rx.borrow()
                .pr_details
                .get(&pr_key)
                .expect("detail")
                .open_hold
                .is_none(),
            "superseded hold must disappear from detail open_hold immediately"
        );

        backend.shutdown().await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn provider_readiness_refreshes_via_explicit_action_and_focus_regain() {
        use crate::skills::{EMBEDDED_VERSION, SkillEnv, install_skills, load_embedded_skills};

        #[derive(Debug)]
        struct DiskSkillEnv {
            home: PathBuf,
            xdg_data: PathBuf,
        }

        impl AgentEnvProbe for DiskSkillEnv {
            fn home_dir(&self) -> Option<PathBuf> {
                Some(self.home.clone())
            }
            fn codex_home(&self) -> Option<PathBuf> {
                None
            }
            fn xdg_data_home(&self) -> Option<PathBuf> {
                Some(self.xdg_data.clone())
            }
            fn is_dir(&self, path: &std::path::Path) -> bool {
                path.is_dir()
            }
            fn is_executable_file(&self, _path: &std::path::Path) -> bool {
                false
            }
            fn has_binary_on_path(&self, binary: &str) -> bool {
                binary == "claude"
            }
            fn env_var(&self, _name: &str) -> Option<String> {
                None
            }
            fn skill_env(&self) -> SkillEnv {
                SkillEnv::new(Some(self.home.clone()), None, Some(self.xdg_data.clone()))
            }
        }

        #[derive(Debug)]
        struct SignedInClaudeRunner;

        impl ProgramRunner for SignedInClaudeRunner {
            fn run<'a>(
                &'a self,
                _spec: &'a ProgramSpec,
            ) -> BoxFuture<'a, Result<crate::program::ProgramOutput, crate::program::ProgramError>>
            {
                Box::pin(async move {
                    Ok(crate::program::ProgramOutput {
                        status_code: 0,
                        stdout: b"{\"loggedIn\":true}\n".to_vec(),
                        stderr: Vec::new(),
                    })
                })
            }

            fn run_cancellable<'a>(
                &'a self,
                spec: &'a ProgramSpec,
                _cancel: &'a CancellationToken,
            ) -> BoxFuture<'a, Result<crate::program::ProgramOutput, crate::program::ProgramError>>
            {
                self.run(spec)
            }

            fn spawn_stream(
                &self,
                _spec: &ProgramSpec,
            ) -> Result<crate::program::ProgramStream, crate::program::ProgramError> {
                Err(crate::program::ProgramError::BinaryNotFound {
                    program: "stub".to_owned(),
                })
            }

            fn run_interactive_handoff<'a>(
                &'a self,
                _spec: &'a ProgramSpec,
            ) -> BoxFuture<'a, Result<i32, crate::program::ProgramError>> {
                Box::pin(async move { Ok(0) })
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let xdg_data = dir.path().join("data");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::create_dir_all(&xdg_data).expect("xdg");

        // Install an outdated managed skill version for Claude so startup probes SkillsMismatch.
        let claude_skill_dir = home.join(".claude").join("skills");
        for name in ["attack", "defend", "fleche", "riposte"] {
            let skill_dir = claude_skill_dir.join(name);
            std::fs::create_dir_all(&skill_dir).expect("skill dir");
            std::fs::write(
                skill_dir.join("SKILL.md"),
                format!(
                    "---\nname: {name}\nmetadata:\n  riposte-version: \"0.1.0\"\n---\n# {name}\n"
                ),
            )
            .expect("write outdated skill");
        }

        let cfg_path = dir.path().join("config.toml");
        std::fs::write(&cfg_path, "owners = [\"acme\"]\n").expect("write cfg");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let t0 = Timestamp::from_second(1_766_510_000).expect("ts");
        let clock = Arc::new(FakeClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        let env = Arc::new(DiskSkillEnv {
            home: home.clone(),
            xdg_data: xdg_data.clone(),
        });

        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader.clone(),
            Arc::new(SignedInClaudeRunner),
            env.clone(),
            Arc::new(RecordingHost::new(HostCapabilities::default())),
            clock.clone(),
            TimeZone::UTC,
        );
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.auto_start_network_refresh = false;

        let backend = LiveBackend::start(cfg).await.expect("start");
        let mut rx = backend.subscribe();

        // Wait for startup readiness probe to surface SkillsMismatch for Claude.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if rx.borrow().provider_readiness.iter().any(|r| {
                    r.provider == AgentProvider::Claude
                        && matches!(r.state, ProviderReadinessState::SkillsMismatch { .. })
                }) {
                    break;
                }
                rx.changed().await.expect("watch");
            }
        })
        .await
        .expect("startup SkillsMismatch");

        // Now install matching embedded skills on disk (as Settings -> Health does) and dispatch
        // UserAction::RefreshProviderReadiness without hitting GitHub.
        let assets = load_embedded_skills();
        install_skills(
            &env.skill_env(),
            &[AgentProvider::Claude],
            &assets,
            clock.as_ref(),
            true,
            |_, _| Ok(true),
        )
        .expect("install skills");

        let out = backend
            .dispatch(UserAction::RefreshProviderReadiness)
            .await
            .expect("refresh readiness");
        assert!(matches!(out, ActionOutcome::Accepted { .. }));

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if rx
                    .borrow()
                    .provider_readiness
                    .iter()
                    .any(|r| r.provider == AgentProvider::Claude && r.is_ready())
                {
                    break;
                }
                rx.changed().await.expect("watch");
            }
        })
        .await
        .expect("Claude must become Ready immediately after RefreshProviderReadiness");
        assert_eq!(
            reader.overview_calls(),
            0,
            "RefreshProviderReadiness must not query GitHub"
        );

        // Simulate external outdated downgrade -> RefreshProviderReadiness detects it -> external
        // upgrade -> SetFocused(false) then SetFocused(true) clears it automatically!
        std::fs::write(
            claude_skill_dir.join("attack").join("SKILL.md"),
            "---\nname: attack\nmetadata:\n  riposte-version: \"0.1.0\"\n---\n# attack\n",
        )
        .expect("downgrade");
        let _ = backend.dispatch(UserAction::RefreshProviderReadiness).await;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if rx.borrow().provider_readiness.iter().any(|r| {
                    r.provider == AgentProvider::Claude
                        && matches!(r.state, ProviderReadinessState::SkillsMismatch { .. })
                }) {
                    break;
                }
                rx.changed().await.expect("watch");
            }
        })
        .await
        .expect("downgrade detected");

        std::fs::write(
            claude_skill_dir.join("attack").join("SKILL.md"),
            format!(
                "---\nname: attack\nmetadata:\n  riposte-version: \"{EMBEDDED_VERSION}\"\n---\n# attack\n"
            ),
        )
        .expect("restore");
        let _ = backend
            .dispatch(UserAction::SetFocused { focused: false })
            .await;
        let _ = backend
            .dispatch(UserAction::SetFocused { focused: true })
            .await;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if rx
                    .borrow()
                    .provider_readiness
                    .iter()
                    .any(|r| r.provider == AgentProvider::Claude && r.is_ready())
                {
                    break;
                }
                rx.changed().await.expect("watch");
            }
        })
        .await
        .expect("focus regain must clear stale skill mismatch automatically");

        backend.shutdown().await;
    }

    #[tokio::test]
    async fn reload_updates_refresh_config_snapshot_and_cadence() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(&cfg_path, "owners = [\"acme\"]\n").expect("write cfg");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let t0 = Timestamp::from_second(1_766_520_000).expect("ts");
        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            Arc::new(FixtureReader::new(Viewer::new("jonas"))),
            Arc::new(LivenessFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(RecordingHost::new(HostCapabilities::default())),
            Arc::new(FakeClock::new(t0)),
            TimeZone::UTC,
        );
        cfg.config_poll_interval = Duration::from_millis(50);
        cfg.auto_start_network_refresh = false;

        let backend = LiveBackend::start(cfg).await.expect("start");
        let mut rx = backend.subscribe();
        assert_eq!(rx.borrow().config.refresh_focused_secs, 30);
        assert_eq!(rx.borrow().config.refresh_unfocused_secs, 120);

        std::fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n\n[refresh]\nfocused = \"20s\"\nunfocused = \"1m\"\n",
        )
        .expect("update cfg");

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if rx.borrow().config.refresh_focused_secs == 20
                    && rx.borrow().config.refresh_unfocused_secs == 60
                {
                    break;
                }
                rx.changed().await.expect("watch");
            }
        })
        .await
        .expect("reloaded refresh cadence must publish promptly");

        backend.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn coalesced_focus_gain_switches_next_refresh_to_focused_cadence() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n\n[refresh]\nfocused = \"20s\"\nunfocused = \"5m\"\n",
        )
        .expect("write cfg");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let t0 = Timestamp::from_second(1_766_530_000).expect("ts");
        let clock = Arc::new(FakeClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: Vec::new(),
            rate_limit: RateLimitInfo {
                cost: 1,
                remaining: 4_900,
                reset_at: None,
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });

        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader.clone(),
            Arc::new(LivenessFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(RecordingHost::new(HostCapabilities::default())),
            clock.clone(),
            TimeZone::UTC,
        );
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.initial_focused = false;
        cfg.auto_start_network_refresh = true;
        cfg.liveness_polling_enabled = false;

        let backend = LiveBackend::start(cfg).await.expect("start");
        let mut rx = backend.subscribe();

        // Wait for initial unfocused refresh to finish (setting 5m unfocused schedule).
        while reader.overview_calls() < 1 || rx.borrow().refresh.refreshing {
            rx.changed().await.expect("watch initial refresh");
        }
        assert_eq!(reader.overview_calls(), 1);

        // Focus the window within the 5s coalesce window: immediate refresh coalesces, yet the
        // next scheduled refresh MUST run at the 20s focused cadence (not 5m!).
        clock.advance(Duration::from_secs(2));
        tokio::time::advance(Duration::from_secs(2)).await;
        let _ = backend
            .dispatch(UserAction::SetFocused { focused: true })
            .await
            .expect("focus");
        while rx.borrow().refresh.refreshing {
            rx.changed().await.expect("watch coalesced refresh");
        }
        assert_eq!(
            reader.overview_calls(),
            1,
            "focus gain within 5s must coalesce"
        );

        // Advance 21s (far less than 5m unfocused): scheduled focused refresh MUST fire!
        clock.advance(Duration::from_secs(21));
        tokio::time::advance(Duration::from_secs(21)).await;
        while reader.overview_calls() < 2 {
            rx.changed().await.expect("watch focused scheduled refresh");
        }
        assert!(
            reader.overview_calls() >= 2,
            "coalesced focus gain must schedule next refresh at 20s focused cadence, not 5m unfocused"
        );
        backend.shutdown().await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn alert_feed_records_focused_and_unfocused_claims_without_duplication() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(dir.path(), "owners = [\"acme\"]\n");
        let db_path = dir.path().join("state.db");
        let store = SqliteStore::open(&db_path).await.expect("store");
        let now = ts("2026-06-10T10:00:00Z");
        let clock = Arc::new(FakeClock::new(now));

        let overview_item = |pr: &PullRequest| OverviewItem {
            key: pr.key.clone(),
            title: pr.title.clone(),
            author: pr.author.clone(),
            author_is_bot: false,
            viewer_involved: true,
            state: PrLifecycleState::Open,
            created_at: pr.created_at,
            updated_at: pr.updated_at,
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: pr.head_sha.clone(),
            check_rollup_state: Some("SUCCESS".to_owned()),
            merge_state_status: Some("CLEAN".to_owned()),
            review_decision: None,
            review_count: 0,
            thread_count: 0,
            comment_count: 0,
            author_association: None,
            is_cross_repository: false,
        };

        // Pre-seed PR #1 so startup marks it seen silently (empty alert_feed).
        let pr1 = sample_pr("acme/web-app#1", "WEB-1 Existing PR", "mina", now);
        let pr1_key = pr1.key.clone();
        store
            .upsert_snapshot(StoredSnapshot {
                pr: pr1.clone(),
                overview_fingerprint: "fp-1".to_owned(),
                updated_at: now,
                detail_refreshed_at: Some(now),
            })
            .await
            .expect("seed pr1");

        let pr2 = sample_pr("acme/web-app#2", "WEB-2 Focused PR", "mina", now);
        let pr2_key = pr2.key.clone();
        let pr3 = sample_pr("acme/web-app#3", "WEB-3 Unfocused PR", "mina", now);
        let pr3_key = pr3.key.clone();

        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: vec![overview_item(&pr1), overview_item(&pr2)],
            rate_limit: RateLimitInfo {
                cost: 1,
                remaining: 4_900,
                reset_at: None,
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });
        reader.set_detail(pr1.clone());
        reader.set_detail(pr2.clone());
        reader.set_detail(pr3.clone());
        let host = Arc::new(RecordingHost::new(HostCapabilities::default()));

        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader.clone(),
            Arc::new(LivenessFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            host.clone(),
            clock.clone(),
            TimeZone::UTC,
        );
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.initial_focused = true;
        cfg.auto_start_network_refresh = false;
        cfg.liveness_polling_enabled = false;

        let backend = LiveBackend::start(cfg).await.expect("start");
        let rx = backend.subscribe();

        // Startup snapshot seeds PR #1 silently without pushing to alert_feed.
        assert_eq!(rx.borrow().alerts.alert_feed.len(), 0);

        // Focused refresh discovers PR #2: recorded in alert_feed, NOT dispatched to OS host.
        backend
            .dispatch(UserAction::Refresh { force_pr: None })
            .await
            .expect("focused refresh");
        {
            let snap = rx.borrow();
            assert_eq!(snap.alerts.alert_feed.len(), 1);
            assert_eq!(snap.alerts.alert_feed[0].seq, 1);
            assert_eq!(snap.alerts.alert_feed[0].event.pr_key, pr2_key);
        }
        assert_eq!(host.recorded_alerts(), Vec::new());

        // Repeating refresh with identical PRs must NOT duplicate alert_feed.
        clock.advance(Duration::from_secs(60));
        backend
            .dispatch(UserAction::Refresh { force_pr: None })
            .await
            .expect("repeat refresh");
        assert_eq!(rx.borrow().alerts.alert_feed.len(), 1);

        // Unfocus, add PR #3, and refresh: recorded in alert_feed AND dispatched to OS host.
        backend
            .dispatch(UserAction::SetFocused { focused: false })
            .await
            .expect("unfocus");
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: vec![
                overview_item(&pr1),
                overview_item(&pr2),
                overview_item(&pr3),
            ],
            rate_limit: RateLimitInfo {
                cost: 1,
                remaining: 4_899,
                reset_at: None,
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });
        clock.advance(Duration::from_secs(60));
        backend
            .dispatch(UserAction::Refresh { force_pr: None })
            .await
            .expect("unfocused refresh");
        {
            let snap = rx.borrow();
            assert_eq!(snap.alerts.alert_feed.len(), 2);
            assert_eq!(snap.alerts.alert_feed[1].seq, 2);
            assert_eq!(snap.alerts.alert_feed[1].event.pr_key, pr3_key);
        }
        for _ in 0..40 {
            if !host.recorded_alerts().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(host.recorded_alerts().len(), 1);
        assert_eq!(host.recorded_alerts()[0].alert.pr_keys, vec![pr3_key]);
        assert_ne!(pr1_key, pr2_key);

        backend.shutdown().await;
    }

    #[tokio::test]
    async fn cold_start_focused_first_refresh_seeds_baseline_without_flooding_alert_feed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(dir.path(), "owners = [\"acme\"]\n");
        let db_path = dir.path().join("cold.db");
        let store = SqliteStore::open(&db_path).await.expect("store");
        let now = ts("2026-06-10T10:00:00Z");
        let clock = Arc::new(FakeClock::new(now));

        let pr1 = sample_pr("acme/web-app#10", "WEB-10 Pre-existing PR", "mina", now);
        let pr2 = sample_pr("acme/web-app#11", "WEB-11 Brand new PR", "mina", now);
        let pr2_key = pr2.key.clone();
        let overview_item = |pr: &PullRequest| OverviewItem {
            key: pr.key.clone(),
            title: pr.title.clone(),
            author: pr.author.clone(),
            author_is_bot: false,
            viewer_involved: true,
            state: PrLifecycleState::Open,
            created_at: pr.created_at,
            updated_at: pr.updated_at,
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: pr.head_sha.clone(),
            check_rollup_state: Some("SUCCESS".to_owned()),
            merge_state_status: Some("CLEAN".to_owned()),
            review_decision: None,
            review_count: 0,
            thread_count: 0,
            comment_count: 0,
            author_association: None,
            is_cross_repository: false,
        };

        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: vec![overview_item(&pr1)],
            rate_limit: RateLimitInfo {
                cost: 1,
                remaining: 4_900,
                reset_at: None,
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });
        reader.set_detail(pr1.clone());
        reader.set_detail(pr2.clone());

        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader.clone(),
            Arc::new(LivenessFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(RecordingHost::new(HostCapabilities::default())),
            clock.clone(),
            TimeZone::UTC,
        );
        cfg.initial_viewer = Viewer::new("");
        cfg.initial_focused = true;
        cfg.auto_start_network_refresh = false;
        cfg.liveness_polling_enabled = false;

        let backend = LiveBackend::start(cfg).await.expect("start");
        let rx = backend.subscribe();
        assert_eq!(rx.borrow().alerts.alert_feed.len(), 0);

        // First network refresh resolves viewer and seeds PR #10 silently without flooding alert_feed.
        backend
            .dispatch(UserAction::Refresh { force_pr: None })
            .await
            .expect("first refresh");
        assert_eq!(rx.borrow().alerts.alert_feed.len(), 0);

        // Second refresh discovers genuinely new PR #11 -> populates alert_feed with recorded_at.
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: vec![overview_item(&pr1), overview_item(&pr2)],
            rate_limit: RateLimitInfo {
                cost: 1,
                remaining: 4_899,
                reset_at: None,
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });
        clock.advance(Duration::from_secs(60));
        backend
            .dispatch(UserAction::Refresh { force_pr: None })
            .await
            .expect("second refresh");
        let feed = rx.borrow().alerts.alert_feed.clone();
        assert_eq!(feed.len(), 1);
        assert_eq!(feed[0].event.pr_key, pr2_key);
        assert_eq!(feed[0].recorded_at, ts("2026-06-10T10:01:00Z"));

        backend.shutdown().await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn single_refresh_preserves_50_plus_alerts_and_reports_priority_first_overflow() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = write_test_config(dir.path(), "owners = [\"acme\"]\n");
        let db_path = dir.path().join("overflow.db");
        let store = SqliteStore::open(&db_path).await.expect("store");
        let now = ts("2026-06-10T10:00:00Z");
        let clock = Arc::new(FakeClock::new(now));

        let overview_item = |pr: &PullRequest| OverviewItem {
            key: pr.key.clone(),
            title: pr.title.clone(),
            author: pr.author.clone(),
            author_is_bot: false,
            viewer_involved: true,
            state: PrLifecycleState::Open,
            created_at: pr.created_at,
            updated_at: pr.updated_at,
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: pr.head_sha.clone(),
            check_rollup_state: Some("SUCCESS".to_owned()),
            merge_state_status: Some("CLEAN".to_owned()),
            review_decision: None,
            review_count: 0,
            thread_count: 0,
            comment_count: 0,
            author_association: None,
            is_cross_repository: false,
        };

        // Pre-seed 1 baseline PR so startup completes silently.
        let baseline = sample_pr("acme/web-app#1", "WEB-1 Baseline", "mina", now);
        store
            .upsert_snapshot(StoredSnapshot {
                pr: baseline.clone(),
                overview_fingerprint: "fp-1".to_owned(),
                updated_at: now,
                detail_refreshed_at: Some(now),
            })
            .await
            .expect("seed baseline");

        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        reader.set_detail(baseline.clone());
        let mut batch1_items = vec![overview_item(&baseline)];
        for n in 2..=36 {
            let pr = sample_pr(
                &format!("acme/web-app#{n}"),
                &format!("WEB-{n} Batch one"),
                "mina",
                now,
            );
            batch1_items.push(overview_item(&pr));
            reader.set_detail(pr);
        }
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: batch1_items.clone(),
            rate_limit: RateLimitInfo {
                cost: 1,
                remaining: 4_900,
                reset_at: None,
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });

        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader.clone(),
            Arc::new(LivenessFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(RecordingHost::new(HostCapabilities::default())),
            clock.clone(),
            TimeZone::UTC,
        );
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.initial_focused = true;
        cfg.auto_start_network_refresh = false;
        cfg.liveness_polling_enabled = false;

        let backend = LiveBackend::start(cfg).await.expect("start");
        let rx = backend.subscribe();

        // 35 newly discovered PRs in one focused refresh: ALL 35 retained with zero gaps or drops.
        backend
            .dispatch(UserAction::Refresh { force_pr: None })
            .await
            .expect("batch 1 refresh");
        {
            let snap = rx.borrow();
            assert_eq!(snap.alerts.alert_feed.len(), 35);
            assert_eq!(snap.alerts.alert_feed[0].seq, 1);
            assert_eq!(snap.alerts.alert_feed[34].seq, 35);
            assert_eq!(snap.alerts.alert_feed_overflow, None);
        }

        // Next refresh adds 70 more PRs (> 64 buffer): retains top 64 + explicit overflow count 6.
        let mut batch2_items = batch1_items;
        for n in 100..170 {
            let pr = sample_pr(
                &format!("acme/web-app#{n}"),
                &format!("WEB-{n} Burst PR"),
                "mina",
                now,
            );
            batch2_items.push(overview_item(&pr));
            reader.set_detail(pr);
        }
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: batch2_items,
            rate_limit: RateLimitInfo {
                cost: 1,
                remaining: 4_899,
                reset_at: None,
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });
        clock.advance(Duration::from_secs(60));
        backend
            .dispatch(UserAction::Refresh { force_pr: None })
            .await
            .expect("batch 2 refresh");
        {
            let snap = rx.borrow();
            assert_eq!(snap.alerts.alert_feed.len(), MAX_SNAPSHOT_ALERT_FEED);
            let omitted = snap
                .alerts
                .alert_feed_overflow
                .as_ref()
                .expect("overflow summary emitted")
                .omitted_count;
            drop(snap);
            assert_eq!(omitted, 70 - MAX_SNAPSHOT_ALERT_FEED);
        }

        backend.shutdown().await;
    }

    type StubMergeHandler = Box<dyn Fn(&PrKey) -> Result<(), MergeError> + Send>;

    struct StubMerger {
        calls: Mutex<Vec<(PrKey, String, Option<MergeMethod>)>>,
        on_merge: Mutex<StubMergeHandler>,
    }

    impl fmt::Debug for StubMerger {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("StubMerger").finish_non_exhaustive()
        }
    }

    impl StubMerger {
        fn new(f: impl Fn(&PrKey) -> Result<(), MergeError> + Send + 'static) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                on_merge: Mutex::new(Box::new(f)),
            }
        }
    }

    impl GitHubMerger for StubMerger {
        fn merge_pr<'a>(
            &'a self,
            pr_key: &'a PrKey,
            head_sha: &'a str,
            method: Option<MergeMethod>,
        ) -> BoxFuture<'a, Result<(), MergeError>> {
            self.calls
                .lock()
                .expect("lock")
                .push((pr_key.clone(), head_sha.to_owned(), method));
            let res = (self.on_merge.lock().expect("lock"))(pr_key);
            Box::pin(async move { res })
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn live_backend_direct_merge_verifies_fresh_state_merges_and_refuses_stale() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(&cfg_path, "owners = [\"acme\"]\n").expect("write config");
        let reloader = ConfigReloader::load(cfg_path).expect("reloader");
        let store = StoreHandle::open(dir.path().join("riposte.db"))
            .await
            .expect("store");
        let clock = Arc::new(FakeClock::new(
            Timestamp::from_second(1_773_844_200).expect("ts"),
        ));
        let now = clock.now();

        let sha = "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10";
        let mut pr = sample_pr("acme/web-app#95", "WEB-311 Ready PR", "jonas", now);
        pr.head_sha = sha.to_owned();
        pr.mergeability = Mergeability::Mergeable;
        pr.checks = Some(vec![CheckStatus::required(
            "ci/test",
            CheckConclusion::Passing,
        )]);
        pr.reviews = vec![Review {
            author: "mina".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: now,
            is_bot: false,
            commit_sha: Some(sha.to_owned()),
        }];
        pr.repo_merge_methods = Some(riposte_core::pull::RepoMergeMethods {
            merge_commit_allowed: false,
            squash_merge_allowed: true,
            rebase_merge_allowed: false,
            default_method: Some(MergeMethod::Squash),
        });

        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        reader.set_detail(pr.clone());

        let reader_for_merge = reader.clone();
        let pr_for_merge = pr.clone();
        let merger = Arc::new(StubMerger::new(move |_| {
            let mut merged = pr_for_merge.clone();
            merged.state = PrLifecycleState::Merged;
            merged.merged_at = Some(now);
            reader_for_merge.set_detail(merged);
            Ok(())
        }));

        let mut cfg = LiveBackendConfig::new(
            store.clone(),
            reloader,
            reader.clone(),
            Arc::new(QuietFakeRunner::default()),
            Arc::new(crate::agent::SystemAgentEnvProbe),
            Arc::new(RecordingHost::new(HostCapabilities::default())),
            clock.clone(),
            TimeZone::UTC,
        );
        cfg.merger = merger.clone();
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.auto_start_network_refresh = false;
        cfg.liveness_polling_enabled = false;

        let backend = LiveBackend::start(cfg).await.expect("start");
        let rx = backend.subscribe();

        // 1. Disallowed merge method must fail pre-flight without calling gh pr merge.
        let disallowed = backend
            .dispatch(UserAction::MergePullRequest {
                request: DirectMergeRequest {
                    pr_key: pr.key.clone(),
                    head_sha: sha.to_owned(),
                    base_branch: "main".to_owned(),
                    method: Some(MergeMethod::Rebase),
                },
            })
            .await
            .expect("dispatch disallowed");
        assert!(matches!(disallowed, ActionOutcome::Stale { .. }));
        assert!(merger.calls.lock().expect("lock").is_empty());

        // 2. Stale commit SHA must fail pre-flight without calling gh pr merge.
        let stale_sha = backend
            .dispatch(UserAction::MergePullRequest {
                request: DirectMergeRequest {
                    pr_key: pr.key.clone(),
                    head_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                    base_branch: "main".to_owned(),
                    method: Some(MergeMethod::Squash),
                },
            })
            .await
            .expect("dispatch stale");
        assert!(matches!(stale_sha, ActionOutcome::Stale { .. }));
        assert!(merger.calls.lock().expect("lock").is_empty());

        // 3. Valid SHA + allowed squash method verifies fresh state, invokes gh pr merge, and moves PR to Done today.
        let ok = backend
            .dispatch(UserAction::MergePullRequest {
                request: DirectMergeRequest {
                    pr_key: pr.key.clone(),
                    head_sha: sha.to_owned(),
                    base_branch: "main".to_owned(),
                    method: Some(MergeMethod::Squash),
                },
            })
            .await
            .expect("dispatch merge");
        assert!(
            matches!(ok, ActionOutcome::Accepted { ref message } if message.contains("Merged acme/web-app#95 into main")),
            "expected Accepted merge outcome, got {ok:?}"
        );
        assert_eq!(merger.calls.lock().expect("lock").len(), 1);
        let snap = rx.borrow();
        let merged_item = snap
            .board
            .items
            .iter()
            .find(|i| i.key == pr.key)
            .expect("merged PR visible in Done today");
        assert_eq!(merged_item.group, AttentionGroup::DoneToday);
        drop(snap);

        backend.shutdown().await;
    }

    #[tokio::test]
    async fn demo_backend_merges_idle_ready_author_pr_in_memory() {
        let demo = crate::demo::DemoBackend::new();
        let rx = demo.subscribe();
        let key = PrKey::parse("acme/web-app#95").expect("key");

        // Stop the existing demo session on #95 so it becomes an idle ready-to-merge author PR.
        let session_id = rx
            .borrow()
            .pr_details
            .get(&key)
            .and_then(|d| d.session.as_ref())
            .expect("demo session on #95")
            .session
            .session_id
            .clone();
        let stopped = demo
            .dispatch(UserAction::StopSession {
                target: SessionTarget {
                    pr_key: key.clone(),
                    session_id,
                },
            })
            .await
            .expect("stop");
        assert!(matches!(stopped, ActionOutcome::Accepted { .. }));

        let sha = rx
            .borrow()
            .pr_details
            .get(&key)
            .expect("detail")
            .pull_request
            .head_sha
            .clone();
        let merged = demo
            .dispatch(UserAction::MergePullRequest {
                request: DirectMergeRequest {
                    pr_key: key.clone(),
                    head_sha: sha,
                    base_branch: "main".to_owned(),
                    method: Some(MergeMethod::Squash),
                },
            })
            .await
            .expect("merge");
        assert!(matches!(merged, ActionOutcome::Accepted { .. }));
        let item = rx
            .borrow()
            .board
            .items
            .iter()
            .find(|i| i.key == key)
            .expect("merged PR in Done today")
            .clone();
        assert_eq!(item.group, AttentionGroup::DoneToday);
    }

    struct BlockingMerger {
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        completed: Arc<AtomicBool>,
    }

    impl fmt::Debug for BlockingMerger {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("BlockingMerger").finish_non_exhaustive()
        }
    }

    impl GitHubMerger for BlockingMerger {
        fn merge_pr<'a>(
            &'a self,
            _pr_key: &'a PrKey,
            _head_sha: &'a str,
            _method: Option<MergeMethod>,
        ) -> BoxFuture<'a, Result<(), MergeError>> {
            let entered = self.entered.clone();
            let release = self.release.clone();
            let completed = self.completed.clone();
            Box::pin(async move {
                entered.notify_one();
                release.notified().await;
                completed.store(true, Ordering::Release);
                Ok(())
            })
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn live_backend_direct_merge_ignores_expired_hold_blocks_concurrent_workflow_and_drains_shutdown()
     {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(&cfg_path, "owners = [\"acme\"]\n").expect("write config");
        let reloader = ConfigReloader::load(cfg_path).expect("reloader");
        let store = StoreHandle::open(dir.path().join("riposte.db"))
            .await
            .expect("store");
        let t0 = Timestamp::from_second(1_773_844_200).expect("ts");
        let clock = Arc::new(FakeClock::new(t0));

        let sha = "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10";
        let mut pr = sample_pr("acme/web-app#95", "WEB-311 Ready PR", "jonas", t0);
        pr.head_sha = sha.to_owned();
        pr.mergeability = Mergeability::Mergeable;
        pr.checks = Some(vec![CheckStatus::required(
            "ci/test",
            CheckConclusion::Passing,
        )]);
        pr.reviews = vec![Review {
            author: "mina".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: t0,
            is_bot: false,
            commit_sha: Some(sha.to_owned()),
        }];
        pr.repo_merge_methods = Some(riposte_core::pull::RepoMergeMethods {
            merge_commit_allowed: false,
            squash_merge_allowed: true,
            rebase_merge_allowed: false,
            default_method: Some(MergeMethod::Squash),
        });

        // Insert a stale/expired open hold from an earlier crashed session (heartbeat 1 hour old).
        store
            .upsert_hold_replacing_open(
                HoldRecord {
                    id: "hold-expired-95".to_owned(),
                    revision: 1,
                    session_id: "sess-expired-95".to_owned(),
                    pr_key: pr.key.clone(),
                    head_sha: sha.to_owned(),
                    action_kind: HoldActionKind::Merge,
                    review_lines: Vec::new(),
                    merge_plan: Some(MergePlan {
                        method: MergeMethod::Squash,
                        base_branch: "main".to_owned(),
                        summary: Some("Expired hold".to_owned()),
                    }),
                    impact: None,
                    readiness_evidence: None,
                    state: HoldState::Open,
                    verification: HoldVerification::CacheLag,
                    created_at: t0,
                    heartbeat_at: Some(t0),
                },
                t0,
            )
            .await
            .expect("insert expired hold");
        // Advance clock well past the hold heartbeat expiry window so the hold is dead/hidden.
        clock.advance(Duration::from_secs(3600));

        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        reader.set_detail(pr.clone());

        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let completed = Arc::new(AtomicBool::new(false));
        let merger = Arc::new(BlockingMerger {
            entered: entered.clone(),
            release: release.clone(),
            completed: completed.clone(),
        });

        let mut cfg = LiveBackendConfig::new(
            store.clone(),
            reloader,
            reader,
            Arc::new(QuietFakeRunner::default()),
            Arc::new(crate::agent::SystemAgentEnvProbe),
            Arc::new(RecordingHost::new(HostCapabilities::default())),
            clock.clone(),
            TimeZone::UTC,
        );
        cfg.merger = merger;
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.auto_start_network_refresh = false;
        cfg.liveness_polling_enabled = false;

        let backend = LiveBackend::start(cfg).await.expect("start");

        // 1. Expired hold MUST NOT block direct merge; start merge and wait until `gh pr merge` begins.
        let b_merge = backend.clone();
        let pr_key = pr.key.clone();
        let merge_task = tokio::spawn(async move {
            b_merge
                .dispatch(UserAction::MergePullRequest {
                    request: DirectMergeRequest {
                        pr_key,
                        head_sha: sha.to_owned(),
                        base_branch: "main".to_owned(),
                        method: Some(MergeMethod::Squash),
                    },
                })
                .await
        });
        tokio::time::timeout(Duration::from_secs(2), entered.notified())
            .await
            .expect("merger entered");

        // 2. While direct merge is in flight, starting a workflow on the same PR MUST be refused.
        let concurrent_workflow = backend
            .dispatch(UserAction::StartWorkflow {
                pr_key: pr.key.clone(),
                workflow: WorkflowKind::Defend,
                provider_override: None,
                finish_override: Some(FinishMode::Hold),
            })
            .await
            .expect("dispatch workflow");
        assert!(
            matches!(
                concurrent_workflow,
                ActionOutcome::Refused { ref message } if message.contains("already in progress")
            ),
            "expected Refused while merge in flight, got {concurrent_workflow:?}"
        );

        // 3. Shutdown drains the pending waiter cleanly AND awaits the already-started `merger.merge_pr`.
        let b_shutdown = backend.clone();
        let shutdown_task = tokio::spawn(async move {
            b_shutdown.shutdown().await;
        });

        // Waiter must fail cleanly with ShuttingDown rather than hanging or panicking.
        let merge_reply = tokio::time::timeout(Duration::from_secs(2), merge_task)
            .await
            .expect("merge task resolved")
            .expect("join merge task");
        assert!(
            matches!(merge_reply, Err(BackendError::ShuttingDown)),
            "expected ShuttingDown waiter reply, got {merge_reply:?}"
        );
        assert!(
            !completed.load(Ordering::Acquire),
            "shutdown must wait for in-flight merger before returning"
        );

        // Release the in-flight merger; shutdown MUST finish only after `completed` flips true.
        release.notify_one();
        tokio::time::timeout(Duration::from_secs(2), shutdown_task)
            .await
            .expect("shutdown finished")
            .expect("join shutdown");
        assert!(completed.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn cold_startup_with_auto_refresh_reports_refreshing_on_generation_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(&cfg_path, "owners = [\"acme\"]\n").expect("write config");
        let store = SqliteStore::open(dir.path().join("cold.db"))
            .await
            .expect("open store");
        let t0 = Timestamp::from_second(1_766_530_000).expect("ts");
        let clock = Arc::new(FakeClock::new(t0));
        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: Vec::new(),
            rate_limit: RateLimitInfo {
                cost: 1,
                remaining: 4_900,
                reset_at: None,
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });

        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader.clone(),
            Arc::new(LivenessFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(RecordingHost::new(HostCapabilities::default())),
            clock,
            TimeZone::UTC,
        );
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.auto_start_network_refresh = true;
        cfg.liveness_polling_enabled = false;

        let backend = LiveBackend::start(cfg).await.expect("start");
        let mut rx = backend.subscribe();
        let gen1 = rx.borrow().clone();
        assert_eq!(gen1.generation, 1);
        assert!(
            gen1.refresh.refreshing,
            "generation 1 must report refreshing when auto_start_network_refresh is enabled"
        );
        assert!(!gen1.refresh.has_cache);

        while reader.overview_calls() < 1 || rx.borrow().refresh.refreshing {
            rx.changed().await.expect("watch initial refresh");
        }
        let settled = rx.borrow().clone();
        assert!(!settled.refresh.refreshing);
        assert!(settled.refresh.has_cache);
        backend.shutdown().await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn live_backend_supports_maintainer_direct_merge_refuses_read_only_and_clamps_external_auto()
     {
        use riposte_core::pull::{AuthorAssociation, RepoMergeMethods, Review, ViewerPermission};

        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(
            &cfg_path,
            "\
owners = [\"acme\"]

[[team]]
key = \"API\"
repos = [\"acme/api\"]
finish = \"auto\"

[[repo]]
name = \"acme/api\"
folder = \"~/code/api\"
maintainer = true
",
        )
        .expect("write config");
        let store = SqliteStore::open(dir.path().join("maint.db"))
            .await
            .expect("open store");
        let t0 = Timestamp::from_second(1_766_540_000).expect("ts");
        let clock = Arc::new(FakeClock::new(t0));
        let sha = "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10";

        // 1. Approved external fork PR on maintainer=true repo assigned to finish="auto" team:
        //    - effective_finish MUST clamp to Hold
        //    - direct merge MUST succeed with Admin permission.
        let mut oss_pr = sample_pr("acme/api#801", "API-10 External fix", "aiko", t0);
        oss_pr.head_sha = sha.to_owned();
        oss_pr.viewer_permission = Some(ViewerPermission::Admin);
        oss_pr.author_association = Some(AuthorAssociation::FirstTimeContributor);
        oss_pr.is_cross_repository = true;
        oss_pr.repo_merge_methods = Some(RepoMergeMethods::all_allowed(Some(MergeMethod::Squash)));
        oss_pr.reviews.push(Review {
            author: "jonas".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: t0,
            is_bot: false,
            commit_sha: Some(sha.to_owned()),
        });

        // 2. Unapproved external PR (even with required_approvals = 0): direct merge MUST be refused.
        let mut unapproved_pr = sample_pr("acme/api#802", "API-11 Unapproved", "aiko", t0);
        unapproved_pr.head_sha = sha.to_owned();
        unapproved_pr.required_approvals = 0;
        unapproved_pr.reviews.clear();
        unapproved_pr.viewer_permission = Some(ViewerPermission::Admin);
        unapproved_pr.author_association = Some(AuthorAssociation::Contributor);
        unapproved_pr.is_cross_repository = true;
        unapproved_pr.repo_merge_methods =
            Some(RepoMergeMethods::all_allowed(Some(MergeMethod::Squash)));

        // 3. Read-only authored PR: direct merge MUST be refused.
        let mut ro_author_pr = sample_pr("acme/web-app#803", "My OSS PR", "jonas", t0);
        ro_author_pr.head_sha = sha.to_owned();
        ro_author_pr.viewer_permission = Some(ViewerPermission::Read);
        ro_author_pr.is_cross_repository = true;
        ro_author_pr.repo_merge_methods =
            Some(RepoMergeMethods::all_allowed(Some(MergeMethod::Squash)));
        ro_author_pr.reviews.push(Review {
            author: "mina".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: t0,
            is_bot: false,
            commit_sha: Some(sha.to_owned()),
        });

        for pr in [&oss_pr, &unapproved_pr, &ro_author_pr] {
            store
                .upsert_snapshot(StoredSnapshot {
                    pr: pr.clone(),
                    overview_fingerprint: format!("fp-{}", pr.key.number()),
                    updated_at: t0,
                    detail_refreshed_at: Some(t0),
                })
                .await
                .expect("upsert");
        }

        let reader = Arc::new(FixtureReader::new(Viewer::new("jonas")));
        reader.set_detail(oss_pr.clone());
        reader.set_detail(unapproved_pr.clone());
        reader.set_detail(ro_author_pr.clone());

        let reader_for_merge = reader.clone();
        let oss_merged = {
            let mut merged = oss_pr.clone();
            merged.state = PrLifecycleState::Merged;
            merged.merged_at = Some(t0);
            merged
        };
        let merger = Arc::new(StubMerger::new(move |key| {
            if key == &oss_merged.key {
                reader_for_merge.set_detail(oss_merged.clone());
            }
            Ok(())
        }));

        let mut cfg = LiveBackendConfig::new(
            store,
            ConfigReloader::load(&cfg_path).expect("reloader"),
            reader,
            Arc::new(LivenessFakeRunner::default()),
            Arc::new(StubAgentEnv::default()),
            Arc::new(RecordingHost::new(HostCapabilities::default())),
            clock,
            TimeZone::UTC,
        );
        cfg.merger = merger.clone();
        cfg.initial_viewer = Viewer::new("jonas");
        cfg.auto_start_network_refresh = false;
        cfg.liveness_polling_enabled = false;

        let backend = LiveBackend::start(cfg).await.expect("start");
        let snap = backend.subscribe().borrow().clone();

        // External contributor PR on finish="auto" team clamps effective_finish to Hold.
        let detail_801 = snap.pr_details.get(&oss_pr.key).expect("detail 801");
        assert_eq!(detail_801.next_launch.effective_finish, FinishMode::Hold);
        assert_eq!(snap.config.maintainer_repos(), vec!["acme/api".to_owned()]);

        // Unapproved maintainer PR is refused without calling gh pr merge.
        let refused_unapproved = backend
            .dispatch(UserAction::MergePullRequest {
                request: DirectMergeRequest {
                    pr_key: unapproved_pr.key.clone(),
                    head_sha: sha.to_owned(),
                    base_branch: "main".to_owned(),
                    method: Some(MergeMethod::Squash),
                },
            })
            .await
            .expect("dispatch unapproved");
        assert!(matches!(refused_unapproved, ActionOutcome::Refused { .. }));

        // Read-only authored PR is refused without calling gh pr merge.
        let refused_ro = backend
            .dispatch(UserAction::MergePullRequest {
                request: DirectMergeRequest {
                    pr_key: ro_author_pr.key.clone(),
                    head_sha: sha.to_owned(),
                    base_branch: "main".to_owned(),
                    method: Some(MergeMethod::Squash),
                },
            })
            .await
            .expect("dispatch ro");
        assert!(matches!(refused_ro, ActionOutcome::Refused { .. }));
        assert!(merger.calls.lock().expect("lock").is_empty());

        // Approved maintainer-landed PR with Admin permission merges cleanly.
        let accepted = backend
            .dispatch(UserAction::MergePullRequest {
                request: DirectMergeRequest {
                    pr_key: oss_pr.key.clone(),
                    head_sha: sha.to_owned(),
                    base_branch: "main".to_owned(),
                    method: Some(MergeMethod::Squash),
                },
            })
            .await
            .expect("dispatch oss");
        assert!(matches!(accepted, ActionOutcome::Accepted { .. }));
        assert_eq!(merger.calls.lock().expect("lock").len(), 1);

        backend.shutdown().await;
    }
}
