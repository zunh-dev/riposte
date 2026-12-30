//! Agent provider identifiers, roles, finish modes, versioned decision records, and session state
//! resolution rules.

use std::fmt;
use std::str::FromStr;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::clean::clean_single_line;
use crate::pull::{Mergeability, PrKey};

/// Heartbeat age (in seconds) at or above which a `watch` or `hold` heartbeat is considered stale.
pub const HEARTBEAT_STALE_AFTER_SECS: i64 = 90;

/// Inactivity age (in seconds) at or above which an active working session without fresh
/// affirmative evidence transitions to [`SessionSignal::Unconfirmed`] (`15 minutes`).
pub const ACTIVE_STALE_AFTER_SECS: i64 = 15 * 60;

/// Returns `true` when `sha` is a full 40-character lowercase ASCII hexadecimal Git commit SHA.
pub const fn is_valid_full_sha(sha: &str) -> bool {
    let bytes = sha.as_bytes();
    if bytes.len() != 40 {
        return false;
    }
    let mut i = 0;
    while i < bytes.len() {
        if !matches!(bytes[i], b'0'..=b'9' | b'a'..=b'f') {
            return false;
        }
        i += 1;
    }
    true
}

/// Supported coding agent providers, ordered in canonical picker order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentProvider {
    /// Claude Code (`claude`).
    Claude,
    /// Antigravity (`agy`).
    Antigravity,
    /// `OpenAI` Codex (`codex`).
    Codex,
    /// Grok Build (`grok`).
    Grok,
}

impl AgentProvider {
    /// All supported providers in canonical picker order.
    pub const ALL: [Self; 4] = [Self::Claude, Self::Antigravity, Self::Codex, Self::Grok];

    /// Human-readable display label shown in dashboards and sentences.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Antigravity => "Antigravity",
            Self::Codex => "Codex",
            Self::Grok => "Grok",
        }
    }

    /// Canonical configuration and CLI identifier (`claude`, `antigravity`, `codex`, `grok`).
    pub const fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Antigravity => "antigravity",
            Self::Codex => "codex",
            Self::Grok => "grok",
        }
    }

    /// Executable binary name expected on `PATH`.
    pub const fn binary_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Antigravity => "agy",
            Self::Codex => "codex",
            Self::Grok => "grok",
        }
    }
}

impl fmt::Display for AgentProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

/// Error returned when parsing an unknown [`AgentProvider`] identifier.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("unknown coding agent provider {input:?}; expected claude, antigravity, codex, or grok")]
pub struct ParseProviderError {
    /// Raw input string that failed to parse.
    pub input: String,
}

impl FromStr for AgentProvider {
    type Err = ParseProviderError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "claude" => Ok(Self::Claude),
            "antigravity" => Ok(Self::Antigravity),
            "codex" => Ok(Self::Codex),
            "grok" => Ok(Self::Grok),
            _ => Err(ParseProviderError {
                input: s.to_owned(),
            }),
        }
    }
}

/// Role the user or agent plays on a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Pull request author (`/defend`).
    Author,
    /// Pull request reviewer (`/attack`).
    Reviewer,
    /// Automated package update lander (`/fleche`).
    Lander,
}

impl Role {
    /// Canonical lowercase name for CLI flags and details chrome.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Author => "author",
            Self::Reviewer => "reviewer",
            Self::Lander => "lander",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How an agent completes the final approval or merge step.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum FinishMode {
    /// Pause and request explicit user go-ahead before approving or merging.
    #[default]
    Hold,
    /// Approve and/or merge automatically once all checks and rules pass.
    Auto,
}

impl FinishMode {
    /// Canonical lowercase label matching configuration and Details metadata.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hold => "hold",
            Self::Auto => "auto",
        }
    }
}

impl fmt::Display for FinishMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Supported workflow skills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkflowKind {
    /// Review a teammate's PR (or optionally a bot update) until merged.
    Attack,
    /// Drive your own PR through feedback, checks, and merge.
    Defend,
    /// Review, approve, and merge a bot-authored package update.
    Fleche,
}

impl WorkflowKind {
    /// Role associated with this workflow.
    pub const fn role(self) -> Role {
        match self {
            Self::Attack => Role::Reviewer,
            Self::Defend => Role::Author,
            Self::Fleche => Role::Lander,
        }
    }

    /// Canonical ASCII CLI identifier (`attack`, `defend`, `fleche`).
    pub const fn id(self) -> &'static str {
        match self {
            Self::Attack => "attack",
            Self::Defend => "defend",
            Self::Fleche => "fleche",
        }
    }

    /// Human-readable control label (`Attack`, `Defend`, `Flèche`).
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Attack => "Attack",
            Self::Defend => "Defend",
            Self::Fleche => "Flèche",
        }
    }
}

impl fmt::Display for WorkflowKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

/// Lifecycle state of an agent question (`riposte ask`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionState {
    /// Waiting for a user answer.
    Open,
    /// Answered by the user and waiting for the agent to consume it.
    Answered,
    /// Closed by the agent once handled.
    Settled,
}

/// Single selectable option attached to a [`QuestionRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    /// Stable option identifier within the question revision.
    pub id: String,
    /// Concise option label.
    pub label: String,
    /// Optional explanation shown beneath the label.
    pub explanation: Option<String>,
    /// Whether this option is the agent's recommendation.
    pub recommended: bool,
}

/// User response recorded against a [`QuestionRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuestionAnswer {
    /// User chose one of the proposed options by stable ID.
    Option {
        /// Identifier of the chosen [`QuestionOption`].
        option_id: String,
    },
    /// User entered a custom reply.
    CustomReply {
        /// Sanitized user text.
        text: String,
    },
    /// User delegated the decision back to the agent.
    Delegated,
}

/// Versioned question raised by an agent calling the user in (`riposte ask`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionRecord {
    /// Opaque stable question identity.
    pub id: String,
    /// Monotonic revision scoped to the session; replacements bump this value.
    pub revision: u64,
    /// Local session identifier that raised this question.
    pub session_id: String,
    /// Pull request the question belongs to.
    pub pr_key: PrKey,
    /// Current question lifecycle state.
    pub state: QuestionState,
    /// Primary question prompt shown in the list and modal header.
    pub prompt: String,
    /// Optional multiline context explaining the trade-off.
    pub context: Option<String>,
    /// Ordered options (recommended option first).
    pub options: Vec<QuestionOption>,
    /// Optional note describing independent work the agent is continuing meanwhile.
    pub independent_work: Option<String>,
    /// Recorded answer once answered or settled.
    pub answer: Option<QuestionAnswer>,
    /// Explicit creation timestamp.
    pub created_at: Timestamp,
}

impl QuestionRecord {
    /// Returns `true` while the question still waits for a user reply.
    pub const fn is_open(&self) -> bool {
        matches!(self.state, QuestionState::Open)
    }

    /// Returns `true` when this question belongs to the given session and pull request.
    pub fn belongs_to(&self, session_id: &str, pr_key: &PrKey) -> bool {
        !clean_single_line(session_id).is_empty()
            && self.session_id == session_id
            && &self.pr_key == pr_key
    }

    /// Returns `true` only if this record is open, has a non-empty identity, and matches the exact
    /// decision target.
    pub fn can_accept_answer(&self, id: &str, revision: u64, session_id: &str) -> bool {
        self.is_open()
            && !clean_single_line(&self.id).is_empty()
            && !clean_single_line(&self.session_id).is_empty()
            && self.revision > 0
            && self.id == id
            && self.revision == revision
            && self.session_id == session_id
    }
}

/// Action an agent is pausing for under a commit-pinned hold (`riposte hold`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldActionKind {
    /// Merge the PR (`/defend`).
    Merge,
    /// Post an approval review without merging (`/attack`).
    Approve,
    /// Post an approval review and merge the PR in one go-ahead (`/fleche`).
    ApproveAndMerge,
}

impl HoldActionKind {
    /// Status phrase matching `docs/design.md#words-and-symbols`.
    pub fn status_sentence(self, provider: AgentProvider) -> String {
        let name = provider.display_name();
        match self {
            Self::Merge => format!("{name} asks to merge"),
            Self::Approve => format!("{name} asks to approve"),
            Self::ApproveAndMerge => format!("{name} asks to approve and merge"),
        }
    }
}

