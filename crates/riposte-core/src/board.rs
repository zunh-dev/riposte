//! Attention groups (`Needs you`, `Delegated`, `Waiting`, `Done today`), team assignment,
//! deterministic ordering, overdue tracking, and plain-English status sentences.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::agent::{
    AgentActivity, AgentProvider, AgentSessionState, FinishMode, HoldActionKind, Role,
    SessionSignal, WorkflowKind, resolve_session_signal,
};
use crate::clean::clean_single_line;
use crate::pull::{
    Blocker, CheckConclusion, CheckRollup, LandingOwner, Mergeability, PendingReviewsCompleteness,
    PendingReviewsSummary, PrEventKind, PrKey, PrLifecycleState, PullRequest, ReadinessItem,
    Review, ReviewDecision, ReviewProgress, ReviewRequest, ReviewSummary, ReviewVerdict,
    ThreadSummary, UnstableChecksState, Viewer, blockers, classify_unstable_checks, count_rounds,
    eligible_workflows, is_blocked_explained, is_external_contributor_pr, is_maintainer_repo,
    is_merge_ready, is_stacked_base, is_update_bot, landing_owner, primary_role,
    readiness_items_for_viewer, review_progress, rollup_required_checks, summarize_pending_reviews,
    summarize_reviews, summarize_threads, viewer_can_land,
};
pub use crate::week::{
    Weekday, WorkHours, WorkingCalendar, WorkingSchedule, format_compact_age, format_duration_words,
};

fn has_changes_requested(pr: &PullRequest, reviews: &ReviewSummary) -> bool {
    !reviews.changes_requested_by.is_empty()
        || pr.review_decision == Some(ReviewDecision::ChangesRequested)
}

/// Default working-time response target (`8h`) before a `NeedsYou` PR is marked overdue.
pub const DEFAULT_RESPOND_WITHIN_SECS: u64 = 8 * 3_600;

/// Default number of recently merged pull requests displayed in `DoneToday` before expanding.
pub const DEFAULT_DONE_TODAY_CAP: usize = 5;

/// Dashboard attention group in strict display priority order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionGroup {
    /// Waiting on your direct action, answer, or go-ahead.
    NeedsYou,
    /// A linked coding agent is actively working or watching.
    WithAgent,
    /// Waiting on someone else, CI, or draft completion.
    Waiting,
    /// Merged today in the user's local timezone.
    DoneToday,
}

impl AttentionGroup {
    /// Plain-English group heading matching `docs/design.md`.
    pub const fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::WithAgent => "Delegated",
            Self::Waiting => "Waiting",
            Self::DoneToday => "Done today",
        }
    }
}

/// Specific reason a pull request was placed into its [`AttentionGroup`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionReason {
    /// Linked agent is waiting on a terminal permission prompt.
    AgentPermission,
    /// Linked agent requires sign-in.
    AgentSignIn,
    /// Linked agent raised an open question.
    AgentQuestion,
    /// Linked agent holds for explicit go-ahead.
    AgentHold(HoldActionKind),
    /// Linked agent is actively working.
    AgentActive,
    /// Linked agent is quietly watching for news.
    AgentWatching,
    /// Linked agent stopped or lost its heartbeat.
    AgentStopped,
    /// Direct review request waiting on you.
    ReviewRequested,
    /// Team review request waiting on your team.
    TeamReviewRequested,
    /// Incoming open pull request on a maintainer repository awaiting initial triage.
    NeedsTriage,
    /// Author pushed fixes after your previous review.
    FixesReadyToReview,
    /// Review feedback or unresolved points on your PR.
    ReviewPointsToAnswer,
    /// Required checks failed.
    ChecksFailed,
    /// Merge conflicts exist.
    MergeConflicts,
    /// Head branch is behind its base branch.
    BranchBehind,
    /// Blocked by repository rules without another visible blocker.
    BlockedByRules,
    /// Overview-only snapshot awaiting detail refresh.
    DetailsPending,
    /// Required review, thread, or check evidence is incomplete or unknown.
    IncompleteEvidence,
    /// Mergeability calculation is still pending.
    MergeStatusUnknown,
    /// Your PR requires approval, has complete review-request evidence, and has no reviewer requested.
    NoReviewerRequested,
    /// Your PR is approved, green, and ready to merge.
    ReadyToMerge,
    /// PR is already queued in GitHub's merge queue.
    InMergeQueue,
    /// Bot-authored package update requires approval/review.
    ReviewPackageUpdate,
    /// Bot-authored package update is ready to review and land.
    PackageUpdateReady,
    /// Required checks are currently running.
    ChecksRunning,
    /// PR targets a non-default base branch (stacked PR).
    StackedBase,
    /// PR is in draft state.
    Draft,
    /// Waiting for another reviewer to review.
    WaitingForReview,
    /// Viewer requested changes and all viewer-initiated threads are now resolved.
    ReviewAgain,
    /// Viewer has an effective approval on a teammate's PR.
    YouApproved,
    /// Teammate PR has viewer-initiated threads resolved without an active recheck trigger.
    ViewerThreadsResolved,
    /// Teammate author is addressing your review points.
    AuthorFixingPoints,
    /// Teammate author can now merge their approved PR.
    WaitingForAuthorToMerge,
    /// Approved PR is waiting for a repository maintainer with merge rights to land it.
    WaitingForMaintainerToMerge,
    /// PR merged today.
    MergedToday,
}

/// Configured team mapping rule (`[[team]]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamRule {
    /// Issue key prefix matched in PR titles (for example, `"WEB"`).
    pub key: String,
    /// Fallback repository slugs (`"owner/repo"`) when the title has no recognized key.
    pub repos: Vec<String>,
    /// Team default finish mode (`"hold"` or `"auto"`).
    pub finish: FinishMode,
    /// Optional team-level default coding agent override.
    pub agent: Option<AgentProvider>,
}

/// Unfiltered `NeedsYou` count for a single configured team tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamAttentionCount {
    /// Configured team key.
    pub key: String,
    /// Number of pull requests in `NeedsYou` belonging to this team.
    pub needs_you_count: usize,
}

/// Explicit inputs required for deterministic board classification (zero hidden clocks).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardContext<'a> {
    /// Current user login and GitHub team memberships.
    pub viewer: &'a Viewer,
    /// Configured teams in display/matching order.
    pub teams: &'a [TeamRule],
    /// Configured repository slugs (`"owner/repo"`) from `[[team]].repos` and `[[repo]].name`.
    pub configured_repos: &'a [String],
    /// Repository slugs explicitly marked `maintainer = true` in `[[repo]]`.
    pub maintainer_repos: &'a [String],
    /// Additional configured update-bot logins alongside Renovate and Dependabot.
    pub update_bots: &'a [String],
    /// Explicit local timezone and working-hours schedule.
    pub calendar: &'a WorkingCalendar,
    /// Working-seconds threshold at or above which `NeedsYou` items become overdue.
    pub respond_within_secs: u64,
    /// Explicit current instant.
    pub now: Timestamp,
}

/// Identity of a structured readiness or session fact displayed in PR list rows and plain CLI output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverviewFactKind {
    /// Required check rollup (`Checks failed`, `Checks running`, `Checks pass`, `No required checks`, `Checks unknown`).
    Checks,
    /// Merge obstacle (`Merge conflicts`, `Merge status pending`). Clean mergeability is omitted in list rows.
    MergeObstacle,
    /// Effective change request (`Changes requested`).
    ChangesRequested,
    /// Draft or stacked base (`Draft`, `Stacked`).
    Lifecycle,
    /// Approval progress (`No approvals`, `1 approval`, `2 approvals`, `1 of 2 approvals`, `No approvals required`, `Reviews unknown`).
    Approvals,
    /// Labeled review points (`1 open point`, `2 points resolved`) when displaced from line one.
    ReviewPoints,
    /// Outstanding review assignments (`1 review pending`, `2 reviews pending`).
    PendingReviews,
    /// Unconfirmed agent activity (`{Agent} activity unknown`).
    UnconfirmedAgent,
}

/// Semantic tone of an [`OverviewFact`] used by TUI palettes and plain-text summaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverviewFactTone {
    /// Positive satisfied state (for example `Checks pass`, `1 approval`, `No approvals required`).
    Good,
    /// Failing or blocking state (for example `Checks failed`, `Merge conflicts`, `Changes requested`, `1 open point`).
    Bad,
    /// Neutral, waiting, or informational state (for example `Checks running`, `No approvals`, `2 points resolved`).
    Quiet,
}

/// Semantic category of one clause inside [`RowStatus`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowClauseKind {
    /// Confirmed agent interruption (`stopped`, `permission`, `sign-in`, `question`, `hold`).
    AgentInterruption,
    /// Draft lifecycle state.
    Draft,
    /// Overview-only snapshot awaiting detail refresh.
    DetailsPending,
    /// Merge conflicts.
    MergeConflicts,
    /// Failing or unstable checks.
    ChecksFailed,
    /// Running checks.
    ChecksRunning,
    /// Head branch behind base branch.
    BranchBehind,
    /// Aggregate open review threads.
    OpenThreads,
    /// Effective change request.
    ChangesRequested,
    /// Incomplete or unknown required evidence.
    IncompleteEvidence,
    /// Waiting on reviewers or approvals.
    #[default]
    WaitingForReview,
    /// Own PR needs approvals with zero pending review requests.
    NoReviewerRequested,
    /// Optional resolved-thread progress while waiting for approval.
    ResolvedThreads,
    /// Non-default stacked base branch.
    StackedBase,
    /// Unexplained repository branch-protection block.
    BlockedByRules,
    /// Mergeability still calculating or unknown.
    MergeStatusUnknown,
    /// Own PR ready to merge.
    ReadyToMerge,
    /// PR queued in GitHub's merge queue.
    InMergeQueue,
    /// Teammate pushed commits requiring re-review.
    ReviewChanges,
    /// Direct or team review requested.
    NeedsReview,
    /// Incoming pull request on a maintainer repository awaiting triage.
    NeedsTriage,
    /// Viewer has an effective approval.
    ViewerApproved,
    /// Viewer-initiated unresolved review threads.
    ViewerOpenThreads,
    /// Viewer-initiated resolved review threads.
    ViewerResolvedThreads,
    /// Viewer requested changes and all viewer threads are resolved.
    ReviewAgain,
    /// Waiting for teammate author to act.
    WaitingForAuthor,
    /// Waiting for a repository maintainer to merge.
    WaitingForMaintainer,
    /// Bot update awaiting approval/review.
    ReviewPackageUpdate,
    /// Bot update completely merge-ready.
    PackageUpdateReady,
    /// Mandatory unconfirmed-agent activity warning.
    UnconfirmedAgent,
    /// Merged today summary.
    Merged,
}

/// Visual tone for a [`RowClause`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowClauseTone {
    /// Primary actionable emphasis (`Text`).
    Action,
    /// Positive ready outcome or effective viewer approval (`Good`).
    Good,
    /// Failing check, conflict, open-thread count, change request, or unexpected stop (`Bad`).
    Bad,
    /// Waiting, draft, resolved progress, or informational context (`Quiet`).
    #[default]
    Quiet,
}

/// Single semantic status clause with optional compact form for tight viewports.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowClause {
    /// Semantic identity of this clause.
    pub kind: RowClauseKind,
    /// Semantic display tone.
    pub tone: RowClauseTone,
    /// Full plain-English clause text.
    pub text: String,
    /// Shorter plain-English form preserving meaning when horizontal space is tight.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_text: Option<String>,
    /// Named waiting actor inside `text` to highlight in `ThemeRole::Others`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight_actor: Option<String>,
    /// `true` when this clause is an urgent failure or mandatory warning that must not be dropped.
    #[serde(default)]
    pub urgent: bool,
    /// `true` when this clause is optional resolved-thread context shed first under width pressure.
    #[serde(default)]
    pub optional_resolved: bool,
}

impl RowClause {
    fn new(kind: RowClauseKind, tone: RowClauseTone, text: impl Into<String>) -> Self {
        Self {
            kind,
            tone,
            text: text.into(),
            compact_text: None,
            highlight_actor: None,
            urgent: false,
            optional_resolved: false,
        }
    }

    fn with_compact(mut self, compact: impl Into<String>) -> Self {
        self.compact_text = Some(compact.into());
        self
    }

    fn with_actor(mut self, actor: impl Into<String>) -> Self {
        let cleaned = clean_single_line(&actor.into());
        if !cleaned.is_empty() {
            self.highlight_actor = Some(cleaned);
        }
        self
    }

    const fn urgent(mut self) -> Self {
        self.urgent = true;
        self
    }

    const fn optional_resolved(mut self) -> Self {
        self.optional_resolved = true;
        self
    }
}

/// Concise right-aligned coding agent activity for `WithAgent` rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowActivity {
    /// Linked coding agent provider.
    pub provider: AgentProvider,
    /// Concise active-work verb (`fixing`, `reviewing`, `rechecking`, `working`), or `None` when watching.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verb: Option<String>,
}

impl RowActivity {
    /// Dashboards name monitoring explicitly so a provider name never implies active work.
    pub fn dashboard_verb(&self) -> &str {
        self.verb
            .as_deref()
            .filter(|v| !v.is_empty())
            .unwrap_or("watching")
    }

    /// Activity as it appears in the Inbox and dashboard search.
    pub fn dashboard_text(&self) -> String {
        format!("{} {}", self.provider.display_name(), self.dashboard_verb())
    }

    /// Formats the compact display label (`Claude` when watching, `Codex fixing` when working).
    pub fn display_text(&self) -> String {
        match &self.verb {
            Some(verb) if !verb.is_empty() => format!("{} {verb}", self.provider.display_name()),
            _ => self.provider.display_name().to_owned(),
        }
    }
}

/// Structured, blocker-first board row explanation computed purely in `riposte-core`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowStatus {
    /// Required primary explanation of what needs to happen next.
    pub primary: RowClause,
    /// Optional single secondary clause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary: Option<RowClause>,
    /// Concise provider and activity indicator for `WithAgent` rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<RowActivity>,
}

impl RowStatus {
    /// Formats the complete standalone primary+secondary status text (without right-aligned activity).
    pub fn standalone_text(&self) -> String {
        match &self.secondary {
            Some(sec) if !sec.text.is_empty() => {
                format!("{} \u{00B7} {}", self.primary.text, sec.text)
            }
            _ => self.primary.text.clone(),
        }
    }
}

/// One typed, deduplicated status overview clause shared by the TUI board and plain `riposte list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverviewFact {
    /// Fact identity used to suppress duplicate clauses already conveyed by the lead sentence or line one.
    pub kind: OverviewFactKind,
    /// Semantic display tone.
    pub tone: OverviewFactTone,
    /// Plain-English clause text (never ellipsized).
    pub text: String,
}

/// Fully classified dashboard row ready for CLI, TUI, or GUI rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct BoardItem {
    /// Validated GitHub pull request identifier.
    pub key: PrKey,
    /// Sanitized single-line pull request title.
    pub title: String,
    /// Sanitized author login.
    pub author: String,
    /// Whether the author is a bot or configured update bot.
    pub is_bot: bool,
    /// Matched team key, or `None` when the PR appears only under `All`.
    pub team: Option<String>,
    /// Viewer's role on this pull request.
    pub role: Role,
    /// Responsibility for merging this pull request (`author` or `maintainer`).
    #[serde(default)]
    pub landing_owner: LandingOwner,
    /// Whether the viewer is responsible for and permitted to land this pull request.
    #[serde(default)]
    pub viewer_can_land: bool,
    /// Whether the pull request is authored by an external contributor outside repo membership.
    #[serde(default)]
    pub is_external_contributor: bool,
    /// Workflows permitted on this pull request in preference order.
    pub eligible_workflows: Vec<WorkflowKind>,
    /// Attention group (`NeedsYou`, `WithAgent`, `Waiting`, `DoneToday`).
    pub group: AttentionGroup,
    /// Machine-readable reason for the classification.
    pub reason: AttentionReason,
    /// Plain-English status sentence matching `docs/design.md#words-and-symbols`.
    pub status_sentence: String,
    /// Actor currently waited on, when another person is responsible.
    pub waiting_actor: Option<String>,
    /// Explicit timestamp when the current wait or state began.
    pub wait_started_at: Timestamp,
    /// Wall-clock elapsed seconds since `wait_started_at`.
    pub wait_duration_secs: u64,
    /// Working-hours elapsed seconds since `wait_started_at`.
    pub working_wait_secs: u64,
    /// Compact displayed working age (`<1m`, `45m`, `9h`, `2d`).
    pub display_age: String,
    /// `true` when `group == NeedsYou` and `working_wait_secs >= respond_within_secs`.
    pub overdue: bool,
    /// Review point progress (`None` when `total_threads == 0` or incomplete).
    pub review_progress: Option<ReviewProgress>,
    /// Faithful GitHub mergeability state.
    #[serde(default = "default_mergeability")]
    pub mergeability: Mergeability,
    /// Complete review-thread counts including viewer-initiated attribution and completeness flags.
    #[serde(default)]
    pub thread_summary: ThreadSummary,
    /// Structured blocker-first row explanation shared across TUI, Find, and plain `riposte list`.
    #[serde(default)]
    pub row_status: RowStatus,
    /// Active merge blockers.
    pub blockers: Vec<Blocker>,
    /// Readiness checklist items.
    pub readiness: Vec<ReadinessItem>,
    /// Authoritative merge readiness (`is_merge_ready`), independent of informational pending reviews.
    #[serde(default)]
    pub merge_ready: bool,
    /// Deduplicated pending review assignments for Details and plain list output.
    #[serde(default)]
    pub pending_reviews: PendingReviewsSummary,
    /// Typed, deduplicated overview clauses appended after `status_sentence` on open PRs.
    #[serde(default)]
    pub overview_facts: Vec<OverviewFact>,
    /// Completed review rounds.
    pub rounds: u32,
    /// Merge timestamp for `DoneToday` items.
    pub merged_at: Option<Timestamp>,
    /// Linked agent provider, when an active or stopped session directly governs `status_sentence`.
    pub session_provider: Option<AgentProvider>,
    /// Linked agent provider whose activity is currently unconfirmed (PR fell back to ordinary status).
    #[serde(default)]
    pub unconfirmed_agent: Option<AgentProvider>,
}

/// Complete classified dashboard board including unfiltered team counts and `DoneToday` cap metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassifiedBoard {
    /// All classified items in deterministic board order.
    pub items: Vec<BoardItem>,
    /// Total `NeedsYou` count across `All` teams (including unmatched PRs), computed before filtering.
    pub all_needs_you_count: usize,
    /// Per-team `NeedsYou` counts in configured team order, computed before filtering.
    pub team_counts: Vec<TeamAttentionCount>,
    /// Default unexpanded cap for `DoneToday` items (`5`).
    pub done_today_default_cap: usize,
    /// Total number of `DoneToday` items across the full board.
    pub done_today_total: usize,
}

impl ClassifiedBoard {
    /// Returns visible items for an optional team filter (`None` = `All`) and `DoneToday`
    /// expansion flag (`false` caps `DoneToday` at [`DEFAULT_DONE_TODAY_CAP`]).
    pub fn visible_items(
        &self,
        team_filter: Option<&str>,
        expand_done_today: bool,
    ) -> Vec<&BoardItem> {
        let mut out = Vec::new();
        let mut done_shown = 0usize;

        for item in &self.items {
            if let Some(team_key) = team_filter
                && !item
                    .team
                    .as_deref()
                    .is_some_and(|t| t.eq_ignore_ascii_case(team_key))
            {
                continue;
            }
            if item.group == AttentionGroup::DoneToday {
                if !expand_done_today && done_shown >= self.done_today_default_cap {
                    continue;
                }
                done_shown += 1;
            }
            out.push(item);
        }

        out
    }

    /// Iterates over all classified items belonging to `group` in board order.
    pub fn items_in_group(&self, group: AttentionGroup) -> impl Iterator<Item = &BoardItem> {
        self.items.iter().filter(move |item| item.group == group)
    }
}

/// Formats the row age badge: `Overdue · {age}` when overdue, otherwise `{age}`.
pub fn format_age_label(working_wait_secs: u64, overdue: bool) -> String {
    let age = format_compact_age(working_wait_secs);
    if overdue {
        format!("Overdue \u{00B7} {age}")
    } else {
        age
    }
}

/// Assigns a pull request to a configured team by checking title issue-key prefixes (`KEY-<digits>`)
/// in configuration order, falling back to `[[team]].repos`, or returning `None` (`All` only).
pub fn assign_team(pr_key: &PrKey, title: &str, teams: &[TeamRule]) -> Option<String> {
    let cleaned_title = clean_single_line(title);
    let prefix_candidate = cleaned_title.trim_start_matches(['[', '(']);

    for team in teams {
        if matches_title_key_prefix(prefix_candidate, &team.key) {
            return Some(team.key.clone());
        }
    }

    let repo_slug = pr_key.repo_slug();
    for team in teams {
        if team
            .repos
            .iter()
            .any(|r| r.eq_ignore_ascii_case(&repo_slug))
        {
            return Some(team.key.clone());
        }
    }

    None
}

fn matches_title_key_prefix(candidate: &str, team_key: &str) -> bool {
    if team_key.is_empty() || candidate.len() <= team_key.len() + 1 {
        return false;
    }
    let Some(head) = candidate.get(..team_key.len()) else {
        return false;
    };
    if !head.eq_ignore_ascii_case(team_key) {
        return false;
    }
    let Some(rest) = candidate.get(team_key.len()..) else {
        return false;
    };
    let Some(after_dash) = rest.strip_prefix('-') else {
        return false;
    };
    let digit_count = after_dash.bytes().take_while(u8::is_ascii_digit).count();
    if digit_count == 0 {
        return false;
    }
    after_dash
        .as_bytes()
        .get(digit_count)
        .is_none_or(|b| matches!(b, b' ' | b':' | b']' | b')' | b'/' | b','))
}

