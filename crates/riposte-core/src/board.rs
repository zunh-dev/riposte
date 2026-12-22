//! Attention groups (`Needs you`, `With agent`, `Waiting`, `Done today`), team assignment,
//! deterministic ordering, overdue tracking, and plain-English status sentences.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::agent::{
    AgentProvider, AgentSessionState, FinishMode, HoldActionKind, Role, SessionSignal,
    WorkflowKind, resolve_session_signal,
};
use crate::clean::clean_single_line;
use crate::pull::{
    Blocker, CheckRollup, Mergeability, PendingReviewsSummary, PrEventKind, PrKey,
    PrLifecycleState, PullRequest, ReadinessItem, Review, ReviewProgress, ReviewRequest,
    ReviewVerdict, Viewer, blockers, count_rounds, eligible_workflows, is_merge_ready,
    is_stacked_base, is_update_bot, primary_role, readiness_items_for_viewer, review_progress,
    rollup_required_checks, summarize_pending_reviews, summarize_reviews,
};
pub use crate::week::{
    Weekday, WorkHours, WorkingCalendar, WorkingSchedule, format_compact_age, format_duration_words,
};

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
            Self::WithAgent => "With agent",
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
    /// Author pushed fixes after your previous review.
    FixesReadyToReview,
    /// Review feedback or unresolved points on your PR.
    ReviewPointsToAnswer,
    /// Required checks failed.
    ChecksFailed,
    /// Merge conflicts exist.
    MergeConflicts,
    /// Your PR is approved, green, and ready to merge.
    ReadyToMerge,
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
    /// Teammate author is addressing your review points.
    AuthorFixingPoints,
    /// Teammate author can now merge their approved PR.
    WaitingForAuthorToMerge,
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
    /// Review point progress (`None` when `total_threads == 0`).
    pub review_progress: Option<ReviewProgress>,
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

struct Classification {
    group: AttentionGroup,
    reason: AttentionReason,
    status_sentence: String,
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
    let workflows = eligible_workflows(pr, ctx.viewer, ctx.update_bots);
    let progress = review_progress(pr);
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
            status_sentence,
            waiting_actor: None,
            wait_started_at: merged_at,
            session_provider: None,
        }
    } else if let Some(signal) = best_session_signal(&pr.key, sessions, ctx.now) {
        match signal {
            SessionSignal::Unconfirmed { provider, .. } => {
                unconfirmed_agent = Some(provider);
                classify_without_session(pr, role, ctx.viewer)
            }
            other => classify_from_session(&other),
        }
    } else {
        if is_bot
            && !is_configured_repo(&pr.key, ctx.teams, ctx.configured_repos)
            && !viewer_involved_on_bot_pr(pr, ctx.viewer)
        {
            return None;
        }
        classify_without_session(pr, role, ctx.viewer)
    };

    let overview_facts = build_overview_facts(
        pr,
        &pending_reviews,
        classification.reason,
        unconfirmed_agent,
    );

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
        eligible_workflows: workflows,
        group: classification.group,
        reason: classification.reason,
        status_sentence: classification.status_sentence,
        waiting_actor: classification.waiting_actor,
        wait_started_at: classification.wait_started_at,
        wait_duration_secs,
        working_wait_secs,
        display_age,
        overdue,
        review_progress: progress,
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
    let reason = match signal {
        SessionSignal::PermissionRequired { .. } => AttentionReason::AgentPermission,
        SessionSignal::SignInRequired { .. } => AttentionReason::AgentSignIn,
        SessionSignal::Question { .. } => AttentionReason::AgentQuestion,
        SessionSignal::Hold { action_kind, .. } => AttentionReason::AgentHold(*action_kind),
        SessionSignal::Active { .. } | SessionSignal::Unconfirmed { .. } => {
            AttentionReason::AgentActive
        }
        SessionSignal::Watching { .. } => AttentionReason::AgentWatching,
        SessionSignal::Stopped { .. } => AttentionReason::AgentStopped,
    };

    Classification {
        group,
        reason,
        status_sentence: signal.status_sentence(),
        waiting_actor: None,
        wait_started_at: signal.since(),
        session_provider: Some(signal.provider()),
    }
}