/// Git merge strategy planned for a merge hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeMethod {
    /// Standard merge commit.
    Merge,
    /// Squash and merge.
    Squash,
    /// Rebase and merge.
    Rebase,
}

impl MergeMethod {
    /// Canonical display order for repository merge strategies.
    pub const ALL: [Self; 3] = [Self::Squash, Self::Merge, Self::Rebase];

    /// Short display label for buttons and selectors.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Squash => "Squash",
            Self::Merge => "Merge",
            Self::Rebase => "Rebase",
        }
    }

    /// Plain-English verb phrase matching confirmation headings.
    pub const fn action_phrase(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Squash => "squash-merge",
            Self::Rebase => "rebase and merge",
        }
    }

    /// Exact `gh pr merge` strategy flag.
    pub const fn gh_flag(self) -> &'static str {
        match self {
            Self::Merge => "--merge",
            Self::Squash => "--squash",
            Self::Rebase => "--rebase",
        }
    }

    /// Plain-English action phrase for the merge target branch.
    pub fn describe(self, base_branch: &str) -> String {
        let clean_base = clean_single_line(base_branch);
        match self {
            Self::Merge => format!("Merge into {clean_base}"),
            Self::Squash => format!("Squash into {clean_base}"),
            Self::Rebase => format!("Rebase onto {clean_base}"),
        }
    }
}

/// Distinct merge portion of a hold plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergePlan {
    /// Merge method (`merge`, `squash`, or `rebase`).
    pub method: MergeMethod,
    /// Destination branch name.
    pub base_branch: String,
    /// Optional additional merge summary lines.
    pub summary: Option<String>,
}

/// Reason a hold became stale or superseded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StaleReason {
    /// A new commit landed on the pull request head.
    NewCommit {
        /// Latest observed full commit SHA, if known.
        latest_head_sha: Option<String>,
    },
    /// Review verdicts or approvals changed since the hold was prepared.
    ReviewsChanged,
    /// Required check states changed since the hold was prepared.
    ChecksChanged,
    /// The hold plan itself was replaced.
    PlanChanged,
    /// The linked agent session ended.
    SessionEnded,
}

impl StaleReason {
    /// Plain-English invalidation sentence matching `docs/design.md#words-and-symbols`.
    pub const fn sentence(&self) -> &'static str {
        match self {
            Self::NewCommit { .. } => "New commit. Nothing sent.",
            Self::ReviewsChanged => "Reviews changed. Nothing sent.",
            Self::ChecksChanged => "Checks changed. Nothing sent.",
            Self::PlanChanged => "Plan changed. Nothing sent.",
            Self::SessionEnded => "Session ended. Nothing sent.",
        }
    }
}

/// Lifecycle state of a [`HoldRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HoldState {
    /// Actively waiting for user confirmation or deferral.
    Open,
    /// User confirmed go-ahead for the exact pinned commit SHA.
    Approved,
    /// User selected Not yet, optionally attaching a note.
    Deferred {
        /// Optional user note explaining why not yet.
        note: Option<String>,
    },
    /// Hold was invalidated before execution.
    Stale {
        /// Specific reason the hold is no longer current.
        reason: StaleReason,
    },
    /// Hold ended because the PR merged/closed or the session vanished.
    Gone {
        /// Optional explanation.
        reason: Option<String>,
    },
}

/// Backend verification state for a specific hold revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HoldVerification {
    /// Fresh post-hold read matched head SHA and complete readiness evidence.
    Verified,
    /// Saved data has not yet caught up with this hold revision.
    CacheLag,
    /// Fresh evidence permanently invalidated this hold revision.
    Superseded {
        /// Reason this revision is terminal.
        reason: StaleReason,
    },
    /// Connectivity is unavailable so freshness cannot be established.
    Offline,
    /// Readiness evidence (checks or reviews) is incomplete.
    MissingEvidence,
}

impl HoldVerification {
    /// Returns `true` only when fresh verification permits accepting go-ahead.
    pub const fn can_confirm(&self) -> bool {
        matches!(self, Self::Verified)
    }

    /// Returns `true` when this revision is permanently superseded.
    pub const fn is_superseded(&self) -> bool {
        matches!(self, Self::Superseded { .. })
    }
}

/// Readiness evidence captured for the commit SHA pinned by a [`HoldRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HoldReadinessEvidence {
    /// Full head commit SHA this evidence applies to.
    pub head_sha: String,
    /// Plain-English summary of check status.
    pub checks_summary: String,
    /// Whether all required checks are passing (and no unstable checks are pending/failing).
    pub checks_passing: bool,
    /// Whether checks are still running with zero observed failures (permitted on approval-only holds).
    #[serde(default)]
    pub checks_pending: bool,
    /// Approving reviewers on this head (empty if none yet).
    pub approvers: Vec<String>,
    /// Number of unresolved review threads.
    pub unresolved_points: u32,
    /// Whether the PR is clean and mergeable (`Mergeability::Mergeable`).
    pub mergeable_clean: bool,
    /// Observed GitHub mergeability state retained through confirmation validation.
    #[serde(default)]
    pub mergeability: Option<Mergeability>,
}

impl HoldReadinessEvidence {
    /// Returns `true` when transitioning from `self` to `fresh` on an approval-only hold
    /// represents solely benign progress of previously pending checks (no commit, review,
    /// thread, or check-failure regressions).
    pub fn is_benign_approve_check_progress(&self, fresh: &Self) -> bool {
        self.checks_pending
            && self.head_sha == fresh.head_sha
            && self.approvers == fresh.approvers
            && self.unresolved_points == fresh.unresolved_points
            && (fresh.checks_passing || fresh.checks_pending)
            && !matches!(
                fresh.mergeability,
                Some(Mergeability::Conflicting | Mergeability::Unknown)
            )
            && (fresh.mergeability != Some(Mergeability::Unstable) || fresh.checks_pending)
    }
}

/// Versioned, commit-pinned go-ahead hold record (`riposte hold`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HoldRecord {
    /// Opaque stable hold identity.
    pub id: String,
    /// Monotonic revision scoped to the session; replacements bump this value.
    pub revision: u64,
    /// Local session identifier that registered this hold.
    pub session_id: String,
    /// Pull request being held.
    pub pr_key: PrKey,
    /// Full commit SHA this hold is pinned to.
    pub head_sha: String,
    /// Planned action (`Merge`, `Approve`, or `ApproveAndMerge`).
    pub action_kind: HoldActionKind,
    /// Exact proposed review lines for approval holds (kept distinct from `merge_plan`).
    pub review_lines: Vec<String>,
    /// Merge strategy and target branch for merge holds (kept distinct from `review_lines`).
    pub merge_plan: Option<MergePlan>,
    /// Optional plain-English impact summary (for example, deploy consequences).
    pub impact: Option<String>,
    /// Readiness evidence observed for `head_sha`.
    pub readiness_evidence: Option<HoldReadinessEvidence>,
    /// Current hold lifecycle state.
    pub state: HoldState,
    /// Backend verification state governing whether Go ahead may be accepted.
    pub verification: HoldVerification,
    /// Explicit timestamp when this hold revision was created.
    pub created_at: Timestamp,
    /// Last process heartbeat timestamp from `riposte hold`.
    pub heartbeat_at: Option<Timestamp>,
}

/// Validation error explaining why a [`HoldRecord`] cannot accept go-ahead confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HoldValidationError {
    /// Hold is not in the `Open` state.
    #[error("hold is not open")]
    NotOpen,
    /// Backend verification state does not permit confirmation.
    #[error("hold is not verified against fresh evidence")]
    NotVerified,
    /// Hold heartbeat is missing or at least 90 seconds old (expired wait).
    #[error("hold heartbeat expired")]
    Expired,
    /// Hold identifier, session identifier, or revision is empty or zero.
    #[error("hold identity (id, session_id, revision) is incomplete")]
    IncompleteIdentity,
    /// Supplied target identity does not match this hold record.
    #[error("hold target identity does not match displayed record")]
    IdentityMismatch,
    /// Head commit SHA is missing or not a full 40-character lowercase hexadecimal SHA.
    #[error("hold head SHA must be a 40-character lowercase hexadecimal commit SHA")]
    InvalidHeadSha,
    /// Expected head SHA does not match this hold's pinned commit SHA.
    #[error("hold head SHA does not match expected commit SHA")]
    HeadShaMismatch,
    /// Readiness evidence is absent.
    #[error("hold is missing readiness evidence")]
    MissingReadinessEvidence,
    /// Readiness evidence applies to a different or invalid commit SHA.
    #[error("readiness evidence head SHA does not match hold head SHA")]
    ReadinessEvidenceShaMismatch,
    /// Readiness evidence is incomplete or reports failing, conflicting, or unready state.
    #[error("readiness evidence is incomplete or not ready")]
    ReadinessNotSatisfied,
    /// Approval hold lacks any non-empty proposed review line.
    #[error("approval hold requires at least one non-empty review line")]
    MissingReviewLines,
    /// Merge hold lacks a merge plan with non-empty base branch and summary.
    #[error("merge hold requires a merge plan with non-empty base branch and summary")]
    IncompleteMergePlan,
}