/// Classifies pull requests and linked coding agent sessions into a deterministically ordered
/// [`ClassifiedBoard`] with unfiltered per-team `NeedsYou` counts.
pub fn classify_board(
    prs: &[PullRequest],
    sessions: &[AgentSessionState],
    ctx: &BoardContext<'_>,
) -> ClassifiedBoard {
    let mut items = Vec::with_capacity(prs.len());

    for pr in prs {
        if let Some(item) = classify_single_pr(pr, sessions, ctx) {
            items.push(item);
        }
    }

    items.sort_by(compare_board_items);

    let all_needs_you_count = items
        .iter()
        .filter(|item| item.group == AttentionGroup::NeedsYou)
        .count();

    let team_counts = ctx
        .teams
        .iter()
        .map(|team| {
            let count = items
                .iter()
                .filter(|item| {
                    item.group == AttentionGroup::NeedsYou
                        && item
                            .team
                            .as_deref()
                            .is_some_and(|t| t.eq_ignore_ascii_case(&team.key))
                })
                .count();
            TeamAttentionCount {
                key: team.key.clone(),
                needs_you_count: count,
            }
        })
        .collect();

    let done_today_total = items
        .iter()
        .filter(|item| item.group == AttentionGroup::DoneToday)
        .count();

    ClassifiedBoard {
        items,
        all_needs_you_count,
        team_counts,
        done_today_default_cap: DEFAULT_DONE_TODAY_CAP,
        done_today_total,
    }
}

fn compare_board_items(a: &BoardItem, b: &BoardItem) -> Ordering {
    a.group.cmp(&b.group).then_with(|| match a.group {
        AttentionGroup::DoneToday => {
            // Most recently merged first, deterministic key tie-breaker.
            b.merged_at
                .cmp(&a.merged_at)
                .then_with(|| a.key.cmp(&b.key))
        }
        AttentionGroup::NeedsYou | AttentionGroup::WithAgent | AttentionGroup::Waiting => {
            // Longest working wait first, older wait start as tie-breaker, then key.
            b.working_wait_secs
                .cmp(&a.working_wait_secs)
                .then_with(|| a.wait_started_at.cmp(&b.wait_started_at))
                .then_with(|| a.key.cmp(&b.key))
        }
    })
}

const fn default_mergeability() -> Mergeability {
    Mergeability::Unknown
}

struct Classification {
    group: AttentionGroup,
    reason: AttentionReason,
    row_status: RowStatus,
    waiting_actor: Option<String>,
    wait_started_at: Timestamp,
    session_provider: Option<AgentProvider>,
}

fn is_configured_repo(pr_key: &PrKey, teams: &[TeamRule], configured_repos: &[String]) -> bool {
    let repo_slug = pr_key.repo_slug();
    configured_repos
        .iter()
        .any(|r| r.eq_ignore_ascii_case(&repo_slug))
        || teams.iter().any(|team| {
            team.repos
                .iter()
                .any(|r| r.eq_ignore_ascii_case(&repo_slug))
        })
}

fn viewer_involved_on_bot_pr(pr: &PullRequest, viewer: &Viewer) -> bool {
    viewer.is_login(&pr.author)
        || pr.overview_viewer_involved
        || direct_request_for_viewer(pr, viewer).is_some()
        || team_request_for_viewer(pr, viewer).is_some()
        || latest_review_by_viewer(pr, viewer).is_some()
}

#[allow(clippy::too_many_lines)]
fn classify_single_pr(
    pr: &PullRequest,
    sessions: &[AgentSessionState],
    ctx: &BoardContext<'_>,
) -> Option<BoardItem> {
    if pr.state == PrLifecycleState::Closed {
        return None;
    }

    let cleaned_title = clean_single_line(&pr.title);
    let cleaned_author = clean_single_line(&pr.author);
    let is_bot = pr.author_is_bot || is_update_bot(&pr.author, ctx.update_bots);
    let team = assign_team(&pr.key, &cleaned_title, ctx.teams);
    let role = primary_role(pr, ctx.viewer, ctx.update_bots);
    let pr_landing_owner = landing_owner(pr, role, ctx.maintainer_repos);
    let can_land = viewer_can_land(pr, role, ctx.maintainer_repos);
    let external_contributor = is_external_contributor_pr(pr);
    let workflows = eligible_workflows(pr, ctx.viewer, ctx.update_bots);
    let progress = review_progress(pr);
    let thread_summary = summarize_threads(pr, Some(ctx.viewer));
    let pr_blockers = blockers(pr);
    let readiness = readiness_items_for_viewer(pr, Some(ctx.viewer));
    let merge_ready = is_merge_ready(pr);
    let pending_reviews = summarize_pending_reviews(pr, Some(ctx.viewer));
    let rounds = count_rounds(pr);

    let mut unconfirmed_agent = None;
    let classification = if pr.state == PrLifecycleState::Merged {
        let merged_at = pr.merged_at?;
        if !ctx.calendar.is_same_local_day(merged_at, ctx.now) {
            return None;
        }
        let status_sentence = format_merged_sentence(pr, merged_at, rounds, ctx.calendar);
        Classification {
            group: AttentionGroup::DoneToday,
            reason: AttentionReason::MergedToday,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::Merged,
                    RowClauseTone::Good,
                    status_sentence,
                ),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: merged_at,
            session_provider: None,
        }
    } else if let Some(signal) = best_session_signal(&pr.key, sessions, ctx.now) {
        match signal {
            SessionSignal::Unconfirmed { provider, .. } => {
                unconfirmed_agent = Some(provider);
                let mut base =
                    classify_without_session(pr, role, ctx.viewer, ctx.maintainer_repos, false);
                base.row_status.secondary = Some(
                    RowClause::new(
                        RowClauseKind::UnconfirmedAgent,
                        RowClauseTone::Quiet,
                        format!("{} activity unknown", provider.display_name()),
                    )
                    .urgent(),
                );
                base
            }
            SessionSignal::Watching { provider, since } => {
                let mut base =
                    classify_without_session(pr, role, ctx.viewer, ctx.maintainer_repos, true);
                base.group = AttentionGroup::WithAgent;
                base.reason = AttentionReason::AgentWatching;
                base.wait_started_at = since;
                base.session_provider = Some(provider);
                base.row_status.activity = Some(RowActivity {
                    provider,
                    verb: None,
                });
                base
            }
            SessionSignal::Active {
                provider,
                activity,
                since,
            } => {
                let mut base =
                    classify_without_session(pr, role, ctx.viewer, ctx.maintainer_repos, true);
                base.group = AttentionGroup::WithAgent;
                base.reason = AttentionReason::AgentActive;
                base.wait_started_at = since;
                base.session_provider = Some(provider);
                base.row_status.activity = Some(RowActivity {
                    provider,
                    verb: Some(compact_activity_verb(&activity).to_owned()),
                });
                base
            }
            interruption => classify_from_session(&interruption),
        }
    } else {
        if is_bot
            && !is_configured_repo(&pr.key, ctx.teams, ctx.configured_repos)
            && !is_maintainer_repo(&pr.key, ctx.maintainer_repos)
            && !viewer_involved_on_bot_pr(pr, ctx.viewer)
        {
            return None;
        }
        classify_without_session(pr, role, ctx.viewer, ctx.maintainer_repos, false)
    };

    let overview_facts = build_overview_facts(
        pr,
        &pending_reviews,
        &thread_summary,
        classification.reason,
        unconfirmed_agent,
    );

    let status_sentence = classification.row_status.standalone_text();
    let wait_duration_secs = u64::try_from(
        ctx.now
            .as_second()
            .saturating_sub(classification.wait_started_at.as_second()),
    )
    .unwrap_or(0);
    let working_wait_secs = ctx
        .calendar
        .working_seconds_between(classification.wait_started_at, ctx.now);
    let display_age = format_compact_age(working_wait_secs);
    let overdue = classification.group == AttentionGroup::NeedsYou
        && ctx.respond_within_secs > 0
        && working_wait_secs >= ctx.respond_within_secs;

    Some(BoardItem {
        key: pr.key.clone(),
        title: cleaned_title,
        author: cleaned_author,
        is_bot,
        team,
        role,
        landing_owner: pr_landing_owner,
        viewer_can_land: can_land,
        is_external_contributor: external_contributor,
        eligible_workflows: workflows,
        group: classification.group,
        reason: classification.reason,
        status_sentence,
        waiting_actor: classification.waiting_actor,
        wait_started_at: classification.wait_started_at,
        wait_duration_secs,
        working_wait_secs,
        display_age,
        overdue,
        review_progress: progress,
        mergeability: pr.mergeability,
        thread_summary,
        row_status: classification.row_status,
        blockers: pr_blockers,
        readiness,
        merge_ready,
        pending_reviews,
        overview_facts,
        rounds,
        merged_at: if pr.state == PrLifecycleState::Merged {
            pr.merged_at
        } else {
            None
        },
        session_provider: classification.session_provider,
        unconfirmed_agent,
    })
}

const fn compact_activity_verb(activity: &AgentActivity) -> &'static str {
    match activity {
        AgentActivity::Reviewing => "reviewing",
        AgentActivity::CheckingFixes => "rechecking",
        AgentActivity::FixingPoints { .. } => "fixing",
        AgentActivity::Working | AgentActivity::Custom { .. } => "working",
    }
}

fn best_session_signal(
    pr_key: &PrKey,
    sessions: &[AgentSessionState],
    now: Timestamp,
) -> Option<SessionSignal> {
    sessions
        .iter()
        .filter(|s| &s.pr_key == pr_key && (!s.stopped || s.unexpectedly_stopped))
        .map(|s| resolve_session_signal(s, now))
        .min_by(|a, b| {
            a.priority_rank()
                .cmp(&b.priority_rank())
                .then_with(|| a.since().cmp(&b.since()))
        })
}

fn classify_from_session(signal: &SessionSignal) -> Classification {
    let group = if signal.needs_user() {
        AttentionGroup::NeedsYou
    } else {
        AttentionGroup::WithAgent
    };
    let (reason, tone) = match signal {
        SessionSignal::PermissionRequired { .. } => {
            (AttentionReason::AgentPermission, RowClauseTone::Action)
        }
        SessionSignal::SignInRequired { .. } => {
            (AttentionReason::AgentSignIn, RowClauseTone::Action)
        }
        SessionSignal::Question { .. } => (AttentionReason::AgentQuestion, RowClauseTone::Action),
        SessionSignal::Hold { action_kind, .. } => (
            AttentionReason::AgentHold(*action_kind),
            RowClauseTone::Action,
        ),
        SessionSignal::Active { .. } | SessionSignal::Unconfirmed { .. } => {
            (AttentionReason::AgentActive, RowClauseTone::Quiet)
        }
        SessionSignal::Watching { .. } => (AttentionReason::AgentWatching, RowClauseTone::Quiet),
        SessionSignal::Stopped { .. } => (AttentionReason::AgentStopped, RowClauseTone::Bad),
    };

    Classification {
        group,
        reason,
        row_status: RowStatus {
            primary: RowClause::new(
                RowClauseKind::AgentInterruption,
                tone,
                signal.status_sentence(),
            )
            .urgent(),
            secondary: None,
            activity: None,
        },
        waiting_actor: None,
        wait_started_at: signal.since(),
        session_provider: Some(signal.provider()),
    }
}

#[allow(clippy::too_many_lines)]
fn build_overview_facts(
    pr: &PullRequest,
    pending_reviews: &PendingReviewsSummary,
    threads: &ThreadSummary,
    reason: AttentionReason,
    unconfirmed_agent: Option<AgentProvider>,
) -> Vec<OverviewFact> {
    if reason == AttentionReason::MergedToday {
        return Vec::new();
    }

    let mut facts = Vec::new();

    if let Some(provider) = unconfirmed_agent {
        facts.push(OverviewFact {
            kind: OverviewFactKind::UnconfirmedAgent,
            tone: OverviewFactTone::Quiet,
            text: format!("{} activity unknown", provider.display_name()),
        });
    }

    let check_rollup = rollup_required_checks(pr);
    let consumes_checks = matches!(
        reason,
        AttentionReason::ChecksFailed | AttentionReason::ChecksRunning
    );
    let consumes_merge_obstacle = matches!(
        reason,
        AttentionReason::MergeConflicts
            | AttentionReason::BranchBehind
            | AttentionReason::BlockedByRules
    );
    let consumes_changes_requested =
        reason == AttentionReason::ReviewPointsToAnswer && threads.open == 0;
    let consumes_draft = reason == AttentionReason::Draft;
    let consumes_stacked = reason == AttentionReason::StackedBase;
    let consumes_review_points =
        reason == AttentionReason::ReviewPointsToAnswer && threads.open > 0;
    let consumes_pending_reviews = reason == AttentionReason::WaitingForReview
        || (matches!(
            reason,
            AttentionReason::ReviewRequested | AttentionReason::TeamReviewRequested
        ) && pending_reviews.total_count() <= 1);

    // 1. Required checks
    if !consumes_checks {
        let (tone, text) = match &check_rollup {
            CheckRollup::Failed(_) => (OverviewFactTone::Bad, "Checks failed"),
            CheckRollup::Running(_) => (OverviewFactTone::Quiet, "Checks running"),
            CheckRollup::Passing => (OverviewFactTone::Good, "Checks pass"),
            CheckRollup::NoneConfigured => (OverviewFactTone::Quiet, "No required checks"),
            CheckRollup::Unknown => (OverviewFactTone::Quiet, "Checks unknown"),
        };
        facts.push(OverviewFact {
            kind: OverviewFactKind::Checks,
            tone,
            text: text.to_owned(),
        });
    }

    // 2. Merge obstacle (clean mergeability and explained branch-protection blocks are omitted)
    if !consumes_merge_obstacle {
        match pr.mergeability {
            Mergeability::Conflicting => facts.push(OverviewFact {
                kind: OverviewFactKind::MergeObstacle,
                tone: OverviewFactTone::Bad,
                text: "Merge conflicts".to_owned(),
            }),
            Mergeability::Behind => facts.push(OverviewFact {
                kind: OverviewFactKind::MergeObstacle,
                tone: OverviewFactTone::Bad,
                text: "Branch behind".to_owned(),
            }),
            Mergeability::Blocked => {
                if pr.detail_loaded
                    && !is_blocked_explained(pr)
                    && !pr.reviews_truncated
                    && !pr.threads_truncated
                {
                    facts.push(OverviewFact {
                        kind: OverviewFactKind::MergeObstacle,
                        tone: OverviewFactTone::Bad,
                        text: "Blocked by repo rules".to_owned(),
                    });
                }
            }
            Mergeability::Unstable => match classify_unstable_checks(pr) {
                Some(UnstableChecksState::Pending(_)) => {
                    if !consumes_checks
                        && !matches!(
                            check_rollup,
                            CheckRollup::Failed(_) | CheckRollup::Running(_)
                        )
                    {
                        facts.push(OverviewFact {
                            kind: OverviewFactKind::MergeObstacle,
                            tone: OverviewFactTone::Quiet,
                            text: "Checks running".to_owned(),
                        });
                    }
                }
                Some(UnstableChecksState::Failing) | None => {
                    if !matches!(check_rollup, CheckRollup::Failed(_)) {
                        facts.push(OverviewFact {
                            kind: OverviewFactKind::MergeObstacle,
                            tone: OverviewFactTone::Bad,
                            text: "Checks failing".to_owned(),
                        });
                    }
                }
            },
            Mergeability::Unknown => facts.push(OverviewFact {
                kind: OverviewFactKind::MergeObstacle,
                tone: OverviewFactTone::Quiet,
                text: if pr.detail_loaded {
                    "Checking merge status".to_owned()
                } else {
                    "Merge status unknown".to_owned()
                },
            }),
            Mergeability::Mergeable => {}
        }
    }

    // 3. Effective change request (individual review or aggregate GitHub reviewDecision)
    let reviews = summarize_reviews(pr);
    if pr.detail_loaded && !consumes_changes_requested && has_changes_requested(pr, &reviews) {
        facts.push(OverviewFact {
            kind: OverviewFactKind::ChangesRequested,
            tone: OverviewFactTone::Bad,
            text: "Changes requested".to_owned(),
        });
    }

    // 4. Draft or stacked
    if pr.state == PrLifecycleState::Draft && !consumes_draft {
        facts.push(OverviewFact {
            kind: OverviewFactKind::Lifecycle,
            tone: OverviewFactTone::Quiet,
            text: "Draft".to_owned(),
        });
    }
    if is_stacked_base(pr) && !consumes_stacked {
        facts.push(OverviewFact {
            kind: OverviewFactKind::Lifecycle,
            tone: OverviewFactTone::Quiet,
            text: "Stacked".to_owned(),
        });
    }

    // 5. Approvals
    if !pr.detail_loaded {
        facts.push(OverviewFact {
            kind: OverviewFactKind::Approvals,
            tone: OverviewFactTone::Quiet,
            text: "Reviews unknown".to_owned(),
        });
    } else if pr.reviews_truncated {
        facts.push(OverviewFact {
            kind: OverviewFactKind::Approvals,
            tone: OverviewFactTone::Quiet,
            text: "Reviews incomplete".to_owned(),
        });
    } else {
        let approval_count = u32::try_from(reviews.approvers.len()).unwrap_or(u32::MAX);
        let (tone, text) = if approval_count >= pr.required_approvals && approval_count > 0 {
            let label = if approval_count == 1 {
                "1 approval".to_owned()
            } else {
                format!("{approval_count} approvals")
            };
            (OverviewFactTone::Good, label)
        } else if pr.required_approvals == 0 {
            (OverviewFactTone::Good, "No approvals required".to_owned())
        } else if approval_count == 0 {
            (OverviewFactTone::Quiet, "No approvals".to_owned())
        } else {
            (
                OverviewFactTone::Quiet,
                format!("{approval_count} of {} approvals", pr.required_approvals),
            )
        };
        facts.push(OverviewFact {
            kind: OverviewFactKind::Approvals,
            tone,
            text,
        });
    }

    // 6. Review threads
    if pr.detail_loaded && !consumes_review_points {
        if pr.threads_truncated {
            let (tone, text) = match threads.open {
                0 => (OverviewFactTone::Quiet, "Threads incomplete".to_owned()),
                1 => (OverviewFactTone::Bad, "At least 1 open thread".to_owned()),
                n => (OverviewFactTone::Bad, format!("At least {n} open threads")),
            };
            facts.push(OverviewFact {
                kind: OverviewFactKind::ReviewPoints,
                tone,
                text,
            });
        } else if let Some(progress) = review_progress(pr) {
            let tone = if progress.all_resolved() {
                OverviewFactTone::Quiet
            } else {
                OverviewFactTone::Bad
            };
            facts.push(OverviewFact {
                kind: OverviewFactKind::ReviewPoints,
                tone,
                text: progress.list_label(),
            });
        }
    }

    // 7. Outstanding assignments
    if !consumes_pending_reviews {
        let count = pending_reviews.total_count();
        if count == 1 {
            facts.push(OverviewFact {
                kind: OverviewFactKind::PendingReviews,
                tone: OverviewFactTone::Quiet,
                text: "1 review pending".to_owned(),
            });
        } else if count > 1 {
            facts.push(OverviewFact {
                kind: OverviewFactKind::PendingReviews,
                tone: OverviewFactTone::Quiet,
                text: format!("{count} reviews pending"),
            });
        }
    }

    facts
}