#[allow(clippy::too_many_lines)]
fn build_overview_facts(
    pr: &PullRequest,
    pending_reviews: &PendingReviewsSummary,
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

    let unresolved = review_progress(pr).map_or(0, ReviewProgress::unresolved);
    let consumes_checks = matches!(
        reason,
        AttentionReason::ChecksFailed | AttentionReason::ChecksRunning
    );
    let consumes_merge_obstacle = reason == AttentionReason::MergeConflicts;
    let consumes_changes_requested =
        reason == AttentionReason::ReviewPointsToAnswer && unresolved == 0;
    let consumes_draft = reason == AttentionReason::Draft;
    let consumes_stacked = reason == AttentionReason::StackedBase;
    let consumes_review_points = reason == AttentionReason::ReviewPointsToAnswer && unresolved > 0;
    let consumes_pending_reviews = reason == AttentionReason::WaitingForReview
        || (matches!(
            reason,
            AttentionReason::ReviewRequested | AttentionReason::TeamReviewRequested
        ) && pending_reviews.total_count() <= 1);

    // 1. Required checks
    if !consumes_checks {
        let (tone, text) = match rollup_required_checks(pr) {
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

    // 2. Merge obstacle (clean mergeability is omitted from list rows; Details retains it)
    if !consumes_merge_obstacle {
        match pr.mergeability {
            Mergeability::Conflicting => facts.push(OverviewFact {
                kind: OverviewFactKind::MergeObstacle,
                tone: OverviewFactTone::Bad,
                text: "Merge conflicts".to_owned(),
            }),
            Mergeability::Unknown => facts.push(OverviewFact {
                kind: OverviewFactKind::MergeObstacle,
                tone: OverviewFactTone::Quiet,
                text: "Merge status pending".to_owned(),
            }),
            Mergeability::Mergeable => {}
        }
    }

    // 3. Effective change request
    let reviews = summarize_reviews(pr);
    if pr.detail_loaded && !consumes_changes_requested && !reviews.changes_requested_by.is_empty() {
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
    if pr.detail_loaded {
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
    } else {
        facts.push(OverviewFact {
            kind: OverviewFactKind::Approvals,
            tone: OverviewFactTone::Quiet,
            text: "Reviews unknown".to_owned(),
        });
    }

    // 6. Review points (TUI suppresses this clause when line 1 already displays review points)
    if pr.detail_loaded
        && !consumes_review_points
        && let Some(progress) = review_progress(pr)
    {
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

fn classify_without_session(pr: &PullRequest, role: Role, viewer: &Viewer) -> Classification {
    if pr.state == PrLifecycleState::Draft {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::Draft,
            status_sentence: "Draft".to_owned(),
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    match role {
        Role::Author => classify_author_pr(pr),
        Role::Lander => classify_lander_pr(pr),
        Role::Reviewer => classify_reviewer_pr(pr, viewer),
    }
}

fn classify_author_pr(pr: &PullRequest) -> Classification {
    let unresolved = review_progress(pr).map_or(0, ReviewProgress::unresolved);
    let reviews = summarize_reviews(pr);

    if unresolved > 0 || !reviews.changes_requested_by.is_empty() {
        let status_sentence = match unresolved {
            0 => "Changes requested".to_owned(),
            1 => "1 point to answer".to_owned(),
            count => format!("{count} points to answer"),
        };
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::ReviewPointsToAnswer,
            status_sentence,
            waiting_actor: None,
            wait_started_at: reviews
                .earliest_changes_requested_at
                .unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    if pr.mergeability == Mergeability::Conflicting {
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::MergeConflicts,
            status_sentence: "Resolve merge conflicts".to_owned(),
            waiting_actor: None,
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    let check_rollup = rollup_required_checks(pr);
    if matches!(check_rollup, CheckRollup::Failed(_)) {
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::ChecksFailed,
            status_sentence: "Checks failed".to_owned(),
            waiting_actor: None,
            wait_started_at: pr.head_pushed_at.unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    if is_merge_ready(pr) {
        return Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::ReadyToMerge,
            status_sentence: "Ready to merge".to_owned(),
            waiting_actor: None,
            wait_started_at: reviews.latest_approval_at.unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    if matches!(check_rollup, CheckRollup::Running(_)) {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::ChecksRunning,
            status_sentence: "Checks running".to_owned(),
            waiting_actor: None,
            wait_started_at: pr.head_pushed_at.unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    let approval_count = u32::try_from(reviews.approvers.len()).unwrap_or(u32::MAX);
    if is_stacked_base(pr)
        && reviews.changes_requested_by.is_empty()
        && approval_count >= pr.required_approvals
    {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::StackedBase,
            status_sentence: format!("Targets {} (stacked)", clean_single_line(&pr.base_branch)),
            waiting_actor: None,
            wait_started_at: reviews.latest_approval_at.unwrap_or(pr.updated_at),
            session_provider: None,
        };
    }

    waiting_for_review_classification(pr, None)
}

fn classify_lander_pr(pr: &PullRequest) -> Classification {
    match rollup_required_checks(pr) {
        CheckRollup::Running(_) => Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::ChecksRunning,
            status_sentence: "Checks running".to_owned(),
            waiting_actor: None,
            wait_started_at: pr.head_pushed_at.unwrap_or(pr.updated_at),
            session_provider: None,
        },
        CheckRollup::Failed(_) => Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::ChecksFailed,
            status_sentence: "Checks failed".to_owned(),
            waiting_actor: None,
            wait_started_at: pr.head_pushed_at.unwrap_or(pr.updated_at),
            session_provider: None,
        },
        CheckRollup::Unknown | CheckRollup::NoneConfigured | CheckRollup::Passing => {
            if pr.mergeability == Mergeability::Conflicting {
                Classification {
                    group: AttentionGroup::NeedsYou,
                    reason: AttentionReason::MergeConflicts,
                    status_sentence: "Resolve merge conflicts".to_owned(),
                    waiting_actor: None,
                    wait_started_at: pr.updated_at,
                    session_provider: None,
                }
            } else {
                Classification {
                    group: AttentionGroup::NeedsYou,
                    reason: AttentionReason::PackageUpdateReady,
                    status_sentence: "Package update ready".to_owned(),
                    waiting_actor: None,
                    wait_started_at: pr.head_pushed_at.or(pr.ready_at).unwrap_or(pr.created_at),
                    session_provider: None,
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct RequestMatch {
    requested_at: Option<Timestamp>,
}

fn classify_reviewer_pr(pr: &PullRequest, viewer: &Viewer) -> Classification {
    let direct_req = direct_request_for_viewer(pr, viewer);
    let team_req = team_request_for_viewer(pr, viewer);
    let viewer_review = latest_review_by_viewer(pr, viewer);

    if let Some(needs_you) = classify_reviewer_needs_you(pr, direct_req, team_req, viewer_review) {
        return needs_you;
    }

    classify_reviewer_waiting(pr, viewer, viewer_review)
}

fn classify_reviewer_needs_you(
    pr: &PullRequest,
    direct_req: Option<RequestMatch>,
    team_req: Option<RequestMatch>,
    viewer_review: Option<&Review>,
) -> Option<Classification> {
    // 1. Author pushed fixes after the viewer's previous review.
    if let Some(rev) = viewer_review
        && let Some(commit_at) = latest_commit_timestamp(pr)
        && commit_at > rev.submitted_at
    {
        let needs_recheck = matches!(
            rev.verdict,
            ReviewVerdict::ChangesRequested | ReviewVerdict::Dismissed
        ) || direct_req.is_some()
            || (rev.verdict == ReviewVerdict::Commented
                && review_progress(pr).is_some_and(|p| !p.all_resolved()));

        if needs_recheck {
            return Some(Classification {
                group: AttentionGroup::NeedsYou,
                reason: AttentionReason::FixesReadyToReview,
                status_sentence: "Fixes ready to review".to_owned(),
                waiting_actor: None,
                wait_started_at: commit_at,
                session_provider: None,
            });
        }
    }

    // 2. Direct review requested (either first review or explicit re-request).
    if let Some(req) = direct_req {
        let already_reviewed_after_request = viewer_review
            .is_some_and(|rev| req.requested_at.is_some_and(|at| rev.submitted_at >= at));
        if !already_reviewed_after_request {
            return Some(Classification {
                group: AttentionGroup::NeedsYou,
                reason: AttentionReason::ReviewRequested,
                status_sentence: "Review requested".to_owned(),
                waiting_actor: None,
                wait_started_at: req.requested_at.or(pr.ready_at).unwrap_or(pr.created_at),
                session_provider: None,
            });
        }
    }

    // 3. Team review requested and viewer has not reviewed yet.
    if viewer_review.is_none()
        && let Some(req) = team_req
    {
        return Some(Classification {
            group: AttentionGroup::NeedsYou,
            reason: AttentionReason::TeamReviewRequested,
            status_sentence: "Your team was asked to review".to_owned(),
            waiting_actor: None,
            wait_started_at: req.requested_at.or(pr.ready_at).unwrap_or(pr.created_at),
            session_provider: None,
        });
    }

    None
}

fn classify_reviewer_waiting(
    pr: &PullRequest,
    viewer: &Viewer,
    viewer_review: Option<&Review>,
) -> Classification {
    let clean_author = clean_single_line(&pr.author);

    // 4. Author is addressing review feedback.
    let unresolved = review_progress(pr).map_or(0, ReviewProgress::unresolved);
    let viewer_requested_changes =
        viewer_review.is_some_and(|rev| rev.verdict == ReviewVerdict::ChangesRequested);
    if viewer_requested_changes || (viewer_review.is_some() && unresolved > 0) {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::AuthorFixingPoints,
            status_sentence: format!("{clean_author} is fixing review points"),
            waiting_actor: Some(clean_author),
            wait_started_at: viewer_review.map_or(pr.updated_at, |r| r.submitted_at),
            session_provider: None,
        };
    }

    // 5. Waiting on CI or conflicts.
    match rollup_required_checks(pr) {
        CheckRollup::Running(_) => {
            return Classification {
                group: AttentionGroup::Waiting,
                reason: AttentionReason::ChecksRunning,
                status_sentence: "Checks running".to_owned(),
                waiting_actor: None,
                wait_started_at: pr.head_pushed_at.unwrap_or(pr.updated_at),
                session_provider: None,
            };
        }
        CheckRollup::Failed(_) => {
            return Classification {
                group: AttentionGroup::Waiting,
                reason: AttentionReason::ChecksFailed,
                status_sentence: "Checks failed".to_owned(),
                waiting_actor: Some(clean_author),
                wait_started_at: pr.updated_at,
                session_provider: None,
            };
        }
        CheckRollup::Unknown | CheckRollup::NoneConfigured | CheckRollup::Passing => {}
    }

    if pr.mergeability == Mergeability::Conflicting {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::MergeConflicts,
            status_sentence: "Resolve merge conflicts".to_owned(),
            waiting_actor: Some(clean_author),
            wait_started_at: pr.updated_at,
            session_provider: None,
        };
    }

    // 6. Approved and ready for author to merge, stacked on a non-default base, or waiting for
    //    additional reviewers.
    if is_merge_ready(pr) {
        return Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::WaitingForAuthorToMerge,
            status_sentence: format!("Waiting for {clean_author} to merge"),
            waiting_actor: Some(clean_author),
            wait_started_at: viewer_review.map_or(pr.updated_at, |r| r.submitted_at),
            session_provider: None,
        };
    }

    if is_stacked_base(pr) {
        let reviews = summarize_reviews(pr);
        let approval_count = u32::try_from(reviews.approvers.len()).unwrap_or(u32::MAX);
        if reviews.changes_requested_by.is_empty() && approval_count >= pr.required_approvals {
            return Classification {
                group: AttentionGroup::Waiting,
                reason: AttentionReason::StackedBase,
                status_sentence: format!(
                    "Targets {} (stacked)",
                    clean_single_line(&pr.base_branch)
                ),
                waiting_actor: None,
                wait_started_at: viewer_review.map_or(pr.updated_at, |r| r.submitted_at),
                session_provider: None,
            };
        }
    }

    waiting_for_review_classification(pr, Some(viewer))
}

fn waiting_for_review_classification(pr: &PullRequest, exclude: Option<&Viewer>) -> Classification {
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
    let total_count = if pr.review_requests_truncated {
        pr.review_requests_total
            .and_then(|n| usize::try_from(n).ok())
            .map_or(shown_count, |n| n.max(shown_count))
    } else {
        shown_count
    };

    let earliest_requested = direct_by_key
        .values()
        .chain(team_by_key.values())
        .filter_map(|(_, ts)| *ts)
        .min();
    let wait_started_at = earliest_requested.or(pr.ready_at).unwrap_or(pr.created_at);

    if total_count >= 2 {
        Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::WaitingForReview,
            status_sentence: format!("Waiting for {total_count} reviews"),
            waiting_actor: None,
            wait_started_at,
            session_provider: None,
        }
    } else if let Some((actor, _)) = direct_by_key.into_values().next() {
        Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::WaitingForReview,
            status_sentence: format!("Waiting for {actor} to review"),
            waiting_actor: Some(actor),
            wait_started_at,
            session_provider: None,
        }
    } else if let Some((team_slug, _)) = team_by_key.into_values().next() {
        let actor = format!("team {team_slug}");
        Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::WaitingForReview,
            status_sentence: format!("Waiting for {actor} to review"),
            waiting_actor: Some(actor),
            wait_started_at,
            session_provider: None,
        }
    } else {
        Classification {
            group: AttentionGroup::Waiting,
            reason: AttentionReason::WaitingForReview,
            status_sentence: "Waiting for review".to_owned(),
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

fn latest_review_by_viewer<'a>(pr: &'a PullRequest, viewer: &Viewer) -> Option<&'a Review> {
    pr.reviews
        .iter()
        .filter(|r| viewer.is_login(&r.author))
        .max_by_key(|r| r.submitted_at)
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
            required_approvals: 1,
            reviews: vec![],
            review_requests: vec![],
            review_requests_total: None,
            review_requests_truncated: false,
            resolved_threads: 0,
            total_threads: 0,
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
                (
                    "acme/web-app#4",
                    AttentionGroup::NeedsYou,
                    "3 points to answer",
                ),
                (
                    "acme/web-app#40",
                    AttentionGroup::NeedsYou,
                    "1 point to answer",
                ),
                ("acme/web-app#5", AttentionGroup::NeedsYou, "Checks failed"),
                (
                    "acme/web-app#6",
                    AttentionGroup::NeedsYou,
                    "Resolve merge conflicts",
                ),
                ("acme/web-app#7", AttentionGroup::NeedsYou, "Ready to merge"),
                ("acme/web-app#9", AttentionGroup::Waiting, "Checks running"),
                ("acme/web-app#10", AttentionGroup::Waiting, "Draft"),
                (
                    "acme/design-kit#11",
                    AttentionGroup::Waiting,
                    "Waiting for Aiko to review",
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
                    "Package update ready",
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
                    "Resolve merge conflicts",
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
                ("acme/api#1", AttentionGroup::NeedsYou, "Review requested"),
                (
                    "acme/api#2",
                    AttentionGroup::NeedsYou,
                    "Your team was asked to review",
                ),
                (
                    "acme/api#3",
                    AttentionGroup::NeedsYou,
                    "Fixes ready to review",
                ),
                (
                    "acme/api#12",
                    AttentionGroup::Waiting,
                    "Mina is fixing review points",
                ),
                (
                    "acme/api#13",
                    AttentionGroup::Waiting,
                    "Waiting for Mina to merge",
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
        assert_eq!(needs_you[0].status_sentence, "Claude holds for merge");
        assert_eq!(needs_you[1].key.slug(), "acme/api#121");
        assert!(!needs_you[1].overdue);
        assert_eq!(needs_you[1].display_age, "7h");
        assert_eq!(
            needs_you[1].status_sentence,
            "Antigravity asks \u{2014} Include archives?"
        );
    }

    #[test]
    fn agent_sessions_and_unfiltered_team_counts() {
        let viewer = Viewer::new("jonas");
        let rules = teams();
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let now = parse_ts("2026-12-21T16:00:00Z");
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &rules,
            configured_repos: &[],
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
                    "Grok is watching",
                ),
            ],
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
                (
                    "acme/api#20",
                    AttentionGroup::NeedsYou,
                    "Fixes ready to review",
                ),
                (
                    "acme/api#21",
                    AttentionGroup::Waiting,
                    "Waiting for Mina to merge",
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
                ("acme/api#30", AttentionGroup::NeedsYou, "Review requested"),
                ("acme/api#31", AttentionGroup::Waiting, "Checks running"),
                ("acme/api#32", AttentionGroup::Waiting, "Checks failed"),
                (
                    "acme/api#33",
                    AttentionGroup::Waiting,
                    "Resolve merge conflicts",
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
        assert_eq!(own_item.status_sentence, "Targets feat/parent (stacked)");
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
        assert_eq!(rev_item.reason, AttentionReason::StackedBase);
        assert_eq!(rev_item.status_sentence, "Targets feat/base-api (stacked)");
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
        assert_eq!(team_wait.status_sentence, "Waiting for team WEB to review");
        assert_eq!(team_wait.waiting_actor.as_deref(), Some("team WEB"));

        let unconf = board
            .items
            .iter()
            .find(|i| i.key.slug() == "acme/web-app#99")
            .expect("present");
        assert_eq!(unconf.group, AttentionGroup::NeedsYou);
        assert_eq!(unconf.reason, AttentionReason::ChecksFailed);
        assert_eq!(unconf.status_sentence, "Checks failed");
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
        assert!(
            ov.overview_facts
                .iter()
                .any(|f| f.text == "Reviews unknown")
        );
        assert!(!ov.overview_facts.iter().any(|f| f.text == "No approvals"));
    }
}