impl HoldRecord {
    /// Returns `true` when the hold is currently open.
    pub const fn is_open(&self) -> bool {
        matches!(self.state, HoldState::Open)
    }

    /// Returns `true` when this hold belongs to the given session and pull request.
    pub fn belongs_to(&self, session_id: &str, pr_key: &PrKey) -> bool {
        !clean_single_line(session_id).is_empty()
            && self.session_id == session_id
            && &self.pr_key == pr_key
    }

    /// Validates whether this hold record may accept a go-ahead confirmation for the exact displayed
    /// identity, revision, session, and full 40-character lowercase hex commit SHA.
    ///
    /// # Errors
    /// Returns [`HoldValidationError`] if the hold is not open or verified, has an incomplete or
    /// mismatched identity, uses a malformed or mismatched SHA, lacks matching complete readiness
    /// evidence, or is missing required action-specific plan fields.
    pub fn validate_for_go(
        &self,
        expected_id: &str,
        expected_revision: u64,
        expected_session_id: &str,
        expected_head_sha: &str,
    ) -> Result<(), HoldValidationError> {
        if !self.is_open() {
            return Err(HoldValidationError::NotOpen);
        }
        if !self.verification.can_confirm() {
            return Err(HoldValidationError::NotVerified);
        }
        if clean_single_line(&self.id).is_empty()
            || clean_single_line(&self.session_id).is_empty()
            || self.revision == 0
        {
            return Err(HoldValidationError::IncompleteIdentity);
        }
        if self.id != expected_id
            || self.revision != expected_revision
            || self.session_id != expected_session_id
        {
            return Err(HoldValidationError::IdentityMismatch);
        }
        if !is_valid_full_sha(&self.head_sha) || !is_valid_full_sha(expected_head_sha) {
            return Err(HoldValidationError::InvalidHeadSha);
        }
        if self.head_sha != expected_head_sha {
            return Err(HoldValidationError::HeadShaMismatch);
        }

        let Some(ev) = &self.readiness_evidence else {
            return Err(HoldValidationError::MissingReadinessEvidence);
        };
        if !is_valid_full_sha(&ev.head_sha) || ev.head_sha != self.head_sha {
            return Err(HoldValidationError::ReadinessEvidenceShaMismatch);
        }
        let has_approver = ev
            .approvers
            .iter()
            .any(|approver| !clean_single_line(approver).is_empty());
        let approvals_ok = match self.action_kind {
            HoldActionKind::Merge => has_approver,
            HoldActionKind::Approve | HoldActionKind::ApproveAndMerge => true,
        };
        // Approving a PR does not merge it; the reviewer's own review threads may intentionally
        // remain open until resolved alongside the approval, protected/behind branches remain
        // approvable, and in-progress CI checks with zero failures do not block approval. Merge
        // and ApproveAndMerge holds still require passing checks, 0 open threads, and clean
        // mergeability (`Mergeability::Mergeable`).
        let checks_ok = match self.action_kind {
            HoldActionKind::Approve => ev.checks_passing || ev.checks_pending,
            HoldActionKind::Merge | HoldActionKind::ApproveAndMerge => {
                ev.checks_passing && !ev.checks_pending
            }
        };
        let unresolved_ok = match self.action_kind {
            HoldActionKind::Approve => true,
            HoldActionKind::Merge | HoldActionKind::ApproveAndMerge => ev.unresolved_points == 0,
        };
        let mergeability_ok = match self.action_kind {
            HoldActionKind::Approve => match ev.mergeability {
                Some(Mergeability::Blocked | Mergeability::Behind) => true,
                Some(Mergeability::Unstable) => ev.checks_pending,
                Some(Mergeability::Conflicting | Mergeability::Unknown) => false,
                Some(Mergeability::Mergeable) | None => ev.mergeable_clean,
            },
            HoldActionKind::Merge | HoldActionKind::ApproveAndMerge => {
                ev.mergeable_clean
                    && matches!(ev.mergeability, None | Some(Mergeability::Mergeable))
            }
        };
        if !checks_ok
            || !mergeability_ok
            || !unresolved_ok
            || clean_single_line(&ev.checks_summary).is_empty()
            || !approvals_ok
        {
            return Err(HoldValidationError::ReadinessNotSatisfied);
        }

        let has_review_lines = self
            .review_lines
            .iter()
            .any(|line| !clean_single_line(line).is_empty());
        let has_complete_merge_plan = self.merge_plan.as_ref().is_some_and(|plan| {
            !clean_single_line(&plan.base_branch).is_empty()
                && plan
                    .summary
                    .as_deref()
                    .is_some_and(|summary| !clean_single_line(summary).is_empty())
        });

        match self.action_kind {
            HoldActionKind::Approve => {
                if !has_review_lines {
                    return Err(HoldValidationError::MissingReviewLines);
                }
            }
            HoldActionKind::Merge => {
                if !has_complete_merge_plan {
                    return Err(HoldValidationError::IncompleteMergePlan);
                }
            }
            HoldActionKind::ApproveAndMerge => {
                if !has_review_lines {
                    return Err(HoldValidationError::MissingReviewLines);
                }
                if !has_complete_merge_plan {
                    return Err(HoldValidationError::IncompleteMergePlan);
                }
            }
        }

        Ok(())
    }

    /// Returns `true` when this hold's heartbeat is fresh relative to `now` (`[0, 90 s)`).
    pub fn is_heartbeat_fresh(&self, now: Timestamp) -> bool {
        is_heartbeat_fresh(self.heartbeat_at, now)
    }

    /// Validates [`HoldRecord::validate_for_go`] AND requires a fresh hold heartbeat (`< 90 s`)
    /// relative to `now`, failing closed on expired holds even if previously verified.
    ///
    /// # Errors
    /// Returns [`HoldValidationError::Expired`] when the hold heartbeat is missing or stale, or
    /// any error from [`HoldRecord::validate_for_go`].
    pub fn validate_for_go_at(
        &self,
        expected_id: &str,
        expected_revision: u64,
        expected_session_id: &str,
        expected_head_sha: &str,
        now: Timestamp,
    ) -> Result<(), HoldValidationError> {
        if !self.is_heartbeat_fresh(now) {
            return Err(HoldValidationError::Expired);
        }
        self.validate_for_go(
            expected_id,
            expected_revision,
            expected_session_id,
            expected_head_sha,
        )
    }

    /// Returns `true` only when [`HoldRecord::validate_for_go`] succeeds.
    pub fn can_accept_go(
        &self,
        expected_id: &str,
        expected_revision: u64,
        expected_session_id: &str,
        expected_head_sha: &str,
    ) -> bool {
        self.validate_for_go(
            expected_id,
            expected_revision,
            expected_session_id,
            expected_head_sha,
        )
        .is_ok()
    }
}

/// Native terminal prompt blocking an agent session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalPrompt {
    /// Agent is waiting for a terminal tool/command permission confirmation.
    Permission,
    /// Agent requires interactive authentication or sign-in.
    SignIn,
}

/// Active work summary reported by a busy coding agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentActivity {
    /// Reviewing a pull request (`{Agent} is reviewing`).
    Reviewing,
    /// Re-checking pushed fixes (`{Agent} is checking fixes`).
    CheckingFixes,
    /// Fixing review points (`{Agent} is fixing N point(s)`).
    FixingPoints {
        /// Number of points being addressed.
        count: u32,
    },
    /// Generic active work (`{Agent} is working`).
    Working,
    /// Provider-supplied activity phrase (sanitized before display).
    Custom {
        /// Raw or cleaned verb phrase.
        text: String,
    },
}