fn classify_without_session(
    pr: &PullRequest,
    role: Role,
    viewer: &Viewer,
    maintainer_repos: &[String],
    handled_by_agent: bool,
) -> Classification {
    // 1. Draft always leads across all roles.
    if pr.state == PrLifecycleState::Draft {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::Draft,
            row_status: RowStatus {
                primary: RowClause::new(RowClauseKind::Draft, RowClauseTone::Quiet, "Draft"),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    // 2. Overview-only snapshots preserve verified failures or direct review requests, never
    //    claiming positive readiness or invented counts.
    if !pr.detail_loaded {
        return classify_overview_only(pr, role, viewer, handled_by_agent);
    }

    match role {
        Role::Author => classify_author_pr(pr, viewer, maintainer_repos),
        Role::Lander => classify_lander_pr(pr, viewer),
        Role::Reviewer => classify_reviewer_pr(pr, viewer, maintainer_repos, handled_by_agent),
    }
}

fn classify_overview_only(
    pr: &PullRequest,
    role: Role,
    viewer: &Viewer,
    handled_by_agent: bool,
) -> Classification {
    let check_rollup = rollup_required_checks(pr);
    let clean_author = clean_single_line(&pr.author);

    if pr.mergeability == Mergeability::Conflicting {
        let group = if role == Role::Reviewer {
            AttentionGroup::Waiting
        } else {
            AttentionGroup::NeedsYou
        };
        let secondary = checks_failed_clause(pr, &check_rollup);
        return Classification {
            group,
            reason: AttentionReason::MergeConflicts,
            row_status: RowStatus {
                primary: merge_conflicts_clause(),
                secondary,
                activity: None,
            },
            waiting_actor: (role == Role::Reviewer).then_some(clean_author),
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    if let Some(cf) = checks_failed_clause(pr, &check_rollup) {
        let group = if role == Role::Reviewer {
            AttentionGroup::Waiting
        } else {
            AttentionGroup::NeedsYou
        };
        return Classification {
            group,
            reason: AttentionReason::ChecksFailed,
            row_status: RowStatus {
                primary: cf,
                secondary: None,
                activity: None,
            },
            waiting_actor: (role == Role::Reviewer).then_some(clean_author),
            wait_started_at: pr.head_pushed_at.unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    if role == Role::Reviewer
        && let Some(req) = direct_request_for_viewer(pr, viewer)
    {
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::ReviewRequested,
            row_status: RowStatus {
                primary: needs_your_review_clause(handled_by_agent),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: req.requested_at.or(pr.ready_at).unwrap_or(pr.created_at),
            session_provider: None,
        };
    }

    Classification {
        group: AttentionGroup::Waiting,
        reason: AttentionReason::DetailsPending,
        row_status: RowStatus {
            primary: RowClause::new(
                RowClauseKind::DetailsPending,
                RowClauseTone::Quiet,
                "Details pending",
            ),
            secondary: None,
            activity: None,
        },
        waiting_actor: None,
        wait_started_at: pr.updated_at,
        session_provider: None,
    }
}

fn merge_conflicts_clause() -> RowClause {
    RowClause::new(
        RowClauseKind::MergeConflicts,
        RowClauseTone::Bad,
        "Merge conflicts",
    )
    .with_compact("Conflicts")
    .urgent()
}

fn has_running_checks(pr: &PullRequest, check_rollup: &CheckRollup) -> bool {
    matches!(check_rollup, CheckRollup::Running(_))
        || matches!(
            classify_unstable_checks(pr),
            Some(UnstableChecksState::Pending(_))
        )
}

fn checks_failed_clause(pr: &PullRequest, check_rollup: &CheckRollup) -> Option<RowClause> {
    if matches!(check_rollup, CheckRollup::Failed(_)) {
        Some(
            RowClause::new(
                RowClauseKind::ChecksFailed,
                RowClauseTone::Bad,
                "Checks failed",
            )
            .urgent(),
        )
    } else if matches!(
        classify_unstable_checks(pr),
        Some(UnstableChecksState::Failing)
    ) {
        Some(
            RowClause::new(
                RowClauseKind::ChecksFailed,
                RowClauseTone::Bad,
                "Checks failing",
            )
            .urgent(),
        )
    } else {
        None
    }
}

fn open_threads_clause(pr: &PullRequest, threads: &ThreadSummary) -> Option<RowClause> {
    if threads.open == 0 {
        return None;
    }
    let text = if pr.threads_truncated {
        if threads.open == 1 {
            "At least 1 open thread".to_owned()
        } else {
            format!("At least {} open threads", threads.open)
        }
    } else if threads.open == 1 {
        "1 open thread".to_owned()
    } else {
        format!("{} open threads", threads.open)
    };
    Some(RowClause::new(RowClauseKind::OpenThreads, RowClauseTone::Bad, text).urgent())
}

fn viewer_open_threads_clause(count: u32) -> RowClause {
    let text = if count == 1 {
        "You have 1 open thread".to_owned()
    } else {
        format!("You have {count} open threads")
    };
    let compact = format!("{count} of yours open");
    RowClause::new(RowClauseKind::ViewerOpenThreads, RowClauseTone::Bad, text).with_compact(compact)
}

fn viewer_resolved_threads_clause(count: u32) -> RowClause {
    let text = if count == 1 {
        "Your thread resolved".to_owned()
    } else {
        format!("Your {count} threads resolved")
    };
    RowClause::new(
        RowClauseKind::ViewerResolvedThreads,
        RowClauseTone::Quiet,
        text,
    )
}

fn resolved_threads_context_clause(total: u32) -> RowClause {
    let text = if total == 1 {
        "1 thread resolved".to_owned()
    } else {
        format!("{total} threads resolved")
    };
    RowClause::new(RowClauseKind::ResolvedThreads, RowClauseTone::Quiet, text).optional_resolved()
}

fn needs_your_review_clause(handled_by_agent: bool) -> RowClause {
    if handled_by_agent {
        RowClause::new(
            RowClauseKind::NeedsReview,
            RowClauseTone::Action,
            "Review requested",
        )
    } else {
        RowClause::new(
            RowClauseKind::NeedsReview,
            RowClauseTone::Action,
            "Needs your review",
        )
        .with_compact("Review requested")
    }
}

fn incomplete_evidence_clause(pr: &PullRequest, check_rollup: &CheckRollup) -> Option<RowClause> {
    if matches!(check_rollup, CheckRollup::Unknown) {
        Some(RowClause::new(
            RowClauseKind::IncompleteEvidence,
            RowClauseTone::Quiet,
            "Checks unknown",
        ))
    } else if pr.reviews_truncated {
        Some(RowClause::new(
            RowClauseKind::IncompleteEvidence,
            RowClauseTone::Quiet,
            "Reviews incomplete",
        ))
    } else if pr.threads_truncated {
        Some(RowClause::new(
            RowClauseKind::IncompleteEvidence,
            RowClauseTone::Quiet,
            "Threads incomplete",
        ))
    } else {
        None
    }
}

fn missing_approvals_count_clause(have: u32, required: u32) -> RowClause {
    let remaining = required.saturating_sub(have);
    let text = if have > 0 && remaining == 1 {
        "Needs 1 more approval".to_owned()
    } else if have > 0 && remaining > 1 {
        format!("Needs {remaining} more approvals")
    } else {
        "Waiting for approval".to_owned()
    };
    RowClause::new(RowClauseKind::WaitingForReview, RowClauseTone::Quiet, text)
}

#[allow(clippy::too_many_lines)]
fn classify_author_pr(
    pr: &PullRequest,
    viewer: &Viewer,
    maintainer_repos: &[String],
) -> Classification {
    let threads = summarize_threads(pr, Some(viewer));
    let reviews = summarize_reviews(pr);
    let check_rollup = rollup_required_checks(pr);
    let open_clause = open_threads_clause(pr, &threads);
    let failed_checks = checks_failed_clause(pr, &check_rollup);

    // 3. Conflict
    if pr.mergeability == Mergeability::Conflicting {
        let secondary = failed_checks.or(open_clause);
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::MergeConflicts,
            row_status: RowStatus {
                primary: merge_conflicts_clause(),
                secondary,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    // 4. Failed checks or unstable state
    if let Some(cf) = failed_checks {
        let secondary = open_clause.or_else(|| {
            has_changes_requested(pr, &reviews).then(|| {
                RowClause::new(
                    RowClauseKind::ChangesRequested,
                    RowClauseTone::Bad,
                    "Changes requested",
                )
                .urgent()
            })
        });
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::ChecksFailed,
            row_status: RowStatus {
                primary: cf,
                secondary,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.head_pushed_at.unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    // 5. Known unresolved threads (treats accompanying change request as related evidence)
    if let Some(open_threads) = open_clause {
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::ReviewPointsToAnswer,
            row_status: RowStatus {
                primary: open_threads,
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: reviews
                .earliest_changes_requested_at
                .unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    // 6. Effective change request without unresolved threads
    if has_changes_requested(pr, &reviews) {
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::ReviewPointsToAnswer,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::ChangesRequested,
                    RowClauseTone::Bad,
                    "Changes requested",
                )
                .urgent(),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: reviews
                .earliest_changes_requested_at
                .unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    // 7. Branch behind
    if pr.mergeability == Mergeability::Behind {
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::BranchBehind,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::BranchBehind,
                    RowClauseTone::Bad,
                    "Branch behind",
                )
                .urgent(),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    // 8. Required checks (or unstable pending checks) running
    if has_running_checks(pr, &check_rollup) {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::ChecksRunning,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::ChecksRunning,
                    RowClauseTone::Quiet,
                    "Checks running",
                ),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.head_pushed_at.unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    // 9. Missing required evidence
    if let Some(inc) = incomplete_evidence_clause(pr, &check_rollup) {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::IncompleteEvidence,
            row_status: RowStatus {
                primary: inc,
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    // 10. Required approval shortfall
    let approval_count = u32::try_from(reviews.approvers.len()).unwrap_or(u32::MAX);
    if approval_count < pr.required_approvals {
        let pending_reviews = summarize_pending_reviews(pr, None);
        if pending_reviews.completeness == PendingReviewsCompleteness::Complete
            && pending_reviews.reviewers.is_empty()
        {
            // Protected branches report `Mergeability::Blocked` rather than `Unstable` while
            // awaiting approvals, so optional CI checks still running bypass Step 8. Keep the PR
            // in `Waiting` (`Checks running`) until running checks complete rather than
            // prematurely flagging `No reviewer requested`.
            if pr.checks.as_ref().is_some_and(|checks| {
                checks
                    .iter()
                    .any(|c| c.conclusion == CheckConclusion::Pending)
            }) {
                return Classification {
                    group: AttentionGroup::Waiting,
                    reason: AttentionReason::ChecksRunning,
                    row_status: RowStatus {
                        primary: RowClause::new(
                            RowClauseKind::ChecksRunning,
                            RowClauseTone::Quiet,
                            "Checks running",
                        ),
                        secondary: None,
                        activity: None,
                    },
                    waiting_actor: None,
                    wait_started_at: pr.head_pushed_at.unwrap_or(pr.updated_at),
                    session_provider: None,
                };
            }

            let ready_base = pr.ready_at.unwrap_or(pr.created_at);
            let latest_review_event_at = pr
                .reviews
                .iter()
                .filter(|r| {
                    !r.author.eq_ignore_ascii_case(&pr.author)
                        && (!r.is_bot || r.verdict != ReviewVerdict::Commented)
                })
                .map(|r| r.submitted_at)
                .chain(
                    pr.timeline
                        .iter()
                        .filter(|ev| matches!(ev.kind, PrEventKind::ReviewDismissed { .. }))
                        .map(|ev| ev.at),
                )
                .max();
            let wait_started_at =
                latest_review_event_at.map_or(ready_base, |at| at.max(ready_base));
            let secondary = if approval_count > 0 {
                Some(missing_approvals_count_clause(
                    approval_count,
                    pr.required_approvals,
                ))
            } else if threads.all_resolved() {
                Some(resolved_threads_context_clause(threads.total))
            } else {
                None
            };
            return Classification {
                group: AttentionGroup::NeedsYou,
                reason: AttentionReason::NoReviewerRequested,
                row_status: RowStatus {
                    primary: RowClause::new(
                        RowClauseKind::NoReviewerRequested,
                        RowClauseTone::Action,
                        "No reviewer requested",
                    )
                    .with_compact("Request review"),
                    secondary,
                    activity: None,
                },
                waiting_actor: None,
                wait_started_at,
                session_provider: None,
            };
        }

        let mut wait =
            waiting_for_review_classification(pr, None, approval_count, pr.required_approvals);
        if threads.all_resolved() {
            wait.row_status.secondary = Some(resolved_threads_context_clause(threads.total));
        }
        return wait;
    }

    // 11. Stacked base
    if is_stacked_base(pr) {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::StackedBase,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::StackedBase,
                    RowClauseTone::Quiet,
                    format!("Stacked on {}", clean_single_line(&pr.base_branch)),
                ),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: reviews.latest_approval_at.unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    // 12. Unexplained repository block
    if pr.mergeability == Mergeability::Blocked {
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::BlockedByRules,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::BlockedByRules,
                    RowClauseTone::Bad,
                    "Blocked by repo rules",
                )
                .urgent(),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    // 13. Unknown mergeability
    if pr.mergeability == Mergeability::Unknown {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::MergeStatusUnknown,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::MergeStatusUnknown,
                    RowClauseTone::Quiet,
                    "Checking merge status",
                ),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    // 13b. Already queued in GitHub's merge queue
    if pr.in_merge_queue {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::InMergeQueue,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::InMergeQueue,
                    RowClauseTone::Quiet,
                    "In merge queue",
                ),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    // 14. Merge ready
    if is_merge_ready(pr) {
        if !viewer_can_land(pr, Role::Author, maintainer_repos) {
            return Classification {
                group: AttentionGroup::Waiting,
                reason: AttentionReason::WaitingForMaintainerToMerge,
                row_status: RowStatus {
                    primary: RowClause::new(
                        RowClauseKind::WaitingForMaintainer,
                        RowClauseTone::Quiet,
                        "Waiting for maintainer to merge",
                    )
                    .with_compact("Waiting for maintainer"),
                    secondary: None,
                    activity: None,
                },
                waiting_actor: None,
                wait_started_at: reviews.latest_approval_at.unwrap_or(pr.updated_at),
                session_provider: None,
            };
        }
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::ReadyToMerge,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::ReadyToMerge,
                    RowClauseTone::Good,
                    "Ready to merge",
                ),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: reviews.latest_approval_at.unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    // 15. Remaining inconsistent evidence
    Classification {
        group: AttentionGroup::Waiting,
        reason: AttentionReason::IncompleteEvidence,
        row_status: RowStatus {
            primary: RowClause::new(
                RowClauseKind::IncompleteEvidence,
                RowClauseTone::Quiet,
                "Readiness unknown",
            ),
            secondary: None,
            activity: None,
        },
        waiting_actor: None,
        wait_started_at: pr.updated_at,
        session_provider: None,
    }
}

#[allow(clippy::too_many_lines)]
fn classify_lander_pr(pr: &PullRequest, viewer: &Viewer) -> Classification {
    let threads = summarize_threads(pr, Some(viewer));
    let reviews = summarize_reviews(pr);
    let check_rollup = rollup_required_checks(pr);
    let open_clause = open_threads_clause(pr, &threads);
    let failed_checks = checks_failed_clause(pr, &check_rollup);

    // 3. Conflicts
    if pr.mergeability == Mergeability::Conflicting {
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::MergeConflicts,
            row_status: RowStatus {
                primary: merge_conflicts_clause(),
                secondary: failed_checks.or(open_clause),
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    // 4. Failed or unstable checks
    if let Some(cf) = failed_checks {
        let secondary = open_clause.or_else(|| {
            has_changes_requested(pr, &reviews).then(|| {
                RowClause::new(
                    RowClauseKind::ChangesRequested,
                    RowClauseTone::Bad,
                    "Changes requested",
                )
                .urgent()
            })
        });
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::ChecksFailed,
            row_status: RowStatus {
                primary: cf,
                secondary,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.head_pushed_at.unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    // 5. Unresolved threads
    if let Some(open_threads) = open_clause {
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::ReviewPointsToAnswer,
            row_status: RowStatus {
                primary: open_threads,
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: reviews
                .earliest_changes_requested_at
                .unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    // 6. Change requests (individual review or aggregate GitHub reviewDecision)
    if has_changes_requested(pr, &reviews) {
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::ReviewPointsToAnswer,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::ChangesRequested,
                    RowClauseTone::Bad,
                    "Changes requested",
                )
                .urgent(),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: reviews
                .earliest_changes_requested_at
                .unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    // 7. Branch behind
    if pr.mergeability == Mergeability::Behind {
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::BranchBehind,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::BranchBehind,
                    RowClauseTone::Bad,
                    "Branch behind",
                )
                .urgent(),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    // 8. Running checks
    if has_running_checks(pr, &check_rollup) {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::ChecksRunning,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::ChecksRunning,
                    RowClauseTone::Quiet,
                    "Checks running",
                ),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.head_pushed_at.unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    // 9. Missing essential evidence
    if let Some(inc) = incomplete_evidence_clause(pr, &check_rollup) {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::IncompleteEvidence,
            row_status: RowStatus {
                primary: inc,
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    // 10. Stacked base
    if is_stacked_base(pr) {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::StackedBase,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::StackedBase,
                    RowClauseTone::Quiet,
                    format!("Stacked on {}", clean_single_line(&pr.base_branch)),
                ),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    // 11 & 12. Approval required vs viewer already approved
    let approval_count = u32::try_from(reviews.approvers.len()).unwrap_or(u32::MAX);
    let viewer_approved = effective_review_by_viewer(pr, viewer)
        .is_some_and(|rev| rev.verdict == ReviewVerdict::Approved);
    if approval_count < pr.required_approvals {
        if !viewer_approved {
            return Classification {
                group: AttentionGroup::NeedsYou,
                reason: AttentionReason::ReviewPackageUpdate,
                row_status: RowStatus {
                    primary: RowClause::new(
                        RowClauseKind::ReviewPackageUpdate,
                        RowClauseTone::Action,
                        "Review package update",
                    ),
                    secondary: None,
                    activity: None,
                },
                waiting_actor: None,
                wait_started_at: pr.head_pushed_at.or(pr.ready_at).unwrap_or(pr.created_at),
                session_provider: None,
            };
        }
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::WaitingForReview,
            row_status: RowStatus {
                primary: missing_approvals_count_clause(approval_count, pr.required_approvals),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: reviews.latest_approval_at.unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    // 13. Unexplained block
    if pr.mergeability == Mergeability::Blocked {
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::BlockedByRules,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::BlockedByRules,
                    RowClauseTone::Bad,
                    "Blocked by repo rules",
                )
                .urgent(),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    // 14. Unknown mergeability
    if pr.mergeability == Mergeability::Unknown {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::MergeStatusUnknown,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::MergeStatusUnknown,
                    RowClauseTone::Quiet,
                    "Checking merge status",
                ),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    // 14b. Already queued in GitHub's merge queue
    if pr.in_merge_queue {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::InMergeQueue,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::InMergeQueue,
                    RowClauseTone::Quiet,
                    "In merge queue",
                ),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    // 15. Complete merge readiness
    if is_merge_ready(pr) {
        if !viewer_can_land(pr, Role::Lander, &[]) {
            return Classification {
                group: AttentionGroup::Waiting,
                reason: AttentionReason::WaitingForMaintainerToMerge,
                row_status: RowStatus {
                    primary: RowClause::new(
                        RowClauseKind::WaitingForMaintainer,
                        RowClauseTone::Quiet,
                        "Waiting for maintainer to merge",
                    )
                    .with_compact("Waiting for maintainer"),
                    secondary: None,
                    activity: None,
                },
                waiting_actor: None,
                wait_started_at: pr.head_pushed_at.or(pr.ready_at).unwrap_or(pr.created_at),
                session_provider: None,
            };
        }
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::PackageUpdateReady,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::PackageUpdateReady,
                    RowClauseTone::Good,
                    "Package update ready",
                ),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.head_pushed_at.or(pr.ready_at).unwrap_or(pr.created_at),
            session_provider: None,
        };
    }

    Classification {
        group: AttentionGroup::Waiting,
        reason: AttentionReason::IncompleteEvidence,
        row_status: RowStatus {
            primary: RowClause::new(
                RowClauseKind::IncompleteEvidence,
                RowClauseTone::Quiet,
                "Readiness unknown",
            ),
            secondary: None,
            activity: None,
        },
        waiting_actor: None,
        wait_started_at: pr.updated_at,
        session_provider: None,
    }
}

#[derive(Debug, Clone, Copy)]
struct RequestMatch {
    requested_at: Option<Timestamp>,
}

fn has_new_commits_after_review(pr: &PullRequest, rev: &Review) -> Option<Timestamp> {
    let commit_at = latest_commit_timestamp(pr)?;
    if commit_at <= rev.submitted_at {
        return None;
    }
    let clean_head = clean_single_line(&pr.head_sha);
    if let Some(rev_sha) = rev
        .commit_sha
        .as_deref()
        .map(clean_single_line)
        .filter(|s| !s.is_empty())
        && !clean_head.is_empty()
        && rev_sha == clean_head
    {
        return None;
    }
    Some(commit_at)
}

#[allow(clippy::too_many_lines)]
fn classify_reviewer_pr(
    pr: &PullRequest,
    viewer: &Viewer,
    maintainer_repos: &[String],
    handled_by_agent: bool,
) -> Classification {
    let direct_req = direct_request_for_viewer(pr, viewer);
    let team_req = team_request_for_viewer(pr, viewer);
    let last_submitted = latest_submitted_review_by_viewer(pr, viewer);
    let effective = effective_review_by_viewer(pr, viewer);
    let threads = summarize_threads(pr, Some(viewer));
    let reviews = summarize_reviews(pr);
    let check_rollup = rollup_required_checks(pr);
    let clean_author = clean_single_line(&pr.author);
    let maintainer_repo = is_maintainer_repo(&pr.key, maintainer_repos);
    let is_maintainer_landing =
        landing_owner(pr, Role::Reviewer, maintainer_repos) == LandingOwner::Maintainer;
    let can_land = viewer_can_land(pr, Role::Reviewer, maintainer_repos);

    let unanswered_direct = direct_req.filter(|req| {
        last_submitted.is_none_or(|rev| req.requested_at.is_none_or(|at| rev.submitted_at < at))
    });

    // 3. New commits after change request, dismissed review, explicit re-request, or a commented
    //    review with viewer-owned threads. A new push after an effective approval without an
    //    explicit re-request or dismissal does not trigger recheck.
    if let Some(rev) = last_submitted
        && let Some(commit_at) = has_new_commits_after_review(pr, rev)
    {
        let effective_is_approved = effective.is_some_and(|r| r.verdict == ReviewVerdict::Approved);
        let needs_recheck = if effective_is_approved {
            unanswered_direct.is_some()
        } else {
            effective.is_some_and(|r| {
                matches!(
                    r.verdict,
                    ReviewVerdict::ChangesRequested | ReviewVerdict::Dismissed
                )
            }) || unanswered_direct.is_some()
                || (effective.is_none()
                    && (threads.viewer_open.is_some_and(|n| n > 0)
                        || threads.viewer_resolved.is_some_and(|n| n > 0)
                        || (!threads.viewer_attribution_complete && threads.open > 0)))
        };

        if needs_recheck {
            let secondary = if threads.viewer_attribution_complete {
                threads
                    .viewer_open
                    .filter(|&n| n > 0)
                    .map(viewer_open_threads_clause)
                    .or_else(|| {
                        threads
                            .viewer_resolved
                            .filter(|&n| n > 0)
                            .map(viewer_resolved_threads_clause)
                    })
                    .or_else(|| checks_failed_clause(pr, &check_rollup))
            } else {
                checks_failed_clause(pr, &check_rollup)
            };
            return Classification {
                group: AttentionGroup::NeedsYou,
                reason: AttentionReason::FixesReadyToReview,
                row_status: RowStatus {
                    primary: RowClause::new(
                        RowClauseKind::ReviewChanges,
                        RowClauseTone::Action,
                        "Review changes",
                    ),
                    secondary,
                    activity: None,
                },
                waiting_actor: None,
                wait_started_at: commit_at,
                session_provider: None,
            };
        }
    }

    // 4. Unanswered direct review request
    if let Some(req) = unanswered_direct {
        let secondary = checks_failed_clause(pr, &check_rollup).or_else(|| {
            (pr.mergeability == Mergeability::Conflicting).then(merge_conflicts_clause)
        });
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::ReviewRequested,
            row_status: RowStatus {
                primary: needs_your_review_clause(handled_by_agent),
                secondary,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: req.requested_at.or(pr.ready_at).unwrap_or(pr.created_at),
            session_provider: None,
        };
    }

    // 5. Team review requested and viewer has not reviewed yet
    if last_submitted.is_none()
        && let Some(req) = team_req
    {
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::TeamReviewRequested,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::NeedsReview,
                    RowClauseTone::Action,
                    "Team review requested",
                ),
                secondary: checks_failed_clause(pr, &check_rollup),
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: req.requested_at.or(pr.ready_at).unwrap_or(pr.created_at),
            session_provider: None,
        };
    }

    // 5b. Unreviewed incoming pull request on an opt-in maintainer repository
    if maintainer_repo && last_submitted.is_none() {
        if can_land && is_merge_ready(pr) && !reviews.approvers.is_empty() {
            return Classification {
                group: AttentionGroup::NeedsYou,
                reason: AttentionReason::ReadyToMerge,
                row_status: RowStatus {
                    primary: RowClause::new(
                        RowClauseKind::ReadyToMerge,
                        RowClauseTone::Good,
                        "Ready to merge",
                    ),
                    secondary: None,
                    activity: None,
                },
                waiting_actor: None,
                wait_started_at: reviews.latest_approval_at.unwrap_or(pr.updated_at),
                session_provider: None,
            };
        }
        if !pr.in_merge_queue
            && !pr.reviews_truncated
            && threads.complete
            && pr.review_decision != Some(ReviewDecision::Approved)
            && threads.open == 0
            && !has_changes_requested(pr, &reviews)
            && reviews.approvers.is_empty()
        {
            let secondary = checks_failed_clause(pr, &check_rollup).or_else(|| {
                (pr.mergeability == Mergeability::Conflicting).then(merge_conflicts_clause)
            });
            return Classification {
                group: AttentionGroup::NeedsYou,
                reason: AttentionReason::NeedsTriage,
                row_status: RowStatus {
                    primary: RowClause::new(
                        RowClauseKind::NeedsTriage,
                        RowClauseTone::Action,
                        "Needs triage",
                    ),
                    secondary,
                    activity: None,
                },
                waiting_actor: None,
                wait_started_at: pr.ready_at.unwrap_or(pr.created_at),
                session_provider: None,
            };
        }
    }

    // 6. Effective viewer approval
    if let Some(app_rev) = effective.filter(|r| r.verdict == ReviewVerdict::Approved) {
        if can_land && is_merge_ready(pr) {
            return Classification {
                group: AttentionGroup::NeedsYou,
                reason: AttentionReason::ReadyToMerge,
                row_status: RowStatus {
                    primary: RowClause::new(
                        RowClauseKind::ReadyToMerge,
                        RowClauseTone::Good,
                        "Ready to merge",
                    ),
                    secondary: Some(RowClause::new(
                        RowClauseKind::ViewerApproved,
                        RowClauseTone::Good,
                        "You approved",
                    )),
                    activity: None,
                },
                waiting_actor: None,
                wait_started_at: reviews
                    .latest_approval_at
                    .map_or(app_rev.submitted_at, |at| at.max(app_rev.submitted_at)),
                session_provider: None,
            };
        }
        let (rem_clause, rem_reason, rem_actor) = reviewer_remaining_condition(
            pr,
            viewer,
            &threads,
            &reviews,
            &check_rollup,
            &clean_author,
            is_maintainer_landing,
        );
        let reason = if matches!(
            rem_reason,
            AttentionReason::WaitingForAuthorToMerge | AttentionReason::WaitingForMaintainerToMerge
        ) {
            rem_reason
        } else {
            AttentionReason::YouApproved
        };
        return Classification {
            group: AttentionGroup::Waiting,
            reason,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::ViewerApproved,
                    RowClauseTone::Good,
                    "You approved",
                ),
                secondary: Some(rem_clause),
                activity: None,
            },
            waiting_actor: rem_actor,
            wait_started_at: app_rev.submitted_at,
            session_provider: None,
        };
    }

    // 7. Viewer-owned unresolved threads
    if threads.viewer_attribution_complete
        && let Some(v_open) = threads.viewer_open.filter(|&n| n > 0)
    {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::AuthorFixingPoints,
            row_status: RowStatus {
                primary: viewer_open_threads_clause(v_open),
                secondary: None,
                activity: None,
            },
            waiting_actor: Some(clean_author),
            wait_started_at: last_submitted.map_or(pr.updated_at, |r| r.submitted_at),
            session_provider: None,
        };
    }

    // 8. Effective viewer change request with all viewer threads known resolved (at least 1 existed)
    let viewer_requested_changes =
        effective.is_some_and(|r| r.verdict == ReviewVerdict::ChangesRequested);
    if viewer_requested_changes
        && threads.viewer_attribution_complete
        && threads.viewer_open == Some(0)
        && let Some(v_res) = threads.viewer_resolved.filter(|&n| n > 0)
    {
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::ReviewAgain,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::ReviewAgain,
                    RowClauseTone::Action,
                    "Review again",
                ),
                secondary: Some(viewer_resolved_threads_clause(v_res)),
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    // 9. Effective viewer change request without confirmed resolution
    if viewer_requested_changes {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::AuthorFixingPoints,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::WaitingForAuthor,
                    RowClauseTone::Quiet,
                    format!("Waiting for {clean_author} to make changes"),
                )
                .with_compact(format!("Waiting for {clean_author}"))
                .with_actor(clean_author.clone()),
                secondary: None,
                activity: None,
            },
            waiting_actor: Some(clean_author),
            wait_started_at: effective.map_or(pr.updated_at, |r| r.submitted_at),
            session_provider: None,
        };
    }

    // 10. Viewer-owned threads resolved without active request or recheck trigger
    if threads.viewer_attribution_complete
        && threads.viewer_open == Some(0)
        && let Some(v_res) = threads.viewer_resolved.filter(|&n| n > 0)
    {
        if can_land && is_merge_ready(pr) && !reviews.approvers.is_empty() {
            return Classification {
                group: AttentionGroup::NeedsYou,
                reason: AttentionReason::ReadyToMerge,
                row_status: RowStatus {
                    primary: RowClause::new(
                        RowClauseKind::ReadyToMerge,
                        RowClauseTone::Good,
                        "Ready to merge",
                    ),
                    secondary: Some(viewer_resolved_threads_clause(v_res)),
                    activity: None,
                },
                waiting_actor: None,
                wait_started_at: reviews.latest_approval_at.unwrap_or(pr.updated_at),
                session_provider: None,
            };
        }
        let (rem_clause, _, rem_actor) = reviewer_remaining_condition(
            pr,
            viewer,
            &threads,
            &reviews,
            &check_rollup,
            &clean_author,
            is_maintainer_landing,
        );
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::ViewerThreadsResolved,
            row_status: RowStatus {
                primary: viewer_resolved_threads_clause(v_res),
                secondary: Some(rem_clause),
                activity: None,
            },
            waiting_actor: rem_actor,
            wait_started_at: last_submitted.map_or(pr.updated_at, |r| r.submitted_at),
            session_provider: None,
        };
    }

    // 11. Other unresolved threads or change requests
    if let Some(open_threads) = open_threads_clause(pr, &threads) {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::AuthorFixingPoints,
            row_status: RowStatus {
                primary: open_threads,
                secondary: None,
                activity: None,
            },
            waiting_actor: Some(clean_author),
            wait_started_at: last_submitted.map_or(pr.updated_at, |r| r.submitted_at),
            session_provider: None,
        };
    }
    if has_changes_requested(pr, &reviews) {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::AuthorFixingPoints,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::ChangesRequested,
                    RowClauseTone::Bad,
                    "Changes requested",
                )
                .urgent(),
                secondary: None,
                activity: None,
            },
            waiting_actor: Some(clean_author),
            wait_started_at: reviews
                .earliest_changes_requested_at
                .unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    // 12. Remaining PR state (excluding viewer and viewer's teams from pending reviews)
    if can_land && is_merge_ready(pr) && !reviews.approvers.is_empty() {
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::ReadyToMerge,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::ReadyToMerge,
                    RowClauseTone::Good,
                    "Ready to merge",
                ),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: reviews.latest_approval_at.unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }
    let (rem_clause, rem_reason, rem_actor) = reviewer_remaining_condition(
        pr,
        viewer,
        &threads,
        &reviews,
        &check_rollup,
        &clean_author,
        is_maintainer_landing,
    );
    Classification {
        group: AttentionGroup::Waiting,
        reason: rem_reason,
        row_status: RowStatus {
            primary: rem_clause,
            secondary: None,
            activity: None,
        },
        waiting_actor: rem_actor,
        wait_started_at: last_submitted.map_or(pr.updated_at, |r| r.submitted_at),
        session_provider: None,
    }
}

#[allow(clippy::too_many_lines)]
fn reviewer_remaining_condition(
    pr: &PullRequest,
    viewer: &Viewer,
    threads: &ThreadSummary,
    reviews: &crate::pull::ReviewSummary,
    check_rollup: &CheckRollup,
    clean_author: &str,
    is_maintainer_landing: bool,
) -> (RowClause, AttentionReason, Option<String>) {
    if pr.mergeability == Mergeability::Conflicting {
        return (
            merge_conflicts_clause(),
            AttentionReason::MergeConflicts,
            Some(clean_author.to_owned()),
        );
    }
    if let Some(cf) = checks_failed_clause(pr, check_rollup) {
        return (
            cf,
            AttentionReason::ChecksFailed,
            Some(clean_author.to_owned()),
        );
    }
    if let Some(open_threads) = open_threads_clause(pr, threads) {
        return (
            open_threads,
            AttentionReason::AuthorFixingPoints,
            Some(clean_author.to_owned()),
        );
    }
    if has_changes_requested(pr, reviews) {
        return (
            RowClause::new(
                RowClauseKind::ChangesRequested,
                RowClauseTone::Bad,
                "Changes requested",
            )
            .urgent(),
            AttentionReason::AuthorFixingPoints,
            Some(clean_author.to_owned()),
        );
    }
    if pr.mergeability == Mergeability::Behind {
        return (
            RowClause::new(
                RowClauseKind::BranchBehind,
                RowClauseTone::Bad,
                "Branch behind",
            )
            .urgent(),
            AttentionReason::BranchBehind,
            Some(clean_author.to_owned()),
        );
    }
    if has_running_checks(pr, check_rollup) {
        return (
            RowClause::new(
                RowClauseKind::ChecksRunning,
                RowClauseTone::Quiet,
                "Checks running",
            ),
            AttentionReason::ChecksRunning,
            None,
        );
    }
    if let Some(inc) = incomplete_evidence_clause(pr, check_rollup) {
        return (inc, AttentionReason::IncompleteEvidence, None);
    }
    let approval_count = u32::try_from(reviews.approvers.len()).unwrap_or(u32::MAX);
    if approval_count < pr.required_approvals {
        let wait = waiting_for_review_classification(
            pr,
            Some(viewer),
            approval_count,
            pr.required_approvals,
        );
        return (wait.row_status.primary, wait.reason, wait.waiting_actor);
    }
    if is_stacked_base(pr) {
        return (
            RowClause::new(
                RowClauseKind::StackedBase,
                RowClauseTone::Quiet,
                format!("Stacked on {}", clean_single_line(&pr.base_branch)),
            ),
            AttentionReason::StackedBase,
            None,
        );
    }
    if pr.mergeability == Mergeability::Blocked {
        return (
            RowClause::new(
                RowClauseKind::BlockedByRules,
                RowClauseTone::Bad,
                "Blocked by repo rules",
            )
            .urgent(),
            AttentionReason::BlockedByRules,
            None,
        );
    }
    if pr.mergeability == Mergeability::Unknown {
        return (
            RowClause::new(
                RowClauseKind::MergeStatusUnknown,
                RowClauseTone::Quiet,
                "Checking merge status",
            ),
            AttentionReason::MergeStatusUnknown,
            None,
        );
    }
    if pr.in_merge_queue {
        return (
            RowClause::new(
                RowClauseKind::InMergeQueue,
                RowClauseTone::Quiet,
                "In merge queue",
            ),
            AttentionReason::InMergeQueue,
            None,
        );
    }
    if is_merge_ready(pr) {
        if is_maintainer_landing {
            if !reviews.approvers.is_empty() {
                return (
                    RowClause::new(
                        RowClauseKind::WaitingForMaintainer,
                        RowClauseTone::Quiet,
                        "Waiting for maintainer to merge",
                    )
                    .with_compact("Waiting for maintainer"),
                    AttentionReason::WaitingForMaintainerToMerge,
                    None,
                );
            }
            // Zero approvals on a `required_approvals == 0` repo: do not claim the PR is waiting
            // for a maintainer to hit merge before anyone has approved it.
            let wait = waiting_for_review_classification(pr, Some(viewer), 0, 1);
            return (wait.row_status.primary, wait.reason, wait.waiting_actor);
        }
        return (
            RowClause::new(
                RowClauseKind::WaitingForAuthor,
                RowClauseTone::Quiet,
                format!("Waiting for {clean_author} to merge"),
            )
            .with_compact(format!("{clean_author} to merge"))
            .with_actor(clean_author.to_owned()),
            AttentionReason::WaitingForAuthorToMerge,
            Some(clean_author.to_owned()),
        );
    }
    (
        RowClause::new(
            RowClauseKind::IncompleteEvidence,
            RowClauseTone::Quiet,
            "Readiness unknown",
        ),
        AttentionReason::IncompleteEvidence,
        None,
    )
}

#[allow(clippy::too_many_lines)]
fn waiting_for_review_classification(
    pr: &PullRequest,
    exclude: Option<&Viewer>,
    approval_count: u32,
    required_approvals: u32,
) -> Classification {
    let mut direct_by_key: BTreeMap<String, (String, Option<Timestamp>)> = BTreeMap::new();
    let mut team_by_key: BTreeMap<String, (String, Option<Timestamp>)> = BTreeMap::new();

    for req in &pr.review_requests {
        match req {
            ReviewRequest::Direct {
                login,
                requested_at,
            } => {
                if exclude.is_some_and(|v| v.is_login(login)) {
                    continue;
                }
                let clean = clean_single_line(login);
                if clean.is_empty() {
                    continue;
                }
                let key = clean.to_ascii_lowercase();
                direct_by_key
                    .entry(key)
                    .and_modify(|(_, prev)| {
                        if let Some(ts) = requested_at {
                            *prev = Some(prev.map_or(*ts, |p| p.min(*ts)));
                        }
                    })
                    .or_insert((clean, *requested_at));
            }
            ReviewRequest::Team {
                team_slug,
                requested_at,
            } => {
                if exclude.is_some_and(|v| v.is_in_team(team_slug)) {
                    continue;
                }
                let clean = clean_single_line(team_slug);
                if clean.is_empty() {
                    continue;
                }
                let key = clean.to_ascii_lowercase();
                team_by_key
                    .entry(key)
                    .and_modify(|(_, prev)| {
                        if let Some(ts) = requested_at {
                            *prev = Some(prev.map_or(*ts, |p| p.min(*ts)));
                        }
                    })
                    .or_insert((clean, *requested_at));
            }
        }
    }

    let shown_count = direct_by_key.len() + team_by_key.len();
    let reliable_total = if pr.review_requests_truncated {
        pr.review_requests_total
            .and_then(|n| usize::try_from(n).ok())
            .map(|n| n.max(shown_count))
    } else {
        Some(shown_count)
    };

    let earliest_requested = direct_by_key
        .values()
        .chain(team_by_key.values())
        .filter_map(|(_, ts)| *ts)
        .min();
    let wait_started_at = earliest_requested.or(pr.ready_at).unwrap_or(pr.created_at);

    // When some approvals already exist and the viewer is on a teammate PR (exclude is Some),
    // or when no pending reviewers are reliably known, prefer explicit remaining approval counts.
    if exclude.is_some() && approval_count > 0 && shown_count == 0 {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::WaitingForReview,
            row_status: RowStatus {
                primary: missing_approvals_count_clause(approval_count, required_approvals),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at,
            session_provider: None,
        };
    }

    let pending_summary = summarize_pending_reviews(pr, exclude);
    let unreliable_trunc = matches!(
        pending_summary.completeness,
        PendingReviewsCompleteness::Truncated { total_count: None }
    );

    if unreliable_trunc {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::WaitingForReview,
            row_status: RowStatus {
                primary: missing_approvals_count_clause(approval_count, required_approvals),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at,
            session_provider: None,
        };
    }

    if let Some(total) = reliable_total
        && total >= 2
    {
        Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::WaitingForReview,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::WaitingForReview,
                    RowClauseTone::Quiet,
                    format!("Waiting for {total} reviews"),
                ),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at,
            session_provider: None,
        }
    } else if let Some((actor, _)) = direct_by_key.into_values().next() {
        Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::WaitingForReview,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::WaitingForReview,
                    RowClauseTone::Quiet,
                    format!("Waiting for {actor}"),
                )
                .with_actor(actor.clone()),
                secondary: None,
                activity: None,
            },
            waiting_actor: Some(actor),
            wait_started_at,
            session_provider: None,
        }
    } else if let Some((team_slug, _)) = team_by_key.into_values().next() {
        let actor = format!("team {team_slug}");
        Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::WaitingForReview,
            row_status: RowStatus {
                primary: RowClause::new(
                    RowClauseKind::WaitingForReview,
                    RowClauseTone::Quiet,
                    format!("Waiting for {actor}"),
                )
                .with_actor(actor.clone()),
                secondary: None,
                activity: None,
            },
            waiting_actor: Some(actor),
            wait_started_at,
            session_provider: None,
        }
    } else {
        Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::WaitingForReview,
            row_status: RowStatus {
                primary: missing_approvals_count_clause(approval_count, required_approvals),
                secondary: None,
                activity: None,
            },
            waiting_actor: None,
            wait_started_at: pr.ready_at.unwrap_or(pr.created_at),
            session_provider: None,
        }
    }
}

fn direct_request_for_viewer(pr: &PullRequest, viewer: &Viewer) -> Option<RequestMatch> {
    pr.review_requests.iter().find_map(|req| match req {
        ReviewRequest::Direct {
            login,
            requested_at,
        } if viewer.is_login(login) => Some(RequestMatch {
            requested_at: *requested_at,
        }),
        _ => None,
    })
}

fn team_request_for_viewer(pr: &PullRequest, viewer: &Viewer) -> Option<RequestMatch> {
    pr.review_requests.iter().find_map(|req| match req {
        ReviewRequest::Team {
            team_slug,
            requested_at,
        } if viewer.is_in_team(team_slug) => Some(RequestMatch {
            requested_at: *requested_at,
        }),
        _ => None,
    })
}

fn latest_submitted_review_by_viewer<'a>(
    pr: &'a PullRequest,
    viewer: &Viewer,
) -> Option<&'a Review> {
    pr.reviews
        .iter()
        .enumerate()
        .filter(|(_, r)| viewer.is_login(&r.author))
        .max_by_key(|(idx, r)| (r.submitted_at, *idx))
        .map(|(_, r)| r)
}

fn effective_review_by_viewer<'a>(pr: &'a PullRequest, viewer: &Viewer) -> Option<&'a Review> {
    pr.reviews
        .iter()
        .enumerate()
        .filter(|(_, r)| viewer.is_login(&r.author) && r.verdict != ReviewVerdict::Commented)
        .max_by_key(|(idx, r)| (r.submitted_at, *idx))
        .map(|(_, r)| r)
}

fn latest_review_by_viewer<'a>(pr: &'a PullRequest, viewer: &Viewer) -> Option<&'a Review> {
    latest_submitted_review_by_viewer(pr, viewer)
}

fn latest_commit_timestamp(pr: &PullRequest) -> Option<Timestamp> {
    let from_timeline = pr
        .timeline
        .iter()
        .filter_map(|ev| match ev.kind {
            PrEventKind::CommitPushed { .. } => Some(ev.at),
            _ => None,
        })
        .max();

    match (pr.head_pushed_at, from_timeline) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn format_merged_sentence(
    pr: &PullRequest,
    merged_at: Timestamp,
    rounds: u32,
    calendar: &WorkingCalendar,
) -> String {
    let hhmm = calendar.format_local_hhmm(merged_at);
    let ready = pr.ready_at.unwrap_or(pr.created_at);
    let elapsed_secs = calendar.working_seconds_between(ready, merged_at);
    let elapsed_phrase = (elapsed_secs > 0).then(|| format_duration_words(elapsed_secs));

    let rounds_phrase = match rounds {
        0 => None,
        1 => Some("1 round".to_owned()),
        n => Some(format!("{n} rounds")),
    };

    match (rounds_phrase, elapsed_phrase) {
        (Some(r), Some(e)) => format!("Merged at {hhmm} after {r} and {e}"),
        (Some(r), None) => format!("Merged at {hhmm} after {r}"),
        (None, Some(e)) => format!("Merged at {hhmm} after {e}"),
        (None, None) => format!("Merged at {hhmm}"),
    }
}

#[cfg(test)]
mod tests {
    use jiff::tz::TimeZone;

    use super::*;
    use crate::agent::{
        AgentActivity, HoldActionKind, HoldRecord, HoldState, HoldVerification, MergeMethod,
        MergePlan, QuestionRecord, QuestionState, TerminalPrompt,
    };
    use crate::pull::{CheckConclusion, CheckStatus, PrEvent};

    fn parse_ts(s: &str) -> Timestamp {
        s.parse::<Timestamp>().expect("valid RFC3339 timestamp")
    }

    fn teams() -> Vec<TeamRule> {
        vec![
            TeamRule {
                key: "WEB".to_owned(),
                repos: vec!["acme/web-app".to_owned()],
                finish: FinishMode::Hold,
                agent: Some(AgentProvider::Claude),
            },
            TeamRule {
                key: "API".to_owned(),
                repos: vec!["acme/api".to_owned()],
                finish: FinishMode::Auto,
                agent: Some(AgentProvider::Codex),
            },
            TeamRule {
                key: "KIT".to_owned(),
                repos: vec!["acme/design-kit".to_owned()],
                finish: FinishMode::Hold,
                agent: None,
            },
        ]
    }

    fn make_pr(slug: &str, title: &str, author: &str, created: &str) -> PullRequest {
        let created_at = parse_ts(created);
        PullRequest {
            key: PrKey::parse(slug).expect("valid slug"),
            title: title.to_owned(),
            author: author.to_owned(),
            author_is_bot: false,
            overview_viewer_involved: false,
            detail_loaded: true,
            state: PrLifecycleState::Open,
            created_at,
            updated_at: created_at,
            ready_at: Some(created_at),
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
            head_pushed_at: Some(created_at),
            checks: Some(vec![CheckStatus::required("ci", CheckConclusion::Passing)]),
            mergeability: Mergeability::Mergeable,
            review_decision: None,
            required_approvals: 1,
            reviews: vec![],
            review_requests: vec![],
            review_requests_total: None,
            review_requests_truncated: false,
            resolved_threads: 0,
            total_threads: 0,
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

    #[test]
    fn team_assignment_prefers_title_prefix_over_repo_fallback() {
        let rules = teams();
        let api_pr = PrKey::parse("acme/api#121").expect("valid");
        let kit_pr = PrKey::parse("acme/design-kit#64").expect("valid");
        let other_pr = PrKey::parse("acme/infra#7").expect("valid");

        assert_eq!(
            assign_team(&api_pr, "WEB-311 Cross-repo feature", &rules),
            Some("WEB".to_owned())
        );
        assert_eq!(
            assign_team(&api_pr, "[KIT-90] Wrapped prefix", &rules),
            Some("KIT".to_owned())
        );
        assert_eq!(
            assign_team(&api_pr, "WEBSITE-9 Should not match WEB", &rules),
            Some("API".to_owned())
        );
        assert_eq!(
            assign_team(&kit_pr, "Update tokens to 4.2.1", &rules),
            Some("KIT".to_owned())
        );
        assert_eq!(assign_team(&other_pr, "Update Terraform", &rules), None);
    }

    fn assert_classified(board: &ClassifiedBoard, expected: &[(&str, AttentionGroup, &str)]) {
        for &(slug, group, sentence) in expected {
            let item = board
                .items
                .iter()
                .find(|i| i.key.slug() == slug)
                .expect("classified PR present");
            assert_eq!(item.group, group, "wrong group for {slug}");
            assert_eq!(item.status_sentence, sentence, "wrong sentence for {slug}");
        }
    }

    fn make_session(
        provider: AgentProvider,
        id: &str,
        pr_key: PrKey,
        state_changed_at: Timestamp,
    ) -> AgentSessionState {
        AgentSessionState {
            provider,
            session_id: id.to_owned(),
            pr_key,
            role: Role::Author,
            finish_mode: FinishMode::Hold,
            activity: None,
            heartbeat_at: Some(state_changed_at),
            watching: false,
            terminal_prompt: None,
            stopped: false,
            unexpectedly_stopped: false,
            open_question: None,
            open_hold: None,
            state_changed_at,
        }
    }

    fn make_review(author: &str, verdict: ReviewVerdict, at: &str) -> Review {
        Review {
            author: author.to_owned(),
            verdict,
            submitted_at: parse_ts(at),
            is_bot: false,
            commit_sha: None,
        }
    }

    fn make_question(
        id: &str,
        sess: &str,
        pr_key: PrKey,
        prompt: &str,
        created: &str,
    ) -> QuestionRecord {
        QuestionRecord {
            id: id.to_owned(),
            revision: 1,
            session_id: sess.to_owned(),
            pr_key,
            state: QuestionState::Open,
            prompt: prompt.to_owned(),
            context: None,
            options: vec![],
            independent_work: None,
            answer: None,
            created_at: parse_ts(created),
        }
    }

    #[test]
    fn table_driven_author_status_sentences() {
        let viewer = Viewer::with_teams("jonas", vec!["acme/web".to_owned()]);
        let rules = teams();
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &rules,
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now: parse_ts("2026-12-21T15:00:00Z"),
        };

        let mut pr_points = make_pr("acme/web-app#4", "WEB-4", "jonas", "2026-12-21T10:00:00Z");
        pr_points.total_threads = 4;
        pr_points.resolved_threads = 1;

        let mut pr_one = make_pr("acme/web-app#40", "WEB-40", "jonas", "2026-12-21T10:00:00Z");
        pr_one.total_threads = 1;

        let mut pr_failed = make_pr("acme/web-app#5", "WEB-5", "jonas", "2026-12-21T10:00:00Z");
        pr_failed.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Failing)]);

        let mut pr_conflict = make_pr("acme/web-app#6", "WEB-6", "jonas", "2026-12-21T10:00:00Z");
        pr_conflict.mergeability = Mergeability::Conflicting;

        let mut pr_ready = make_pr("acme/web-app#7", "WEB-7", "jonas", "2026-12-21T10:00:00Z");
        pr_ready.reviews.push(make_review(
            "Mina",
            ReviewVerdict::Approved,
            "2026-12-21T13:00:00Z",
        ));

        let mut pr_running = make_pr("acme/web-app#9", "WEB-9", "jonas", "2026-12-21T14:55:00Z");
        pr_running.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Pending)]);

        let mut pr_draft = make_pr("acme/web-app#10", "WEB-10", "jonas", "2026-12-21T14:50:00Z");
        pr_draft.state = PrLifecycleState::Draft;

        let mut pr_wait = make_pr(
            "acme/design-kit#11",
            "KIT-11",
            "jonas",
            "2026-12-21T14:56:00Z",
        );
        pr_wait.review_requests.push(ReviewRequest::Direct {
            login: "Aiko".to_owned(),
            requested_at: Some(parse_ts("2026-12-21T14:56:00Z")),
        });

        let board = classify_board(
            &[
                pr_points,
                pr_one,
                pr_failed,
                pr_conflict,
                pr_ready,
                pr_running,
                pr_draft,
                pr_wait,
            ],
            &[],
            &ctx,
        );
        assert_classified(
            &board,
            &[
                ("acme/web-app#4", AttentionGroup::NeedsYou, "3 open threads"),
                ("acme/web-app#40", AttentionGroup::NeedsYou, "1 open thread"),
                ("acme/web-app#5", AttentionGroup::NeedsYou, "Checks failed"),
                (
                    "acme/web-app#6",
                    AttentionGroup::NeedsYou,
                    "Merge conflicts",
                ),
                ("acme/web-app#7", AttentionGroup::NeedsYou, "Ready to merge"),
                ("acme/web-app#9", AttentionGroup::Waiting, "Checks running"),
                ("acme/web-app#10", AttentionGroup::Waiting, "Draft"),
                (
                    "acme/design-kit#11",
                    AttentionGroup::Waiting,
                    "Waiting for Aiko",
                ),
            ],
        );
    }

    #[test]
    fn table_driven_lander_status_sentences() {
        let viewer = Viewer::new("jonas");
        let rules = teams();
        let bots = vec!["acme-renovate".to_owned()];
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &rules,
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &bots,
            calendar: &cal,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now: parse_ts("2026-12-21T15:00:00Z"),
        };

        let mut pr_bot = make_pr(
            "acme/design-kit#8",
            "Update tokens to 4.2.1",
            "renovate[bot]",
            "2026-12-21T14:42:00Z",
        );
        pr_bot.author_is_bot = true;

        let mut pr_bot_running = make_pr(
            "acme/design-kit#81",
            "Update lint",
            "acme-renovate",
            "2026-12-21T14:50:00Z",
        );
        pr_bot_running.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Pending)]);

        let mut pr_bot_fail = make_pr(
            "acme/design-kit#22",
            "Update deps",
            "dependabot[bot]",
            "2026-12-21T13:00:00Z",
        );
        pr_bot_fail.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Failing)]);

        let mut pr_bot_conflict = make_pr(
            "acme/design-kit#23",
            "Update css",
            "renovate[bot]",
            "2026-12-21T13:30:00Z",
        );
        pr_bot_conflict.mergeability = Mergeability::Conflicting;

        let board = classify_board(
            &[pr_bot, pr_bot_running, pr_bot_fail, pr_bot_conflict],
            &[],
            &ctx,
        );
        assert_classified(
            &board,
            &[
                (
                    "acme/design-kit#8",
                    AttentionGroup::NeedsYou,
                    "Review package update",
                ),
                (
                    "acme/design-kit#81",
                    AttentionGroup::Waiting,
                    "Checks running",
                ),
                (
                    "acme/design-kit#22",
                    AttentionGroup::NeedsYou,
                    "Checks failed",
                ),
                (
                    "acme/design-kit#23",
                    AttentionGroup::NeedsYou,
                    "Merge conflicts",
                ),
            ],
        );
    }

    #[test]
    fn table_driven_reviewer_status_sentences() {
        let viewer = Viewer::with_teams("jonas", vec!["acme/web".to_owned()]);
        let rules = teams();
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &rules,
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now: parse_ts("2026-12-21T15:00:00Z"),
        };

        let mut pr_review_req = make_pr("acme/api#1", "API-1 One", "mina", "2026-12-21T14:00:00Z");
        pr_review_req.review_requests.push(ReviewRequest::Direct {
            login: "jonas".to_owned(),
            requested_at: Some(parse_ts("2026-12-21T14:00:00Z")),
        });

        let mut pr_team_req = make_pr("acme/api#2", "API-2 Two", "mina", "2026-12-21T14:10:00Z");
        pr_team_req.review_requests.push(ReviewRequest::Team {
            team_slug: "acme/web".to_owned(),
            requested_at: Some(parse_ts("2026-12-21T14:10:00Z")),
        });

        let mut pr_fixes = make_pr("acme/api#3", "API-3 Three", "mina", "2026-12-21T10:00:00Z");
        pr_fixes.reviews.push(Review {
            author: "jonas".to_owned(),
            verdict: ReviewVerdict::ChangesRequested,
            submitted_at: parse_ts("2026-12-21T11:00:00Z"),
            is_bot: false,
            commit_sha: None,
        });
        pr_fixes.head_pushed_at = Some(parse_ts("2026-12-21T14:20:00Z"));

        let mut pr_author_fixing = make_pr(
            "acme/api#12",
            "API-12 Twelve",
            "Mina",
            "2026-12-21T10:00:00Z",
        );
        pr_author_fixing.reviews.push(Review {
            author: "jonas".to_owned(),
            verdict: ReviewVerdict::ChangesRequested,
            submitted_at: parse_ts("2026-12-21T14:30:00Z"),
            is_bot: false,
            commit_sha: None,
        });

        let mut pr_approved = make_pr(
            "acme/api#13",
            "API-13 Approved",
            "Mina",
            "2026-12-21T10:00:00Z",
        );
        pr_approved.reviews.push(Review {
            author: "jonas".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: parse_ts("2026-12-21T14:30:00Z"),
            is_bot: false,
            commit_sha: None,
        });

        let board = classify_board(
            &[
                pr_review_req,
                pr_team_req,
                pr_fixes,
                pr_author_fixing,
                pr_approved,
            ],
            &[],
            &ctx,
        );

        assert_classified(
            &board,
            &[
                ("acme/api#1", AttentionGroup::NeedsYou, "Needs your review"),
                (
                    "acme/api#2",
                    AttentionGroup::NeedsYou,
                    "Team review requested",
                ),
                ("acme/api#3", AttentionGroup::NeedsYou, "Review changes"),
                (
                    "acme/api#12",
                    AttentionGroup::Waiting,
                    "Waiting for Mina to make changes",
                ),
                (
                    "acme/api#13",
                    AttentionGroup::Waiting,
                    "You approved \u{00B7} Waiting for Mina to merge",
                ),
            ],
        );
    }

    fn make_hold(
        id: &str,
        sess: &str,
        pr: &PullRequest,
        created: Timestamp,
        beat: Timestamp,
    ) -> HoldRecord {
        HoldRecord {
            id: id.to_owned(),
            revision: 1,
            session_id: sess.to_owned(),
            pr_key: pr.key.clone(),
            head_sha: pr.head_sha.clone(),
            action_kind: HoldActionKind::Merge,
            review_lines: vec![],
            merge_plan: Some(MergePlan {
                method: MergeMethod::Squash,
                base_branch: "main".to_owned(),
                summary: None,
            }),
            impact: None,
            readiness_evidence: None,
            state: HoldState::Open,
            verification: HoldVerification::Verified,
            created_at: created,
            heartbeat_at: Some(beat),
        }
    }

    #[test]
    fn overdue_boundary_and_longest_wait_ordering() {
        let viewer = Viewer::new("jonas");
        let rules = teams();
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        // Friday 16:00Z -> Monday 16:00Z = 8h exactly (overdue); 16:01Z -> 7h59m (not overdue).
        let now = parse_ts("2026-12-21T16:00:00Z");
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &rules,
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now,
        };

        let pr_overdue = make_pr(
            "acme/web-app#95",
            "WEB-311 Mark held",
            "jonas",
            "2026-12-18T16:00:00Z",
        );
        let fresh_beat = parse_ts("2026-12-21T15:59:30Z");
        let mut s_hold = make_session(AgentProvider::Claude, "s-hold", pr_overdue.key.clone(), now);
        s_hold.heartbeat_at = Some(fresh_beat);
        s_hold.open_hold = Some(make_hold(
            "h1",
            "s-hold",
            &pr_overdue,
            parse_ts("2026-12-18T16:00:00Z"),
            fresh_beat,
        ));

        let pr_almost = make_pr(
            "acme/api#121",
            "API-408 Export",
            "mina",
            "2026-12-18T16:01:00Z",
        );
        let mut s_ask = make_session(
            AgentProvider::Antigravity,
            "s-ask",
            pr_almost.key.clone(),
            now,
        );
        s_ask.activity = Some(AgentActivity::Reviewing);
        s_ask.open_question = Some(make_question(
            "q1",
            "s-ask",
            pr_almost.key.clone(),
            "\x1b[31mInclude archives?\x1b[0m",
            "2026-12-18T16:01:00Z",
        ));

        let board = classify_board(&[pr_almost, pr_overdue], &[s_hold, s_ask], &ctx);
        let needs_you: Vec<&BoardItem> = board.items_in_group(AttentionGroup::NeedsYou).collect();
        assert_eq!(needs_you[0].key.slug(), "acme/web-app#95");
        assert!(needs_you[0].overdue);
        assert_eq!(
            format_age_label(needs_you[0].working_wait_secs, true),
            "Overdue \u{00B7} 8h"
        );
        assert_eq!(needs_you[0].status_sentence, "Claude asks to merge");
        assert_eq!(needs_you[1].key.slug(), "acme/api#121");
        assert!(!needs_you[1].overdue);
        assert_eq!(needs_you[1].display_age, "7h");
        assert_eq!(
            needs_you[1].status_sentence,
            "Antigravity asks \u{2014} Include archives?"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn agent_sessions_and_unfiltered_team_counts() {
        let viewer = Viewer::new("jonas");
        let rules = teams();
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let now = parse_ts("2026-12-21T16:00:00Z");
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &rules,
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now,
        };

        let pr_web = make_pr(
            "acme/web-app#95",
            "WEB-311",
            "jonas",
            "2026-12-21T15:00:00Z",
        );
        let mut s_web = make_session(AgentProvider::Claude, "s-web", pr_web.key.clone(), now);
        s_web.stopped = true;
        s_web.unexpectedly_stopped = true;

        let pr_api = make_pr("acme/api#121", "API-408", "mina", "2026-12-21T15:10:00Z");
        let mut s_api = make_session(AgentProvider::Antigravity, "s-api", pr_api.key.clone(), now);
        s_api.open_question = Some(make_question(
            "q1",
            "s-api",
            pr_api.key.clone(),
            "Include archives?",
            "2026-12-21T15:10:00Z",
        ));

        let pr_unmatched = make_pr(
            "acme/infra#5",
            "Rotate keys",
            "jonas",
            "2026-12-21T15:30:00Z",
        );
        let mut s_perm = make_session(
            AgentProvider::Codex,
            "s-perm",
            pr_unmatched.key.clone(),
            parse_ts("2026-12-21T15:30:00Z"),
        );
        s_perm.terminal_prompt = Some(TerminalPrompt::Permission);

        let pr_watch = make_pr(
            "acme/web-app#98",
            "WEB-319 Picker",
            "jonas",
            "2026-12-21T15:50:00Z",
        );
        let mut s_watch = make_session(
            AgentProvider::Grok,
            "s-watch",
            pr_watch.key.clone(),
            parse_ts("2026-12-21T15:50:00Z"),
        );
        s_watch.watching = true;
        s_watch.heartbeat_at = Some(parse_ts("2026-12-21T15:59:00Z"));

        let board = classify_board(
            &[pr_web, pr_api, pr_unmatched, pr_watch],
            &[s_web, s_api, s_perm, s_watch],
            &ctx,
        );

        assert_eq!(board.all_needs_you_count, 3);
        let team_summary: Vec<(&str, usize)> = board
            .team_counts
            .iter()
            .map(|t| (t.key.as_str(), t.needs_you_count))
            .collect();
        assert_eq!(team_summary, vec![("WEB", 1), ("API", 1), ("KIT", 0)]);
        assert_eq!(board.visible_items(Some("WEB"), false).len(), 2);
        assert_classified(
            &board,
            &[
                (
                    "acme/web-app#95",
                    AttentionGroup::NeedsYou,
                    "Claude stopped",
                ),
                (
                    "acme/infra#5",
                    AttentionGroup::NeedsYou,
                    "Codex asks for permission",
                ),
                (
                    "acme/web-app#98",
                    AttentionGroup::WithAgent,
                    "No reviewer requested",
                ),
            ],
        );
        let watched = board
            .items
            .iter()
            .find(|i| i.key.slug() == "acme/web-app#98")
            .expect("watched PR present");
        assert_eq!(
            watched.row_status.activity,
            Some(RowActivity {
                provider: AgentProvider::Grok,
                verb: None,
            })
        );
    }

    #[test]
    fn reviewer_edge_cases_sanitization_and_multi_session_precedence() {
        let viewer = Viewer::new("jonas");
        let rules = teams();
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let now = parse_ts("2026-12-21T15:00:00Z");
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &rules,
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now,
        };

        let mut pr_dismissed = make_pr(
            "acme/api#20",
            "\x1b[31mAPI-20\x1b[0m \u{202E}Fix retries",
            "Mina\x07",
            "2026-12-21T10:00:00Z",
        );
        pr_dismissed.reviews.push(make_review(
            "jonas",
            ReviewVerdict::Dismissed,
            "2026-12-21T11:00:00Z",
        ));
        pr_dismissed.head_pushed_at = Some(parse_ts("2026-12-21T12:00:00Z"));

        let mut pr_still_approved =
            make_pr("acme/api#21", "API-21", "Mina", "2026-12-21T10:00:00Z");
        pr_still_approved.reviews.push(make_review(
            "jonas",
            ReviewVerdict::Approved,
            "2026-12-21T11:00:00Z",
        ));
        pr_still_approved.head_pushed_at = Some(parse_ts("2026-12-21T12:00:00Z"));

        let pr_multi = make_pr(
            "acme/web-app#24",
            "WEB-24 Multi",
            "jonas",
            "2026-12-21T14:00:00Z",
        );
        let mut s_active = make_session(AgentProvider::Claude, "s1", pr_multi.key.clone(), now);
        s_active.activity = Some(AgentActivity::Reviewing);
        let mut s_signin = make_session(AgentProvider::Codex, "s2", pr_multi.key.clone(), now);
        s_signin.terminal_prompt = Some(TerminalPrompt::SignIn);

        let board = classify_board(
            &[pr_dismissed, pr_still_approved, pr_multi],
            &[s_active, s_signin],
            &ctx,
        );
        assert_classified(
            &board,
            &[
                ("acme/api#20", AttentionGroup::NeedsYou, "Review changes"),
                (
                    "acme/api#21",
                    AttentionGroup::Waiting,
                    "You approved \u{00B7} Waiting for Mina to merge",
                ),
                (
                    "acme/web-app#24",
                    AttentionGroup::NeedsYou,
                    "Codex needs sign-in",
                ),
            ],
        );

        let sanitized = board
            .items
            .iter()
            .find(|i| i.key.slug() == "acme/api#20")
            .expect("present");
        assert_eq!(sanitized.title, "API-20 Fix retries");
        assert_eq!(sanitized.author, "Mina");
        assert_eq!(sanitized.team.as_deref(), Some("API"));
    }

    #[test]
    fn done_today_excludes_closed_and_older_merges_and_enforces_five_item_cap() {
        let viewer = Viewer::new("jonas");
        let rules = teams();
        let ny = TimeZone::get("America/New_York").expect("bundled IANA tzdb");
        let cal = WorkingCalendar::default_in(ny);
        // 2026-12-21 16:00 EST = 2026-12-21T21:00:00Z
        let now = parse_ts("2026-12-21T21:00:00Z");
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &rules,
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now,
        };

        let mut pr_closed = make_pr(
            "acme/api#99",
            "API-99 Closed",
            "jonas",
            "2026-12-21T10:00:00Z",
        );
        pr_closed.state = PrLifecycleState::Closed;

        // 2026-12-21T04:59:59Z is 2026-12-20 23:59:59 EST (yesterday locally!).
        let mut pr_yesterday_local = make_pr(
            "acme/api#98",
            "API-98 Yesterday local",
            "jonas",
            "2026-12-19T10:00:00Z",
        );
        pr_yesterday_local.state = PrLifecycleState::Merged;
        pr_yesterday_local.merged_at = Some(parse_ts("2026-12-21T04:59:59Z"));

        let mut prs = vec![pr_closed, pr_yesterday_local];
        for i in 1..=6u64 {
            let mut merged = make_pr(
                &format!("acme/design-kit#{}", 60 + i),
                &format!("KIT-{} Merged item", 80 + i),
                "jonas",
                "2026-12-19T15:20:00Z",
            );
            merged.state = PrLifecycleState::Merged;
            // 10:20..15:20 EST = 15:20..20:20Z
            merged.merged_at = Some(parse_ts(&format!("2026-12-21T{:02}:20:00Z", 14 + i)));
            if i == 6 {
                merged.timeline = vec![
                    PrEvent {
                        id: "r1".to_owned(),
                        at: parse_ts("2026-12-20T10:00:00Z"),
                        kind: PrEventKind::ReviewSubmitted {
                            author: "Mina".to_owned(),
                            verdict: ReviewVerdict::ChangesRequested,
                            is_bot: false,
                            points_raised: 1,
                        },
                    },
                    PrEvent {
                        id: "c1".to_owned(),
                        at: parse_ts("2026-12-20T11:00:00Z"),
                        kind: PrEventKind::CommitPushed {
                            sha: "abc".to_owned(),
                            author: "jonas".to_owned(),
                        },
                    },
                ];
            }
            prs.push(merged);
        }

        // Even a stopped session attached to a merged PR must not move it out of DoneToday.
        let mut stopped_sess =
            make_session(AgentProvider::Claude, "s-done", prs[2].key.clone(), now);
        stopped_sess.stopped = true;

        let board = classify_board(&prs, &[stopped_sess], &ctx);
        assert_eq!(board.items.len(), 6);
        assert_eq!(board.done_today_default_cap, 5);
        assert_eq!(board.done_today_total, 6);
        assert_eq!(board.visible_items(None, false).len(), 5);
        assert_eq!(board.visible_items(None, true).len(), 6);

        let done: Vec<&BoardItem> = board.items_in_group(AttentionGroup::DoneToday).collect();
        assert_eq!(done[0].key.slug(), "acme/design-kit#66");
        // Ready Saturday 10:20 EST -> merged Monday 15:20 EST = 6h20m working time (Mon 09:00-15:20).
        assert_eq!(
            done[0].status_sentence,
            "Merged at 15:20 after 1 round and 6 hours"
        );
        assert_eq!(done[5].key.slug(), "acme/design-kit#61");

        // Full board serializes cleanly to JSON for CLI/GUI consumers.
        let json = serde_json::to_string(&board).expect("serialize board");
        let parsed: ClassifiedBoard = serde_json::from_str(&json).expect("deserialize board");
        assert_eq!(parsed, board);
    }

    #[test]
    fn board_ordering_tie_breakers_are_deterministic() {
        let viewer = Viewer::new("jonas");
        let rules = teams();
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        // Saturday: both PRs have 0 working seconds elapsed, so wait_started_at then key breaks ties.
        let now = parse_ts("2026-12-19T12:00:00Z");
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &rules,
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now,
        };

        let mut pr_b = make_pr("acme/web-app#2", "WEB-2", "jonas", "2026-12-19T10:00:00Z");
        pr_b.mergeability = Mergeability::Conflicting;
        let mut pr_a = make_pr("acme/api#1", "API-1", "jonas", "2026-12-19T10:00:00Z");
        pr_a.mergeability = Mergeability::Conflicting;
        let mut pr_earlier = make_pr("acme/web-app#3", "WEB-3", "jonas", "2026-12-19T09:00:00Z");
        pr_earlier.mergeability = Mergeability::Conflicting;

        let board = classify_board(&[pr_b, pr_a, pr_earlier], &[], &ctx);
        let slugs: Vec<String> = board.items.iter().map(|i| i.key.slug()).collect();
        assert_eq!(
            slugs,
            vec!["acme/web-app#3", "acme/api#1", "acme/web-app#2"]
        );
    }

    #[test]
    fn reviewer_waiting_on_ci_conflicts_and_rerequest_without_new_commit() {
        let viewer = Viewer::new("jonas");
        let rules = teams();
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &rules,
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now: parse_ts("2026-12-21T15:00:00Z"),
        };

        let mut pr_rereq = make_pr("acme/api#30", "API-30", "Mina", "2026-12-21T10:00:00Z");
        pr_rereq.reviews.push(make_review(
            "jonas",
            ReviewVerdict::Commented,
            "2026-12-21T11:00:00Z",
        ));
        pr_rereq.review_requests.push(ReviewRequest::Direct {
            login: "jonas".to_owned(),
            requested_at: Some(parse_ts("2026-12-21T12:00:00Z")),
        });

        let mut pr_rev_ci = make_pr("acme/api#31", "API-31", "Mina", "2026-12-21T10:00:00Z");
        pr_rev_ci.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Pending)]);
        pr_rev_ci.reviews.push(make_review(
            "jonas",
            ReviewVerdict::Approved,
            "2026-12-21T11:00:00Z",
        ));

        let mut pr_rev_fail = make_pr("acme/api#32", "API-32", "Mina", "2026-12-21T10:00:00Z");
        pr_rev_fail.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Failing)]);
        pr_rev_fail.reviews.push(make_review(
            "jonas",
            ReviewVerdict::Approved,
            "2026-12-21T11:00:00Z",
        ));

        let mut pr_rev_conflict = make_pr("acme/api#33", "API-33", "Mina", "2026-12-21T10:00:00Z");
        pr_rev_conflict.mergeability = Mergeability::Conflicting;
        pr_rev_conflict.reviews.push(make_review(
            "jonas",
            ReviewVerdict::Approved,
            "2026-12-21T11:00:00Z",
        ));

        let mut pr_changes = make_pr("acme/web-app#34", "WEB-34", "jonas", "2026-12-21T10:00:00Z");
        pr_changes.reviews.push(make_review(
            "Aiko",
            ReviewVerdict::ChangesRequested,
            "2026-12-21T11:00:00Z",
        ));

        let board = classify_board(
            &[
                pr_rereq,
                pr_rev_ci,
                pr_rev_fail,
                pr_rev_conflict,
                pr_changes,
            ],
            &[],
            &ctx,
        );
        assert_classified(
            &board,
            &[
                ("acme/api#30", AttentionGroup::NeedsYou, "Needs your review"),
                (
                    "acme/api#31",
                    AttentionGroup::Waiting,
                    "You approved \u{00B7} Checks running",
                ),
                (
                    "acme/api#32",
                    AttentionGroup::Waiting,
                    "You approved \u{00B7} Checks failed",
                ),
                (
                    "acme/api#33",
                    AttentionGroup::Waiting,
                    "You approved \u{00B7} Merge conflicts",
                ),
                (
                    "acme/web-app#34",
                    AttentionGroup::NeedsYou,
                    "Changes requested",
                ),
            ],
        );
    }

    #[test]
    fn stacked_approved_pr_classifies_as_waiting_on_stacked_base_not_ready_to_merge() {
        let viewer = Viewer::new("jonas");
        let rules = teams();
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &rules,
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now: parse_ts("2026-12-21T15:00:00Z"),
        };

        let mut own_stacked = make_pr(
            "acme/web-app#70",
            "WEB-70 Stacked child",
            "jonas",
            "2026-12-21T10:00:00Z",
        );
        own_stacked.base_branch = "feat/parent".to_owned();
        own_stacked.default_branch = "main".to_owned();
        own_stacked.resolved_threads = 2;
        own_stacked.total_threads = 2;
        own_stacked.reviews.push(make_review(
            "Mina",
            ReviewVerdict::Approved,
            "2026-12-21T13:00:00Z",
        ));

        let mut reviewed_stacked = make_pr(
            "acme/api#71",
            "API-71 Stacked teammate PR",
            "Mina",
            "2026-12-21T10:00:00Z",
        );
        reviewed_stacked.base_branch = "feat/base-api".to_owned();
        reviewed_stacked.default_branch = "main".to_owned();
        reviewed_stacked.reviews.push(make_review(
            "jonas",
            ReviewVerdict::Approved,
            "2026-12-21T13:00:00Z",
        ));

        assert!(!is_merge_ready(&own_stacked));
        assert!(!is_merge_ready(&reviewed_stacked));

        let board = classify_board(&[own_stacked, reviewed_stacked], &[], &ctx);
        assert_eq!(board.all_needs_you_count, 0);

        let own_item = board
            .items
            .iter()
            .find(|i| i.key.slug() == "acme/web-app#70")
            .expect("own stacked PR present");
        assert_eq!(own_item.group, AttentionGroup::Waiting);
        assert_eq!(own_item.reason, AttentionReason::StackedBase);
        assert_eq!(own_item.status_sentence, "Stacked on feat/parent");
        assert!(own_item.blockers.contains(&Blocker::StackedBase {
            base_branch: "feat/parent".to_owned(),
            default_branch: "main".to_owned(),
        }));

        let rev_item = board
            .items
            .iter()
            .find(|i| i.key.slug() == "acme/api#71")
            .expect("reviewed stacked PR present");
        assert_eq!(rev_item.group, AttentionGroup::Waiting);
        assert_eq!(rev_item.reason, AttentionReason::YouApproved);
        assert_eq!(
            rev_item.status_sentence,
            "You approved \u{00B7} Stacked on feat/base-api"
        );
    }

    #[test]
    fn merged_status_elapsed_time_excludes_weekends_and_nights() {
        let viewer = Viewer::new("jonas");
        let rules = teams();
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        // 2026-12-18 is Friday 16:00Z; 2026-12-21 is Monday 10:00Z (09:00-17:00 Mon-Fri => 2h).
        let now = parse_ts("2026-12-21T11:00:00Z");
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &rules,
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now,
        };

        let mut merged = make_pr(
            "acme/web-app#88",
            "WEB-88 Weekend span",
            "jonas",
            "2026-12-18T16:00:00Z",
        );
        merged.state = PrLifecycleState::Merged;
        merged.ready_at = Some(parse_ts("2026-12-18T16:00:00Z"));
        merged.merged_at = Some(parse_ts("2026-12-21T10:00:00Z"));

        let board = classify_board(&[merged], &[], &ctx);
        let done: Vec<&BoardItem> = board.items_in_group(AttentionGroup::DoneToday).collect();
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].status_sentence, "Merged at 10:00 after 2 hours");
    }

    fn make_bot_pr(slug: &str, title: &str, author: &str, at: &str) -> PullRequest {
        let mut pr = make_pr(slug, title, author, at);
        pr.author_is_bot = true;
        pr
    }

    fn bot_scoping_fixtures() -> (Vec<PullRequest>, AgentSessionState) {
        let mut direct_pr = make_bot_pr(
            "acme/other-tool#13",
            "ci: req",
            "dependabot[bot]",
            "2026-12-21T14:10:00Z",
        );
        direct_pr.review_requests.push(ReviewRequest::Direct {
            login: "jonas".to_owned(),
            requested_at: Some(parse_ts("2026-12-21T14:10:00Z")),
        });
        let mut team_req_pr = make_bot_pr(
            "acme/other-tool#14",
            "ci: team",
            "renovate[bot]",
            "2026-12-21T14:15:00Z",
        );
        team_req_pr.review_requests.push(ReviewRequest::Team {
            team_slug: "acme/web".to_owned(),
            requested_at: Some(parse_ts("2026-12-21T14:15:00Z")),
        });
        let mut reviewed_pr = make_bot_pr(
            "acme/other-tool#15",
            "ci: rev",
            "dependabot[bot]",
            "2026-12-21T14:20:00Z",
        );
        reviewed_pr.reviews.push(make_review(
            "jonas",
            ReviewVerdict::Commented,
            "2026-12-21T14:25:00Z",
        ));
        let session_pr = make_bot_pr(
            "acme/other-tool#16",
            "ci: sess",
            "dependabot[bot]",
            "2026-12-21T14:30:00Z",
        );
        let active_session = make_session(
            AgentProvider::Claude,
            "sess-16",
            session_pr.key.clone(),
            parse_ts("2026-12-21T14:59:30Z"),
        );
        let prs = vec![
            make_bot_pr(
                "acme/web-app#10",
                "ci: team",
                "dependabot[bot]",
                "2026-12-21T14:00:00Z",
            ),
            make_bot_pr(
                "acme/standalone-cli#11",
                "chore: repo",
                "renovate[bot]",
                "2026-12-21T14:05:00Z",
            ),
            make_bot_pr(
                "acme/other-tool#12",
                "ci: old",
                "dependabot[bot]",
                "2026-08-01T10:00:00Z",
            ),
            direct_pr,
            team_req_pr,
            reviewed_pr,
            session_pr,
        ];
        (prs, active_session)
    }

    #[test]
    fn bot_prs_require_configured_repo_unless_viewer_involved_or_session_active() {
        let viewer = Viewer::with_teams("jonas", vec!["acme/web".to_owned()]);
        let rules = teams(); // covers acme/web-app, acme/api, acme/design-kit
        let extra_repos = vec!["acme/standalone-cli".to_owned()];
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let now = parse_ts("2026-12-21T15:00:00Z");
        let (prs, active_session) = bot_scoping_fixtures();

        let ctx = BoardContext {
            viewer: &viewer,
            teams: &rules,
            configured_repos: &extra_repos,
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now,
        };
        let slugs: Vec<String> = classify_board(&prs, &[active_session], &ctx)
            .items
            .into_iter()
            .map(|i| i.key.slug())
            .collect();
        for expected in [
            "acme/web-app#10",
            "acme/standalone-cli#11",
            "acme/other-tool#13",
            "acme/other-tool#14",
            "acme/other-tool#15",
            "acme/other-tool#16",
        ] {
            assert!(slugs.contains(&expected.to_owned()), "missing {expected}");
        }
        assert!(
            !slugs.contains(&"acme/other-tool#12".to_owned()),
            "unconfigured unrequested bot PR must be excluded: {slugs:?}"
        );

        let minimal_ctx = BoardContext {
            viewer: &viewer,
            teams: &[],
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now,
        };
        let minimal_slugs: Vec<String> = classify_board(&prs, &[], &minimal_ctx)
            .items
            .into_iter()
            .map(|i| i.key.slug())
            .collect();
        assert_eq!(
            minimal_slugs,
            vec![
                "acme/other-tool#13",
                "acme/other-tool#14",
                "acme/other-tool#15"
            ]
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn overview_facts_multi_reviewer_waiting_and_unconfirmed_agent_fallback() {
        let viewer = Viewer::new("jonas");
        let rules = teams();
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let now = parse_ts("2026-12-21T15:00:00Z");
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &rules,
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now,
        };

        // 1. Multiple pending reviewers -> `Waiting for 2 reviews`, suppresses PendingReviews fact.
        let mut pr_multi_wait = make_pr(
            "acme/design-kit#72",
            "KIT-90 Form labels",
            "jonas",
            "2026-12-21T14:56:00Z",
        );
        pr_multi_wait.review_requests = vec![
            ReviewRequest::Direct {
                login: "Aiko".to_owned(),
                requested_at: Some(parse_ts("2026-12-21T14:56:00Z")),
            },
            ReviewRequest::Team {
                team_slug: "WEB".to_owned(),
                requested_at: Some(parse_ts("2026-12-21T14:56:00Z")),
            },
        ];

        // 2. Single team reviewer -> `Waiting for team WEB to review`.
        let mut pr_team_wait = make_pr(
            "acme/design-kit#73",
            "KIT-91 Team wait",
            "jonas",
            "2026-12-21T14:56:00Z",
        );
        pr_team_wait.review_requests = vec![ReviewRequest::Team {
            team_slug: "WEB".to_owned(),
            requested_at: Some(parse_ts("2026-12-21T14:56:00Z")),
        }];

        // 3. Stale/unconfirmed session falls back to ordinary PR classification + `Claude activity unknown`.
        let mut pr_unconfirmed = make_pr(
            "acme/web-app#99",
            "WEB-320 Stale watch",
            "jonas",
            "2026-12-21T14:00:00Z",
        );
        pr_unconfirmed.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Failing)]);
        let mut s_stale = make_session(
            AgentProvider::Claude,
            "s-stale",
            pr_unconfirmed.key.clone(),
            parse_ts("2026-12-21T14:00:00Z"),
        );
        s_stale.watching = true;
        s_stale.heartbeat_at = Some(parse_ts("2026-12-21T14:58:00Z")); // 120s old -> unconfirmed

        // 4. Overview-only PR reports `Reviews unknown` rather than `No approvals`.
        let mut pr_overview = make_pr(
            "acme/web-app#100",
            "WEB-321 Overview only",
            "jonas",
            "2026-12-21T14:50:00Z",
        );
        pr_overview.detail_loaded = false;
        pr_overview.mergeability = Mergeability::Unknown;

        let board = classify_board(
            &[pr_multi_wait, pr_team_wait, pr_unconfirmed, pr_overview],
            &[s_stale],
            &ctx,
        );

        let multi = board
            .items
            .iter()
            .find(|i| i.key.slug() == "acme/design-kit#72")
            .expect("present");
        assert_eq!(multi.status_sentence, "Waiting for 2 reviews");
        assert_eq!(multi.waiting_actor, None);
        assert_eq!(
            multi
                .overview_facts
                .iter()
                .map(|f| f.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Checks pass", "No approvals"]
        );

        let team_wait = board
            .items
            .iter()
            .find(|i| i.key.slug() == "acme/design-kit#73")
            .expect("present");
        assert_eq!(team_wait.status_sentence, "Waiting for team WEB");
        assert_eq!(team_wait.waiting_actor.as_deref(), Some("team WEB"));

        let unconf = board
            .items
            .iter()
            .find(|i| i.key.slug() == "acme/web-app#99")
            .expect("present");
        assert_eq!(unconf.group, AttentionGroup::NeedsYou);
        assert_eq!(unconf.reason, AttentionReason::ChecksFailed);
        assert_eq!(
            unconf.status_sentence,
            "Checks failed \u{00B7} Claude activity unknown"
        );
        assert_eq!(unconf.row_status.primary.text, "Checks failed");
        assert_eq!(
            unconf
                .row_status
                .secondary
                .as_ref()
                .map(|c| c.text.as_str()),
            Some("Claude activity unknown")
        );
        assert_eq!(unconf.session_provider, None);
        assert_eq!(unconf.unconfirmed_agent, Some(AgentProvider::Claude));
        assert_eq!(
            unconf
                .overview_facts
                .iter()
                .map(|f| f.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Claude activity unknown", "No approvals"]
        );

        let ov = board
            .items
            .iter()
            .find(|i| i.key.slug() == "acme/web-app#100")
            .expect("present");
        assert!(!ov.merge_ready);
        assert_eq!(ov.status_sentence, "Details pending");
        assert!(
            ov.overview_facts
                .iter()
                .any(|f| f.text == "Reviews unknown")
        );
        assert!(!ov.overview_facts.iter().any(|f| f.text == "No approvals"));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn blocker_first_engine_covers_mergeability_threads_reviews_bots_and_agents() {
        use crate::pull::ReviewThreadSummary;

        let now = parse_ts("2026-12-21T15:00:00Z");
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let viewer = Viewer::with_teams("jonas", vec!["WEB".to_owned()]);
        let teams = vec![TeamRule {
            key: "WEB".to_owned(),
            repos: vec!["acme/web-app".to_owned(), "acme/api".to_owned()],
            finish: FinishMode::Hold,
            agent: None,
        }];
        let configured = vec!["acme/web-app".to_owned(), "acme/api".to_owned()];
        let bots = vec!["renovate[bot]".to_owned()];
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &teams,
            configured_repos: &configured,
            maintainer_repos: &[],
            update_bots: &bots,
            calendar: &cal,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now,
        };

        // 1. Protected branch `Blocked` explained by missing approval -> no bogus merge obstacle.
        let mut pr_blocked_explained = make_pr(
            "acme/web-app#201",
            "WEB-1 Protected awaiting review",
            "jonas",
            "2026-12-21T14:30:00Z",
        );
        pr_blocked_explained.mergeability = Mergeability::Blocked;
        pr_blocked_explained.review_requests = vec![ReviewRequest::Direct {
            login: "Aiko".to_owned(),
            requested_at: Some(parse_ts("2026-12-21T14:30:00Z")),
        }];

        // 2. Protected branch `Blocked` unexplained -> `Blocked by repo rules` (NeedsYou).
        let mut pr_blocked_unexplained = make_pr(
            "acme/web-app#202",
            "WEB-2 Unexplained block",
            "jonas",
            "2026-12-21T14:30:00Z",
        );
        pr_blocked_unexplained.mergeability = Mergeability::Blocked;
        pr_blocked_unexplained.reviews = vec![Review {
            author: "Aiko".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: parse_ts("2026-12-21T14:25:00Z"),
            is_bot: false,
            commit_sha: Some(pr_blocked_unexplained.head_sha.clone()),
        }];

        // 3. `Behind` and `Unstable` (no failed required check) close merge gate with unique reasons.
        let mut pr_behind = make_pr(
            "acme/web-app#203",
            "WEB-3 Behind main",
            "jonas",
            "2026-12-21T14:30:00Z",
        );
        pr_behind.mergeability = Mergeability::Behind;
        pr_behind.reviews = pr_blocked_unexplained.reviews.clone();

        let mut pr_unstable = make_pr(
            "acme/web-app#204",
            "WEB-4 Unstable checks",
            "jonas",
            "2026-12-21T14:30:00Z",
        );
        pr_unstable.mergeability = Mergeability::Unstable;

        // 4. Simultaneous urgent blockers: conflicts + failed checks, and failed checks + 2 open threads.
        let mut pr_conf_fail = make_pr(
            "acme/api#205",
            "WEB-5 Conflicts and checks",
            "jonas",
            "2026-12-21T14:30:00Z",
        );
        pr_conf_fail.mergeability = Mergeability::Conflicting;
        pr_conf_fail.checks = Some(vec![CheckStatus::required(
            "ci/test",
            CheckConclusion::Failing,
        )]);

        let mut pr_fail_threads = make_pr(
            "acme/api#206",
            "WEB-6 Checks and threads",
            "jonas",
            "2026-12-21T14:30:00Z",
        );
        pr_fail_threads.checks = Some(vec![CheckStatus::required(
            "ci/test",
            CheckConclusion::Failing,
        )]);
        pr_fail_threads.total_threads = 2;
        pr_fail_threads.resolved_threads = 0;
        pr_fail_threads.review_threads = vec![
            ReviewThreadSummary {
                id: Some("t1".to_owned()),
                is_resolved: false,
                author: Some("Mina".to_owned()),
            },
            ReviewThreadSummary {
                id: Some("t2".to_owned()),
                is_resolved: false,
                author: Some("Mina".to_owned()),
            },
        ];

        // 5. Effective approval followed by a comment-only review keeps approval effective,
        //    and a later push without re-request does NOT force `Review changes`.
        let mut pr_approved_then_comment = make_pr(
            "acme/api#207",
            "WEB-7 Approved then commented",
            "Mina",
            "2026-12-21T14:40:00Z",
        );
        pr_approved_then_comment.head_pushed_at = Some(parse_ts("2026-12-21T14:45:00Z"));
        pr_approved_then_comment.reviews = vec![
            Review {
                author: "jonas".to_owned(),
                verdict: ReviewVerdict::Approved,
                submitted_at: parse_ts("2026-12-21T14:10:00Z"),
                is_bot: false,
                commit_sha: Some("1111111111111111111111111111111111111111".to_owned()),
            },
            Review {
                author: "jonas".to_owned(),
                verdict: ReviewVerdict::Commented,
                submitted_at: parse_ts("2026-12-21T14:20:00Z"),
                is_bot: false,
                commit_sha: Some("1111111111111111111111111111111111111111".to_owned()),
            },
        ];

        // 6. New commits after ChangesRequested triggers `Review changes` with viewer context,
        //    whereas same-SHA commit timestamp does NOT spuriously trigger recheck.
        let mut pr_recheck = make_pr(
            "acme/api#208",
            "WEB-8 New commits after CR",
            "Mina",
            "2026-12-21T14:40:00Z",
        );
        pr_recheck.head_sha = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned();
        pr_recheck.head_pushed_at = Some(parse_ts("2026-12-21T14:40:00Z"));
        pr_recheck.reviews = vec![Review {
            author: "jonas".to_owned(),
            verdict: ReviewVerdict::ChangesRequested,
            submitted_at: parse_ts("2026-12-21T14:00:00Z"),
            is_bot: false,
            commit_sha: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned()),
        }];
        pr_recheck.total_threads = 3;
        pr_recheck.resolved_threads = 2;
        pr_recheck.review_threads = vec![
            ReviewThreadSummary {
                id: Some("t1".to_owned()),
                is_resolved: true,
                author: Some("jonas".to_owned()),
            },
            ReviewThreadSummary {
                id: Some("t2".to_owned()),
                is_resolved: true,
                author: Some("jonas".to_owned()),
            },
            ReviewThreadSummary {
                id: Some("t3".to_owned()),
                is_resolved: false,
                author: Some("Aiko".to_owned()),
            },
        ];

        let mut pr_same_sha = pr_recheck.clone();
        pr_same_sha.key = PrKey::parse("acme/api#209").expect("key");
        pr_same_sha.reviews[0].commit_sha = Some(pr_same_sha.head_sha.clone());

        // 7. Unknown/truncated thread authorship never invents personal viewer thread counts.
        let mut pr_unknown_author = make_pr(
            "acme/api#210",
            "WEB-10 Unknown thread author",
            "Mina",
            "2026-12-21T14:30:00Z",
        );
        pr_unknown_author.reviews = vec![Review {
            author: "jonas".to_owned(),
            verdict: ReviewVerdict::Commented,
            submitted_at: parse_ts("2026-12-21T14:10:00Z"),
            is_bot: false,
            commit_sha: Some(pr_unknown_author.head_sha.clone()),
        }];
        pr_unknown_author.total_threads = 2;
        pr_unknown_author.resolved_threads = 1;
        pr_unknown_author.review_threads = vec![
            ReviewThreadSummary {
                id: Some("t1".to_owned()),
                is_resolved: true,
                author: None,
            },
            ReviewThreadSummary {
                id: Some("t2".to_owned()),
                is_resolved: false,
                author: Some("Aiko".to_owned()),
            },
        ];

        // 8. Overview-only bot PR never claims `Package update ready`.
        let mut pr_bot_overview = make_pr(
            "acme/web-app#211",
            "Bump dep to 2.0",
            "renovate[bot]",
            "2026-12-21T14:30:00Z",
        );
        pr_bot_overview.author_is_bot = true;
        pr_bot_overview.detail_loaded = false;
        pr_bot_overview.checks = None;
        pr_bot_overview.mergeability = Mergeability::Unknown;
        pr_bot_overview.required_approvals = 0;

        // 9. All 4 agent providers watching (provider only) vs actively working (provider + verb).
        let mut pr_claude_watch = pr_blocked_explained.clone();
        pr_claude_watch.key = PrKey::parse("acme/web-app#212").expect("key");
        let mut pr_codex_fix = pr_blocked_explained.clone();
        pr_codex_fix.key = PrKey::parse("acme/web-app#213").expect("key");
        let mut pr_grok_rev = pr_blocked_explained.clone();
        pr_grok_rev.key = PrKey::parse("acme/web-app#214").expect("key");
        let mut pr_agy_work = pr_blocked_explained.clone();
        pr_agy_work.key = PrKey::parse("acme/web-app#215").expect("key");

        let mut s_claude = make_session(
            AgentProvider::Claude,
            "s-cl",
            pr_claude_watch.key.clone(),
            parse_ts("2026-12-21T14:55:00Z"),
        );
        s_claude.watching = true;
        s_claude.heartbeat_at = Some(parse_ts("2026-12-21T14:59:50Z"));

        let mut s_codex = make_session(
            AgentProvider::Codex,
            "s-cx",
            pr_codex_fix.key.clone(),
            parse_ts("2026-12-21T14:55:00Z"),
        );
        s_codex.activity = Some(AgentActivity::FixingPoints { count: 2 });
        s_codex.heartbeat_at = Some(parse_ts("2026-12-21T14:59:50Z"));

        let mut s_grok = make_session(
            AgentProvider::Grok,
            "s-gk",
            pr_grok_rev.key.clone(),
            parse_ts("2026-12-21T14:55:00Z"),
        );
        s_grok.activity = Some(AgentActivity::Reviewing);
        s_grok.heartbeat_at = Some(parse_ts("2026-12-21T14:59:50Z"));

        let mut s_agy = make_session(
            AgentProvider::Antigravity,
            "s-ag",
            pr_agy_work.key.clone(),
            parse_ts("2026-12-21T14:55:00Z"),
        );
        s_agy.activity = Some(AgentActivity::Working);
        s_agy.heartbeat_at = Some(parse_ts("2026-12-21T14:59:50Z"));

        let board = classify_board(
            &[
                pr_blocked_explained,
                pr_blocked_unexplained,
                pr_behind,
                pr_unstable,
                pr_conf_fail,
                pr_fail_threads,
                pr_approved_then_comment,
                pr_recheck,
                pr_same_sha,
                pr_unknown_author,
                pr_bot_overview,
                pr_claude_watch,
                pr_codex_fix,
                pr_grok_rev,
                pr_agy_work,
            ],
            &[s_claude, s_codex, s_grok, s_agy],
            &ctx,
        );
        let find = |slug: &str| {
            board
                .items
                .iter()
                .find(|i| i.key.slug() == slug)
                .expect("item")
        };

        let i1 = find("acme/web-app#201");
        assert_eq!(i1.group, AttentionGroup::Waiting);
        assert_eq!(i1.row_status.primary.text, "Waiting for Aiko");
        assert!(!i1.merge_ready);
        assert!(
            !i1.readiness
                .iter()
                .any(|r| r.label.contains("Merge status"))
        );
        assert!(!i1.readiness.iter().any(|r| r.label.contains("Blocked")));

        let i2 = find("acme/web-app#202");
        assert_eq!(i2.group, AttentionGroup::NeedsYou);
        assert_eq!(i2.row_status.primary.text, "Blocked by repo rules");
        assert!(!i2.merge_ready);

        let i3 = find("acme/web-app#203");
        assert_eq!(i3.group, AttentionGroup::NeedsYou);
        assert_eq!(i3.row_status.primary.text, "Branch behind");
        assert!(!i3.merge_ready);

        let i4 = find("acme/web-app#204");
        assert_eq!(i4.group, AttentionGroup::NeedsYou);
        assert_eq!(i4.row_status.primary.text, "Checks failing");
        assert!(!i4.merge_ready);

        let i5 = find("acme/api#205");
        assert_eq!(i5.row_status.primary.text, "Merge conflicts");
        assert_eq!(
            i5.row_status.secondary.as_ref().map(|c| c.text.as_str()),
            Some("Checks failed")
        );

        let i6 = find("acme/api#206");
        assert_eq!(i6.row_status.primary.text, "Checks failed");
        assert_eq!(
            i6.row_status.secondary.as_ref().map(|c| c.text.as_str()),
            Some("2 open threads")
        );

        let i7 = find("acme/api#207");
        assert_eq!(i7.group, AttentionGroup::Waiting);
        assert_eq!(i7.row_status.primary.text, "You approved");
        assert_eq!(
            i7.row_status.secondary.as_ref().map(|c| c.text.as_str()),
            Some("Waiting for Mina to merge")
        );
        assert!(
            i7.readiness
                .iter()
                .any(|r| r.label.contains("You approved earlier"))
        );

        let i8 = find("acme/api#208");
        assert_eq!(i8.group, AttentionGroup::NeedsYou);
        assert_eq!(i8.row_status.primary.text, "Review changes");
        assert_eq!(
            i8.row_status.secondary.as_ref().map(|c| c.text.as_str()),
            Some("Your 2 threads resolved")
        );
        assert!(!i8.thread_summary.all_resolved());

        let i9 = find("acme/api#209");
        assert_eq!(i9.group, AttentionGroup::NeedsYou);
        assert_eq!(i9.row_status.primary.text, "Review again");

        let i10 = find("acme/api#210");
        assert!(!i10.thread_summary.viewer_attribution_complete);
        assert_eq!(i10.thread_summary.viewer_open, None);
        assert_eq!(i10.thread_summary.viewer_resolved, None);
        assert_eq!(i10.row_status.primary.text, "1 open thread");

        let i11 = find("acme/web-app#211");
        assert_eq!(i11.group, AttentionGroup::Waiting);
        assert_eq!(i11.row_status.primary.text, "Details pending");
        assert!(!i11.merge_ready);

        let i12 = find("acme/web-app#212");
        assert_eq!(i12.group, AttentionGroup::WithAgent);
        assert_eq!(i12.row_status.primary.text, "Waiting for Aiko");
        assert_eq!(
            i12.row_status
                .activity
                .as_ref()
                .map(RowActivity::display_text)
                .as_deref(),
            Some("Claude")
        );

        let i13 = find("acme/web-app#213");
        assert_eq!(
            i13.row_status
                .activity
                .as_ref()
                .map(RowActivity::display_text)
                .as_deref(),
            Some("Codex fixing")
        );

        let i14 = find("acme/web-app#214");
        assert_eq!(
            i14.row_status
                .activity
                .as_ref()
                .map(RowActivity::display_text)
                .as_deref(),
            Some("Grok reviewing")
        );

        let i15 = find("acme/web-app#215");
        assert_eq!(
            i15.row_status
                .activity
                .as_ref()
                .map(RowActivity::display_text)
                .as_deref(),
            Some("Antigravity working")
        );

        // 10. Aggregate GitHub `reviewDecision = CHANGES_REQUESTED` without an individual loaded
        //     ChangesRequested review still surfaces `Changes requested` under Needs You for both
        //     Author and Lander rows (as well as Details readiness & blockers), rather than
        //     falling through to waiting-for-approval or incomplete-evidence copy.
        let mut pr_author_agg_cr = make_pr(
            "acme/web-app#216",
            "WEB-16 Aggregate CR author",
            "jonas",
            "2026-12-21T14:30:00Z",
        );
        pr_author_agg_cr.mergeability = Mergeability::Mergeable;
        pr_author_agg_cr.review_decision = Some(ReviewDecision::ChangesRequested);
        pr_author_agg_cr.required_approvals = 1;

        let mut pr_lander_agg_cr = make_pr(
            "acme/web-app#217",
            "Bump dep with aggregate CR",
            "renovate[bot]",
            "2026-12-21T14:30:00Z",
        );
        pr_lander_agg_cr.author_is_bot = true;
        pr_lander_agg_cr.mergeability = Mergeability::Mergeable;
        pr_lander_agg_cr.review_decision = Some(ReviewDecision::ChangesRequested);
        pr_lander_agg_cr.required_approvals = 1;

        let agg_board = classify_board(&[pr_author_agg_cr, pr_lander_agg_cr], &[], &ctx);
        for slug in ["acme/web-app#216", "acme/web-app#217"] {
            let item = agg_board
                .items
                .iter()
                .find(|i| i.key.slug() == slug)
                .expect("item");
            assert_eq!(item.group, AttentionGroup::NeedsYou, "{slug}");
            assert_eq!(item.reason, AttentionReason::ReviewPointsToAnswer, "{slug}");
            assert_eq!(item.row_status.primary.text, "Changes requested", "{slug}");
            assert!(!item.merge_ready, "{slug}");
            assert!(
                item.readiness
                    .iter()
                    .any(|r| r.label == "Changes requested"),
                "{slug} readiness: {:?}",
                item.readiness
            );
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn unstable_pending_optional_checks_route_to_waiting_not_urgent_failure() {
        let now = parse_ts("2026-12-21T15:00:00Z");
        let calendar = WorkingCalendar::new(WorkingSchedule::default(), TimeZone::UTC);
        let viewer = Viewer::new("jonas");
        let teams = vec![TeamRule {
            key: "WEB".to_owned(),
            repos: vec!["acme/web-app".to_owned()],
            finish: FinishMode::Hold,
            agent: None,
        }];
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &teams,
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &calendar,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now,
        };

        // Author PR with non-required check still running -> Waiting ("Checks running"), not NeedsYou.
        let mut author_running = make_pr(
            "acme/web-app#301",
            "WEB-301 Optional CI running",
            "jonas",
            "2026-12-21T14:30:00Z",
        );
        author_running.mergeability = Mergeability::Unstable;
        author_running.checks = Some(vec![
            CheckStatus::optional("links", CheckConclusion::Passing),
            CheckStatus::optional("e2e", CheckConclusion::Pending),
        ]);

        // Reviewer PR already approved by viewer with optional check still running -> Waiting.
        let mut reviewer_approved = make_pr(
            "acme/web-app#302",
            "WEB-302 Approved with optional CI running",
            "Mina",
            "2026-12-21T14:30:00Z",
        );
        reviewer_approved.mergeability = Mergeability::Unstable;
        reviewer_approved.checks = Some(vec![
            CheckStatus::optional("links", CheckConclusion::Passing),
            CheckStatus::optional("e2e", CheckConclusion::Pending),
        ]);
        reviewer_approved.reviews = vec![Review {
            author: "jonas".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: parse_ts("2026-12-21T14:40:00Z"),
            is_bot: false,
            commit_sha: Some(reviewer_approved.head_sha.clone()),
        }];

        // Author PR with non-required check actually failing -> NeedsYou ("Checks failing").
        let mut author_failing = make_pr(
            "acme/web-app#303",
            "WEB-303 Optional CI failed",
            "jonas",
            "2026-12-21T14:30:00Z",
        );
        author_failing.mergeability = Mergeability::Unstable;
        author_failing.checks = Some(vec![
            CheckStatus::optional("links", CheckConclusion::Passing),
            CheckStatus::optional("e2e", CheckConclusion::Failing),
        ]);

        let board = classify_board(
            &[author_running, reviewer_approved, author_failing],
            &[],
            &ctx,
        );
        let find = |slug: &str| {
            board
                .items
                .iter()
                .find(|i| i.key.slug() == slug)
                .expect("item")
        };

        let i1 = find("acme/web-app#301");
        assert_eq!(i1.group, AttentionGroup::Waiting);
        assert_eq!(i1.reason, AttentionReason::ChecksRunning);
        assert_eq!(i1.row_status.primary.text, "Checks running");
        assert!(!i1.merge_ready);
        assert!(i1.readiness.iter().any(|r| r.label == "Checks running"));
        assert!(
            !i1.readiness
                .iter()
                .any(|r| r.label == "Check failures reported")
        );

        let i2 = find("acme/web-app#302");
        assert_eq!(i2.group, AttentionGroup::Waiting);
        assert_eq!(i2.row_status.primary.text, "You approved");
        assert!(!i2.merge_ready);
        assert!(i2.readiness.iter().any(|r| r.label == "Checks running"));
        assert!(
            !i2.readiness
                .iter()
                .any(|r| r.label == "Check failures reported")
        );

        let i3 = find("acme/web-app#303");
        assert_eq!(i3.group, AttentionGroup::NeedsYou);
        assert_eq!(i3.row_status.primary.text, "Checks failing");
        assert!(!i3.merge_ready);
        assert!(
            i3.readiness
                .iter()
                .any(|r| r.label == "Check failures reported")
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn author_no_reviewer_requested_surfaces_in_needs_you_and_fails_closed() {
        use crate::pull::{PrEvent, ReviewThreadSummary};

        let now = parse_ts("2026-12-21T15:00:00Z");
        let calendar = WorkingCalendar::new(WorkingSchedule::default(), TimeZone::UTC);
        let viewer = Viewer::with_teams("jonas", vec!["WEB".to_owned()]);
        let rules = teams();
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &rules,
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &calendar,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now,
        };

        // 1. Brand-new open non-draft PR with passing checks, Blocked on approval, and zero reviewers.
        let mut pr_new = make_pr(
            "acme/web-app#401",
            "WEB-401 New PR without reviewer",
            "jonas",
            "2026-12-21T12:00:00Z",
        );
        pr_new.mergeability = Mergeability::Blocked;
        pr_new.updated_at = parse_ts("2026-12-21T14:50:00Z");
        pr_new.review_requests_total = Some(0);

        // 2. Partially approved (1 of 2) with zero remaining reviewers -> shows missing approvals.
        let mut pr_partial = make_pr(
            "acme/web-app#402",
            "WEB-402 Needs second reviewer",
            "jonas",
            "2026-12-21T10:00:00Z",
        );
        pr_partial.required_approvals = 2;
        pr_partial.reviews = vec![make_review(
            "Mina",
            ReviewVerdict::Approved,
            "2026-12-21T14:00:00Z",
        )];

        // 3. Comment-only review cleared pending requests with resolved threads -> optional context.
        let mut pr_comment_cleared = make_pr(
            "acme/web-app#403",
            "WEB-403 Comment cleared request",
            "jonas",
            "2026-12-21T10:00:00Z",
        );
        pr_comment_cleared.reviews = vec![make_review(
            "Mina",
            ReviewVerdict::Commented,
            "2026-12-21T14:15:00Z",
        )];
        pr_comment_cleared.total_threads = 2;
        pr_comment_cleared.resolved_threads = 2;
        pr_comment_cleared.review_threads = vec![
            ReviewThreadSummary {
                id: Some("t1".to_owned()),
                is_resolved: true,
                author: Some("Mina".to_owned()),
            },
            ReviewThreadSummary {
                id: Some("t2".to_owned()),
                is_resolved: true,
                author: Some("Mina".to_owned()),
            },
        ];

        // 4. Dismissed approval in timeline -> wait starts at dismissal, not older ready_at.
        let mut pr_dismissed = make_pr(
            "acme/web-app#404",
            "WEB-404 Dismissed approval",
            "jonas",
            "2026-12-21T10:00:00Z",
        );
        pr_dismissed.reviews = vec![make_review(
            "Mina",
            ReviewVerdict::Dismissed,
            "2026-12-21T11:00:00Z",
        )];
        pr_dismissed.timeline = vec![PrEvent {
            id: "ev-dismiss".to_owned(),
            at: parse_ts("2026-12-21T14:30:00Z"),
            kind: PrEventKind::ReviewDismissed {
                reviewer: Some("Mina".to_owned()),
                dismissed_by: Some("Jonas".to_owned()),
                previous_verdict: Some(ReviewVerdict::Approved),
            },
        }];

        // 5. Truncated review requests MUST fail closed in Waiting.
        let mut pr_truncated = make_pr(
            "acme/web-app#405",
            "WEB-405 Truncated requests",
            "jonas",
            "2026-12-21T12:00:00Z",
        );
        pr_truncated.review_requests_truncated = true;

        // 6. Unmapped review_requests_total > 0 (e.g. bot/mannequin reviewer) MUST fail closed.
        let mut pr_unmapped_total = make_pr(
            "acme/web-app#406",
            "WEB-406 Bot reviewer requested",
            "jonas",
            "2026-12-21T12:00:00Z",
        );
        pr_unmapped_total.review_requests_total = Some(1);

        // 7. Direct reviewer, team reviewer, draft, running checks, overview-only, truncated reviews/threads stay Waiting.
        let mut pr_direct = make_pr(
            "acme/web-app#407",
            "WEB-407 Direct reviewer",
            "jonas",
            "2026-12-21T12:00:00Z",
        );
        pr_direct.review_requests = vec![ReviewRequest::Direct {
            login: "Aiko".to_owned(),
            requested_at: Some(parse_ts("2026-12-21T12:05:00Z")),
        }];

        let mut pr_team = make_pr(
            "acme/web-app#408",
            "WEB-408 Team reviewer",
            "jonas",
            "2026-12-21T12:00:00Z",
        );
        pr_team.review_requests = vec![ReviewRequest::Team {
            team_slug: "WEB".to_owned(),
            requested_at: Some(parse_ts("2026-12-21T12:05:00Z")),
        }];

        let mut pr_draft = make_pr(
            "acme/web-app#409",
            "WEB-409 Draft",
            "jonas",
            "2026-12-21T12:00:00Z",
        );
        pr_draft.state = PrLifecycleState::Draft;

        let mut pr_running = make_pr(
            "acme/web-app#410",
            "WEB-410 Running checks",
            "jonas",
            "2026-12-21T12:00:00Z",
        );
        pr_running.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Pending)]);

        let mut pr_overview = make_pr(
            "acme/web-app#411",
            "WEB-411 Overview only",
            "jonas",
            "2026-12-21T12:00:00Z",
        );
        pr_overview.detail_loaded = false;

        let mut pr_reviews_trunc = make_pr(
            "acme/web-app#412",
            "WEB-412 Reviews truncated",
            "jonas",
            "2026-12-21T12:00:00Z",
        );
        pr_reviews_trunc.reviews_truncated = true;

        let mut pr_threads_trunc = make_pr(
            "acme/web-app#413",
            "WEB-413 Threads truncated",
            "jonas",
            "2026-12-21T12:00:00Z",
        );
        pr_threads_trunc.threads_truncated = true;

        // 8. required_approvals == 0 and Mergeable stays ReadyToMerge.
        let mut pr_zero_req = make_pr(
            "acme/web-app#414",
            "WEB-414 Zero approvals required",
            "jonas",
            "2026-12-21T12:00:00Z",
        );
        pr_zero_req.required_approvals = 0;

        // 9. Optional pending checks on protected branch (Blocked) and Unstable both stay Waiting.
        let mut pr_opt_blocked = make_pr(
            "acme/web-app#415",
            "WEB-415 Optional checks on protected branch",
            "jonas",
            "2026-12-21T12:00:00Z",
        );
        pr_opt_blocked.mergeability = Mergeability::Blocked;
        pr_opt_blocked.checks = Some(vec![CheckStatus::optional(
            "ci/e2e",
            CheckConclusion::Pending,
        )]);

        let mut pr_opt_unstable = make_pr(
            "acme/web-app#416",
            "WEB-416 Optional checks unstable",
            "jonas",
            "2026-12-21T12:00:00Z",
        );
        pr_opt_unstable.mergeability = Mergeability::Unstable;
        pr_opt_unstable.checks = Some(vec![CheckStatus::optional(
            "ci/e2e",
            CheckConclusion::Pending,
        )]);

        // 10. Automated bot Commented review does NOT reset wait_started_at.
        let mut pr_bot_comment = make_pr(
            "acme/web-app#417",
            "WEB-417 Bot comment does not reset wait",
            "jonas",
            "2026-12-21T12:00:00Z",
        );
        pr_bot_comment.reviews = vec![Review {
            author: "code-bot[bot]".to_owned(),
            verdict: ReviewVerdict::Commented,
            submitted_at: parse_ts("2026-12-21T14:55:00Z"),
            is_bot: true,
            commit_sha: None,
        }];

        let board = classify_board(
            &[
                pr_new,
                pr_partial,
                pr_comment_cleared,
                pr_dismissed,
                pr_truncated,
                pr_unmapped_total,
                pr_direct,
                pr_team,
                pr_draft,
                pr_running,
                pr_overview,
                pr_reviews_trunc,
                pr_threads_trunc,
                pr_zero_req,
                pr_opt_blocked,
                pr_opt_unstable,
                pr_bot_comment,
            ],
            &[],
            &ctx,
        );
        let find = |slug: &str| {
            board
                .items
                .iter()
                .find(|i| i.key.slug() == slug)
                .expect("item present")
        };

        let i1 = find("acme/web-app#401");
        assert_eq!(i1.group, AttentionGroup::NeedsYou);
        assert_eq!(i1.reason, AttentionReason::NoReviewerRequested);
        assert_eq!(
            i1.row_status.primary.kind,
            RowClauseKind::NoReviewerRequested
        );
        assert_eq!(i1.row_status.primary.tone, RowClauseTone::Action);
        assert_eq!(i1.row_status.primary.text, "No reviewer requested");
        assert_eq!(
            i1.row_status.primary.compact_text.as_deref(),
            Some("Request review")
        );
        assert_eq!(i1.row_status.secondary, None);
        assert_eq!(i1.wait_started_at, parse_ts("2026-12-21T12:00:00Z"));
        assert!(!i1.merge_ready);
        assert!(
            !i1.readiness.iter().any(|r| r.label.contains("Blocked")),
            "approval shortfall should explain Blocked without bogus repo-rules blocker"
        );
        assert_eq!(
            serde_json::to_string(&i1.reason).expect("json"),
            "\"no_reviewer_requested\""
        );

        let i2 = find("acme/web-app#402");
        assert_eq!(i2.group, AttentionGroup::NeedsYou);
        assert_eq!(i2.reason, AttentionReason::NoReviewerRequested);
        assert_eq!(
            i2.status_sentence,
            "No reviewer requested \u{00B7} Needs 1 more approval"
        );
        assert_eq!(i2.wait_started_at, parse_ts("2026-12-21T14:00:00Z"));

        let i3 = find("acme/web-app#403");
        assert_eq!(i3.group, AttentionGroup::NeedsYou);
        assert_eq!(i3.reason, AttentionReason::NoReviewerRequested);
        assert_eq!(
            i3.status_sentence,
            "No reviewer requested \u{00B7} 2 threads resolved"
        );
        assert!(
            i3.row_status
                .secondary
                .as_ref()
                .is_some_and(|c| c.optional_resolved)
        );
        assert_eq!(i3.wait_started_at, parse_ts("2026-12-21T14:15:00Z"));

        let i4 = find("acme/web-app#404");
        assert_eq!(i4.group, AttentionGroup::NeedsYou);
        assert_eq!(i4.reason, AttentionReason::NoReviewerRequested);
        assert_eq!(i4.wait_started_at, parse_ts("2026-12-21T14:30:00Z"));

        for (slug, expected_sentence) in [
            ("acme/web-app#405", "Waiting for approval"),
            ("acme/web-app#406", "Waiting for approval"),
            ("acme/web-app#407", "Waiting for Aiko"),
            ("acme/web-app#408", "Waiting for team WEB"),
            ("acme/web-app#409", "Draft"),
            ("acme/web-app#410", "Checks running"),
            ("acme/web-app#411", "Details pending"),
            ("acme/web-app#412", "Reviews incomplete"),
            ("acme/web-app#413", "Threads incomplete"),
            ("acme/web-app#415", "Checks running"),
            ("acme/web-app#416", "Checks running"),
        ] {
            let item = find(slug);
            assert_eq!(item.group, AttentionGroup::Waiting, "{slug}");
            assert_eq!(item.status_sentence, expected_sentence, "{slug}");
        }

        let i14 = find("acme/web-app#414");
        assert_eq!(i14.group, AttentionGroup::NeedsYou);
        assert_eq!(i14.reason, AttentionReason::ReadyToMerge);
        assert_eq!(i14.status_sentence, "Ready to merge");
        assert!(i14.merge_ready);

        let i17 = find("acme/web-app#417");
        assert_eq!(i17.group, AttentionGroup::NeedsYou);
        assert_eq!(i17.reason, AttentionReason::NoReviewerRequested);
        assert_eq!(i17.wait_started_at, parse_ts("2026-12-21T12:00:00Z"));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn maintainer_triage_merge_ready_and_read_only_author_classification() {
        use crate::pull::{AuthorAssociation, LandingOwner, ViewerPermission};

        let now = parse_ts("2026-12-21T15:00:00Z");
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let viewer = Viewer::new("jonas");
        let rules = teams();
        let maintainer_repos = vec!["acme/design-kit".to_owned()];
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &rules,
            configured_repos: &maintainer_repos,
            maintainer_repos: &maintainer_repos,
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now,
        };

        // 1. Incoming unrequested external fork PR on maintainer repo -> NeedsYou (Needs triage).
        let mut incoming = make_pr(
            "acme/design-kit#701",
            "Add keyboard shortcut docs",
            "aiko",
            "2026-12-21T11:00:00Z",
        );
        incoming.viewer_permission = Some(ViewerPermission::Admin);
        incoming.author_association = Some(AuthorAssociation::FirstTimeContributor);
        incoming.is_cross_repository = true;
        incoming.required_approvals = 0;

        // 2. Incoming external PR where another reviewer already requested changes -> Waiting.
        let mut already_reviewed = make_pr(
            "acme/design-kit#702",
            "Fix token contrast",
            "aiko",
            "2026-12-21T11:00:00Z",
        );
        already_reviewed.viewer_permission = Some(ViewerPermission::Admin);
        already_reviewed.author_association = Some(AuthorAssociation::Contributor);
        already_reviewed.is_cross_repository = true;
        already_reviewed.reviews.push(Review {
            author: "mina".to_owned(),
            verdict: ReviewVerdict::ChangesRequested,
            submitted_at: parse_ts("2026-12-21T12:00:00Z"),
            is_bot: false,
            commit_sha: Some(already_reviewed.head_sha.clone()),
        });

        // 3. Maintainer-landed PR approved by viewer and merge-ready -> NeedsYou (Ready to merge · You approved).
        let mut ready_oss = make_pr(
            "acme/design-kit#703",
            "Support custom accent tokens",
            "aiko",
            "2026-12-21T10:00:00Z",
        );
        ready_oss.viewer_permission = Some(ViewerPermission::Maintain);
        ready_oss.author_association = Some(AuthorAssociation::FirstTimeContributor);
        ready_oss.is_cross_repository = true;
        ready_oss.reviews.push(Review {
            author: "jonas".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: parse_ts("2026-12-21T14:00:00Z"),
            is_bot: false,
            commit_sha: Some(ready_oss.head_sha.clone()),
        });

        // 4. External contributor PR on a NON-maintainer repo discovered via approval with Write perm -> NeedsYou (Ready to merge).
        let mut ready_non_maint_ext = make_pr(
            "acme/api#704",
            "External bugfix",
            "aiko",
            "2026-12-21T10:00:00Z",
        );
        ready_non_maint_ext.viewer_permission = Some(ViewerPermission::Write);
        ready_non_maint_ext.author_association = Some(AuthorAssociation::None);
        ready_non_maint_ext.is_cross_repository = true;
        ready_non_maint_ext.reviews.push(Review {
            author: "jonas".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: parse_ts("2026-12-21T14:10:00Z"),
            is_bot: false,
            commit_sha: Some(ready_non_maint_ext.head_sha.clone()),
        });

        // 5. Maintainer-landed PR where viewer only has Read permission -> Waiting for maintainer to merge.
        let mut read_only_reviewer = ready_oss.clone();
        read_only_reviewer.key = PrKey::parse("acme/design-kit#705").expect("key");
        read_only_reviewer.viewer_permission = Some(ViewerPermission::Read);

        // 6. Authored PR on external repo where viewer has Read permission -> Waiting for maintainer to merge.
        let mut read_only_author = make_pr(
            "acme/api#706",
            "My external contribution",
            "jonas",
            "2026-12-21T10:00:00Z",
        );
        read_only_author.viewer_permission = Some(ViewerPermission::Read);
        read_only_author.is_cross_repository = true;
        read_only_author.reviews.push(Review {
            author: "mina".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: parse_ts("2026-12-21T14:20:00Z"),
            is_bot: false,
            commit_sha: Some(read_only_author.head_sha.clone()),
        });

        let prs = vec![
            incoming,
            already_reviewed,
            ready_oss,
            ready_non_maint_ext,
            read_only_reviewer,
            read_only_author,
        ];
        let board = classify_board(&prs, &[], &ctx);
        let find = |slug: &str| {
            board
                .items
                .iter()
                .find(|i| i.key.slug() == slug)
                .expect("expected classified PR")
        };

        let i1 = find("acme/design-kit#701");
        assert_eq!(i1.group, AttentionGroup::NeedsYou);
        assert_eq!(i1.reason, AttentionReason::NeedsTriage);
        assert_eq!(i1.status_sentence, "Needs triage");
        assert_eq!(i1.landing_owner, LandingOwner::Maintainer);
        assert!(i1.viewer_can_land);
        assert!(i1.is_external_contributor);

        let i2 = find("acme/design-kit#702");
        assert_eq!(i2.group, AttentionGroup::Waiting);
        assert_eq!(i2.status_sentence, "Changes requested");

        let i3 = find("acme/design-kit#703");
        assert_eq!(i3.group, AttentionGroup::NeedsYou);
        assert_eq!(i3.reason, AttentionReason::ReadyToMerge);
        assert_eq!(i3.status_sentence, "Ready to merge \u{00B7} You approved");
        assert!(i3.viewer_can_land);

        let i4 = find("acme/api#704");
        assert_eq!(i4.group, AttentionGroup::NeedsYou);
        assert_eq!(i4.reason, AttentionReason::ReadyToMerge);
        assert_eq!(i4.status_sentence, "Ready to merge \u{00B7} You approved");
        assert!(i4.viewer_can_land);

        let i5 = find("acme/design-kit#705");
        assert_eq!(i5.group, AttentionGroup::Waiting);
        assert_eq!(i5.reason, AttentionReason::WaitingForMaintainerToMerge);
        assert_eq!(
            i5.status_sentence,
            "You approved \u{00B7} Waiting for maintainer to merge"
        );
        assert!(!i5.viewer_can_land);

        let i6 = find("acme/api#706");
        assert_eq!(i6.group, AttentionGroup::Waiting);
        assert_eq!(i6.reason, AttentionReason::WaitingForMaintainerToMerge);
        assert_eq!(i6.status_sentence, "Waiting for maintainer to merge");
        assert_eq!(i6.landing_owner, LandingOwner::Maintainer);
        assert!(!i6.viewer_can_land);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn maintainer_edge_cases_cover_unapproved_zero_req_queued_truncated_and_read_only_bot() {
        use crate::pull::{AuthorAssociation, ViewerPermission};

        let now = parse_ts("2026-12-21T15:00:00Z");
        let calendar = WorkingCalendar::default_in(TimeZone::UTC);
        let viewer = Viewer::new("jonas");
        let teams = vec![];
        let configured_repos = vec!["acme/design-kit".to_owned(), "acme/api".to_owned()];
        let maintainer_repos = vec!["acme/design-kit".to_owned()];
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &teams,
            configured_repos: &configured_repos,
            maintainer_repos: &maintainer_repos,
            update_bots: &[],
            calendar: &calendar,
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            now,
        };

        // 1. Admin left a Commented review on a required_approvals=0 maintainer PR with 0
        //    approvals -> MUST NOT say "Waiting for maintainer to merge"; waits for review.
        let mut commented_zero_req = make_pr(
            "acme/design-kit#801",
            "Zero-req commented PR",
            "aiko",
            "2026-12-21T13:00:00Z",
        );
        commented_zero_req.required_approvals = 0;
        commented_zero_req.viewer_permission = Some(ViewerPermission::Admin);
        commented_zero_req.author_association = Some(AuthorAssociation::FirstTimeContributor);
        commented_zero_req.is_cross_repository = true;
        commented_zero_req.reviews.push(Review {
            author: "jonas".to_owned(),
            verdict: ReviewVerdict::Commented,
            submitted_at: parse_ts("2026-12-21T14:10:00Z"),
            is_bot: false,
            commit_sha: Some(commented_zero_req.head_sha.clone()),
        });

        // 2. Queued incoming PR on maintainer=true repo with 0 reviews -> InMergeQueue (Waiting),
        //    NEVER NeedsTriage.
        let mut queued_maint = make_pr(
            "acme/design-kit#802",
            "Queued incoming PR",
            "aiko",
            "2026-12-21T13:00:00Z",
        );
        queued_maint.required_approvals = 0;
        queued_maint.in_merge_queue = true;
        queued_maint.viewer_permission = Some(ViewerPermission::Admin);

        // 3. Truncated reviews with APPROVED decision on maintainer=true repo -> IncompleteEvidence
        //    (Waiting), NEVER NeedsTriage.
        let mut trunc_maint = make_pr(
            "acme/design-kit#803",
            "Truncated approved PR",
            "aiko",
            "2026-12-21T13:00:00Z",
        );
        trunc_maint.reviews_truncated = true;
        trunc_maint.review_decision = Some(ReviewDecision::Approved);
        trunc_maint.viewer_permission = Some(ViewerPermission::Admin);

        // 4. Ready update-bot PR on a read-only repo -> WaitingForMaintainerToMerge (Waiting),
        //    NEVER PackageUpdateReady in NeedsYou.
        let mut ro_bot = make_pr(
            "acme/api#804",
            "Update tokens to 5.0",
            "renovate[bot]",
            "2026-12-21T13:00:00Z",
        );
        ro_bot.author_is_bot = true;
        ro_bot.required_approvals = 0;
        ro_bot.viewer_permission = Some(ViewerPermission::Read);

        // 5. Maintainer incoming PR with 51 total threads (first 50 resolved, threads_truncated)
        //    -> IncompleteEvidence (Waiting), NEVER NeedsTriage because unseen threads may be open.
        let mut trunc_threads = make_pr(
            "acme/design-kit#805",
            "Truncated threads PR",
            "aiko",
            "2026-12-21T13:00:00Z",
        );
        trunc_threads.required_approvals = 0;
        trunc_threads.resolved_threads = 50;
        trunc_threads.total_threads = 51;
        trunc_threads.threads_truncated = true;
        trunc_threads.viewer_permission = Some(ViewerPermission::Admin);

        let board = classify_board(
            &[
                commented_zero_req,
                queued_maint,
                trunc_maint,
                ro_bot,
                trunc_threads,
            ],
            &[],
            &ctx,
        );
        let find = |slug: &str| {
            board
                .items
                .iter()
                .find(|i| i.key.slug() == slug)
                .expect("expected PR")
        };

        let i1 = find("acme/design-kit#801");
        assert_eq!(i1.group, AttentionGroup::Waiting);
        assert_ne!(i1.reason, AttentionReason::WaitingForMaintainerToMerge);
        assert_eq!(i1.reason, AttentionReason::WaitingForReview);

        let i2 = find("acme/design-kit#802");
        assert_eq!(i2.group, AttentionGroup::Waiting);
        assert_eq!(i2.reason, AttentionReason::InMergeQueue);

        let i3 = find("acme/design-kit#803");
        assert_eq!(i3.group, AttentionGroup::Waiting);
        assert_eq!(i3.reason, AttentionReason::IncompleteEvidence);

        let i4 = find("acme/api#804");
        assert_eq!(i4.group, AttentionGroup::Waiting);
        assert_eq!(i4.reason, AttentionReason::WaitingForMaintainerToMerge);
        assert_eq!(i4.status_sentence, "Waiting for maintainer to merge");
        assert!(!i4.viewer_can_land);

        let i5 = find("acme/design-kit#805");
        assert_eq!(i5.group, AttentionGroup::Waiting);
        assert_eq!(i5.reason, AttentionReason::IncompleteEvidence);
    }
}