impl AgentActivity {
    /// Formats the plain-English active sentence matching `docs/design.md#words-and-symbols`.
    pub fn status_sentence(&self, provider: AgentProvider) -> String {
        let name = provider.display_name();
        match self {
            Self::Reviewing => format!("{name} is reviewing"),
            Self::CheckingFixes => format!("{name} is checking fixes"),
            Self::FixingPoints { count: 1 } => format!("{name} is fixing 1 point"),
            Self::FixingPoints { count } => format!("{name} is fixing {count} points"),
            Self::Working => format!("{name} is working"),
            Self::Custom { text } => {
                let cleaned = clean_single_line(text);
                if cleaned.is_empty() {
                    format!("{name} is working")
                } else if cleaned.starts_with("is ") {
                    format!("{name} {cleaned}")
                } else {
                    format!("{name} is {cleaned}")
                }
            }
        }
    }
}

/// Observed state of a coding agent session linked to a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSessionState {
    /// Coding agent running this session.
    pub provider: AgentProvider,
    /// Stable local session identifier.
    pub session_id: String,
    /// Linked pull request identifier.
    pub pr_key: PrKey,
    /// Role the session is executing.
    pub role: Role,
    /// Effective finish mode (`hold` or `auto`).
    pub finish_mode: FinishMode,
    /// Non-idle work summary if the agent is actively busy.
    pub activity: Option<AgentActivity>,
    /// Most recent process heartbeat timestamp from `riposte watch` / `riposte hold`.
    pub heartbeat_at: Option<Timestamp>,
    /// Whether the session is actively running `riposte watch`.
    pub watching: bool,
    /// Native terminal permission or sign-in prompt if currently blocked.
    pub terminal_prompt: Option<TerminalPrompt>,
    /// Explicit flag indicating the session exited or was stopped.
    pub stopped: bool,
    /// `true` ONLY when an unexpected exit was confirmed by live provider or Rex evidence.
    #[serde(default)]
    pub unexpectedly_stopped: bool,
    /// Open (or latest) question associated with this session.
    pub open_question: Option<QuestionRecord>,
    /// Open (or latest) commit-pinned hold associated with this session.
    pub open_hold: Option<HoldRecord>,
    /// Explicit timestamp when the current session state began.
    pub state_changed_at: Timestamp,
}

/// Resolved high-level signal produced by [`resolve_session_signal`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionSignal {
    /// Agent is blocked on a terminal permission prompt (highest priority).
    PermissionRequired {
        /// Provider requesting permission.
        provider: AgentProvider,
        /// Timestamp when the prompt started.
        since: Timestamp,
    },
    /// Agent is blocked on sign-in.
    SignInRequired {
        /// Provider needing authentication.
        provider: AgentProvider,
        /// Timestamp when the prompt started.
        since: Timestamp,
    },
    /// Agent has an open question waiting for user judgement.
    Question {
        /// Provider asking the question.
        provider: AgentProvider,
        /// Cleaned question prompt.
        prompt: String,
        /// Timestamp when the question was created.
        since: Timestamp,
    },
    /// Agent holds for explicit user go-ahead with a fresh heartbeat.
    Hold {
        /// Provider holding for confirmation.
        provider: AgentProvider,
        /// Planned hold action kind.
        action_kind: HoldActionKind,
        /// Timestamp when the hold was created.
        since: Timestamp,
    },
    /// Agent is actively working on the pull request.
    Active {
        /// Provider doing the work.
        provider: AgentProvider,
        /// Activity description.
        activity: AgentActivity,
        /// Timestamp when the active phase began.
        since: Timestamp,
    },
    /// Agent is quietly watching for news with a fresh heartbeat.
    Watching {
        /// Provider watching the PR.
        provider: AgentProvider,
        /// Timestamp when watching began.
        since: Timestamp,
    },
    /// Linked session has no fresh wait or work evidence, but no unexpected exit was confirmed.
    Unconfirmed {
        /// Provider whose activity is currently unconfirmed.
        provider: AgentProvider,
        /// Timestamp of the last observed activity or heartbeat.
        since: Timestamp,
    },
    /// Linked session is confirmed to have exited unexpectedly.
    Stopped {
        /// Provider whose session stopped.
        provider: AgentProvider,
        /// Timestamp when the session stopped or last beat.
        since: Timestamp,
    },
}

impl SessionSignal {
    /// Returns `true` if this signal requires user attention (`Needs you`).
    pub const fn needs_user(&self) -> bool {
        matches!(
            self,
            Self::PermissionRequired { .. }
                | Self::SignInRequired { .. }
                | Self::Question { .. }
                | Self::Hold { .. }
                | Self::Stopped { .. }
        )
    }

    /// Timestamp when this signal began waiting.
    pub const fn since(&self) -> Timestamp {
        match self {
            Self::PermissionRequired { since, .. }
            | Self::SignInRequired { since, .. }
            | Self::Question { since, .. }
            | Self::Hold { since, .. }
            | Self::Active { since, .. }
            | Self::Watching { since, .. }
            | Self::Unconfirmed { since, .. }
            | Self::Stopped { since, .. } => *since,
        }
    }

    /// Provider associated with this signal.
    pub const fn provider(&self) -> AgentProvider {
        match self {
            Self::PermissionRequired { provider, .. }
            | Self::SignInRequired { provider, .. }
            | Self::Question { provider, .. }
            | Self::Hold { provider, .. }
            | Self::Active { provider, .. }
            | Self::Watching { provider, .. }
            | Self::Unconfirmed { provider, .. }
            | Self::Stopped { provider, .. } => *provider,
        }
    }

    /// Priority rank (lower number = higher precedence) used if multiple sessions link to one PR.
    pub const fn priority_rank(&self) -> u8 {
        match self {
            Self::Stopped { .. } => 0,
            Self::PermissionRequired { .. } => 1,
            Self::SignInRequired { .. } => 2,
            Self::Question { .. } => 3,
            Self::Hold { .. } => 4,
            Self::Watching { .. } => 5,
            Self::Active { .. } => 6,
            Self::Unconfirmed { .. } => 7,
        }
    }

    /// Formats the plain-English status sentence matching `docs/design.md#words-and-symbols`.
    pub fn status_sentence(&self) -> String {
        match self {
            Self::PermissionRequired { provider, .. } => {
                format!("{} asks for permission", provider.display_name())
            }
            Self::SignInRequired { provider, .. } => {
                format!("{} needs sign-in", provider.display_name())
            }
            Self::Question {
                provider, prompt, ..
            } => {
                let cleaned = clean_single_line(prompt);
                if cleaned.is_empty() {
                    format!("{} asks", provider.display_name())
                } else {
                    format!("{} asks \u{2014} {cleaned}", provider.display_name())
                }
            }
            Self::Hold {
                provider,
                action_kind,
                ..
            } => action_kind.status_sentence(*provider),
            Self::Active {
                provider, activity, ..
            } => activity.status_sentence(*provider),
            Self::Watching { provider, .. } => format!("{} is watching", provider.display_name()),
            Self::Unconfirmed { provider, .. } => {
                format!("{} activity unknown", provider.display_name())
            }
            Self::Stopped { provider, .. } => format!("{} stopped", provider.display_name()),
        }
    }
}

/// Returns `true` if `heartbeat_at` is present and its precise elapsed duration relative to `now`
/// falls within `[0, 90s)` (rejecting missing, future, and `>= 90s` stale heartbeats).
pub fn is_heartbeat_fresh(heartbeat_at: Option<Timestamp>, now: Timestamp) -> bool {
    let Some(beat) = heartbeat_at else {
        return false;
    };
    let elapsed = now.duration_since(beat);
    elapsed >= SignedDuration::ZERO
        && elapsed < SignedDuration::from_secs(HEARTBEAT_STALE_AFTER_SECS)
}

/// Returns `true` if `evidence_at` is present and its precise elapsed duration relative to `now`
/// falls within `[0, 15m)` (rejecting missing, future, and `>= 15m` silent activity).
pub fn is_activity_fresh(evidence_at: Option<Timestamp>, now: Timestamp) -> bool {
    let Some(beat) = evidence_at else {
        return false;
    };
    let elapsed = now.duration_since(beat);
    elapsed >= SignedDuration::ZERO && elapsed < SignedDuration::from_secs(ACTIVE_STALE_AFTER_SECS)
}

/// Resolves a linked [`AgentSessionState`] into a single [`SessionSignal`].
///
/// Precedence follows `docs/architecture.md#agent-state-resolution-rules`:
/// `confirmed unexpected stop > permission > sign-in > ask > hold (fresh < 90s) > watch (fresh < 90s) > active (fresh < 15m) > unconfirmed`.
pub fn resolve_session_signal(session: &AgentSessionState, now: Timestamp) -> SessionSignal {
    if session.unexpectedly_stopped {
        return SessionSignal::Stopped {
            provider: session.provider,
            since: session.heartbeat_at.unwrap_or(session.state_changed_at),
        };
    }

    if let Some(prompt) = session.terminal_prompt {
        return match prompt {
            TerminalPrompt::Permission => SessionSignal::PermissionRequired {
                provider: session.provider,
                since: session.state_changed_at,
            },
            TerminalPrompt::SignIn => SessionSignal::SignInRequired {
                provider: session.provider,
                since: session.state_changed_at,
            },
        };
    }

    if let Some(question) = &session.open_question
        && question.is_open()
        && question.belongs_to(&session.session_id, &session.pr_key)
    {
        return SessionSignal::Question {
            provider: session.provider,
            prompt: clean_single_line(&question.prompt),
            since: question.created_at,
        };
    }

    let has_open_hold = session
        .open_hold
        .as_ref()
        .is_some_and(|h| h.is_open() && h.belongs_to(&session.session_id, &session.pr_key));

    if has_open_hold
        && let Some(hold) = &session.open_hold
        && !session.stopped
        && is_heartbeat_fresh(hold.heartbeat_at, now)
    {
        return SessionSignal::Hold {
            provider: session.provider,
            action_kind: hold.action_kind,
            since: hold.created_at,
        };
    }

    if !session.stopped && session.watching && is_heartbeat_fresh(session.heartbeat_at, now) {
        return SessionSignal::Watching {
            provider: session.provider,
            since: session.state_changed_at,
        };
    }

    if !session.stopped
        && !has_open_hold
        && !session.watching
        && let Some(activity) = &session.activity
    {
        let evidence_ts = session.heartbeat_at.or(Some(session.state_changed_at));
        if is_activity_fresh(evidence_ts, now) {
            let sanitized_activity = match activity {
                AgentActivity::Custom { text } => AgentActivity::Custom {
                    text: clean_single_line(text),
                },
                other => other.clone(),
            };
            return SessionSignal::Active {
                provider: session.provider,
                activity: sanitized_activity,
                since: session.state_changed_at,
            };
        }
    }

    SessionSignal::Unconfirmed {
        provider: session.provider,
        since: session.heartbeat_at.unwrap_or(session.state_changed_at),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(seconds: i64) -> Timestamp {
        Timestamp::from_second(seconds).expect("valid test timestamp")
    }

    fn pr_key() -> PrKey {
        PrKey::parse("acme/web-app#95").expect("valid test PrKey")
    }

    fn base_session(now: Timestamp) -> AgentSessionState {
        AgentSessionState {
            provider: AgentProvider::Claude,
            session_id: "sess-1".to_owned(),
            pr_key: pr_key(),
            role: Role::Author,
            finish_mode: FinishMode::Hold,
            activity: None,
            heartbeat_at: Some(now),
            watching: false,
            terminal_prompt: None,
            stopped: false,
            unexpectedly_stopped: false,
            open_question: None,
            open_hold: None,
            state_changed_at: now,
        }
    }

    fn sample_hold(now: Timestamp, action_kind: HoldActionKind) -> HoldRecord {
        HoldRecord {
            id: "hold-1".to_owned(),
            revision: 2,
            session_id: "sess-1".to_owned(),
            pr_key: pr_key(),
            head_sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
            action_kind,
            review_lines: vec!["Checked the release notes and the lockfile.".to_owned()],
            merge_plan: Some(MergePlan {
                method: MergeMethod::Squash,
                base_branch: "main".to_owned(),
                summary: Some("Squash commit with release note summary.".to_owned()),
            }),
            impact: Some("Deploys web-app after merge".to_owned()),
            readiness_evidence: Some(HoldReadinessEvidence {
                head_sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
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
            created_at: ts(now.as_second() - 300),
            heartbeat_at: Some(now),
        }
    }

    fn sample_question(now: Timestamp) -> QuestionRecord {
        QuestionRecord {
            id: "q-1".to_owned(),
            revision: 1,
            session_id: "sess-1".to_owned(),
            pr_key: pr_key(),
            state: QuestionState::Open,
            prompt: "Include archives?".to_owned(),
            context: Some("Mina expects archived items.".to_owned()),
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
            created_at: ts(now.as_second() - 120),
        }
    }

    #[test]
    fn provider_catalog_matches_canonical_picker_order_and_ids() {
        let rows: Vec<(&str, &str, &str)> = AgentProvider::ALL
            .iter()
            .map(|p| (p.display_name(), p.id(), p.binary_name()))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("Claude", "claude", "claude"),
                ("Antigravity", "antigravity", "agy"),
                ("Codex", "codex", "codex"),
                ("Grok", "grok", "grok"),
            ]
        );
        for provider in AgentProvider::ALL {
            assert_eq!(
                AgentProvider::from_str(provider.id()).expect("known provider ID"),
                provider
            );
        }
        assert!(AgentProvider::from_str("unknown").is_err());
    }

    #[test]
    fn session_signal_priority_matches_spec_order() {
        let now = ts(1_766_300_000);
        let mut session = base_session(now);
        session.provider = AgentProvider::Antigravity;
        session.watching = true;
        session.activity = Some(AgentActivity::FixingPoints { count: 2 });
        session.open_hold = Some(sample_hold(now, HoldActionKind::Merge));
        session.open_question = Some(sample_question(now));
        session.terminal_prompt = Some(TerminalPrompt::Permission);

        // 1. Permission beats everything.
        let sig = resolve_session_signal(&session, now);
        assert_eq!(sig.status_sentence(), "Antigravity asks for permission");
        assert!(sig.needs_user());

        // 2. Sign-in beats ask/hold/active/watch.
        session.terminal_prompt = Some(TerminalPrompt::SignIn);
        assert_eq!(
            resolve_session_signal(&session, now).status_sentence(),
            "Antigravity needs sign-in"
        );

        // 3. Open question beats hold/active/watch.
        session.terminal_prompt = None;
        assert_eq!(
            resolve_session_signal(&session, now).status_sentence(),
            "Antigravity asks \u{2014} Include archives?"
        );

        // 4. Fresh hold beats active/watch.
        session.open_question = None;
        assert_eq!(
            resolve_session_signal(&session, now).status_sentence(),
            "Antigravity asks to merge"
        );

        // 5. Fresh watch beats active work.
        session.open_hold = None;
        let watching = resolve_session_signal(&session, now);
        assert_eq!(watching.status_sentence(), "Antigravity is watching");
        assert!(!watching.needs_user());

        // 6. Active work beats unconfirmed.
        session.watching = false;
        let active = resolve_session_signal(&session, now);
        assert_eq!(active.status_sentence(), "Antigravity is fixing 2 points");
        assert!(!active.needs_user());

        // 7. Missing activity without confirmed exit becomes unconfirmed (NOT stopped).
        session.activity = None;
        let unconfirmed = resolve_session_signal(&session, now);
        assert_eq!(
            unconfirmed.status_sentence(),
            "Antigravity activity unknown"
        );
        assert!(!unconfirmed.needs_user());

        // 8. Confirmed unexpected exit overrides even active prompts and holds.
        session.terminal_prompt = Some(TerminalPrompt::Permission);
        session.unexpectedly_stopped = true;
        session.stopped = true;
        let stopped = resolve_session_signal(&session, now);
        assert_eq!(stopped.status_sentence(), "Antigravity stopped");
        assert!(stopped.needs_user());
    }

    #[test]
    fn heartbeat_freshness_boundary_is_strictly_less_than_90_seconds() {
        let now = ts(1_766_300_000);
        let mut session = base_session(now);
        session.provider = AgentProvider::Grok;
        session.watching = true;

        // 89 seconds old -> fresh watch.
        session.heartbeat_at = Some(ts(now.as_second() - 89));
        assert_eq!(
            resolve_session_signal(&session, now).status_sentence(),
            "Grok is watching"
        );

        // 90 seconds old -> expired wait becomes unconfirmed (never falsely stopped).
        session.heartbeat_at = Some(ts(now.as_second() - 90));
        assert_eq!(
            resolve_session_signal(&session, now).status_sentence(),
            "Grok activity unknown"
        );
        assert!(!resolve_session_signal(&session, now).needs_user());

        // Stale hold heartbeat also expires into unconfirmed and fails closed in validate_for_go_at.
        session.watching = false;
        let mut hold = sample_hold(now, HoldActionKind::ApproveAndMerge);
        hold.heartbeat_at = Some(ts(now.as_second() - 90));
        assert_eq!(
            hold.validate_for_go_at(
                "hold-1",
                2,
                "sess-1",
                "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10",
                now
            ),
            Err(HoldValidationError::Expired)
        );
        session.open_hold = Some(hold);
        assert_eq!(
            resolve_session_signal(&session, now).status_sentence(),
            "Grok activity unknown"
        );

        // Active work remains fresh for < 15m and turns unconfirmed at exactly 15m.
        session.open_hold = None;
        session.activity = Some(AgentActivity::Working);
        session.heartbeat_at = Some(ts(now.as_second() - (ACTIVE_STALE_AFTER_SECS - 1)));
        assert_eq!(
            resolve_session_signal(&session, now).status_sentence(),
            "Grok is working"
        );
        session.heartbeat_at = Some(ts(now.as_second() - ACTIVE_STALE_AFTER_SECS));
        assert_eq!(
            resolve_session_signal(&session, now).status_sentence(),
            "Grok activity unknown"
        );

        // Hold without its own heartbeat must NOT inherit a fresh watch heartbeat.
        session.watching = true;
        session.heartbeat_at = Some(now);
        let mut hold_no_beat = sample_hold(now, HoldActionKind::Merge);
        hold_no_beat.heartbeat_at = None;
        session.open_hold = Some(hold_no_beat);
        assert_eq!(
            resolve_session_signal(&session, now).status_sentence(),
            "Grok is watching"
        );

        // Future heartbeats and activity timestamps are rejected.
        let future = Some(Timestamp::new(now.as_second() + 1, 0).expect("valid ts"));
        assert!(!is_heartbeat_fresh(future, now));
        assert!(!is_activity_fresh(future, now));

        // Sub-second precision: 89.5 seconds elapsed across a second boundary stays fresh;
        // exact 90.0 seconds is stale.
        let beat_subsec = Timestamp::new(1_766_300_100, 700_000_000).expect("valid ts");
        let now_89_5s = Timestamp::new(1_766_300_190, 200_000_000).expect("valid ts");
        let now_90_0s = Timestamp::new(1_766_300_190, 700_000_000).expect("valid ts");
        assert!(is_heartbeat_fresh(Some(beat_subsec), now_89_5s));
        assert!(!is_heartbeat_fresh(Some(beat_subsec), now_90_0s));
    }

    #[test]
    fn hold_and_question_decision_identity_guards_reject_stale_or_unverified() {
        let now = ts(1_766_300_000);
        let mut hold = sample_hold(now, HoldActionKind::ApproveAndMerge);
        assert_eq!(
            hold.action_kind.status_sentence(AgentProvider::Grok),
            "Grok asks to approve and merge"
        );
        assert!(hold.can_accept_go(
            "hold-1",
            2,
            "sess-1",
            "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10"
        ));
        assert!(!hold.can_accept_go(
            "hold-1",
            1,
            "sess-1",
            "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10"
        ));
        assert!(!hold.can_accept_go("hold-1", 2, "sess-1", "deadbeef"));

        for unverified in [
            HoldVerification::CacheLag,
            HoldVerification::Superseded {
                reason: StaleReason::ReviewsChanged,
            },
            HoldVerification::Offline,
            HoldVerification::MissingEvidence,
        ] {
            hold.verification = unverified;
            assert!(!hold.can_accept_go(
                "hold-1",
                2,
                "sess-1",
                "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10"
            ));
        }

        let mut question = sample_question(now);
        assert!(question.can_accept_answer("q-1", 1, "sess-1"));
        assert!(!question.can_accept_answer("q-1", 2, "sess-1"));
        question.state = QuestionState::Settled;
        assert!(!question.can_accept_answer("q-1", 1, "sess-1"));
    }

    #[test]
    fn agent_records_round_trip_through_json() {
        let now = ts(1_766_300_000);
        let mut session = base_session(now);
        session.open_question = Some(sample_question(now));
        session.open_hold = Some(sample_hold(now, HoldActionKind::Approve));

        let json = serde_json::to_string(&session).expect("serialize AgentSessionState");
        let parsed: AgentSessionState =
            serde_json::from_str(&json).expect("deserialize AgentSessionState");
        assert_eq!(parsed, session);
    }

    #[test]
    fn activity_merge_method_stale_reason_and_workflow_labels_match_design() {
        assert_eq!(
            AgentActivity::Reviewing.status_sentence(AgentProvider::Claude),
            "Claude is reviewing"
        );
        assert_eq!(
            AgentActivity::CheckingFixes.status_sentence(AgentProvider::Codex),
            "Codex is checking fixes"
        );
        assert_eq!(
            AgentActivity::FixingPoints { count: 1 }.status_sentence(AgentProvider::Antigravity),
            "Antigravity is fixing 1 point"
        );
        assert_eq!(
            AgentActivity::Working.status_sentence(AgentProvider::Grok),
            "Grok is working"
        );
        assert_eq!(
            AgentActivity::Custom {
                text: "  \x1b[31mrebasing\x1b[0m  ".to_owned()
            }
            .status_sentence(AgentProvider::Claude),
            "Claude is rebasing"
        );
        assert_eq!(
            AgentActivity::Custom {
                text: "is running tests".to_owned()
            }
            .status_sentence(AgentProvider::Codex),
            "Codex is running tests"
        );
        assert_eq!(
            AgentActivity::Custom {
                text: String::new()
            }
            .status_sentence(AgentProvider::Grok),
            "Grok is working"
        );

        assert_eq!(MergeMethod::Merge.describe("main"), "Merge into main");
        assert_eq!(MergeMethod::Squash.describe("main"), "Squash into main");
        assert_eq!(MergeMethod::Rebase.describe("main"), "Rebase onto main");

        assert_eq!(
            StaleReason::NewCommit {
                latest_head_sha: None
            }
            .sentence(),
            "New commit. Nothing sent."
        );
        assert_eq!(
            StaleReason::ReviewsChanged.sentence(),
            "Reviews changed. Nothing sent."
        );
        assert_eq!(
            StaleReason::ChecksChanged.sentence(),
            "Checks changed. Nothing sent."
        );
        assert_eq!(
            StaleReason::PlanChanged.sentence(),
            "Plan changed. Nothing sent."
        );
        assert_eq!(
            StaleReason::SessionEnded.sentence(),
            "Session ended. Nothing sent."
        );

        assert_eq!(WorkflowKind::Attack.role(), Role::Reviewer);
        assert_eq!(WorkflowKind::Defend.role(), Role::Author);
        assert_eq!(WorkflowKind::Fleche.role(), Role::Lander);
        assert_eq!(WorkflowKind::Fleche.display_name(), "Flèche");
        assert_eq!(WorkflowKind::Fleche.id(), "fleche");
        assert_eq!(FinishMode::default(), FinishMode::Hold);
    }

    #[test]
    fn hold_validation_rejects_short_sha_missing_evidence_and_bad_identity() {
        let now = ts(1_766_300_000);
        let full_sha = "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10";
        let other_sha = "628df8714c30bd291a2b315ddbe87dd5a2a3b841";

        // 1. Short or malformed SHA ("deadbeef", uppercase hex) is rejected even when matching.
        assert!(is_valid_full_sha(full_sha));
        assert!(!is_valid_full_sha("deadbeef"));
        assert!(!is_valid_full_sha(
            "3F9C2AB49786ADC0A21B56C0A556EA2193EB5D10"
        ));
        let mut short_sha_hold = sample_hold(now, HoldActionKind::Merge);
        short_sha_hold.head_sha = "deadbeef".to_owned();
        if let Some(ev) = &mut short_sha_hold.readiness_evidence {
            ev.head_sha = "deadbeef".to_owned();
        }
        assert_eq!(
            short_sha_hold.validate_for_go("hold-1", 2, "sess-1", "deadbeef"),
            Err(HoldValidationError::InvalidHeadSha)
        );
        assert!(!short_sha_hold.can_accept_go("hold-1", 2, "sess-1", "deadbeef"));

        // 2. Missing readiness evidence is rejected.
        let mut no_evidence = sample_hold(now, HoldActionKind::Merge);
        no_evidence.readiness_evidence = None;
        assert_eq!(
            no_evidence.validate_for_go("hold-1", 2, "sess-1", full_sha),
            Err(HoldValidationError::MissingReadinessEvidence)
        );
        assert!(!no_evidence.can_accept_go("hold-1", 2, "sess-1", full_sha));

        // 3. Mismatched readiness evidence SHA is rejected.
        let mut mismatched_ev = sample_hold(now, HoldActionKind::Merge);
        if let Some(ev) = &mut mismatched_ev.readiness_evidence {
            ev.head_sha = other_sha.to_owned();
        }
        assert_eq!(
            mismatched_ev.validate_for_go("hold-1", 2, "sess-1", full_sha),
            Err(HoldValidationError::ReadinessEvidenceShaMismatch)
        );

        // 4. Incomplete or failing readiness evidence is rejected.
        let mut failing_checks = sample_hold(now, HoldActionKind::Merge);
        if let Some(ev) = &mut failing_checks.readiness_evidence {
            ev.checks_passing = false;
        }
        assert_eq!(
            failing_checks.validate_for_go("hold-1", 2, "sess-1", full_sha),
            Err(HoldValidationError::ReadinessNotSatisfied)
        );

        let mut unmergeable = sample_hold(now, HoldActionKind::Merge);
        if let Some(ev) = &mut unmergeable.readiness_evidence {
            ev.mergeable_clean = false;
        }
        assert_eq!(
            unmergeable.validate_for_go("hold-1", 2, "sess-1", full_sha),
            Err(HoldValidationError::ReadinessNotSatisfied)
        );

        let mut unresolved = sample_hold(now, HoldActionKind::Merge);
        if let Some(ev) = &mut unresolved.readiness_evidence {
            ev.unresolved_points = 1;
        }
        assert_eq!(
            unresolved.validate_for_go("hold-1", 2, "sess-1", full_sha),
            Err(HoldValidationError::ReadinessNotSatisfied)
        );

        let mut no_approver_merge = sample_hold(now, HoldActionKind::Merge);
        if let Some(ev) = &mut no_approver_merge.readiness_evidence {
            ev.approvers.clear();
        }
        assert_eq!(
            no_approver_merge.validate_for_go("hold-1", 2, "sess-1", full_sha),
            Err(HoldValidationError::ReadinessNotSatisfied)
        );

        // 5. Empty id, empty session_id, or zero revision is rejected.
        let mut empty_id = sample_hold(now, HoldActionKind::Merge);
        empty_id.id = String::new();
        assert_eq!(
            empty_id.validate_for_go("", 2, "sess-1", full_sha),
            Err(HoldValidationError::IncompleteIdentity)
        );

        let mut empty_session = sample_hold(now, HoldActionKind::Merge);
        empty_session.session_id = "   ".to_owned();
        assert_eq!(
            empty_session.validate_for_go("hold-1", 2, "   ", full_sha),
            Err(HoldValidationError::IncompleteIdentity)
        );

        let mut zero_rev = sample_hold(now, HoldActionKind::Merge);
        zero_rev.revision = 0;
        assert_eq!(
            zero_rev.validate_for_go("hold-1", 0, "sess-1", full_sha),
            Err(HoldValidationError::IncompleteIdentity)
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn hold_validation_enforces_action_specific_plan_completeness() {
        let now = ts(1_766_300_000);
        let full_sha = "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10";

        // Approve and ApproveAndMerge do not require prior approvers (user is approving now).
        let mut approve_no_prior = sample_hold(now, HoldActionKind::Approve);
        approve_no_prior.merge_plan = None;
        if let Some(ev) = &mut approve_no_prior.readiness_evidence {
            ev.approvers.clear();
        }
        assert!(approve_no_prior.can_accept_go("hold-1", 2, "sess-1", full_sha));

        // Approve allows pre-existing unresolved threads (the reviewer often resolves their own
        // threads alongside posting approval), whereas Merge and ApproveAndMerge reject them.
        let mut approve_with_open_threads = sample_hold(now, HoldActionKind::Approve);
        approve_with_open_threads.merge_plan = None;
        if let Some(ev) = &mut approve_with_open_threads.readiness_evidence {
            ev.approvers.clear();
            ev.unresolved_points = 2;
        }
        assert!(approve_with_open_threads.can_accept_go("hold-1", 2, "sess-1", full_sha));

        let mut fleche_with_open_threads = sample_hold(now, HoldActionKind::ApproveAndMerge);
        if let Some(ev) = &mut fleche_with_open_threads.readiness_evidence {
            ev.approvers.clear();
            ev.unresolved_points = 2;
        }
        assert_eq!(
            fleche_with_open_threads.validate_for_go("hold-1", 2, "sess-1", full_sha),
            Err(HoldValidationError::ReadinessNotSatisfied)
        );

        let mut fleche_no_prior = sample_hold(now, HoldActionKind::ApproveAndMerge);
        if let Some(ev) = &mut fleche_no_prior.readiness_evidence {
            ev.approvers.clear();
        }
        assert!(fleche_no_prior.can_accept_go("hold-1", 2, "sess-1", full_sha));

        // Truthful non-clean mergeability evidence: Approve accepts Blocked/Behind (even with
        // mergeable_clean = false) and rejects Conflicting/Unstable/Unknown; Merge and
        // ApproveAndMerge reject every non-Mergeable state.
        for state in [Mergeability::Blocked, Mergeability::Behind] {
            let mut app_hold = sample_hold(now, HoldActionKind::Approve);
            app_hold.merge_plan = None;
            if let Some(ev) = &mut app_hold.readiness_evidence {
                ev.mergeable_clean = false;
                ev.mergeability = Some(state);
            }
            assert!(app_hold.can_accept_go("hold-1", 2, "sess-1", full_sha));

            for merge_kind in [HoldActionKind::Merge, HoldActionKind::ApproveAndMerge] {
                let mut m_hold = sample_hold(now, merge_kind);
                if let Some(ev) = &mut m_hold.readiness_evidence {
                    ev.mergeable_clean = true;
                    ev.mergeability = Some(state);
                }
                assert_eq!(
                    m_hold.validate_for_go("hold-1", 2, "sess-1", full_sha),
                    Err(HoldValidationError::ReadinessNotSatisfied)
                );
            }
        }
        for bad_state in [
            Mergeability::Conflicting,
            Mergeability::Unstable,
            Mergeability::Unknown,
        ] {
            for kind in [
                HoldActionKind::Approve,
                HoldActionKind::Merge,
                HoldActionKind::ApproveAndMerge,
            ] {
                let mut h = sample_hold(now, kind);
                if let Some(ev) = &mut h.readiness_evidence {
                    ev.mergeable_clean = false;
                    ev.mergeability = Some(bad_state);
                }
                assert_eq!(
                    h.validate_for_go("hold-1", 2, "sess-1", full_sha),
                    Err(HoldValidationError::ReadinessNotSatisfied)
                );
            }
        }

        // Empty or escape-only review lines rejected on Approve and ApproveAndMerge.
        for kind in [HoldActionKind::Approve, HoldActionKind::ApproveAndMerge] {
            let mut empty_review = sample_hold(now, kind);
            empty_review.review_lines = vec!["\x1b[31m   \x1b[0m".to_owned()];
            assert_eq!(
                empty_review.validate_for_go("hold-1", 2, "sess-1", full_sha),
                Err(HoldValidationError::MissingReviewLines)
            );
            assert!(!empty_review.can_accept_go("hold-1", 2, "sess-1", full_sha));
        }

        // Missing or incomplete merge plan rejected on Merge and ApproveAndMerge.
        for kind in [HoldActionKind::Merge, HoldActionKind::ApproveAndMerge] {
            let mut no_plan = sample_hold(now, kind);
            no_plan.merge_plan = None;
            assert_eq!(
                no_plan.validate_for_go("hold-1", 2, "sess-1", full_sha),
                Err(HoldValidationError::IncompleteMergePlan)
            );

            let mut missing_summary = sample_hold(now, kind);
            if let Some(plan) = &mut missing_summary.merge_plan {
                plan.summary = None;
            }
            assert_eq!(
                missing_summary.validate_for_go("hold-1", 2, "sess-1", full_sha),
                Err(HoldValidationError::IncompleteMergePlan)
            );

            let mut blank_base = sample_hold(now, kind);
            if let Some(plan) = &mut blank_base.merge_plan {
                plan.base_branch = "  \x1b[2J  ".to_owned();
            }
            assert_eq!(
                blank_base.validate_for_go("hold-1", 2, "sess-1", full_sha),
                Err(HoldValidationError::IncompleteMergePlan)
            );
        }
    }

    #[test]
    fn session_signal_status_sentence_sanitizes_direct_and_deserialized_questions() {
        let now = ts(1_766_300_000);
        let hostile_prompt = "\x1b[2J\u{202E}Include \x1b]0;spoof\x07archives?\u{202C}\x1b[0m";

        // Directly constructed SessionSignal::Question.
        let direct = SessionSignal::Question {
            provider: AgentProvider::Antigravity,
            prompt: hostile_prompt.to_owned(),
            since: now,
        };
        assert_eq!(
            direct.status_sentence(),
            "Antigravity asks \u{2014} Include archives?"
        );

        // Deserialized via serde JSON.
        let json = serde_json::to_string(&direct).expect("serialize SessionSignal");
        let deserialized: SessionSignal =
            serde_json::from_str(&json).expect("deserialize SessionSignal");
        let rendered = deserialized.status_sentence();
        assert_eq!(rendered, "Antigravity asks \u{2014} Include archives?");
        assert!(!rendered.contains('\x1b'));
        assert!(!rendered.contains('\u{202E}'));

        // Escape-only prompt omits dangling em-dash.
        let blank_question = SessionSignal::Question {
            provider: AgentProvider::Claude,
            prompt: "\x1b[2J\u{202E}   ".to_owned(),
            since: now,
        };
        assert_eq!(blank_question.status_sentence(), "Claude asks");
    }

    #[test]
    fn resolve_session_signal_ignores_mismatched_session_or_pr_question_and_hold() {
        let now = ts(1_766_300_000);
        let other_pr = PrKey::parse("acme/api#121").expect("valid PrKey");

        // Question from a different session_id is ignored.
        let mut wrong_question_session = base_session(now);
        wrong_question_session.activity = Some(AgentActivity::Reviewing);
        let mut q_other_sess = sample_question(now);
        q_other_sess.session_id = "sess-other".to_owned();
        wrong_question_session.open_question = Some(q_other_sess);
        assert_eq!(
            resolve_session_signal(&wrong_question_session, now).status_sentence(),
            "Claude is reviewing"
        );

        // Question for a different pr_key is ignored.
        let mut wrong_question_pr = base_session(now);
        wrong_question_pr.activity = Some(AgentActivity::Reviewing);
        let mut q_other_pr = sample_question(now);
        q_other_pr.pr_key = other_pr.clone();
        wrong_question_pr.open_question = Some(q_other_pr);
        assert_eq!(
            resolve_session_signal(&wrong_question_pr, now).status_sentence(),
            "Claude is reviewing"
        );

        // Hold from a different session_id is ignored.
        let mut wrong_hold_session = base_session(now);
        wrong_hold_session.watching = true;
        let mut h_other_sess = sample_hold(now, HoldActionKind::Merge);
        h_other_sess.session_id = "sess-other".to_owned();
        wrong_hold_session.open_hold = Some(h_other_sess);
        assert_eq!(
            resolve_session_signal(&wrong_hold_session, now).status_sentence(),
            "Claude is watching"
        );

        // Hold for a different pr_key is ignored.
        let mut wrong_hold_pr = base_session(now);
        wrong_hold_pr.watching = true;
        let mut h_other_pr = sample_hold(now, HoldActionKind::Merge);
        h_other_pr.pr_key = other_pr;
        wrong_hold_pr.open_hold = Some(h_other_pr);
        assert_eq!(
            resolve_session_signal(&wrong_hold_pr, now).status_sentence(),
            "Claude is watching"
        );
    }

    #[test]
    fn approve_hold_accepts_pending_checks_while_merge_holds_and_failures_stay_blocked() {
        let now = ts(1_766_300_000);
        let full_sha = "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10";

        // Approve hold with running checks on Blocked, Behind, Mergeable, and Unstable passes.
        for mergeability in [
            Mergeability::Blocked,
            Mergeability::Behind,
            Mergeability::Mergeable,
            Mergeability::Unstable,
        ] {
            let mut approve = sample_hold(now, HoldActionKind::Approve);
            if let Some(ev) = &mut approve.readiness_evidence {
                ev.checks_passing = false;
                ev.checks_pending = true;
                ev.checks_summary = "Required checks running (1 pending)".to_owned();
                ev.mergeable_clean = mergeability == Mergeability::Mergeable;
                ev.mergeability = Some(mergeability);
            }
            assert_eq!(
                approve.validate_for_go("hold-1", 2, "sess-1", full_sha),
                Ok(()),
                "Approve hold should allow pending checks for {mergeability:?}"
            );
        }

        // Approve hold still rejects failing checks, Conflicting, Unknown, and failing Unstable.
        for (checks_pending, mergeability) in [
            (false, Mergeability::Blocked),
            (false, Mergeability::Unstable),
            (true, Mergeability::Conflicting),
            (true, Mergeability::Unknown),
        ] {
            let mut approve = sample_hold(now, HoldActionKind::Approve);
            if let Some(ev) = &mut approve.readiness_evidence {
                ev.checks_passing = false;
                ev.checks_pending = checks_pending;
                ev.checks_summary = "Checks failing".to_owned();
                ev.mergeable_clean = false;
                ev.mergeability = Some(mergeability);
            }
            assert_eq!(
                approve.validate_for_go("hold-1", 2, "sess-1", full_sha),
                Err(HoldValidationError::ReadinessNotSatisfied),
                "Approve hold must reject checks_pending={checks_pending} mergeability={mergeability:?}"
            );
        }

        // Merge and ApproveAndMerge strictly reject pending checks even on Mergeable PRs.
        for kind in [HoldActionKind::Merge, HoldActionKind::ApproveAndMerge] {
            let mut hold = sample_hold(now, kind);
            if let Some(ev) = &mut hold.readiness_evidence {
                ev.checks_passing = false;
                ev.checks_pending = true;
                ev.checks_summary = "Required checks running (1 pending)".to_owned();
            }
            assert_eq!(
                hold.validate_for_go("hold-1", 2, "sess-1", full_sha),
                Err(HoldValidationError::ReadinessNotSatisfied),
                "{kind:?} must reject pending checks"
            );
        }

        // Benign pending -> passing progress helper on Approve holds.
        let pending_ev = HoldReadinessEvidence {
            head_sha: full_sha.to_owned(),
            checks_summary: "Required checks running (1 pending)".to_owned(),
            checks_passing: false,
            checks_pending: true,
            approvers: vec![],
            unresolved_points: 1,
            mergeable_clean: false,
            mergeability: Some(Mergeability::Unstable),
        };
        let passed_ev = HoldReadinessEvidence {
            checks_summary: "Required checks passing".to_owned(),
            checks_passing: true,
            checks_pending: false,
            mergeable_clean: true,
            mergeability: Some(Mergeability::Mergeable),
            ..pending_ev.clone()
        };
        assert!(pending_ev.is_benign_approve_check_progress(&passed_ev));
        let failed_ev = HoldReadinessEvidence {
            checks_summary: "Checks failing".to_owned(),
            checks_passing: false,
            checks_pending: false,
            ..pending_ev.clone()
        };
        assert!(!pending_ev.is_benign_approve_check_progress(&failed_ev));
    }
}
