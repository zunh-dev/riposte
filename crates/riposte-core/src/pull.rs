//! Pull request identifiers (`PrKey`), domain model, blockers, readiness, news detection, review
//! rounds, and progress rules.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use thiserror::Error;

use crate::agent::{MergeMethod, Role, WorkflowKind, is_valid_full_sha};
use crate::clean::clean_single_line;

const GITHUB_URL_PREFIX: &str = "https://github.com/";

/// Error returned when parsing or validating a [`PrKey`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PrKeyError {
    /// Owner failed GitHub's 1..=39 character syntax rules.
    #[error("invalid GitHub owner {0:?}")]
    InvalidOwner(String),
    /// Repository name failed GitHub's 1..=100 character or path-traversal safety rules.
    #[error("invalid GitHub repository {0:?}")]
    InvalidRepo(String),
    /// Pull request number was zero or not a canonical positive integer.
    #[error("invalid pull request number {0:?}")]
    InvalidNumber(String),
    /// Slug did not match `<owner>/<repo>#<number>`.
    #[error("invalid pull request slug {0:?}; expected <owner>/<repo>#<number>")]
    InvalidSlug(String),
    /// URL did not strictly match `https://github.com/<owner>/<repo>/pull/<number>`.
    #[error("invalid GitHub pull request URL {0:?}")]
    InvalidUrl(String),
}

/// Strictly validated GitHub pull request identifier (`<owner>/<repo>#<number>`).
///
/// Only validated fields can construct a `PrKey`, ensuring safe use in canonical GitHub URLs and
/// argv-only subprocess arguments.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PrKey {
    owner: String,
    repo: String,
    number: u64,
}

impl PrKey {
    /// Constructs a validated [`PrKey`] from its owner, repository name, and pull request number.
    ///
    /// # Errors
    /// Returns [`PrKeyError`] if the owner, repository name, or PR number fails validation.
    pub fn new(
        owner: impl Into<String>,
        repo: impl Into<String>,
        number: u64,
    ) -> Result<Self, PrKeyError> {
        let owner = owner.into();
        let repo = repo.into();
        validate_owner(&owner)?;
        validate_repo(&repo)?;
        if number == 0 {
            return Err(PrKeyError::InvalidNumber("0".to_owned()));
        }
        Ok(Self {
            owner,
            repo,
            number,
        })
    }

    /// Parses a canonical slug of the form `<owner>/<repo>#<number>` (for example `acme/web-app#95`).
    ///
    /// ```
    /// use riposte_core::pull::PrKey;
    ///
    /// let key = PrKey::parse("acme/web-app#95")?;
    /// assert_eq!(key.github_url(), "https://github.com/acme/web-app/pull/95");
    /// # Ok::<(), riposte_core::pull::PrKeyError>(())
    /// ```
    ///
    /// # Errors
    /// Returns [`PrKeyError`] if the slug syntax or any component is invalid.
    pub fn parse(input: &str) -> Result<Self, PrKeyError> {
        let Some((owner, rest)) = input.split_once('/') else {
            return Err(PrKeyError::InvalidSlug(input.to_owned()));
        };
        let Some((repo, number_str)) = rest.split_once('#') else {
            return Err(PrKeyError::InvalidSlug(input.to_owned()));
        };
        let number = parse_positive_pr_number(number_str)?;
        Self::new(owner, repo, number)
    }

    /// Parses a strict canonical GitHub pull request URL:
    /// `https://github.com/<owner>/<repo>/pull/<number>`.
    ///
    /// Rejects non-HTTPS schemes, other hosts, embedded credentials or ports, query strings,
    /// fragments, trailing slashes, and extra path segments.
    ///
    /// # Errors
    /// Returns [`PrKeyError`] if the URL does not match the strict canonical form or has invalid
    /// components.
    pub fn from_github_url(url: &str) -> Result<Self, PrKeyError> {
        let Some(rest) = url.strip_prefix(GITHUB_URL_PREFIX) else {
            return Err(PrKeyError::InvalidUrl(url.to_owned()));
        };
        let mut parts = rest.split('/');
        let (Some(owner), Some(repo), Some("pull"), Some(number_str), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return Err(PrKeyError::InvalidUrl(url.to_owned()));
        };
        let number = parse_positive_pr_number(number_str)?;
        Self::new(owner, repo, number)
    }

    /// Validated GitHub organization or user login.
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Validated GitHub repository name.
    pub fn repo(&self) -> &str {
        &self.repo
    }

    /// Validated positive pull request number (`>= 1`).
    pub const fn number(&self) -> u64 {
        self.number
    }

    /// Canonical repository slug (`<owner>/<repo>`).
    pub fn repo_slug(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    /// Canonical pull request slug (`<owner>/<repo>#<number>`).
    pub fn slug(&self) -> String {
        format!("{}/{}#{}", self.owner, self.repo, self.number)
    }

    /// Canonical browser URL (`https://github.com/<owner>/<repo>/pull/<number>`).
    pub fn github_url(&self) -> String {
        format!(
            "{GITHUB_URL_PREFIX}{}/{}/pull/{}",
            self.owner, self.repo, self.number
        )
    }

    /// Canonical browser URL for a commit within this pull request
    /// (`https://github.com/<owner>/<repo>/pull/<number>/commits/<sha>`).
    ///
    /// Returns `None` unless `sha` is 7..=40 ASCII hexadecimal characters.
    pub fn github_commit_url(&self, sha: &str) -> Option<String> {
        let trimmed = sha.trim();
        if !(7..=40).contains(&trimmed.len()) || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let normalized = trimmed.to_ascii_lowercase();
        Some(format!(
            "{GITHUB_URL_PREFIX}{}/{}/pull/{}/commits/{}",
            self.owner, self.repo, self.number, normalized
        ))
    }
}

impl fmt::Display for PrKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}#{}", self.owner, self.repo, self.number)
    }
}

impl FromStr for PrKey {
    type Err = PrKeyError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for PrKey {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.slug())
    }
}

impl<'de> Deserialize<'de> for PrKey {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct PrKeyVisitor;

        impl<'de> de::Visitor<'de> for PrKeyVisitor {
            type Value = PrKey;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a valid GitHub PR slug (<owner>/<repo>#<number>)")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                PrKey::parse(value).map_err(de::Error::custom)
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: de::MapAccess<'de>,
            {
                let mut owner: Option<String> = None;
                let mut repo: Option<String> = None;
                let mut number: Option<u64> = None;

                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "owner" => {
                            if owner.is_some() {
                                return Err(de::Error::duplicate_field("owner"));
                            }
                            owner = Some(map.next_value()?);
                        }
                        "repo" => {
                            if repo.is_some() {
                                return Err(de::Error::duplicate_field("repo"));
                            }
                            repo = Some(map.next_value()?);
                        }
                        "number" => {
                            if number.is_some() {
                                return Err(de::Error::duplicate_field("number"));
                            }
                            number = Some(map.next_value()?);
                        }
                        other => {
                            return Err(de::Error::unknown_field(
                                other,
                                &["owner", "repo", "number"],
                            ));
                        }
                    }
                }

                let owner = owner.ok_or_else(|| de::Error::missing_field("owner"))?;
                let repo = repo.ok_or_else(|| de::Error::missing_field("repo"))?;
                let number = number.ok_or_else(|| de::Error::missing_field("number"))?;
                PrKey::new(owner, repo, number).map_err(de::Error::custom)
            }
        }

        deserializer.deserialize_any(PrKeyVisitor)
    }
}

fn validate_owner(owner: &str) -> Result<(), PrKeyError> {
    if owner.is_empty()
        || owner.len() > 39
        || owner.starts_with('-')
        || owner.ends_with('-')
        || owner.contains("--")
        || !owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(PrKeyError::InvalidOwner(owner.to_owned()));
    }
    Ok(())
}

/// Returns `true` if `owner` is a valid GitHub organization or user owner name: 1..=39 ASCII
/// alphanumerics or single interior hyphens.
pub fn is_valid_github_owner(owner: &str) -> bool {
    validate_owner(owner).is_ok()
}

/// Returns `true` if `login` is a valid GitHub user or bot login: 1..=39 ASCII alphanumerics or
/// single interior hyphens, with an optional literal `[bot]` suffix (for example `renovate[bot]`
/// or `acme-renovate`).
///
/// Rejects whitespace, colons, quotes, parentheses, control characters, and search operators so
/// validated logins are safe inside GitHub search queries.
pub fn is_valid_github_login(login: &str) -> bool {
    let base = login.strip_suffix("[bot]").unwrap_or(login);
    validate_owner(base).is_ok()
}

fn validate_repo(repo: &str) -> Result<(), PrKeyError> {
    if repo.is_empty()
        || repo.len() > 100
        || repo == "."
        || repo == ".."
        || repo.contains("..")
        || !repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(PrKeyError::InvalidRepo(repo.to_owned()));
    }
    Ok(())
}

fn parse_positive_pr_number(raw: &str) -> Result<u64, PrKeyError> {
    if raw.is_empty() || raw.starts_with('0') || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PrKeyError::InvalidNumber(raw.to_owned()));
    }
    let number = raw
        .parse::<u64>()
        .map_err(|_| PrKeyError::InvalidNumber(raw.to_owned()))?;
    if number == 0 {
        return Err(PrKeyError::InvalidNumber(raw.to_owned()));
    }
    Ok(number)
}

/// Identity of the current GitHub user and team memberships for contextual rule evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Viewer {
    /// GitHub login of the user (for example, `"jonas"`).
    pub login: String,
    /// Team slugs the user belongs to (matched case-insensitively).
    pub teams: Vec<String>,
}

impl Viewer {
    /// Creates a viewer with no team memberships.
    pub fn new(login: impl Into<String>) -> Self {
        Self {
            login: login.into(),
            teams: Vec::new(),
        }
    }

    /// Creates a viewer with explicit team memberships.
    pub fn with_teams(login: impl Into<String>, teams: Vec<String>) -> Self {
        Self {
            login: login.into(),
            teams,
        }
    }

    /// Returns `true` if `login` matches this viewer (case-insensitively).
    pub fn is_login(&self, login: &str) -> bool {
        self.login.eq_ignore_ascii_case(login)
    }

    /// Returns `true` if `team_slug` matches one of this viewer's teams (case-insensitively).
    pub fn is_in_team(&self, team_slug: &str) -> bool {
        self.teams.iter().any(|t| t.eq_ignore_ascii_case(team_slug))
    }
}

/// Pull request lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrLifecycleState {
    /// Open and ready for review.
    Open,
    /// Open draft pull request.
    Draft,
    /// Closed without merging.
    Closed,
    /// Merged into its base branch.
    Merged,
}

impl PrLifecycleState {
    /// Returns `true` for `Open` and `Draft` pull requests.
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Open | Self::Draft)
    }
}

/// GitHub mergeability calculation state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mergeability {
    /// Clean merge with no conflicts and passing branch rules (`CLEAN` / `HAS_HOOKS`).
    Mergeable,
    /// Merge conflicts prevent merging (`CONFLICTING` / `DIRTY`).
    Conflicting,
    /// Head branch is behind its base branch (`BEHIND`).
    Behind,
    /// Blocked by branch protection or repository rules (`BLOCKED`).
    Blocked,
    /// Mergeable with non-passing status checks (`UNSTABLE`).
    Unstable,
    /// GitHub is still calculating mergeability or data is unavailable (`UNKNOWN`).
    Unknown,
}

impl Mergeability {
    /// Canonical lowercase `snake_case` identifier matching JSON output.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mergeable => "mergeable",
            Self::Conflicting => "conflicting",
            Self::Behind => "behind",
            Self::Blocked => "blocked",
            Self::Unstable => "unstable",
            Self::Unknown => "unknown",
        }
    }
}

/// Aggregate GitHub pull request review decision (`PullRequest.reviewDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    /// Required approvals are satisfied with no blocking change requests (`APPROVED`).
    Approved,
    /// At least one blocking reviewer requested changes (`CHANGES_REQUESTED`).
    ChangesRequested,
    /// Additional approving reviews are required before merging (`REVIEW_REQUIRED`).
    ReviewRequired,
}

/// Metadata for a single pull request review thread (zero comment bodies).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewThreadSummary {
    /// Stable GitHub node ID of this review thread, when observed.
    #[serde(default)]
    pub id: Option<String>,
    /// Whether this review thread is resolved.
    pub is_resolved: bool,
    /// Sanitized GitHub login of the comment author who opened the thread, if known.
    #[serde(default)]
    pub author: Option<String>,
}

/// Complete review-thread breakdown including viewer-initiated counts and completeness flags.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadSummary {
    /// Total review threads reported (`totalCount`, or loaded count if larger).
    pub total: u32,
    /// Observed resolved review threads.
    pub resolved: u32,
    /// Observed open (unresolved) review threads.
    pub open: u32,
    /// Unresolved threads opened by the viewer (`None` when viewer attribution is incomplete).
    pub viewer_open: Option<u32>,
    /// Resolved threads opened by the viewer (`None` when viewer attribution is incomplete).
    pub viewer_resolved: Option<u32>,
    /// `true` when `detail_loaded`, `!threads_truncated`, and all thread resolution states are known.
    pub complete: bool,
    /// `true` when every thread's opening author is known and `!threads_truncated`.
    pub viewer_attribution_complete: bool,
}

impl ThreadSummary {
    /// Returns `true` when complete thread evidence shows every thread is resolved and at least
    /// one thread exists.
    pub const fn all_resolved(self) -> bool {
        self.complete && self.total > 0 && self.open == 0
    }
}

/// Outcome of a single CI check run or commit status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckConclusion {
    /// Check passed.
    Passing,
    /// Check failed or errored.
    Failing,
    /// Check is queued or currently running.
    Pending,
    /// Check was skipped.
    Skipped,
    /// Check finished neutral.
    Neutral,
}

/// Single check associated with the current pull request head.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckStatus {
    /// Check context or job name.
    pub name: String,
    /// Whether this check is required for merging.
    pub required: bool,
    /// Current check conclusion.
    pub conclusion: CheckConclusion,
}

impl CheckStatus {
    /// Convenience constructor for a required check.
    pub fn required(name: impl Into<String>, conclusion: CheckConclusion) -> Self {
        Self {
            name: name.into(),
            required: true,
            conclusion,
        }
    }

    /// Convenience constructor for a non-required (optional) check.
    pub fn optional(name: impl Into<String>, conclusion: CheckConclusion) -> Self {
        Self {
            name: name.into(),
            required: false,
            conclusion,
        }
    }
}

/// Verdict of a submitted GitHub pull request review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewVerdict {
    /// Approved the pull request.
    Approved,
    /// Requested changes.
    ChangesRequested,
    /// Left review comments without an approval or change request.
    Commented,
    /// Previous review was dismissed.
    Dismissed,
}

/// Submitted pull request review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    /// GitHub login of the reviewer.
    pub author: String,
    /// Verdict submitted.
    pub verdict: ReviewVerdict,
    /// Explicit submission timestamp.
    pub submitted_at: Timestamp,
    /// Whether the reviewer account is a bot.
    pub is_bot: bool,
    /// Optional commit SHA this review targeted.
    pub commit_sha: Option<String>,
}

/// Pending review request on a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReviewRequest {
    /// Individual reviewer requested directly.
    Direct {
        /// Requested reviewer login.
        login: String,
        /// When the review was requested, if observed.
        requested_at: Option<Timestamp>,
    },
    /// Team review requested.
    Team {
        /// Requested team slug.
        team_slug: String,
        /// When the team review was requested, if observed.
        requested_at: Option<Timestamp>,
    },
}

/// Target of a timeline review-request event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReviewTarget {
    /// Direct user login.
    User {
        /// GitHub login.
        login: String,
    },
    /// Team slug.
    Team {
        /// GitHub team slug.
        team_slug: String,
    },
}

/// Timeline event kind used for round counting and role-specific news detection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PrEventKind {
    /// One or more commits pushed to the pull request branch.
    CommitPushed {
        /// New head commit SHA.
        sha: String,
        /// Author or pusher login.
        author: String,
    },
    /// Review submitted on the pull request.
    ReviewSubmitted {
        /// Reviewer login.
        author: String,
        /// Submitted verdict.
        verdict: ReviewVerdict,
        /// Whether the reviewer is a bot.
        is_bot: bool,
        /// Number of review points raised in this review.
        points_raised: u32,
    },
    /// Previous review was explicitly dismissed.
    ReviewDismissed {
        /// Reviewer whose review was dismissed, if observed.
        reviewer: Option<String>,
        /// Actor who dismissed the review, if observed.
        dismissed_by: Option<String>,
        /// Previous review state before dismissal, when observed from GitHub (`previousReviewState`).
        #[serde(default)]
        previous_verdict: Option<ReviewVerdict>,
    },
    /// Standalone comment or new review thread added.
    CommentAdded {
        /// Comment author login.
        author: String,
        /// Whether the commenter is a bot.
        is_bot: bool,
    },
    /// Review requested from a user or team.
    ReviewRequested {
        /// Requested user or team.
        target: ReviewTarget,
    },
    /// A review thread was marked resolved.
    ThreadResolved {
        /// Thread identifier.
        thread_id: String,
    },
    /// Draft PR marked ready for review.
    MarkedReadyForReview,
    /// Open PR converted back to draft.
    ConvertedToDraft,
    /// PR merged.
    Merged {
        /// Optional merger login.
        by: Option<String>,
    },
    /// PR closed without merge.
    Closed,
    /// Closed PR reopened.
    Reopened,
}

/// Timestamped pull request timeline event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrEvent {
    /// Stable event identifier for exact seen-marker deduplication.
    pub id: String,
    /// Explicit event timestamp.
    pub at: Timestamp,
    /// Event payload.
    pub kind: PrEventKind,
}

const fn default_true() -> bool {
    true
}

/// Repository permission level reported by GitHub for the authenticated viewer
/// (`Repository.viewerPermission`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewerPermission {
    /// Repository administrator (`ADMIN`).
    Admin,
    /// Repository maintainer (`MAINTAIN`).
    Maintain,
    /// Push / write collaborator (`WRITE`).
    Write,
    /// Issue and PR triage access without push/merge rights (`TRIAGE`).
    Triage,
    /// Read-only access (`READ`).
    Read,
}

impl ViewerPermission {
    /// Returns `true` when this permission level allows merging pull requests on GitHub.
    pub const fn can_merge(self) -> bool {
        matches!(self, Self::Admin | Self::Maintain | Self::Write)
    }
}

/// Author's relationship to the target repository reported by GitHub
/// (`PullRequest.authorAssociation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorAssociation {
    /// Author is the owner of the repository (`OWNER`).
    Owner,
    /// Author is a member of the organization owning the repository (`MEMBER`).
    Member,
    /// Author has been invited to collaborate on the repository (`COLLABORATOR`).
    Collaborator,
    /// Author has previously committed to the repository (`CONTRIBUTOR`).
    Contributor,
    /// Author has not previously committed to the repository (`FIRST_TIME_CONTRIBUTOR`).
    FirstTimeContributor,
    /// Author has not previously committed to GitHub (`FIRST_TIMER`).
    FirstTimer,
    /// Placeholder account for an imported user (`MANNEQUIN`).
    Mannequin,
    /// Author has no association with the repository (`NONE`).
    None,
}

impl AuthorAssociation {
    /// Returns `true` when the author holds explicit repository or organization membership.
    pub const fn has_repo_membership(self) -> bool {
        matches!(self, Self::Owner | Self::Member | Self::Collaborator)
    }

    /// Returns `true` when the author is an external contributor without repo membership.
    pub const fn is_external_contributor(self) -> bool {
        !self.has_repo_membership()
    }
}

/// Responsibility for merging a pull request once approved and green.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LandingOwner {
    /// Pull request author merges their own pull request (standard team workflow).
    #[default]
    Author,
    /// A repository maintainer merges the pull request (open-source, inner-source, or bot updates).
    Maintainer,
}

impl LandingOwner {
    /// Canonical lowercase label (`"author"` or `"maintainer"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Author => "author",
            Self::Maintainer => "maintainer",
        }
    }
}

/// Pure input representation of a pull request for domain rule evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct PullRequest {
    /// Validated GitHub PR identifier.
    pub key: PrKey,
    /// PR title (sanitized defensively by domain rules even if raw).
    pub title: String,
    /// Author GitHub login.
    pub author: String,
    /// Whether GitHub flagged the author as a bot account.
    pub author_is_bot: bool,
    /// Whether the latest overview search returned this PR in a viewer-involved bucket
    /// (`authored`, `reviewRequested`, or `reviewed`), preserving inclusion when details are
    /// deferred by budget.
    #[serde(default)]
    pub overview_viewer_involved: bool,
    /// Whether full PR details (reviews, requests, threads, timeline) have been loaded.
    /// Overview-only snapshots set this `false` so UI avoids manufacturing false empties.
    #[serde(default = "default_true")]
    pub detail_loaded: bool,
    /// Lifecycle state (`Open`, `Draft`, `Closed`, `Merged`).
    pub state: PrLifecycleState,
    /// Creation timestamp.
    pub created_at: Timestamp,
    /// Last update timestamp.
    pub updated_at: Timestamp,
    /// Timestamp when the PR became ready for review (non-draft).
    pub ready_at: Option<Timestamp>,
    /// Merge timestamp when `state == PrLifecycleState::Merged`.
    pub merged_at: Option<Timestamp>,
    /// Target base branch name.
    pub base_branch: String,
    /// Repository default branch name.
    pub default_branch: String,
    /// Full head commit SHA.
    pub head_sha: String,
    /// Timestamp when `head_sha` was pushed, if known.
    pub head_pushed_at: Option<Timestamp>,
    /// Check statuses if loaded (`None` means unknown; `Some(vec![])` means known empty).
    pub checks: Option<Vec<CheckStatus>>,
    /// Merge conflict state.
    pub mergeability: Mergeability,
    /// Aggregate GitHub `reviewDecision`, when reported.
    #[serde(default)]
    pub review_decision: Option<ReviewDecision>,
    /// Required human approval count (commonly `1`).
    pub required_approvals: u32,
    /// Reviews submitted on this PR.
    pub reviews: Vec<Review>,
    /// Pending direct and team review requests.
    pub review_requests: Vec<ReviewRequest>,
    /// Total count of pending review requests reported by GitHub (`reviewRequests.totalCount`).
    #[serde(default)]
    pub review_requests_total: Option<u32>,
    /// Whether GitHub truncated the `reviewRequests` page (`pageInfo.hasNextPage`).
    #[serde(default)]
    pub review_requests_truncated: bool,
    /// Count of resolved review threads.
    pub resolved_threads: u32,
    /// Count of total review threads (`0` means no review points exist).
    pub total_threads: u32,
    /// Per-thread resolution and opening-author metadata (zero comment bodies).
    #[serde(default)]
    pub review_threads: Vec<ReviewThreadSummary>,
    /// Whether GitHub truncated the `reviewThreads` page (`pageInfo.hasNextPage`).
    #[serde(default)]
    pub threads_truncated: bool,
    /// Whether GitHub truncated the `reviews` page (`pageInfo.hasPreviousPage`).
    #[serde(default)]
    pub reviews_truncated: bool,
    /// Repository merge strategy capabilities and viewer default reported by GitHub.
    #[serde(default)]
    pub repo_merge_methods: Option<RepoMergeMethods>,
    /// Whether the target branch requires GitHub's merge queue (`isMergeQueueEnabled`).
    #[serde(default)]
    pub merge_queue_enabled: bool,
    /// Whether this pull request is already queued in GitHub's merge queue (`isInMergeQueue`).
    #[serde(default)]
    pub in_merge_queue: bool,
    /// Authenticated viewer's permission on the target repository (`Repository.viewerPermission`).
    #[serde(default)]
    pub viewer_permission: Option<ViewerPermission>,
    /// Pull request author's association with the target repository (`PullRequest.authorAssociation`).
    #[serde(default)]
    pub author_association: Option<AuthorAssociation>,
    /// Whether the pull request originates from a fork / cross-repository head branch
    /// (`PullRequest.isCrossRepository`).
    #[serde(default)]
    pub is_cross_repository: bool,
    /// Ordered or unordered timeline events (rules sort stably by timestamp).
    pub timeline: Vec<PrEvent>,
}

/// Repository merge strategies and viewer default reported by GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RepoMergeMethods {
    /// Whether standard merge commits (`--merge`) are allowed.
    pub merge_commit_allowed: bool,
    /// Whether squash merges (`--squash`) are allowed.
    pub squash_merge_allowed: bool,
    /// Whether rebase merges (`--rebase`) are allowed.
    pub rebase_merge_allowed: bool,
    /// Viewer's default merge method reported by GitHub (`viewerDefaultMergeMethod`), when known.
    #[serde(default)]
    pub default_method: Option<MergeMethod>,
}

impl RepoMergeMethods {
    /// Convenience constructor allowing all three merge methods with an optional default.
    pub const fn all_allowed(default_method: Option<MergeMethod>) -> Self {
        Self {
            merge_commit_allowed: true,
            squash_merge_allowed: true,
            rebase_merge_allowed: true,
            default_method,
        }
    }

    /// Returns `true` when `method` is permitted by the repository.
    pub const fn allows(self, method: MergeMethod) -> bool {
        match method {
            MergeMethod::Merge => self.merge_commit_allowed,
            MergeMethod::Squash => self.squash_merge_allowed,
            MergeMethod::Rebase => self.rebase_merge_allowed,
        }
    }

    /// Returns all allowed merge strategies in canonical order (`Squash`, `Merge`, `Rebase`).
    pub fn allowed_methods(self) -> Vec<MergeMethod> {
        MergeMethod::ALL
            .into_iter()
            .filter(|&method| self.allows(method))
            .collect()
    }

    /// Returns the preferred allowed strategy, favoring `default_method` when permitted.
    pub const fn preferred_method(self) -> Option<MergeMethod> {
        if let Some(default) = self.default_method
            && self.allows(default)
        {
            return Some(default);
        }
        if self.squash_merge_allowed {
            Some(MergeMethod::Squash)
        } else if self.merge_commit_allowed {
            Some(MergeMethod::Merge)
        } else if self.rebase_merge_allowed {
            Some(MergeMethod::Rebase)
        } else {
            None
        }
    }
}

/// Completeness of pending review assignment data on a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PendingReviewsCompleteness {
    /// Full review-request list is known and complete.
    Complete,
    /// Pull request details have not been loaded yet (overview-only snapshot).
    Unknown,
    /// GitHub truncated the page of review requests; `total_count` holds `totalCount` if known.
    Truncated {
        /// Total count reported by GitHub if available.
        total_count: Option<u32>,
    },
}

/// Single deduplicated pending review assignment (direct user or team).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PendingReviewer {
    /// Direct user assignment (viewer rendered as `"You"` in display helpers).
    Direct {
        /// Cleaned GitHub login.
        login: String,
        /// `true` when this login matches the current viewer.
        is_viewer: bool,
    },
    /// Team assignment (rendered as `"team <slug>"`).
    Team {
        /// Cleaned GitHub team slug.
        slug: String,
    },
}

impl PendingReviewer {
    /// Display label matching `docs/design.md` (`"You"`, `<login>`, or `"team <slug>"`).
    pub fn display_label(&self) -> String {
        match self {
            Self::Direct {
                is_viewer: true, ..
            } => "You".to_owned(),
            Self::Direct { login, .. } => clean_single_line(login),
            Self::Team { slug } => format!("team {}", clean_single_line(slug)),
        }
    }
}

/// Deduplicated, deterministically ordered pending review assignments for a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingReviewsSummary {
    /// Direct users first (alphabetical case-insensitively), then teams (alphabetical).
    pub reviewers: Vec<PendingReviewer>,
    /// Completeness of the pending assignment list.
    pub completeness: PendingReviewsCompleteness,
}

impl Default for PendingReviewsSummary {
    fn default() -> Self {
        Self {
            reviewers: Vec::new(),
            completeness: PendingReviewsCompleteness::Complete,
        }
    }
}

impl PendingReviewsSummary {
    /// Returns `true` when no pending reviewers are recorded.
    pub const fn is_empty(&self) -> bool {
        self.reviewers.is_empty()
    }

    /// Number of distinct reviewers currently loaded.
    pub const fn shown_count(&self) -> usize {
        self.reviewers.len()
    }

    /// Best known total count of pending reviewers (uses `total_count` when truncated and known).
    pub fn total_count(&self) -> usize {
        match self.completeness {
            PendingReviewsCompleteness::Truncated {
                total_count: Some(total),
            } => usize::try_from(total)
                .unwrap_or(self.reviewers.len())
                .max(self.reviewers.len()),
            PendingReviewsCompleteness::Complete
            | PendingReviewsCompleteness::Unknown
            | PendingReviewsCompleteness::Truncated { total_count: None } => self.reviewers.len(),
        }
    }

    /// Formatted display labels for every loaded reviewer in canonical order.
    pub fn display_names(&self) -> Vec<String> {
        self.reviewers
            .iter()
            .map(PendingReviewer::display_label)
            .collect()
    }

    /// Details Readiness prefix label, or `None` when the assignment list is known empty.
    pub fn details_label(&self) -> Option<String> {
        match self.completeness {
            PendingReviewsCompleteness::Unknown
            | PendingReviewsCompleteness::Truncated { total_count: None }
                if self.reviewers.is_empty() =>
            {
                Some("Review requests unknown".to_owned())
            }
            PendingReviewsCompleteness::Complete if self.reviewers.is_empty() => None,
            PendingReviewsCompleteness::Truncated {
                total_count: Some(total),
            } => {
                let shown = self.reviewers.len();
                let total_usize = usize::try_from(total).unwrap_or(shown).max(shown);
                if total_usize > shown {
                    Some(format!(
                        "Pending reviews ({total_usize}) \u{00B7} {shown} shown"
                    ))
                } else {
                    Some(format!("Pending reviews ({shown} shown)"))
                }
            }
            PendingReviewsCompleteness::Truncated { total_count: None } => {
                Some(format!("Pending reviews ({} shown)", self.reviewers.len()))
            }
            PendingReviewsCompleteness::Complete | PendingReviewsCompleteness::Unknown => {
                Some(format!("Pending reviews ({})", self.reviewers.len()))
            }
        }
    }
}

/// Review point resolution progress (`resolved / total`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReviewProgress {
    /// Resolved review points (`<= total`).
    pub resolved: u32,
    /// Total review points (`>= 1` whenever present).
    pub total: u32,
}

impl ReviewProgress {
    /// Number of unresolved review points remaining.
    pub const fn unresolved(self) -> u32 {
        self.total.saturating_sub(self.resolved)
    }

    /// Returns `true` when every review point is resolved.
    pub const fn all_resolved(self) -> bool {
        self.resolved >= self.total
    }

    /// Compact labeled count shown on board list rows (`1 open point`, `2 points resolved`).
    pub fn list_label(self) -> String {
        let open = self.unresolved();
        if open > 0 {
            if open == 1 {
                "1 open point".to_owned()
            } else {
                format!("{open} open points")
            }
        } else if self.total == 1 {
            "1 point resolved".to_owned()
        } else {
            format!("{} points resolved", self.total)
        }
    }

    /// Explicit readiness label shown in Details (`1 open point`, `2 of 3 points resolved · 1 open`,
    /// `2 points resolved`).
    pub fn details_label(self) -> String {
        let open = self.unresolved();
        if open == 0 {
            if self.total == 1 {
                "1 point resolved".to_owned()
            } else {
                format!("{} points resolved", self.total)
            }
        } else if self.resolved == 0 {
            if open == 1 {
                "1 open point".to_owned()
            } else {
                format!("{open} open points")
            }
        } else {
            format!(
                "{} of {} points resolved \u{00B7} {open} open",
                self.resolved, self.total
            )
        }
    }

    /// Filled cells out of 4 for legacy progress-bar callers (`floor(4 * resolved / total)`).
    pub fn filled_bar_cells(self) -> usize {
        if self.total == 0 {
            return 0;
        }
        let numerator = u64::from(self.resolved.min(self.total)).saturating_mul(4);
        let cells = numerator / u64::from(self.total);
        usize::try_from(cells).unwrap_or(4).min(4)
    }
}

/// Concrete condition preventing a pull request from being ready to merge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Blocker {
    /// Pull request is still a draft.
    Draft,
    /// Pull request targets a non-default base branch (stacked PR).
    StackedBase {
        /// Current base branch.
        base_branch: String,
        /// Repository default branch.
        default_branch: String,
    },
    /// One or more required checks failed.
    ChecksFailed {
        /// Names of failing required checks.
        failed_checks: Vec<String>,
    },
    /// One or more required checks are still running.
    ChecksRunning {
        /// Names of pending required checks.
        pending_checks: Vec<String>,
    },
    /// Merge conflicts exist.
    MergeConflicts,
    /// Head branch is behind its base branch.
    BranchBehind {
        /// Base branch name.
        base_branch: String,
    },
    /// Blocked by repository or branch-protection rules without another visible blocker.
    BlockedByRules,
    /// GitHub reports an unstable merge state with non-passing status checks.
    ChecksUnstable,
    /// One or more reviewers currently request changes.
    ChangesRequested {
        /// Logins of reviewers whose latest verdict is `ChangesRequested`.
        reviewers: Vec<String>,
    },
    /// Unresolved review threads remain.
    UnresolvedPoints {
        /// Unresolved thread count.
        count: u32,
    },
    /// Fewer active approvals than required.
    MissingApprovals {
        /// Current active approval count.
        have: u32,
        /// Required approval count.
        required: u32,
    },
}

/// Readiness checklist glyph state (`✓`, `✗`, `○`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadinessState {
    /// Requirement satisfied (`✓`).
    Pass,
    /// Requirement failed (`✗`).
    Fail,
    /// Requirement pending or unknown (`○`).
    Pending,
}

/// Typed category of a [`ReadinessItem`] for deterministic Details layout without English string matching.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadinessKind {
    /// Draft lifecycle state.
    Draft,
    /// Non-default stacked base branch.
    StackedBase,
    /// Required CI checks.
    Checks,
    /// Approval count and approvers.
    Approvals,
    /// Active change requests.
    ChangesRequested,
    /// Mergeability / conflict / branch-behind / ruleset state.
    Mergeability,
    /// Review thread resolution and viewer-owned thread breakdown.
    Threads,
    /// Incomplete or unknown evidence warning.
    #[default]
    Completeness,
}

/// Single plain-English line in a pull request's readiness checklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadinessItem {
    /// Typed category for deterministic ordering and pending-review placement.
    #[serde(default)]
    pub kind: ReadinessKind,
    /// Pass, fail, or pending indicator.
    pub state: ReadinessState,
    /// Plain-English status line.
    pub label: String,
}

impl ReadinessItem {
    /// Constructs a typed [`ReadinessItem`].
    pub fn new(kind: ReadinessKind, state: ReadinessState, label: impl Into<String>) -> Self {
        Self {
            kind,
            state,
            label: label.into(),
        }
    }
}

/// Per-role snapshot of what an agent or user had already seen on a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenMarker {
    /// Timestamp of the last inspection.
    pub seen_at: Timestamp,
    /// Head SHA observed at last inspection.
    pub head_sha: Option<String>,
    /// Resolved thread count at last inspection.
    pub resolved_threads: u32,
    /// Total thread count at last inspection.
    pub total_threads: u32,
    /// Whether required checks were already failing at last inspection.
    pub checks_failing: bool,
    /// Whether merge conflicts were already present at last inspection.
    pub conflicting: bool,
    /// Whether the pull request was already merge-ready at last inspection.
    #[serde(default)]
    pub was_merge_ready: bool,
    /// Lifecycle state observed at last inspection.
    pub lifecycle_state: PrLifecycleState,
    /// Optional exact event IDs already reported.
    pub seen_event_ids: Vec<String>,
}

impl SeenMarker {
    /// Captures a [`SeenMarker`] snapshot of `pr` as observed at `seen_at`.
    pub fn from_pr(pr: &PullRequest, seen_at: Timestamp) -> Self {
        let clean_head = clean_single_line(&pr.head_sha);
        Self {
            seen_at,
            head_sha: (!clean_head.is_empty()).then_some(clean_head),
            resolved_threads: pr.resolved_threads,
            total_threads: pr.total_threads,
            checks_failing: matches!(rollup_required_checks(pr), CheckRollup::Failed(_)),
            conflicting: pr.mergeability == Mergeability::Conflicting,
            was_merge_ready: is_merge_ready(pr),
            lifecycle_state: pr.state,
            seen_event_ids: pr.timeline.iter().map(|ev| ev.id.clone()).collect(),
        }
    }
}

/// Observable change reported by [`detect_news`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PrNews {
    /// Pull request merged.
    Merged {
        /// Merge timestamp, if recorded.
        at: Option<Timestamp>,
    },
    /// Pull request closed without merging.
    Closed,
    /// New commits arrived on the branch.
    NewCommits {
        /// New head SHA.
        head_sha: String,
        /// Commit author if observed in timeline.
        author: Option<String>,
    },
    /// A review was submitted.
    ReviewSubmitted {
        /// Reviewer login.
        author: String,
        /// Verdict.
        verdict: ReviewVerdict,
        /// Whether the reviewer is a bot.
        is_bot: bool,
        /// Submission timestamp.
        at: Timestamp,
    },
    /// New review comments or unresolved threads arrived.
    NewComments {
        /// Number of newly observed comments or unresolved threads.
        count: u32,
    },
    /// Required checks failed.
    ChecksFailed {
        /// Failing check names.
        failed_checks: Vec<String>,
    },
    /// Merge conflicts appeared.
    MergeConflicts,
    /// Review was requested directly or via a team.
    ReviewRequested {
        /// `true` for a direct request, `false` for a team request.
        direct: bool,
    },
    /// Pull request is now green, approved, clean, and ready to merge.
    ReadyToMerge,
}

impl PrNews {
    /// Returns `true` when this news item represents a terminal pull request lifecycle state or
    /// formal review decision that should wake `riposte watch` immediately without burst settling.
    ///
    /// Comment-only reviews (`ReviewVerdict::Commented`), standalone comments, and commit pushes
    /// return `false` so rapid bursts can still coalesce cleanly.
    pub const fn is_immediate_watch_decision(&self) -> bool {
        matches!(
            self,
            Self::Merged { .. }
                | Self::Closed
                | Self::ReviewSubmitted {
                    verdict: ReviewVerdict::Approved
                        | ReviewVerdict::ChangesRequested
                        | ReviewVerdict::Dismissed,
                    ..
                }
        )
    }
}

/// Returns `true` if `author` is Renovate, Dependabot, or listed in `update_bots`.
///
/// Comparison is ASCII case-insensitive and normalizes GitHub's optional `[bot]` suffix and `app/`
/// prefix so configuring `"acme-renovate"` matches `"acme-renovate"` and `"acme-renovate[bot]"`.
pub fn is_update_bot(author: &str, update_bots: &[String]) -> bool {
    let normalized = normalize_bot_login(author);
    if matches!(normalized, "renovate" | "dependabot" | "dependabot-preview") {
        return true;
    }
    update_bots
        .iter()
        .any(|configured| normalize_bot_login(configured).eq_ignore_ascii_case(normalized))
}

fn normalize_bot_login(login: &str) -> &str {
    let trimmed = login.trim();
    let without_app = trimmed.strip_prefix("app/").unwrap_or(trimmed);
    without_app.strip_suffix("[bot]").unwrap_or(without_app)
}

/// Returns the viewer's primary [`Role`] on a pull request.
pub fn primary_role(pr: &PullRequest, viewer: &Viewer, update_bots: &[String]) -> Role {
    if viewer.is_login(&pr.author) {
        Role::Author
    } else if is_update_bot(&pr.author, update_bots) {
        Role::Lander
    } else {
        Role::Reviewer
    }
}

/// Returns the contextual workflows eligible for `pr` in preference order.
///
/// Enforces product invariants:
/// - Closed and merged PRs have no launchable workflows.
/// - Own PRs allow only `Defend` (never `Attack` or `Fleche`).
/// - Bot package updates allow `Fleche` and optional `Attack` (never `Defend`).
/// - Teammate PRs allow only `Attack` (never `Defend` or `Fleche`).
pub fn eligible_workflows(
    pr: &PullRequest,
    viewer: &Viewer,
    update_bots: &[String],
) -> Vec<WorkflowKind> {
    if !pr.state.is_active() {
        return Vec::new();
    }
    match primary_role(pr, viewer, update_bots) {
        Role::Author => vec![WorkflowKind::Defend],
        Role::Lander => vec![WorkflowKind::Fleche, WorkflowKind::Attack],
        Role::Reviewer => vec![WorkflowKind::Attack],
    }
}

/// Returns `true` if `pr_key` belongs to a repository explicitly marked `maintainer = true`
/// (matched ASCII case-insensitively).
pub fn is_maintainer_repo(pr_key: &PrKey, maintainer_repos: &[String]) -> bool {
    let slug = pr_key.repo_slug();
    maintainer_repos
        .iter()
        .any(|repo| repo.eq_ignore_ascii_case(&slug))
}

/// Returns `true` when `pr` is authored by an external contributor outside repository membership
/// (or originates from a cross-repository fork with unknown association, failing closed).
///
/// Trusted organization forks (`Owner`, `Member`, or `Collaborator`) and in-repo installed bot
/// accounts (`author_is_bot && !is_cross_repository`, such as Renovate or Dependabot) return
/// `false`. Cross-repository bot forks still return `true`.
pub const fn is_external_contributor_pr(pr: &PullRequest) -> bool {
    if pr.author_is_bot && !pr.is_cross_repository {
        return false;
    }
    match pr.author_association {
        Some(assoc) => assoc.is_external_contributor(),
        None => pr.is_cross_repository,
    }
}

/// Returns `true` when launching an agent on `pr` MUST clamp the default finish mode to
/// [`FinishMode::Hold`] even on a `finish = "auto"` team.
///
/// Clamps external-contributor PRs and fails closed whenever non-author, non-bot trust metadata
/// (`author_association`) is absent — including pre-upgrade cached detailed snapshots and
/// overview-only snapshots — while preserving `finish = "auto"` for the viewer's own PRs,
/// in-repo update bots, and affirmatively trusted org members/collaborators.
pub fn should_clamp_default_finish_to_hold(
    pr: &PullRequest,
    viewer: &Viewer,
    update_bots: &[String],
) -> bool {
    if viewer.is_login(&pr.author) {
        return false;
    }
    if !pr.is_cross_repository && (pr.author_is_bot || is_update_bot(&pr.author, update_bots)) {
        return false;
    }
    if is_external_contributor_pr(pr) {
        return true;
    }
    pr.author_association.is_none()
}

/// Determines who is responsible for merging `pr` once approved and green.
pub fn landing_owner(pr: &PullRequest, role: Role, maintainer_repos: &[String]) -> LandingOwner {
    match role {
        Role::Lander => LandingOwner::Maintainer,
        Role::Author => {
            if pr.viewer_permission.is_some_and(|perm| !perm.can_merge()) {
                LandingOwner::Maintainer
            } else {
                LandingOwner::Author
            }
        }
        Role::Reviewer => {
            if is_maintainer_repo(&pr.key, maintainer_repos) || is_external_contributor_pr(pr) {
                LandingOwner::Maintainer
            } else {
                LandingOwner::Author
            }
        }
    }
}

/// Returns `true` when the authenticated viewer is responsible for and permitted to land `pr`.
///
/// - For `Role::Author`, fails closed when GitHub reports `Read` or `Triage`, remaining
///   backward-compatible when `viewer_permission` is absent in legacy cached snapshots.
/// - For `Role::Reviewer`, strictly requires maintainer landing AND affirmative `Admin`,
///   `Maintain`, or `Write` repository permission.
/// - For `Role::Lander`, fails closed when GitHub reports `Read` or `Triage`.
pub fn viewer_can_land(pr: &PullRequest, role: Role, maintainer_repos: &[String]) -> bool {
    match role {
        Role::Author | Role::Lander => pr.viewer_permission.is_none_or(ViewerPermission::can_merge),
        Role::Reviewer => {
            landing_owner(pr, role, maintainer_repos) == LandingOwner::Maintainer
                && pr
                    .viewer_permission
                    .is_some_and(ViewerPermission::can_merge)
        }
    }
}

/// Returns `true` if `pr` belongs on the user's dashboard according to configured `owners`,
/// `configured_repos`, `maintainer_repos`, viewer involvement, and `update_bots`.
pub fn is_relevant_pr(
    pr: &PullRequest,
    viewer: &Viewer,
    owners: &[String],
    configured_repos: &[String],
    maintainer_repos: &[String],
    update_bots: &[String],
) -> bool {
    let in_configured_owner = owners
        .iter()
        .any(|o| o.eq_ignore_ascii_case(pr.key.owner()));
    if !in_configured_owner {
        return false;
    }

    let authored = viewer.is_login(&pr.author);
    let reviewed = pr.reviews.iter().any(|r| viewer.is_login(&r.author));

    match pr.state {
        PrLifecycleState::Closed => false,
        PrLifecycleState::Merged => authored || reviewed,
        PrLifecycleState::Open | PrLifecycleState::Draft => {
            if authored
                || reviewed
                || pr.overview_viewer_involved
                || is_maintainer_repo(&pr.key, maintainer_repos)
            {
                return true;
            }
            let repo_slug = pr.key.repo_slug();
            let in_configured_repo = configured_repos
                .iter()
                .any(|r| r.eq_ignore_ascii_case(&repo_slug));
            if in_configured_repo && is_update_bot(&pr.author, update_bots) {
                return true;
            }
            pr.review_requests.iter().any(|req| match req {
                ReviewRequest::Direct { login, .. } => viewer.is_login(login),
                ReviewRequest::Team { team_slug, .. } => viewer.is_in_team(team_slug),
            })
        }
    }
}

/// Computes complete review thread counts and viewer-initiated thread attribution cleanly
/// without inventing counts when details or thread pages are incomplete.
pub fn summarize_threads(pr: &PullRequest, viewer: Option<&Viewer>) -> ThreadSummary {
    if !pr.detail_loaded {
        return ThreadSummary {
            total: pr.total_threads,
            resolved: 0,
            open: 0,
            viewer_open: None,
            viewer_resolved: None,
            complete: false,
            viewer_attribution_complete: false,
        };
    }

    if !pr.review_threads.is_empty() {
        let mut resolved = 0u32;
        let mut open = 0u32;
        let mut all_authors_known = true;
        let mut v_open = 0u32;
        let mut v_resolved = 0u32;

        for thread in &pr.review_threads {
            if thread.is_resolved {
                resolved = resolved.saturating_add(1);
            } else {
                open = open.saturating_add(1);
            }
            let author = thread
                .author
                .as_deref()
                .map(clean_single_line)
                .filter(|a| !a.is_empty());
            match author {
                Some(login) => {
                    if viewer.is_some_and(|v| v.is_login(&login)) {
                        if thread.is_resolved {
                            v_resolved = v_resolved.saturating_add(1);
                        } else {
                            v_open = v_open.saturating_add(1);
                        }
                    }
                }
                None => {
                    all_authors_known = false;
                }
            }
        }

        let loaded = u32::try_from(pr.review_threads.len()).unwrap_or(u32::MAX);
        let total = pr.total_threads.max(loaded);
        let complete = !pr.threads_truncated && loaded >= total;
        let viewer_attribution_complete = complete && viewer.is_some() && all_authors_known;
        return ThreadSummary {
            total,
            resolved,
            open,
            viewer_open: viewer_attribution_complete.then_some(v_open),
            viewer_resolved: viewer_attribution_complete.then_some(v_resolved),
            complete,
            viewer_attribution_complete,
        };
    }

    if pr.total_threads == 0 && !pr.threads_truncated {
        return ThreadSummary {
            total: 0,
            resolved: 0,
            open: 0,
            viewer_open: viewer.map(|_| 0),
            viewer_resolved: viewer.map(|_| 0),
            complete: true,
            viewer_attribution_complete: viewer.is_some(),
        };
    }

    if pr.threads_truncated {
        return ThreadSummary {
            total: pr.total_threads,
            resolved: pr.resolved_threads.min(pr.total_threads),
            open: 0,
            viewer_open: None,
            viewer_resolved: None,
            complete: false,
            viewer_attribution_complete: false,
        };
    }

    let resolved = pr.resolved_threads.min(pr.total_threads);
    let open = pr.total_threads.saturating_sub(resolved);
    ThreadSummary {
        total: pr.total_threads,
        resolved,
        open,
        viewer_open: None,
        viewer_resolved: None,
        complete: true,
        viewer_attribution_complete: false,
    }
}

/// Returns review point resolution progress, omitting empty or incomplete progress when
/// `total_threads == 0`, details are unloaded, or thread pages are truncated.
pub fn review_progress(pr: &PullRequest) -> Option<ReviewProgress> {
    let summary = summarize_threads(pr, None);
    if !summary.complete || summary.total == 0 {
        return None;
    }
    Some(ReviewProgress {
        resolved: summary.resolved.min(summary.total),
        total: summary.total,
    })
}

/// Summarized latest effective review verdicts per non-author reviewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReviewSummary {
    pub approvers: Vec<String>,
    pub approver_commit_shas: BTreeMap<String, Option<String>>,
    pub changes_requested_by: Vec<String>,
    pub latest_approval_at: Option<Timestamp>,
    pub earliest_changes_requested_at: Option<Timestamp>,
}

pub(crate) fn summarize_reviews(pr: &PullRequest) -> ReviewSummary {
    // Track latest substantive verdict per reviewer (keyed by lowercase login, preserving display).
    let mut latest: BTreeMap<String, (&str, ReviewVerdict, Timestamp, Option<&str>)> =
        BTreeMap::new();

    for review in &pr.reviews {
        if review.author.eq_ignore_ascii_case(&pr.author) {
            continue;
        }
        // Comment-only reviews do not overwrite an existing approval or change request.
        if review.verdict == ReviewVerdict::Commented {
            continue;
        }
        let key = review.author.to_ascii_lowercase();
        let replace = latest
            .get(&key)
            .is_none_or(|(_, _, prev_at, _)| review.submitted_at >= *prev_at);
        if replace {
            latest.insert(
                key,
                (
                    review.author.as_str(),
                    review.verdict,
                    review.submitted_at,
                    review.commit_sha.as_deref(),
                ),
            );
        }
    }

    let mut approvers = Vec::new();
    let mut approver_commit_shas = BTreeMap::new();
    let mut changes_requested_by = Vec::new();
    let mut latest_approval_at: Option<Timestamp> = None;
    let mut earliest_changes_requested_at: Option<Timestamp> = None;

    for (key, (display, verdict, submitted_at, commit_sha)) in latest {
        let clean_name = clean_single_line(display);
        match verdict {
            ReviewVerdict::Approved => {
                approvers.push(clean_name);
                approver_commit_shas.insert(
                    key,
                    commit_sha
                        .map(clean_single_line)
                        .filter(|sha| !sha.is_empty()),
                );
                latest_approval_at =
                    Some(latest_approval_at.map_or(submitted_at, |prev| prev.max(submitted_at)));
            }
            ReviewVerdict::ChangesRequested => {
                changes_requested_by.push(clean_name);
                earliest_changes_requested_at = Some(
                    earliest_changes_requested_at
                        .map_or(submitted_at, |prev| prev.min(submitted_at)),
                );
            }
            ReviewVerdict::Commented | ReviewVerdict::Dismissed => {}
        }
    }

    ReviewSummary {
        approvers,
        approver_commit_shas,
        changes_requested_by,
        latest_approval_at,
        earliest_changes_requested_at,
    }
}

/// Returns `true` when `Mergeability::Blocked` is already explained by an independent concrete
/// blocker (approval shortfall, active change request, open thread, or failing/running checks).
///
/// Pending review assignments alone never explain a merge block.
pub(crate) fn is_blocked_explained(pr: &PullRequest) -> bool {
    if matches!(
        rollup_required_checks(pr),
        CheckRollup::Failed(_) | CheckRollup::Running(_)
    ) {
        return true;
    }
    if !pr.detail_loaded {
        return false;
    }
    let threads = summarize_threads(pr, None);
    if threads.open > 0 {
        return true;
    }
    let reviews = summarize_reviews(pr);
    if !reviews.changes_requested_by.is_empty()
        || pr.review_decision == Some(ReviewDecision::ChangesRequested)
    {
        return true;
    }
    let approval_count = u32::try_from(reviews.approvers.len()).unwrap_or(u32::MAX);
    approval_count < pr.required_approvals
}

/// Classification of GitHub's [`Mergeability::Unstable`] (`mergeStateStatus = UNSTABLE`)
/// refined by loaded commit check contexts (`pr.checks`).
///
/// GitHub defines `UNSTABLE` as "mergeable with non-passing commit status", which fires both
/// when non-required checks fail and when non-required checks are still pending/in progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnstableChecksState {
    /// Complete loaded check evidence shows zero failing checks and at least one pending check.
    Pending(Vec<String>),
    /// Loaded checks report at least one failure, or check evidence is missing/unexplained.
    Failing,
}

/// Refines [`Mergeability::Unstable`] using `pr.checks` to distinguish running optional checks
/// from actual check failures while failing closed when check evidence is missing or unexplained.
pub fn classify_unstable_checks(pr: &PullRequest) -> Option<UnstableChecksState> {
    if pr.mergeability != Mergeability::Unstable {
        return None;
    }
    let Some(checks) = &pr.checks else {
        return Some(UnstableChecksState::Failing);
    };
    if checks
        .iter()
        .any(|c| c.conclusion == CheckConclusion::Failing)
    {
        return Some(UnstableChecksState::Failing);
    }
    let pending: Vec<String> = checks
        .iter()
        .filter(|c| c.conclusion == CheckConclusion::Pending)
        .map(|c| clean_single_line(&c.name))
        .collect();
    if pending.is_empty() {
        Some(UnstableChecksState::Failing)
    } else {
        Some(UnstableChecksState::Pending(pending))
    }
}

/// Aggregated required-check state for a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CheckRollup {
    Unknown,
    NoneConfigured,
    Passing,
    Running(Vec<String>),
    Failed(Vec<String>),
}

pub(crate) fn rollup_required_checks(pr: &PullRequest) -> CheckRollup {
    let Some(checks) = &pr.checks else {
        return CheckRollup::Unknown;
    };
    let required: Vec<&CheckStatus> = checks.iter().filter(|c| c.required).collect();
    if required.is_empty() {
        return CheckRollup::NoneConfigured;
    }

    let failed: Vec<String> = required
        .iter()
        .filter(|c| c.conclusion == CheckConclusion::Failing)
        .map(|c| clean_single_line(&c.name))
        .collect();
    if !failed.is_empty() {
        return CheckRollup::Failed(failed);
    }

    let pending: Vec<String> = required
        .iter()
        .filter(|c| c.conclusion == CheckConclusion::Pending)
        .map(|c| clean_single_line(&c.name))
        .collect();
    if !pending.is_empty() {
        return CheckRollup::Running(pending);
    }

    CheckRollup::Passing
}

/// Returns `true` when `pr` targets a non-default base branch (a stacked pull request).
///
/// Compares raw branch identities so distinct Git refs that collapse identically after display
/// sanitization (for example `ma\u{200B}in` vs `main`) cannot bypass the stacked-base guard.
pub fn is_stacked_base(pr: &PullRequest) -> bool {
    !pr.base_branch.is_empty()
        && !pr.default_branch.is_empty()
        && pr.base_branch != pr.default_branch
}

/// Computes all active [`Blocker`]s preventing `pr` from being ready to merge.
pub fn blockers(pr: &PullRequest) -> Vec<Blocker> {
    let mut out = Vec::new();

    if pr.state == PrLifecycleState::Draft {
        out.push(Blocker::Draft);
    }

    if is_stacked_base(pr) {
        out.push(Blocker::StackedBase {
            base_branch: clean_single_line(&pr.base_branch),
            default_branch: clean_single_line(&pr.default_branch),
        });
    }

    let check_rollup = rollup_required_checks(pr);
    match &check_rollup {
        CheckRollup::Failed(failed_checks) => out.push(Blocker::ChecksFailed {
            failed_checks: failed_checks.clone(),
        }),
        CheckRollup::Running(pending_checks) => {
            out.push(Blocker::ChecksRunning {
                pending_checks: pending_checks.clone(),
            });
        }
        CheckRollup::Unknown | CheckRollup::NoneConfigured | CheckRollup::Passing => {}
    }

    match pr.mergeability {
        Mergeability::Conflicting => out.push(Blocker::MergeConflicts),
        Mergeability::Behind => out.push(Blocker::BranchBehind {
            base_branch: clean_single_line(&pr.base_branch),
        }),
        Mergeability::Unstable => match classify_unstable_checks(pr) {
            Some(UnstableChecksState::Pending(pending_checks)) => {
                if !matches!(
                    check_rollup,
                    CheckRollup::Failed(_) | CheckRollup::Running(_)
                ) {
                    out.push(Blocker::ChecksRunning { pending_checks });
                }
            }
            Some(UnstableChecksState::Failing) | None => {
                if !matches!(check_rollup, CheckRollup::Failed(_)) {
                    out.push(Blocker::ChecksUnstable);
                }
            }
        },
        Mergeability::Blocked if pr.detail_loaded && !is_blocked_explained(pr) => {
            out.push(Blocker::BlockedByRules);
        }
        Mergeability::Mergeable | Mergeability::Blocked | Mergeability::Unknown => {}
    }

    let reviews = summarize_reviews(pr);
    if !reviews.changes_requested_by.is_empty()
        || pr.review_decision == Some(ReviewDecision::ChangesRequested)
    {
        out.push(Blocker::ChangesRequested {
            reviewers: reviews.changes_requested_by,
        });
    }

    let threads = summarize_threads(pr, None);
    if threads.open > 0 {
        out.push(Blocker::UnresolvedPoints {
            count: threads.open,
        });
    }

    let approval_count = u32::try_from(reviews.approvers.len()).unwrap_or(u32::MAX);
    if approval_count < pr.required_approvals {
        out.push(Blocker::MissingApprovals {
            have: approval_count,
            required: pr.required_approvals,
        });
    }

    out
}

/// Deduplicates and orders pending review assignments for `pr`.
///
/// Direct users appear first (alphabetical case-insensitively), followed by teams (alphabetical
/// case-insensitively), deduplicated case-insensitively within each kind while preserving cleaned
/// display spelling.
pub fn summarize_pending_reviews(
    pr: &PullRequest,
    viewer: Option<&Viewer>,
) -> PendingReviewsSummary {
    let mut direct_by_key: BTreeMap<String, PendingReviewer> = BTreeMap::new();
    let mut team_by_key: BTreeMap<String, PendingReviewer> = BTreeMap::new();

    for req in &pr.review_requests {
        match req {
            ReviewRequest::Direct { login, .. } => {
                let clean = clean_single_line(login);
                if clean.is_empty() {
                    continue;
                }
                let key = clean.to_ascii_lowercase();
                let is_viewer = viewer.is_some_and(|v| v.is_login(&clean));
                direct_by_key.entry(key).or_insert(PendingReviewer::Direct {
                    login: clean,
                    is_viewer,
                });
            }
            ReviewRequest::Team { team_slug, .. } => {
                let clean = clean_single_line(team_slug);
                if clean.is_empty() {
                    continue;
                }
                let key = clean.to_ascii_lowercase();
                team_by_key
                    .entry(key)
                    .or_insert(PendingReviewer::Team { slug: clean });
            }
        }
    }

    let mut reviewers = Vec::with_capacity(direct_by_key.len() + team_by_key.len());
    reviewers.extend(direct_by_key.into_values());
    reviewers.extend(team_by_key.into_values());

    let completeness = if !pr.detail_loaded {
        PendingReviewsCompleteness::Unknown
    } else if pr.review_requests_truncated
        || pr
            .review_requests_total
            .is_some_and(|total| usize::try_from(total).unwrap_or(usize::MAX) > reviewers.len())
    {
        PendingReviewsCompleteness::Truncated {
            total_count: pr.review_requests_total,
        }
    } else {
        PendingReviewsCompleteness::Complete
    };

    PendingReviewsSummary {
        reviewers,
        completeness,
    }
}

/// Produces the plain-English readiness checklist displayed in the Details pane and hold dialogs.
pub fn readiness_items(pr: &PullRequest) -> Vec<ReadinessItem> {
    readiness_items_for_viewer(pr, None)
}

/// Produces the plain-English readiness checklist for Details.
///
/// Includes viewer-aware `"You"` formatting, independent approval and change-request lines,
/// faithful mergeability states, viewer thread breakdowns, and evidence-completeness warnings.
#[allow(clippy::too_many_lines)]
pub fn readiness_items_for_viewer(pr: &PullRequest, viewer: Option<&Viewer>) -> Vec<ReadinessItem> {
    let mut items = Vec::new();

    if pr.state == PrLifecycleState::Draft {
        items.push(ReadinessItem::new(
            ReadinessKind::Draft,
            ReadinessState::Pending,
            "Draft",
        ));
    }

    if is_stacked_base(pr) {
        items.push(ReadinessItem::new(
            ReadinessKind::StackedBase,
            ReadinessState::Pending,
            format!("Targets {} (stacked)", clean_single_line(&pr.base_branch)),
        ));
    }

    let check_rollup = rollup_required_checks(pr);
    let checks_item = match &check_rollup {
        CheckRollup::Passing => ReadinessItem::new(
            ReadinessKind::Checks,
            ReadinessState::Pass,
            "Required checks passing",
        ),
        CheckRollup::NoneConfigured => ReadinessItem::new(
            ReadinessKind::Checks,
            ReadinessState::Pass,
            "No required checks",
        ),
        CheckRollup::Failed(_) => {
            ReadinessItem::new(ReadinessKind::Checks, ReadinessState::Fail, "Checks failed")
        }
        CheckRollup::Running(_) => ReadinessItem::new(
            ReadinessKind::Checks,
            ReadinessState::Pending,
            "Checks running",
        ),
        CheckRollup::Unknown => ReadinessItem::new(
            ReadinessKind::Checks,
            ReadinessState::Pending,
            "Checks unknown",
        ),
    };
    items.push(checks_item);

    push_review_readiness_items(pr, viewer, &mut items);
    push_mergeability_readiness_item(pr, &check_rollup, &mut items);
    push_thread_and_completeness_readiness_items(pr, viewer, &mut items);

    items
}

fn push_mergeability_readiness_item(
    pr: &PullRequest,
    check_rollup: &CheckRollup,
    items: &mut Vec<ReadinessItem>,
) {
    if !pr.detail_loaded {
        items.push(ReadinessItem::new(
            ReadinessKind::Mergeability,
            ReadinessState::Pending,
            "Merge status unknown",
        ));
        return;
    }

    match pr.mergeability {
        Mergeability::Mergeable => items.push(ReadinessItem::new(
            ReadinessKind::Mergeability,
            ReadinessState::Pass,
            "No merge conflicts",
        )),
        Mergeability::Conflicting => items.push(ReadinessItem::new(
            ReadinessKind::Mergeability,
            ReadinessState::Fail,
            "Resolve merge conflicts",
        )),
        Mergeability::Behind => items.push(ReadinessItem::new(
            ReadinessKind::Mergeability,
            ReadinessState::Fail,
            format!("Branch behind {}", clean_single_line(&pr.base_branch)),
        )),
        Mergeability::Blocked => {
            if !is_blocked_explained(pr) && !pr.reviews_truncated && !pr.threads_truncated {
                items.push(ReadinessItem::new(
                    ReadinessKind::Mergeability,
                    ReadinessState::Fail,
                    "Blocked by repo rules",
                ));
            }
        }
        Mergeability::Unstable => match classify_unstable_checks(pr) {
            Some(UnstableChecksState::Pending(_)) => {
                if !matches!(
                    check_rollup,
                    CheckRollup::Failed(_) | CheckRollup::Running(_)
                ) {
                    items.push(ReadinessItem::new(
                        ReadinessKind::Mergeability,
                        ReadinessState::Pending,
                        "Checks running",
                    ));
                }
            }
            Some(UnstableChecksState::Failing) | None => {
                if !matches!(check_rollup, CheckRollup::Failed(_)) {
                    items.push(ReadinessItem::new(
                        ReadinessKind::Mergeability,
                        ReadinessState::Fail,
                        "Check failures reported",
                    ));
                }
            }
        },
        Mergeability::Unknown => items.push(ReadinessItem::new(
            ReadinessKind::Mergeability,
            ReadinessState::Pending,
            "Checking merge status",
        )),
    }
}

#[allow(clippy::too_many_lines)]
fn push_thread_and_completeness_readiness_items(
    pr: &PullRequest,
    viewer: Option<&Viewer>,
    items: &mut Vec<ReadinessItem>,
) {
    if !pr.detail_loaded {
        items.push(ReadinessItem::new(
            ReadinessKind::Threads,
            ReadinessState::Pending,
            "Threads unknown",
        ));
        return;
    }

    let ts = summarize_threads(pr, viewer);
    let viewer_is_reviewer = viewer.is_some_and(|v| !v.is_login(&pr.author));

    if pr.threads_truncated {
        if ts.open > 0 {
            let open_label = if ts.open == 1 {
                "At least 1 open thread \u{00B7} More not loaded".to_owned()
            } else {
                format!("At least {} open threads \u{00B7} More not loaded", ts.open)
            };
            items.push(ReadinessItem::new(
                ReadinessKind::Threads,
                ReadinessState::Fail,
                open_label,
            ));
        } else {
            items.push(ReadinessItem::new(
                ReadinessKind::Completeness,
                ReadinessState::Pending,
                "Review threads incomplete",
            ));
        }
    } else if ts.total > 0 {
        if ts.open == 0 {
            let base = if ts.total == 1 {
                "1 thread resolved".to_owned()
            } else {
                format!("{} threads resolved", ts.total)
            };
            let label = if viewer_is_reviewer
                && let Some(v_res) = ts.viewer_resolved
                && v_res > 0
            {
                format!("{base} ({v_res} yours)")
            } else {
                base
            };
            items.push(ReadinessItem::new(
                ReadinessKind::Threads,
                ReadinessState::Pass,
                label,
            ));
        } else if ts.resolved == 0 {
            let label = if ts.open == 1 {
                "1 open thread".to_owned()
            } else {
                format!("{} open threads", ts.open)
            };
            items.push(ReadinessItem::new(
                ReadinessKind::Threads,
                ReadinessState::Fail,
                label,
            ));
        } else {
            items.push(ReadinessItem::new(
                ReadinessKind::Threads,
                ReadinessState::Fail,
                format!(
                    "{} of {} threads resolved \u{00B7} {} open",
                    ts.resolved, ts.total, ts.open
                ),
            ));
        }

        if viewer_is_reviewer {
            if let (Some(v_res), Some(v_open)) = (ts.viewer_resolved, ts.viewer_open) {
                let v_total = v_res.saturating_add(v_open);
                // Show explicit viewer breakdown when threads are open or mixed with others.
                if v_total > 0 && ts.open > 0 {
                    let breakdown = match (v_res, v_open) {
                        (0, o) => format!("Your threads \u{00B7} {o} open"),
                        (r, 0) => format!("Your threads \u{00B7} {r} resolved"),
                        (r, o) => format!("Your threads \u{00B7} {r} resolved \u{00B7} {o} open"),
                    };
                    items.push(ReadinessItem::new(
                        ReadinessKind::Threads,
                        if v_open > 0 {
                            ReadinessState::Fail
                        } else {
                            ReadinessState::Pass
                        },
                        breakdown,
                    ));
                }
            } else if !pr.review_threads.is_empty() {
                items.push(ReadinessItem::new(
                    ReadinessKind::Completeness,
                    ReadinessState::Pending,
                    "Thread authors incomplete",
                ));
            }
        }
    }

    if pr.reviews_truncated {
        items.push(ReadinessItem::new(
            ReadinessKind::Completeness,
            ReadinessState::Pending,
            "Review history incomplete",
        ));
    }
}

fn format_reviewer_names(names: &[String], viewer: Option<&Viewer>, viewer_label: &str) -> String {
    names
        .iter()
        .map(|name| {
            if viewer.is_some_and(|v| v.is_login(name)) {
                viewer_label.to_owned()
            } else {
                name.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn push_review_readiness_items(
    pr: &PullRequest,
    viewer: Option<&Viewer>,
    items: &mut Vec<ReadinessItem>,
) {
    if !pr.detail_loaded {
        items.push(ReadinessItem::new(
            ReadinessKind::Approvals,
            ReadinessState::Pending,
            "Reviews unknown",
        ));
        return;
    }

    let reviews = summarize_reviews(pr);
    let clean_head = clean_single_line(&pr.head_sha);
    let viewer_approved_earlier = viewer.is_some_and(|v| {
        let key = v.login.to_ascii_lowercase();
        reviews
            .approver_commit_shas
            .get(&key)
            .and_then(Option::as_deref)
            .is_some_and(|sha| !clean_head.is_empty() && sha != clean_head)
    });
    let viewer_approver_label = if viewer_approved_earlier {
        "You (earlier)"
    } else {
        "You"
    };

    let approval_count = u32::try_from(reviews.approvers.len()).unwrap_or(u32::MAX);

    // Approval status and change requests are independent review facts: display both when they
    // coexist rather than hiding existing approvals behind a change request.
    let approval_item = if approval_count >= pr.required_approvals && !reviews.approvers.is_empty()
    {
        let label = if reviews.approvers.len() == 1
            && viewer.is_some_and(|v| v.is_login(&reviews.approvers[0]))
        {
            if viewer_approved_earlier {
                "You approved earlier".to_owned()
            } else {
                "You approved".to_owned()
            }
        } else {
            format!(
                "Approved by {}",
                format_reviewer_names(&reviews.approvers, viewer, viewer_approver_label)
            )
        };
        ReadinessItem::new(ReadinessKind::Approvals, ReadinessState::Pass, label)
    } else if pr.required_approvals == 0 {
        ReadinessItem::new(
            ReadinessKind::Approvals,
            ReadinessState::Pass,
            "No approvals required",
        )
    } else if approval_count == 0 {
        ReadinessItem::new(
            ReadinessKind::Approvals,
            ReadinessState::Pending,
            "No approvals yet",
        )
    } else {
        ReadinessItem::new(
            ReadinessKind::Approvals,
            ReadinessState::Pending,
            format!(
                "{approval_count} of {} approvals \u{00B7} {}",
                pr.required_approvals,
                format_reviewer_names(&reviews.approvers, viewer, viewer_approver_label)
            ),
        )
    };
    let has_changes_requested = !reviews.changes_requested_by.is_empty()
        || pr.review_decision == Some(ReviewDecision::ChangesRequested);
    if !has_changes_requested || approval_count > 0 {
        items.push(approval_item);
    }

    if !reviews.changes_requested_by.is_empty() {
        items.push(ReadinessItem::new(
            ReadinessKind::ChangesRequested,
            ReadinessState::Fail,
            if reviews.changes_requested_by.len() == 1
                && viewer.is_some_and(|v| v.is_login(&reviews.changes_requested_by[0]))
            {
                "You requested changes".to_owned()
            } else {
                format!(
                    "Changes requested by {}",
                    format_reviewer_names(&reviews.changes_requested_by, viewer, "You")
                )
            },
        ));
    } else if pr.review_decision == Some(ReviewDecision::ChangesRequested) {
        items.push(ReadinessItem::new(
            ReadinessKind::ChangesRequested,
            ReadinessState::Fail,
            "Changes requested",
        ));
    }
}

/// Returns `true` when an open PR satisfies every fail-closed merge-readiness gate.
///
/// Requires a non-draft, non-stacked PR with complete review and thread evidence, passing (or no)
/// required checks, clean merge status, met approvals, zero change requests, zero open threads,
/// and not already enqueued in a merge queue.
pub fn is_merge_ready(pr: &PullRequest) -> bool {
    if !pr.detail_loaded
        || pr.reviews_truncated
        || pr.threads_truncated
        || pr.state != PrLifecycleState::Open
        || pr.in_merge_queue
        || is_stacked_base(pr)
    {
        return false;
    }
    let checks_ok = matches!(
        rollup_required_checks(pr),
        CheckRollup::Passing | CheckRollup::NoneConfigured
    );
    if !checks_ok || pr.mergeability != Mergeability::Mergeable {
        return false;
    }
    let threads = summarize_threads(pr, None);
    if !threads.complete || threads.open > 0 {
        return false;
    }
    let reviews = summarize_reviews(pr);
    let approval_count = u32::try_from(reviews.approvers.len()).unwrap_or(u32::MAX);
    pr.review_decision != Some(ReviewDecision::ChangesRequested)
        && reviews.changes_requested_by.is_empty()
        && approval_count >= pr.required_approvals
}

/// Returns `true` when at least one non-author reviewer currently holds an effective approval on `pr`.
pub fn has_effective_approval(pr: &PullRequest) -> bool {
    !summarize_reviews(pr).approvers.is_empty()
}

/// Returns `true` when an idle pull request is eligible for direct commit-pinned merging without
/// launching a coding agent session.
///
/// Permitted ONLY for:
/// - `Role::Author` when the viewer does not have read-only repository permission, or
/// - `Role::Reviewer` when the pull request is maintainer-landed, GitHub affirmatively confirms
///   merge permission (`Admin`, `Maintain`, or `Write`), and at least one effective approval
///   exists (preventing accidental direct merge of an unreviewed PR on a `required_approvals = 0`
///   repository).
pub fn is_direct_merge_eligible(
    pr: &PullRequest,
    role: Role,
    maintainer_repos: &[String],
    has_active_session: bool,
    has_open_question: bool,
    has_open_hold: bool,
) -> bool {
    if has_active_session
        || has_open_question
        || has_open_hold
        || !is_merge_ready(pr)
        || !is_valid_full_sha(&pr.head_sha)
    {
        return false;
    }
    let role_allowed = match role {
        Role::Author => viewer_can_land(pr, role, maintainer_repos),
        Role::Reviewer => {
            viewer_can_land(pr, role, maintainer_repos)
                && !summarize_reviews(pr).approvers.is_empty()
        }
        Role::Lander => false,
    };
    if !role_allowed {
        return false;
    }
    pr.merge_queue_enabled
        || pr
            .repo_merge_methods
            .is_none_or(|methods| methods.preferred_method().is_some())
}

/// Maximum gap in seconds between consecutive same-author comment-only reviews with inline
/// comments (`ReviewVerdict::Commented` and `points_raised > 0`) to condense into a single
/// history entry (`5 minutes`).
pub const COMMENT_REVIEW_BURST_GAP_SECS: u64 = 5 * 60;

/// Condenses consecutive same-author comment-only review bursts for display without altering
/// persisted timeline events.
///
/// On GitHub, posting individual inline review comments ("Add single comment" or per-comment
/// REST calls) emits one `PullRequestReview` timeline node per comment with
/// `ReviewVerdict::Commented` and `points_raised = 1`. Adjacent same-author `Commented`
/// reviews with `points_raised > 0` (matching `is_bot`) within
/// [`COMMENT_REVIEW_BURST_GAP_SECS`] on the same local calendar day in `tz` merge into one
/// event summing `points_raised` (saturating) at the latest `(at, id)` timestamp.
///
/// Works identically on both oldest-first (`riposte history`) and newest-first (dashboard
/// Details) event slices, preserving exact reversal symmetry.
pub fn condense_history_events(events: &[PrEvent], tz: &TimeZone) -> Vec<PrEvent> {
    let mut out: Vec<PrEvent> = Vec::with_capacity(events.len());
    // Track the most recently merged raw event so oldest-first and newest-first scans partition
    // consecutive bursts identically.
    let mut active_burst: Option<(Timestamp, String, bool)> = None;

    for ev in events {
        if let PrEventKind::ReviewSubmitted {
            author,
            verdict: ReviewVerdict::Commented,
            is_bot,
            points_raised,
        } = &ev.kind
            && *points_raised > 0
        {
            let clean_author = clean_single_line(author);
            let can_merge = active_burst.as_ref().is_some_and(
                |(prev_raw_at, prev_clean_author, prev_is_bot)| {
                    !clean_author.is_empty()
                        && prev_clean_author.eq_ignore_ascii_case(&clean_author)
                        && *prev_is_bot == *is_bot
                        && prev_raw_at.as_second().abs_diff(ev.at.as_second())
                            <= COMMENT_REVIEW_BURST_GAP_SECS
                        && tz.to_datetime(*prev_raw_at).date() == tz.to_datetime(ev.at).date()
                },
            );

            if can_merge
                && let Some(last) = out.last_mut()
                && let PrEventKind::ReviewSubmitted {
                    author: last_author,
                    points_raised: last_points,
                    ..
                } = &mut last.kind
            {
                *last_points = last_points.saturating_add(*points_raised);
                if (ev.at, ev.id.as_str()) > (last.at, last.id.as_str()) {
                    last.at = ev.at;
                    last.id.clone_from(&ev.id);
                    last_author.clone_from(author);
                }
                active_burst = Some((ev.at, clean_author, *is_bot));
                continue;
            }

            active_burst = (!clean_author.is_empty()).then_some((ev.at, clean_author, *is_bot));
            out.push(ev.clone());
            continue;
        }

        active_burst = None;
        out.push(ev.clone());
    }

    out
}

/// One condensed newest-first entry for a brief pull request history summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefHistoryEntry {
    /// Representative newest event in this entry.
    pub event: PrEvent,
    /// Number of consecutive raw events collapsed into this entry (`>= 1`).
    pub count: usize,
    /// Distinct review targets grouped into a single review-request burst (populated for
    /// `ReviewRequested` entries).
    pub grouped_targets: Vec<ReviewTarget>,
}

const MERGE_CLOSED_WINDOW_SECS: i64 = 5;
const REVIEW_REQUEST_BURST_SECS: i64 = 600;

/// Normalizes raw pull request timeline events for display (newest-first) by removing synthetic
/// `Closed` events co-emitted by GitHub alongside a `Merged` event.
#[must_use]
pub fn normalize_display_history(events: &[PrEvent]) -> Vec<PrEvent> {
    let mut ordered: Vec<PrEvent> = events.to_vec();
    ordered.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.id.cmp(&a.id)));

    let merged_times: Vec<i64> = ordered
        .iter()
        .filter_map(|ev| matches!(ev.kind, PrEventKind::Merged { .. }).then_some(ev.at.as_second()))
        .collect();

    if merged_times.is_empty() {
        return ordered;
    }

    ordered.retain(|ev| {
        !matches!(ev.kind, PrEventKind::Closed)
            || !merged_times
                .iter()
                .any(|&m| (ev.at.as_second() - m).abs() <= MERGE_CLOSED_WINDOW_SECS)
    });
    ordered
}

fn review_target_key(target: &ReviewTarget) -> String {
    match target {
        ReviewTarget::User { login } => format!("u:{}", clean_single_line(login).to_lowercase()),
        ReviewTarget::Team { team_slug } => {
            format!("t:{}", clean_single_line(team_slug).to_lowercase())
        }
    }
}

fn dismissed_reviewer_key(kind: &PrEventKind) -> Option<String> {
    match kind {
        PrEventKind::ReviewDismissed {
            reviewer: Some(login),
            ..
        } => {
            let cleaned = clean_single_line(login);
            (!cleaned.is_empty()).then(|| cleaned.to_lowercase())
        }
        PrEventKind::ReviewSubmitted {
            author,
            verdict: ReviewVerdict::Dismissed,
            ..
        } => {
            let cleaned = clean_single_line(author);
            (!cleaned.is_empty()).then(|| cleaned.to_lowercase())
        }
        _ => None,
    }
}

const fn is_brief_history_milestone(kind: &PrEventKind) -> bool {
    matches!(
        kind,
        PrEventKind::Merged { .. }
            | PrEventKind::Closed
            | PrEventKind::ReviewSubmitted {
                is_bot: false,
                verdict: ReviewVerdict::Approved
                    | ReviewVerdict::ChangesRequested
                    | ReviewVerdict::Commented,
                ..
            }
    )
}

fn can_collapse_brief_event(prev: &PrEventKind, next: &PrEventKind) -> bool {
    match (prev, next) {
        (
            PrEventKind::CommitPushed {
                author: prev_author,
                ..
            },
            PrEventKind::CommitPushed {
                author: next_author,
                ..
            },
        ) => clean_single_line(prev_author).eq_ignore_ascii_case(&clean_single_line(next_author)),
        (PrEventKind::ThreadResolved { .. }, PrEventKind::ThreadResolved { .. }) => true,
        _ => match (dismissed_reviewer_key(prev), dismissed_reviewer_key(next)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        },
    }
}

/// Builds a concise, newest-first narrative summary of PR history for brief display.
///
/// - Removes synthetic `Closed` events co-emitted alongside `Merged` via
///   [`normalize_display_history`].
/// - Condenses consecutive same-author inline-comment review bursts via
///   [`condense_history_events`].
/// - Omits superseded `ReviewRequested` (once that reviewer submitted a newer review), superseded
///   `ReviewDismissed` (once that reviewer later approved), bot-only comments, and draft/ready
///   toggles when substantive events exist.
/// - Collapses consecutive same-author commit pushes, consecutive thread resolutions, consecutive
///   same-reviewer dismissals, and review-request bursts into grouped entries.
/// - When more entries remain than `max_entries`, selects key lifecycle beats (latest outcome,
///   latest verdict, prior review feedback, intervening fix push, active review request) in
///   newest-first chronological order rather than blindly slicing the top N items.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn summarize_brief_history(
    events: &[PrEvent],
    max_entries: usize,
    tz: &TimeZone,
) -> Vec<BriefHistoryEntry> {
    if events.is_empty() || max_entries == 0 {
        return Vec::new();
    }

    let ordered = normalize_display_history(events);
    let ordered = condense_history_events(&ordered, tz);

    let latest_merged_at = ordered
        .iter()
        .find_map(|ev| matches!(ev.kind, PrEventKind::Merged { .. }).then_some(ev.at));

    let mut latest_human_review_by_author: BTreeMap<String, Timestamp> = BTreeMap::new();
    let mut latest_human_approval_by_author: BTreeMap<String, Timestamp> = BTreeMap::new();
    for ev in &ordered {
        if let PrEventKind::ReviewSubmitted {
            author,
            verdict,
            is_bot: false,
            ..
        } = &ev.kind
        {
            let key = clean_single_line(author).to_lowercase();
            if key.is_empty() {
                continue;
            }
            if matches!(
                verdict,
                ReviewVerdict::Approved
                    | ReviewVerdict::ChangesRequested
                    | ReviewVerdict::Commented
            ) {
                latest_human_review_by_author
                    .entry(key.clone())
                    .and_modify(|ts| {
                        if ev.at > *ts {
                            *ts = ev.at;
                        }
                    })
                    .or_insert(ev.at);
            }
            if *verdict == ReviewVerdict::Approved {
                latest_human_approval_by_author
                    .entry(key)
                    .and_modify(|ts| {
                        if ev.at > *ts {
                            *ts = ev.at;
                        }
                    })
                    .or_insert(ev.at);
            }
        }
    }

    let is_bot_chatter = |kind: &PrEventKind| {
        matches!(
            kind,
            PrEventKind::CommentAdded { is_bot: true, .. }
                | PrEventKind::ReviewSubmitted {
                    is_bot: true,
                    verdict: ReviewVerdict::Commented,
                    ..
                }
        )
    };
    let has_non_bot = ordered.iter().any(|ev| !is_bot_chatter(&ev.kind));
    let has_substantive = ordered.iter().any(|ev| {
        !is_bot_chatter(&ev.kind)
            && !matches!(
                ev.kind,
                PrEventKind::ConvertedToDraft | PrEventKind::MarkedReadyForReview
            )
    });

    let mut condensed: Vec<BriefHistoryEntry> = Vec::with_capacity(ordered.len());
    for ev in ordered {
        if has_non_bot && is_bot_chatter(&ev.kind) {
            continue;
        }
        if has_substantive
            && matches!(
                ev.kind,
                PrEventKind::ConvertedToDraft | PrEventKind::MarkedReadyForReview
            )
        {
            continue;
        }
        if matches!(ev.kind, PrEventKind::ReviewRequested { .. })
            && latest_merged_at.is_some_and(|merged_at| merged_at >= ev.at)
        {
            continue;
        }
        if let PrEventKind::ReviewRequested {
            target: ReviewTarget::User { login },
        } = &ev.kind
        {
            let key = clean_single_line(login).to_lowercase();
            if latest_human_review_by_author
                .get(&key)
                .is_some_and(|&rev_at| rev_at >= ev.at)
            {
                continue;
            }
        }
        if let Some(reviewer_key) = dismissed_reviewer_key(&ev.kind)
            && latest_human_approval_by_author
                .get(&reviewer_key)
                .is_some_and(|&app_at| app_at >= ev.at)
        {
            continue;
        }

        if let PrEventKind::ReviewRequested { target } = &ev.kind {
            if let Some(last) = condensed.last_mut()
                && matches!(last.event.kind, PrEventKind::ReviewRequested { .. })
                && (last.event.at.as_second() - ev.at.as_second()).abs()
                    <= REVIEW_REQUEST_BURST_SECS
            {
                let key = review_target_key(target);
                if !last
                    .grouped_targets
                    .iter()
                    .any(|existing| review_target_key(existing) == key)
                {
                    last.grouped_targets.push(target.clone());
                }
                last.count = last.count.saturating_add(1);
                continue;
            }
            let grouped_targets = vec![target.clone()];
            condensed.push(BriefHistoryEntry {
                event: ev,
                count: 1,
                grouped_targets,
            });
            continue;
        }

        if let Some(last) = condensed.last_mut()
            && can_collapse_brief_event(&last.event.kind, &ev.kind)
        {
            last.count = last.count.saturating_add(1);
            continue;
        }
        condensed.push(BriefHistoryEntry {
            event: ev,
            count: 1,
            grouped_targets: Vec::new(),
        });
    }

    if condensed.len() <= max_entries {
        return condensed;
    }

    // Select high-signal narrative beats across the PR's lifecycle while preserving newest-first
    // chronological order.
    let mut selected: BTreeSet<usize> = BTreeSet::new();
    selected.insert(0);

    // Latest substantive human verdict (Approved or ChangesRequested).
    let latest_verdict_idx = condensed.iter().position(|e| {
        matches!(
            e.event.kind,
            PrEventKind::ReviewSubmitted {
                is_bot: false,
                verdict: ReviewVerdict::Approved | ReviewVerdict::ChangesRequested,
                ..
            }
        )
    });
    if let Some(idx) = latest_verdict_idx
        && selected.len() < max_entries
    {
        selected.insert(idx);
    }

    // Earlier human review feedback (changes requested, review comments, or human comment) older
    // than the latest verdict so prior review rounds stay visible.
    let search_from = latest_verdict_idx.map_or(1, |i| i + 1);
    let earlier_review_idx = condensed
        .iter()
        .enumerate()
        .skip(search_from)
        .find_map(|(i, e)| {
            matches!(
                e.event.kind,
                PrEventKind::ReviewSubmitted {
                    is_bot: false,
                    verdict: ReviewVerdict::ChangesRequested | ReviewVerdict::Commented,
                    ..
                } | PrEventKind::CommentAdded { is_bot: false, .. }
            )
            .then_some(i)
        });
    if let Some(idx) = earlier_review_idx
        && selected.len() < max_entries
    {
        selected.insert(idx);
    }

    // Most recent fix push between that earlier review and the latest verdict (or latest push).
    if selected.len() < max_entries {
        let fix_push_idx = earlier_review_idx
            .and_then(|rev_idx| {
                let start = latest_verdict_idx.map_or(0, |v| v + 1);
                (start..rev_idx)
                    .find(|&i| matches!(condensed[i].event.kind, PrEventKind::CommitPushed { .. }))
            })
            .or_else(|| {
                condensed
                    .iter()
                    .position(|e| matches!(e.event.kind, PrEventKind::CommitPushed { .. }))
            });
        if let Some(idx) = fix_push_idx {
            selected.insert(idx);
        }
    }

    // Active (still-pending) review request, if any.
    if selected.len() < max_entries
        && let Some(idx) = condensed
            .iter()
            .position(|e| matches!(e.event.kind, PrEventKind::ReviewRequested { .. }))
    {
        selected.insert(idx);
    }

    // Fill remaining slots with newest milestones first, then newest remaining events.
    for (idx, entry) in condensed.iter().enumerate() {
        if selected.len() >= max_entries {
            break;
        }
        if is_brief_history_milestone(&entry.event.kind) {
            selected.insert(idx);
        }
    }
    for idx in 0..condensed.len() {
        if selected.len() >= max_entries {
            break;
        }
        selected.insert(idx);
    }

    selected
        .into_iter()
        .map(|idx| condensed[idx].clone())
        .collect()
}

/// Counts completed review rounds on `pr`.
///
/// A round completes whenever a non-author (human or bot) raises review points — via a
/// `ChangesRequested` verdict, a review with `points_raised > 0`, or a comment — and commits are
/// subsequently pushed to address them. Multiple remarks before a push count as one round.
pub fn count_rounds(pr: &PullRequest) -> u32 {
    let mut indexed: Vec<(usize, &PrEvent)> = pr.timeline.iter().enumerate().collect();
    indexed.sort_by_key(|(idx, ev)| (ev.at, *idx));

    let mut awaiting_fix = false;
    let mut rounds = 0u32;

    for (_, event) in indexed {
        match &event.kind {
            PrEventKind::ReviewSubmitted {
                author,
                verdict,
                points_raised,
                ..
            } => {
                if !author.eq_ignore_ascii_case(&pr.author)
                    && (*verdict == ReviewVerdict::ChangesRequested || *points_raised > 0)
                {
                    awaiting_fix = true;
                }
            }
            PrEventKind::CommentAdded { author, .. } => {
                if !author.eq_ignore_ascii_case(&pr.author) {
                    awaiting_fix = true;
                }
            }
            PrEventKind::CommitPushed { .. } => {
                if awaiting_fix {
                    rounds = rounds.saturating_add(1);
                    awaiting_fix = false;
                }
            }
            PrEventKind::ReviewDismissed { .. }
            | PrEventKind::ReviewRequested { .. }
            | PrEventKind::ThreadResolved { .. }
            | PrEventKind::MarkedReadyForReview
            | PrEventKind::ConvertedToDraft
            | PrEventKind::Merged { .. }
            | PrEventKind::Closed
            | PrEventKind::Reopened => {}
        }
    }

    rounds
}

/// Returns the earliest timestamp of a non-author human review on `pr`.
///
/// Automated bot reviews never count as the first human review.
pub fn first_human_review_at(pr: &PullRequest) -> Option<Timestamp> {
    let from_reviews = pr
        .reviews
        .iter()
        .filter(|r| !r.is_bot && !r.author.eq_ignore_ascii_case(&pr.author))
        .map(|r| r.submitted_at)
        .min();

    let from_timeline = pr
        .timeline
        .iter()
        .filter_map(|ev| match &ev.kind {
            PrEventKind::ReviewSubmitted { author, is_bot, .. }
                if !is_bot && !author.eq_ignore_ascii_case(&pr.author) =>
            {
                Some(ev.at)
            }
            _ => None,
        })
        .min();

    match (from_reviews, from_timeline) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// Detects outstanding or newly arrived items on `pr` relevant to `role` and `viewer` since `seen`.
pub fn detect_news(
    pr: &PullRequest,
    role: Role,
    viewer: &Viewer,
    seen: Option<&SeenMarker>,
) -> Vec<PrNews> {
    seen.map_or_else(
        || detect_initial_news(pr, role, viewer),
        |marker| detect_incremental_news(pr, role, viewer, marker),
    )
}

fn detect_initial_news(pr: &PullRequest, role: Role, viewer: &Viewer) -> Vec<PrNews> {
    let mut news = Vec::new();
    match pr.state {
        PrLifecycleState::Merged => {
            news.push(PrNews::Merged { at: pr.merged_at });
            return news;
        }
        PrLifecycleState::Closed => {
            news.push(PrNews::Closed);
            return news;
        }
        PrLifecycleState::Open | PrLifecycleState::Draft => {}
    }

    let check_rollup = rollup_required_checks(pr);
    let unresolved = review_progress(pr).map_or(0, ReviewProgress::unresolved);

    match role {
        Role::Author => {
            let summary = summarize_reviews(pr);
            for reviewer in &summary.changes_requested_by {
                if reviewer.eq_ignore_ascii_case(&pr.author) {
                    continue;
                }
                if let Some(latest_cr) = pr
                    .reviews
                    .iter()
                    .filter(|r| {
                        r.author.eq_ignore_ascii_case(reviewer)
                            && r.verdict == ReviewVerdict::ChangesRequested
                    })
                    .max_by_key(|r| r.submitted_at)
                {
                    news.push(PrNews::ReviewSubmitted {
                        author: clean_single_line(&latest_cr.author),
                        verdict: latest_cr.verdict,
                        is_bot: latest_cr.is_bot,
                        at: latest_cr.submitted_at,
                    });
                }
            }
            if unresolved > 0 {
                news.push(PrNews::NewComments { count: unresolved });
            }
            if let CheckRollup::Failed(failed_checks) = check_rollup {
                news.push(PrNews::ChecksFailed { failed_checks });
            }
            if pr.mergeability == Mergeability::Conflicting {
                news.push(PrNews::MergeConflicts);
            }
            if is_merge_ready(pr) {
                news.push(PrNews::ReadyToMerge);
            }
        }
        Role::Reviewer => {
            if pr.review_requests.iter().any(|r| {
                matches!(r, ReviewRequest::Direct { login, .. } if viewer.is_login(login))
            }) {
                news.push(PrNews::ReviewRequested { direct: true });
            } else if pr.review_requests.iter().any(|r| {
                matches!(r, ReviewRequest::Team { team_slug, .. } if viewer.is_in_team(team_slug))
            }) {
                news.push(PrNews::ReviewRequested { direct: false });
            }
            if let CheckRollup::Failed(failed_checks) = check_rollup {
                news.push(PrNews::ChecksFailed { failed_checks });
            }
        }
        Role::Lander => {
            if let CheckRollup::Failed(failed_checks) = check_rollup {
                news.push(PrNews::ChecksFailed { failed_checks });
            }
            if pr.mergeability == Mergeability::Conflicting {
                news.push(PrNews::MergeConflicts);
            }
            if unresolved > 0 {
                news.push(PrNews::NewComments { count: unresolved });
            }
            if is_merge_ready(pr) {
                news.push(PrNews::ReadyToMerge);
            }
        }
    }

    news
}

fn collect_timeline_news(
    pr: &PullRequest,
    role: Role,
    viewer: &Viewer,
    marker: &SeenMarker,
    news: &mut Vec<PrNews>,
) -> (bool, u32) {
    let mut fresh_events: Vec<&PrEvent> = pr
        .timeline
        .iter()
        .filter(|ev| ev.at > marker.seen_at && !marker.seen_event_ids.iter().any(|id| id == &ev.id))
        .collect();
    fresh_events.sort_by_key(|ev| ev.at);

    let mut saw_commit_event = false;
    let mut new_comment_count = 0u32;

    for ev in fresh_events {
        match &ev.kind {
            PrEventKind::CommitPushed { sha, author } => {
                let relevant = match role {
                    Role::Reviewer | Role::Lander => true,
                    Role::Author => !author.eq_ignore_ascii_case(&pr.author),
                };
                if relevant {
                    saw_commit_event = true;
                    let clean_author = clean_single_line(author);
                    news.push(PrNews::NewCommits {
                        head_sha: clean_single_line(sha),
                        author: (!clean_author.is_empty()).then_some(clean_author),
                    });
                }
            }
            PrEventKind::ReviewSubmitted {
                author,
                verdict,
                is_bot,
                ..
            } => {
                if !author.eq_ignore_ascii_case(&pr.author) {
                    news.push(PrNews::ReviewSubmitted {
                        author: clean_single_line(author),
                        verdict: *verdict,
                        is_bot: *is_bot,
                        at: ev.at,
                    });
                }
            }
            PrEventKind::ReviewDismissed { reviewer, .. } => {
                let who = reviewer
                    .as_deref()
                    .map(clean_single_line)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "reviewer".to_owned());
                if !who.eq_ignore_ascii_case(&pr.author) {
                    news.push(PrNews::ReviewSubmitted {
                        author: who,
                        verdict: ReviewVerdict::Dismissed,
                        is_bot: false,
                        at: ev.at,
                    });
                }
            }
            PrEventKind::CommentAdded { author, .. } => {
                let relevant = match role {
                    Role::Author => !author.eq_ignore_ascii_case(&pr.author),
                    Role::Reviewer | Role::Lander => true,
                };
                if relevant {
                    new_comment_count = new_comment_count.saturating_add(1);
                }
            }
            PrEventKind::ReviewRequested { target } if role == Role::Reviewer => match target {
                ReviewTarget::User { login } if viewer.is_login(login) => {
                    news.push(PrNews::ReviewRequested { direct: true });
                }
                ReviewTarget::Team { team_slug } if viewer.is_in_team(team_slug) => {
                    news.push(PrNews::ReviewRequested { direct: false });
                }
                ReviewTarget::User { .. } | ReviewTarget::Team { .. } => {}
            },
            PrEventKind::ReviewRequested { .. }
            | PrEventKind::ThreadResolved { .. }
            | PrEventKind::MarkedReadyForReview
            | PrEventKind::ConvertedToDraft
            | PrEventKind::Merged { .. }
            | PrEventKind::Closed
            | PrEventKind::Reopened => {}
        }
    }

    (saw_commit_event, new_comment_count)
}

fn detect_incremental_news(
    pr: &PullRequest,
    role: Role,
    viewer: &Viewer,
    marker: &SeenMarker,
) -> Vec<PrNews> {
    let mut news = Vec::new();

    if pr.state == PrLifecycleState::Merged && marker.lifecycle_state != PrLifecycleState::Merged {
        news.push(PrNews::Merged { at: pr.merged_at });
        return news;
    }
    if pr.state == PrLifecycleState::Closed && marker.lifecycle_state != PrLifecycleState::Closed {
        news.push(PrNews::Closed);
        return news;
    }

    let (saw_commit_event, new_comment_count) =
        collect_timeline_news(pr, role, viewer, marker, &mut news);

    // Supplement with fresh reviews from `pr.reviews` in case heavy timeline churn pushed a
    // review event out of `timelineItems(last: 50)` or only `pr.reviews` was populated.
    let mut fresh_reviews: Vec<&Review> = pr
        .reviews
        .iter()
        .filter(|r| r.submitted_at > marker.seen_at && !r.author.eq_ignore_ascii_case(&pr.author))
        .collect();
    fresh_reviews.sort_by_key(|r| r.submitted_at);
    for review in fresh_reviews {
        let clean_author = clean_single_line(&review.author);
        let already_reported = news.iter().any(|item| {
            matches!(
                item,
                PrNews::ReviewSubmitted { author, verdict, at, .. }
                    if author.eq_ignore_ascii_case(&clean_author)
                        && *verdict == review.verdict
                        && *at == review.submitted_at
            )
        });
        if !already_reported {
            news.push(PrNews::ReviewSubmitted {
                author: clean_author,
                verdict: review.verdict,
                is_bot: review.is_bot,
                at: review.submitted_at,
            });
        }
    }

    // Detect head commit changes even when timeline events were omitted.
    let clean_head = clean_single_line(&pr.head_sha);
    if !saw_commit_event
        && matches!(role, Role::Reviewer | Role::Lander)
        && !clean_head.is_empty()
        && marker
            .head_sha
            .as_deref()
            .is_some_and(|prev| clean_single_line(prev) != clean_head)
    {
        news.push(PrNews::NewCommits {
            head_sha: clean_head,
            author: None,
        });
    }

    // Detect newly created threads even if individual CommentAdded events were absent.
    let extra_threads = pr.total_threads.saturating_sub(marker.total_threads);
    let comment_delta = new_comment_count.max(extra_threads);
    if comment_delta > 0 {
        news.push(PrNews::NewComments {
            count: comment_delta,
        });
    }

    if !marker.checks_failing
        && let CheckRollup::Failed(failed_checks) = rollup_required_checks(pr)
    {
        news.push(PrNews::ChecksFailed { failed_checks });
    }

    if !marker.conflicting && pr.mergeability == Mergeability::Conflicting {
        news.push(PrNews::MergeConflicts);
    }

    if matches!(role, Role::Author | Role::Lander) && !marker.was_merge_ready && is_merge_ready(pr)
    {
        news.push(PrNews::ReadyToMerge);
    }

    news
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(seconds: i64) -> Timestamp {
        Timestamp::from_second(seconds).expect("valid timestamp")
    }

    fn base_pr() -> PullRequest {
        PullRequest {
            key: PrKey::parse("acme/web-app#95").expect("valid PrKey"),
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
            head_sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
            head_pushed_at: Some(ts(1_766_300_000)),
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
    fn pr_key_validates_valid_and_invalid_inputs() {
        let key = PrKey::parse("acme/web-app#95").expect("valid slug");
        assert_eq!(key.owner(), "acme");
        assert_eq!(key.repo(), "web-app");
        assert_eq!(key.number(), 95);
        assert_eq!(key.repo_slug(), "acme/web-app");
        assert_eq!(key.slug(), "acme/web-app#95");
        assert_eq!(key.github_url(), "https://github.com/acme/web-app/pull/95");
        assert_eq!(
            PrKey::from_github_url("https://github.com/acme/web-app/pull/95").expect("valid URL"),
            key
        );

        // `.github` and single dots/underscores in repo names are valid on GitHub.
        let dot_repo = PrKey::parse("acme/.github#1").expect(".github is valid");
        assert_eq!(dot_repo.repo(), ".github");
        let dotted = PrKey::parse("a/web.app_v2#42").expect("dots and underscores valid");
        assert_eq!(
            dotted.github_url(),
            "https://github.com/a/web.app_v2/pull/42"
        );

        // Boundary lengths: 39-char owner and 100-char repo succeed; +1 fails.
        let max_owner = "a".repeat(39);
        let max_repo = "r".repeat(100);
        assert!(PrKey::new(&max_owner, &max_repo, 1).is_ok());
        assert!(PrKey::new("a".repeat(40), "web-app", 1).is_err());
        assert!(PrKey::new("acme", "r".repeat(101), 1).is_err());

        let bad_slugs = [
            "",
            "acme/web-app#0",
            "acme/web-app#095",
            "acme/web-app#-1",
            "acme/web-app#+1",
            "-acme/web-app#1",
            "acme-/web-app#1",
            "ac--me/web-app#1",
            "acme/..#1",
            "acme/.#1",
            "acme/web..app#1",
            "acme/../api#1",
            "acme/web/app#1",
            "acme\\api/web-app#1",
            "acme/web app#1",
            "acme/web-app#1?foo=bar",
            "acme/web-app#1#frag",
            "acme@evil/web-app#1",
            "acme:443/web-app#1",
            "acme/web-app\n#1",
            "acme/web-app#1 ",
        ];
        for bad in bad_slugs {
            assert!(
                PrKey::parse(bad).is_err(),
                "slug {bad:?} should be rejected"
            );
        }

        let bad_urls = [
            "http://github.com/acme/web-app/pull/95",
            "https://evil.github.com/acme/web-app/pull/95",
            "https://github.com.evil.example/acme/web-app/pull/95",
            "file:///acme/web-app/pull/95",
            "https://user@github.com/acme/web-app/pull/95",
            "https://github.com:443/acme/web-app/pull/95",
            "https://github.com/acme/web-app/issues/95",
            "https://github.com/acme/web-app/pull/95/files",
            "https://github.com/acme/web-app/pull/95/",
            "https://github.com/acme/web-app/pull/95?w=1",
            "https://github.com/acme/web-app/pull/95#discussion",
            "https://github.com/acme/../api/pull/95",
            "https://github.com/acme/web-app/pull/0",
        ];
        for bad in bad_urls {
            assert!(
                PrKey::from_github_url(bad).is_err(),
                "URL {bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn pr_key_validates_on_serde_deserialization() {
        let key = PrKey::parse("acme/web-app#95").expect("valid");
        let serialized = serde_json::to_string(&key).expect("serialize");
        assert_eq!(serialized, "\"acme/web-app#95\"");
        let parsed: PrKey = serde_json::from_str(&serialized).expect("deserialize");
        assert_eq!(parsed, key);

        // Object representation is also validated.
        let from_obj: PrKey = serde_json::from_str(r#"{"owner":"acme","repo":"api","number":121}"#)
            .expect("valid object");
        assert_eq!(from_obj.slug(), "acme/api#121");

        // Invalid values rejected in both string and object forms.
        assert!(serde_json::from_str::<PrKey>("\"acme/..#1\"").is_err());
        assert!(serde_json::from_str::<PrKey>("\"acme/web-app#0\"").is_err());
        assert!(
            serde_json::from_str::<PrKey>(r#"{"owner":"--bad","repo":"api","number":1}"#).is_err()
        );
        assert!(
            serde_json::from_str::<PrKey>(r#"{"owner":"acme","repo":"api","number":0}"#).is_err()
        );
    }

    #[test]
    fn update_bot_and_workflow_eligibility_enforce_role_rules() {
        let viewer = Viewer::with_teams("jonas", vec!["acme/web".to_owned()]);
        let update_bots = vec!["acme-renovate".to_owned()];

        assert!(is_update_bot("renovate[bot]", &update_bots));
        assert!(is_update_bot("dependabot", &update_bots));
        assert!(is_update_bot("acme-renovate[bot]", &update_bots));
        assert!(!is_update_bot("mina", &update_bots));

        // Own PR -> Defend only.
        let mut own_pr = base_pr();
        own_pr.author = "jonas".to_owned();
        assert_eq!(
            eligible_workflows(&own_pr, &viewer, &update_bots),
            vec![WorkflowKind::Defend]
        );

        // Teammate PR -> Attack only.
        let mut teammate_pr = base_pr();
        teammate_pr.author = "mina".to_owned();
        assert_eq!(
            eligible_workflows(&teammate_pr, &viewer, &update_bots),
            vec![WorkflowKind::Attack]
        );

        // Bot PR -> Fleche + optional Attack (never Defend).
        let mut bot_pr = base_pr();
        bot_pr.author = "renovate[bot]".to_owned();
        bot_pr.author_is_bot = true;
        assert_eq!(
            eligible_workflows(&bot_pr, &viewer, &update_bots),
            vec![WorkflowKind::Fleche, WorkflowKind::Attack]
        );

        // Closed and merged PRs -> no workflows.
        let mut merged = own_pr;
        merged.state = PrLifecycleState::Merged;
        assert_eq!(
            eligible_workflows(&merged, &viewer, &update_bots),
            Vec::<WorkflowKind>::new()
        );
        merged.state = PrLifecycleState::Closed;
        assert_eq!(
            eligible_workflows(&merged, &viewer, &update_bots),
            Vec::<WorkflowKind>::new()
        );
    }

    #[test]
    fn blockers_readiness_and_review_progress_cover_all_conditions() {
        let mut pr = base_pr();
        assert_eq!(review_progress(&pr), None);

        // Ready PR with approval and 3/3 resolved threads.
        pr.reviews.push(Review {
            author: "Mina".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: ts(1_766_300_300),
            is_bot: false,
            commit_sha: Some(pr.head_sha.clone()),
        });
        pr.resolved_threads = 3;
        pr.total_threads = 3;

        assert_eq!(blockers(&pr), Vec::<Blocker>::new());
        assert_eq!(
            review_progress(&pr),
            Some(ReviewProgress {
                resolved: 3,
                total: 3
            })
        );
        assert_eq!(review_progress(&pr).expect("some").filled_bar_cells(), 4);
        assert_eq!(
            readiness_items(&pr),
            vec![
                ReadinessItem::new(
                    ReadinessKind::Checks,
                    ReadinessState::Pass,
                    "Required checks passing",
                ),
                ReadinessItem::new(
                    ReadinessKind::Approvals,
                    ReadinessState::Pass,
                    "Approved by Mina",
                ),
                ReadinessItem::new(
                    ReadinessKind::Mergeability,
                    ReadinessState::Pass,
                    "No merge conflicts",
                ),
                ReadinessItem::new(
                    ReadinessKind::Threads,
                    ReadinessState::Pass,
                    "3 threads resolved",
                ),
            ]
        );

        // Blocked PR: draft, stacked base, failing check, conflicts, changes requested, unresolved.
        let mut blocked = base_pr();
        blocked.state = PrLifecycleState::Draft;
        blocked.base_branch = "feat/parent".to_owned();
        blocked.checks = Some(vec![CheckStatus::required(
            "lint",
            CheckConclusion::Failing,
        )]);
        blocked.mergeability = Mergeability::Conflicting;
        blocked.reviews.push(Review {
            author: "Aiko".to_owned(),
            verdict: ReviewVerdict::ChangesRequested,
            submitted_at: ts(1_766_300_400),
            is_bot: false,
            commit_sha: None,
        });
        blocked.resolved_threads = 1;
        blocked.total_threads = 3;

        let bs = blockers(&blocked);
        assert!(bs.contains(&Blocker::Draft));
        assert!(bs.contains(&Blocker::StackedBase {
            base_branch: "feat/parent".to_owned(),
            default_branch: "main".to_owned(),
        }));
        assert!(bs.contains(&Blocker::ChecksFailed {
            failed_checks: vec!["lint".to_owned()]
        }));
        assert!(bs.contains(&Blocker::MergeConflicts));
        assert!(bs.contains(&Blocker::ChangesRequested {
            reviewers: vec!["Aiko".to_owned()]
        }));
        assert!(bs.contains(&Blocker::UnresolvedPoints { count: 2 }));
        assert!(bs.contains(&Blocker::MissingApprovals {
            have: 0,
            required: 1
        }));
    }

    #[test]
    fn rounds_count_bot_remarks_while_first_human_review_excludes_bots() {
        let mut pr = base_pr();
        pr.timeline = vec![
            PrEvent {
                id: "e1".to_owned(),
                at: ts(100),
                kind: PrEventKind::ReviewSubmitted {
                    author: "lint-bot".to_owned(),
                    verdict: ReviewVerdict::Commented,
                    is_bot: true,
                    points_raised: 2,
                },
            },
            PrEvent {
                id: "e2".to_owned(),
                at: ts(200),
                kind: PrEventKind::CommitPushed {
                    sha: "aaa".to_owned(),
                    author: "jonas".to_owned(),
                },
            },
            PrEvent {
                id: "e3".to_owned(),
                at: ts(300),
                kind: PrEventKind::ReviewSubmitted {
                    author: "Mina".to_owned(),
                    verdict: ReviewVerdict::ChangesRequested,
                    is_bot: false,
                    points_raised: 1,
                },
            },
            PrEvent {
                id: "e4".to_owned(),
                at: ts(400),
                kind: PrEventKind::CommitPushed {
                    sha: "bbb".to_owned(),
                    author: "jonas".to_owned(),
                },
            },
            PrEvent {
                id: "e5".to_owned(),
                at: ts(500),
                kind: PrEventKind::ReviewSubmitted {
                    author: "Mina".to_owned(),
                    verdict: ReviewVerdict::Approved,
                    is_bot: false,
                    points_raised: 0,
                },
            },
        ];
        pr.reviews = vec![
            Review {
                author: "lint-bot".to_owned(),
                verdict: ReviewVerdict::Commented,
                submitted_at: ts(100),
                is_bot: true,
                commit_sha: None,
            },
            Review {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::ChangesRequested,
                submitted_at: ts(300),
                is_bot: false,
                commit_sha: None,
            },
            Review {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::Approved,
                submitted_at: ts(500),
                is_bot: false,
                commit_sha: None,
            },
        ];

        assert_eq!(count_rounds(&pr), 2);
        assert_eq!(first_human_review_at(&pr), Some(ts(300)));
    }

    #[test]
    fn detect_news_reports_per_role_changes_since_seen_marker() {
        let mut pr = base_pr();
        let viewer = Viewer::with_teams("jonas", vec!["acme/web".to_owned()]);
        let marker = SeenMarker {
            seen_at: ts(1_766_300_200),
            head_sha: Some("old-sha".to_owned()),
            resolved_threads: 0,
            total_threads: 0,
            checks_failing: false,
            conflicting: false,
            was_merge_ready: false,
            lifecycle_state: PrLifecycleState::Open,
            seen_event_ids: vec![],
        };

        pr.head_sha = "new-sha".to_owned();
        pr.total_threads = 2;
        pr.checks = Some(vec![CheckStatus::required(
            "test",
            CheckConclusion::Failing,
        )]);
        pr.mergeability = Mergeability::Conflicting;
        pr.timeline = vec![
            PrEvent {
                id: "ev-commit".to_owned(),
                at: ts(1_766_300_300),
                kind: PrEventKind::CommitPushed {
                    sha: "new-sha".to_owned(),
                    author: "jonas".to_owned(),
                },
            },
            PrEvent {
                id: "ev-rev".to_owned(),
                at: ts(1_766_300_350),
                kind: PrEventKind::ReviewSubmitted {
                    author: "Mina".to_owned(),
                    verdict: ReviewVerdict::ChangesRequested,
                    is_bot: false,
                    points_raised: 2,
                },
            },
        ];

        let author_news = detect_news(&pr, Role::Author, &viewer, Some(&marker));
        assert!(
            author_news
                .iter()
                .any(|n| matches!(n, PrNews::ReviewSubmitted { .. }))
        );
        assert!(
            author_news
                .iter()
                .any(|n| matches!(n, PrNews::NewComments { count: 2 }))
        );
        assert!(
            author_news
                .iter()
                .any(|n| matches!(n, PrNews::ChecksFailed { .. }))
        );
        assert!(
            author_news
                .iter()
                .any(|n| matches!(n, PrNews::MergeConflicts))
        );
        assert!(
            !author_news
                .iter()
                .any(|n| matches!(n, PrNews::NewCommits { .. }))
        );

        let reviewer_news = detect_news(&pr, Role::Reviewer, &viewer, Some(&marker));
        assert!(
            reviewer_news
                .iter()
                .any(|n| matches!(n, PrNews::NewCommits { .. }))
        );

        let lander_news = detect_news(&pr, Role::Lander, &viewer, Some(&marker));
        assert!(
            lander_news
                .iter()
                .any(|n| matches!(n, PrNews::NewCommits { .. }))
        );
        assert!(
            lander_news
                .iter()
                .any(|n| matches!(n, PrNews::MergeConflicts))
        );

        // Merged transition reports Merged immediately.
        pr.state = PrLifecycleState::Merged;
        pr.merged_at = Some(ts(1_766_300_900));
        assert_eq!(
            detect_news(&pr, Role::Author, &viewer, Some(&marker)),
            vec![PrNews::Merged {
                at: Some(ts(1_766_300_900))
            }]
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn relevance_filtering_and_review_verdict_precedence_work_deterministically() {
        let viewer = Viewer::with_teams("jonas", vec!["acme/web".to_owned()]);
        let owners = vec!["acme".to_owned()];
        let configured_repos = vec!["acme/web-app".to_owned()];
        let bots = vec!["acme-renovate".to_owned()];

        let mut pr = base_pr();
        assert!(is_relevant_pr(
            &pr,
            &viewer,
            &owners,
            &configured_repos,
            &[],
            &bots
        ));

        // Foreign owner is always excluded.
        pr.key = PrKey::parse("other-org/app#1").expect("valid");
        assert!(!is_relevant_pr(
            &pr,
            &viewer,
            &owners,
            &configured_repos,
            &[],
            &bots
        ));

        // Unrelated teammate PR is excluded until team or direct request arrives or repo is maintainer=true.
        pr.key = PrKey::parse("acme/api#10").expect("valid");
        pr.author = "mina".to_owned();
        assert!(!is_relevant_pr(
            &pr,
            &viewer,
            &owners,
            &configured_repos,
            &[],
            &bots
        ));
        assert!(is_relevant_pr(
            &pr,
            &viewer,
            &owners,
            &configured_repos,
            &["acme/api".to_owned()],
            &bots
        ));
        pr.review_requests.push(ReviewRequest::Team {
            team_slug: "acme/web".to_owned(),
            requested_at: None,
        });
        assert!(is_relevant_pr(
            &pr,
            &viewer,
            &owners,
            &configured_repos,
            &[],
            &bots
        ));

        // Closed PR is excluded; merged PR included only if authored or reviewed.
        pr.state = PrLifecycleState::Closed;
        assert!(!is_relevant_pr(
            &pr,
            &viewer,
            &owners,
            &configured_repos,
            &[],
            &bots
        ));
        pr.state = PrLifecycleState::Merged;
        assert!(!is_relevant_pr(
            &pr,
            &viewer,
            &owners,
            &configured_repos,
            &[],
            &bots
        ));
        pr.reviews.push(Review {
            author: "jonas".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: ts(200),
            is_bot: false,
            commit_sha: None,
        });
        assert!(is_relevant_pr(
            &pr,
            &viewer,
            &owners,
            &configured_repos,
            &[],
            &bots
        ));

        // Comment-only review does not clobber approval; later ChangesRequested does.
        let mut reviewed = base_pr();
        reviewed.reviews = vec![
            Review {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::Approved,
                submitted_at: ts(100),
                is_bot: false,
                commit_sha: None,
            },
            Review {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::Commented,
                submitted_at: ts(150),
                is_bot: false,
                commit_sha: None,
            },
        ];
        assert!(is_merge_ready(&reviewed));

        reviewed.reviews.push(Review {
            author: "Mina".to_owned(),
            verdict: ReviewVerdict::ChangesRequested,
            submitted_at: ts(200),
            is_bot: false,
            commit_sha: None,
        });
        assert!(!is_merge_ready(&reviewed));
    }

    #[test]
    fn readiness_distinguishes_unknown_checks_from_no_required_checks() {
        let mut unknown = base_pr();
        unknown.checks = None;
        unknown.mergeability = Mergeability::Unknown;
        unknown.required_approvals = 2;
        let items = readiness_items(&unknown);
        assert_eq!(
            items[0],
            ReadinessItem::new(
                ReadinessKind::Checks,
                ReadinessState::Pending,
                "Checks unknown",
            )
        );
        assert_eq!(
            items[1],
            ReadinessItem::new(
                ReadinessKind::Approvals,
                ReadinessState::Pending,
                "No approvals yet",
            )
        );
        assert_eq!(
            items[2],
            ReadinessItem::new(
                ReadinessKind::Mergeability,
                ReadinessState::Pending,
                "Checking merge status",
            )
        );

        let mut none_configured = base_pr();
        none_configured.checks = Some(vec![]);
        none_configured.required_approvals = 0;
        let items_none = readiness_items(&none_configured);
        assert_eq!(
            items_none[0],
            ReadinessItem::new(
                ReadinessKind::Checks,
                ReadinessState::Pass,
                "No required checks",
            )
        );
        assert_eq!(
            items_none[1],
            ReadinessItem::new(
                ReadinessKind::Approvals,
                ReadinessState::Pass,
                "No approvals required",
            )
        );
        assert!(is_merge_ready(&none_configured));
    }

    #[test]
    fn detect_news_handles_initial_state_dedup_and_no_changes() {
        let mut pr = base_pr();
        let viewer = Viewer::new("jonas");
        pr.reviews.push(Review {
            author: "Mina".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: ts(1_766_300_300),
            is_bot: false,
            commit_sha: Some(pr.head_sha.clone()),
        });

        // Initial inspection of a ready PR reports ReadyToMerge to Author and Lander.
        assert_eq!(
            detect_news(&pr, Role::Author, &viewer, None),
            vec![PrNews::ReadyToMerge]
        );
        assert_eq!(
            detect_news(&pr, Role::Lander, &viewer, None),
            vec![PrNews::ReadyToMerge]
        );

        // Unchanged marker produces zero news.
        let mut marker = SeenMarker::from_pr(&pr, ts(1_766_300_400));
        marker.seen_event_ids.push("ev-1".to_owned());
        pr.timeline.push(PrEvent {
            id: "ev-1".to_owned(),
            at: ts(1_766_300_500),
            kind: PrEventKind::CommentAdded {
                author: "Mina".to_owned(),
                is_bot: false,
            },
        });
        assert_eq!(
            detect_news(&pr, Role::Author, &viewer, Some(&marker)),
            Vec::<PrNews>::new()
        );

        // Closed transition reports Closed.
        pr.state = PrLifecycleState::Closed;
        assert_eq!(
            detect_news(&pr, Role::Reviewer, &viewer, Some(&marker)),
            vec![PrNews::Closed]
        );
    }

    #[test]
    fn stacked_pr_is_never_merge_ready_even_when_approved_and_green() {
        let mut pr = base_pr();
        pr.base_branch = "feat/parent".to_owned();
        pr.default_branch = "main".to_owned();
        pr.resolved_threads = 2;
        pr.total_threads = 2;
        pr.reviews.push(Review {
            author: "Mina".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: ts(1_766_300_300),
            is_bot: false,
            commit_sha: Some(pr.head_sha.clone()),
        });

        assert!(is_stacked_base(&pr));
        assert!(blockers(&pr).contains(&Blocker::StackedBase {
            base_branch: "feat/parent".to_owned(),
            default_branch: "main".to_owned(),
        }));
        assert!(!is_merge_ready(&pr));

        let viewer = Viewer::new("jonas");
        assert!(
            !detect_news(&pr, Role::Author, &viewer, None).contains(&PrNews::ReadyToMerge),
            "stacked PR must not emit ReadyToMerge news"
        );

        // Distinct raw Git ref containing an invisible zero-width character must not bypass the
        // stacked-base guard by collapsing to "main" after display sanitization.
        pr.base_branch = "ma\u{200B}in".to_owned();
        assert!(is_stacked_base(&pr));
        assert!(!is_merge_ready(&pr));
        assert!(blockers(&pr).contains(&Blocker::StackedBase {
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
        }));
    }

    #[test]
    fn readiness_news_fires_on_check_recovery_and_does_not_repeat_on_unrelated_comments() {
        let viewer = Viewer::new("jonas");

        // Case 1: Failing check turns green with zero new timeline events -> emits ReadyToMerge.
        let mut pr = base_pr();
        pr.reviews.push(Review {
            author: "Mina".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: ts(1_766_300_100),
            is_bot: false,
            commit_sha: Some(pr.head_sha.clone()),
        });
        pr.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Failing)]);
        let marker_not_ready = SeenMarker::from_pr(&pr, ts(1_766_300_200));
        assert!(!marker_not_ready.was_merge_ready);

        pr.checks = Some(vec![CheckStatus::required("ci", CheckConclusion::Passing)]);
        assert_eq!(
            detect_news(&pr, Role::Author, &viewer, Some(&marker_not_ready)),
            vec![PrNews::ReadyToMerge]
        );
        assert_eq!(
            detect_news(&pr, Role::Lander, &viewer, Some(&marker_not_ready)),
            vec![PrNews::ReadyToMerge]
        );

        // Case 2: Already-ready PR receives an unrelated comment -> does NOT re-emit ReadyToMerge.
        let marker_ready = SeenMarker::from_pr(&pr, ts(1_766_300_300));
        assert!(marker_ready.was_merge_ready);
        pr.timeline.push(PrEvent {
            id: "ev-note".to_owned(),
            at: ts(1_766_300_400),
            kind: PrEventKind::CommentAdded {
                author: "Aiko".to_owned(),
                is_bot: false,
            },
        });
        let news = detect_news(&pr, Role::Author, &viewer, Some(&marker_ready));
        assert_eq!(news, vec![PrNews::NewComments { count: 1 }]);
        assert!(!news.contains(&PrNews::ReadyToMerge));

        // Legacy SeenMarker JSON without `was_merge_ready` defaults to false.
        let legacy_json = r#"{
            "seen_at": "2026-12-21T10:00:00Z",
            "head_sha": null,
            "resolved_threads": 0,
            "total_threads": 0,
            "checks_failing": false,
            "conflicting": false,
            "lifecycle_state": "open",
            "seen_event_ids": []
        }"#;
        let parsed: SeenMarker = serde_json::from_str(legacy_json).expect("legacy SeenMarker");
        assert!(!parsed.was_merge_ready);
    }

    #[test]
    fn reviewer_news_filters_review_requests_to_viewer_or_viewer_teams() {
        let mina = Viewer::with_teams("mina", vec!["acme/web".to_owned()]);

        // Initial requests for another user (jonas) or another team (acme/api) do not alert mina.
        let mut pr = base_pr();
        pr.author = "aiko".to_owned();
        pr.review_requests = vec![
            ReviewRequest::Direct {
                login: "jonas".to_owned(),
                requested_at: Some(ts(1_766_300_100)),
            },
            ReviewRequest::Team {
                team_slug: "acme/api".to_owned(),
                requested_at: Some(ts(1_766_300_100)),
            },
        ];
        assert_eq!(
            detect_news(&pr, Role::Reviewer, &mina, None),
            Vec::<PrNews>::new()
        );

        // Team request for mina's team triggers indirect review news.
        pr.review_requests.push(ReviewRequest::Team {
            team_slug: "ACME/WEB".to_owned(),
            requested_at: Some(ts(1_766_300_150)),
        });
        assert_eq!(
            detect_news(&pr, Role::Reviewer, &mina, None),
            vec![PrNews::ReviewRequested { direct: false }]
        );

        // Direct request for mina takes precedence over team request.
        pr.review_requests.push(ReviewRequest::Direct {
            login: "Mina".to_owned(),
            requested_at: Some(ts(1_766_300_160)),
        });
        assert_eq!(
            detect_news(&pr, Role::Reviewer, &mina, None),
            vec![PrNews::ReviewRequested { direct: true }]
        );

        // Incremental timeline review requests also filter strictly to mina / acme/web.
        let marker = SeenMarker::from_pr(&pr, ts(1_766_300_200));
        pr.timeline.push(PrEvent {
            id: "req-other-user".to_owned(),
            at: ts(1_766_300_300),
            kind: PrEventKind::ReviewRequested {
                target: ReviewTarget::User {
                    login: "jonas".to_owned(),
                },
            },
        });
        pr.timeline.push(PrEvent {
            id: "req-other-team".to_owned(),
            at: ts(1_766_300_310),
            kind: PrEventKind::ReviewRequested {
                target: ReviewTarget::Team {
                    team_slug: "acme/api".to_owned(),
                },
            },
        });
        assert_eq!(
            detect_news(&pr, Role::Reviewer, &mina, Some(&marker)),
            Vec::<PrNews>::new()
        );

        pr.timeline.push(PrEvent {
            id: "req-mina-team".to_owned(),
            at: ts(1_766_300_320),
            kind: PrEventKind::ReviewRequested {
                target: ReviewTarget::Team {
                    team_slug: "acme/web".to_owned(),
                },
            },
        });
        pr.timeline.push(PrEvent {
            id: "req-mina-direct".to_owned(),
            at: ts(1_766_300_330),
            kind: PrEventKind::ReviewRequested {
                target: ReviewTarget::User {
                    login: "Mina".to_owned(),
                },
            },
        });
        assert_eq!(
            detect_news(&pr, Role::Reviewer, &mina, Some(&marker)),
            vec![
                PrNews::ReviewRequested { direct: false },
                PrNews::ReviewRequested { direct: true },
            ]
        );
    }

    #[test]
    fn detect_news_sanitizes_commit_shas_from_timeline_and_pr_head() {
        let viewer = Viewer::new("mina");
        let clean_sha = "628df8714c30bd291a2b315ddbe87dd5a2a3b841";
        let hostile_sha = format!("\x1b[2J\u{202E}{clean_sha}\x1b[0m");

        // Fallback path (no CommitPushed timeline event, raw pr.head_sha changed).
        let mut pr_fallback = base_pr();
        let marker = SeenMarker::from_pr(&pr_fallback, ts(1_766_300_200));
        pr_fallback.head_sha = hostile_sha.clone();
        let news_fallback = detect_news(&pr_fallback, Role::Reviewer, &viewer, Some(&marker));
        assert_eq!(
            news_fallback,
            vec![PrNews::NewCommits {
                head_sha: clean_sha.to_owned(),
                author: None,
            }]
        );

        // Timeline CommitPushed path.
        let mut pr_timeline = base_pr();
        let marker2 = SeenMarker::from_pr(&pr_timeline, ts(1_766_300_200));
        pr_timeline.timeline.push(PrEvent {
            id: "ev-push".to_owned(),
            at: ts(1_766_300_300),
            kind: PrEventKind::CommitPushed {
                sha: hostile_sha,
                author: "\x1b[31mJonas\x1b[0m".to_owned(),
            },
        });
        let news_timeline = detect_news(&pr_timeline, Role::Reviewer, &viewer, Some(&marker2));
        assert_eq!(
            news_timeline,
            vec![PrNews::NewCommits {
                head_sha: clean_sha.to_owned(),
                author: Some("Jonas".to_owned()),
            }]
        );
    }

    #[test]
    fn pr_news_immediate_watch_decision_distinguishes_formal_decisions_from_bursts() {
        let now = ts(1_766_300_500);

        assert!(PrNews::Merged { at: Some(now) }.is_immediate_watch_decision());
        assert!(PrNews::Closed.is_immediate_watch_decision());
        for verdict in [
            ReviewVerdict::Approved,
            ReviewVerdict::ChangesRequested,
            ReviewVerdict::Dismissed,
        ] {
            assert!(
                PrNews::ReviewSubmitted {
                    author: "Mina".to_owned(),
                    verdict,
                    is_bot: false,
                    at: now,
                }
                .is_immediate_watch_decision(),
                "{verdict:?} must wake watch immediately"
            );
            assert!(
                PrNews::ReviewSubmitted {
                    author: "acme-bot".to_owned(),
                    verdict,
                    is_bot: true,
                    at: now,
                }
                .is_immediate_watch_decision(),
                "bot {verdict:?} must wake watch immediately"
            );
        }

        assert!(
            !PrNews::ReviewSubmitted {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::Commented,
                is_bot: false,
                at: now,
            }
            .is_immediate_watch_decision()
        );
        assert!(!PrNews::NewComments { count: 2 }.is_immediate_watch_decision());
        assert!(
            !PrNews::NewCommits {
                head_sha: "a".repeat(40),
                author: Some("Jonas".to_owned()),
            }
            .is_immediate_watch_decision()
        );
        assert!(
            !PrNews::ChecksFailed {
                failed_checks: vec!["ci".to_owned()],
            }
            .is_immediate_watch_decision()
        );
        assert!(!PrNews::MergeConflicts.is_immediate_watch_decision());
        assert!(!PrNews::ReviewRequested { direct: true }.is_immediate_watch_decision());
        assert!(!PrNews::ReadyToMerge.is_immediate_watch_decision());
    }

    #[test]
    fn detect_news_handles_superseded_initial_changes_and_reviews_fallback() {
        let viewer = Viewer::new("jonas");
        let t0 = ts(1_766_300_200);

        // 1. Initial news must not re-emit a historical ChangesRequested superseded by Approved.
        let mut pr = base_pr();
        pr.reviews = vec![
            Review {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::ChangesRequested,
                submitted_at: ts(t0.as_second() - 120),
                is_bot: false,
                commit_sha: None,
            },
            Review {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::Approved,
                submitted_at: ts(t0.as_second() - 60),
                is_bot: false,
                commit_sha: None,
            },
        ];
        let initial = detect_news(&pr, Role::Author, &viewer, None);
        assert!(
            !initial.iter().any(|n| matches!(
                n,
                PrNews::ReviewSubmitted {
                    verdict: ReviewVerdict::ChangesRequested,
                    ..
                }
            )),
            "superseded ChangesRequested must not appear in initial news: {initial:?}"
        );

        // 2. Incremental news detects a fresh review from `pr.reviews` even if absent from timeline,
        //    and deduplicates when also present in timeline.
        let marker = SeenMarker::from_pr(&pr, t0);
        let new_review_at = ts(t0.as_second() + 30);
        pr.reviews.push(Review {
            author: "Aiko".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: new_review_at,
            is_bot: false,
            commit_sha: None,
        });
        let inc_reviews_only = detect_news(&pr, Role::Author, &viewer, Some(&marker));
        assert_eq!(
            inc_reviews_only
                .iter()
                .filter(|n| matches!(
                    n,
                    PrNews::ReviewSubmitted {
                        author,
                        verdict: ReviewVerdict::Approved,
                        ..
                    } if author == "Aiko"
                ))
                .count(),
            1
        );

        pr.timeline.push(PrEvent {
            id: "ev-aiko-approve".to_owned(),
            at: new_review_at,
            kind: PrEventKind::ReviewSubmitted {
                author: "Aiko".to_owned(),
                verdict: ReviewVerdict::Approved,
                is_bot: false,
                points_raised: 0,
            },
        });
        let inc_both = detect_news(&pr, Role::Author, &viewer, Some(&marker));
        assert_eq!(
            inc_both
                .iter()
                .filter(|n| matches!(
                    n,
                    PrNews::ReviewSubmitted {
                        author,
                        verdict: ReviewVerdict::Approved,
                        ..
                    } if author == "Aiko"
                ))
                .count(),
            1,
            "duplicate timeline + reviews entry must be deduplicated"
        );
    }

    #[test]
    fn relevance_filtering_scopes_update_bots_to_configured_repos() {
        let viewer = Viewer::with_teams("jonas", vec!["acme/web".to_owned()]);
        let owners = vec!["acme".to_owned()];
        let configured_repos = vec!["acme/web-app".to_owned()];
        let bots = vec!["acme-renovate".to_owned()];

        let mut bot_pr = base_pr();
        bot_pr.key = PrKey::parse("acme/other-tool#2").expect("valid");
        bot_pr.author = "dependabot[bot]".to_owned();
        bot_pr.author_is_bot = true;
        assert!(!is_relevant_pr(
            &bot_pr,
            &viewer,
            &owners,
            &configured_repos,
            &[],
            &bots
        ));
        assert!(!is_relevant_pr(&bot_pr, &viewer, &owners, &[], &[], &bots));

        bot_pr.review_requests.push(ReviewRequest::Direct {
            login: "jonas".to_owned(),
            requested_at: None,
        });
        assert!(is_relevant_pr(&bot_pr, &viewer, &owners, &[], &[], &bots));

        bot_pr.review_requests.clear();
        bot_pr.key = PrKey::parse("acme/web-app#3").expect("valid");
        assert!(is_relevant_pr(
            &bot_pr,
            &viewer,
            &owners,
            &configured_repos,
            &[],
            &bots
        ));
    }

    #[test]
    fn github_owner_and_login_validators_reject_injection_payloads() {
        for valid_owner in ["a", "acme", "acme-org-1", &"a".repeat(39)] {
            assert!(is_valid_github_owner(valid_owner), "owner {valid_owner:?}");
            assert!(is_valid_github_login(valid_owner), "login {valid_owner:?}");
        }
        for valid_bot in ["renovate[bot]", "dependabot[bot]", "acme-renovate[bot]"] {
            assert!(
                !is_valid_github_owner(valid_bot),
                "owner must reject [bot]: {valid_bot:?}"
            );
            assert!(is_valid_github_login(valid_bot), "bot login {valid_bot:?}");
        }
        for invalid in [
            "",
            "[bot]",
            "-acme",
            "acme-",
            "acme--org",
            &"a".repeat(40),
            "bot is:private org:other",
            "bot\nauthor:evil",
            "bot\" OR is:private",
            "bot(evil)",
            "renovate[bot][bot]",
            "renovate[BOT]",
            "app/renovate",
            "acme\x1b[31m",
        ] {
            assert!(!is_valid_github_owner(invalid), "owner reject {invalid:?}");
            assert!(!is_valid_github_login(invalid), "login reject {invalid:?}");
        }
    }

    #[test]
    fn summarize_pending_reviews_deduplicates_orders_and_tracks_completeness() {
        let viewer = Viewer::with_teams("Jonas", vec!["WEB".to_owned()]);
        let mut pr = base_pr();
        pr.review_requests = vec![
            ReviewRequest::Team {
                team_slug: "WEB".to_owned(),
                requested_at: None,
            },
            ReviewRequest::Direct {
                login: "Mina".to_owned(),
                requested_at: None,
            },
            ReviewRequest::Direct {
                login: "aiko".to_owned(),
                requested_at: None,
            },
            ReviewRequest::Direct {
                login: "AIKO".to_owned(),
                requested_at: None,
            },
            ReviewRequest::Direct {
                login: "jonas".to_owned(),
                requested_at: None,
            },
            ReviewRequest::Team {
                team_slug: "api".to_owned(),
                requested_at: None,
            },
            ReviewRequest::Team {
                team_slug: "web".to_owned(),
                requested_at: None,
            },
        ];

        let summary = summarize_pending_reviews(&pr, Some(&viewer));
        assert_eq!(summary.completeness, PendingReviewsCompleteness::Complete);
        assert_eq!(
            summary.display_names(),
            vec!["aiko", "You", "Mina", "team api", "team WEB"]
        );
        assert_eq!(
            summary.details_label().as_deref(),
            Some("Pending reviews (5)")
        );

        // Truncated with known totalCount.
        pr.review_requests_truncated = true;
        pr.review_requests_total = Some(24);
        let truncated = summarize_pending_reviews(&pr, Some(&viewer));
        assert_eq!(
            truncated.completeness,
            PendingReviewsCompleteness::Truncated {
                total_count: Some(24)
            }
        );
        assert_eq!(
            truncated.details_label().as_deref(),
            Some("Pending reviews (24) \u{00B7} 5 shown")
        );

        // Truncated without totalCount.
        pr.review_requests_total = None;
        let truncated_no_total = summarize_pending_reviews(&pr, Some(&viewer));
        assert_eq!(
            truncated_no_total.details_label().as_deref(),
            Some("Pending reviews (5 shown)")
        );

        // Overview-only snapshot reports unknown rather than empty.
        let mut overview = base_pr();
        overview.detail_loaded = false;
        let unknown = summarize_pending_reviews(&overview, Some(&viewer));
        assert_eq!(unknown.completeness, PendingReviewsCompleteness::Unknown);
        assert_eq!(
            unknown.details_label().as_deref(),
            Some("Review requests unknown")
        );
        assert!(!is_merge_ready(&overview));

        // Truncated without totalCount and zero loaded reviewers reports unknown rather than 0 shown.
        let mut truncated_empty = base_pr();
        truncated_empty.review_requests_truncated = true;
        let truncated_empty_summary = summarize_pending_reviews(&truncated_empty, Some(&viewer));
        assert_eq!(
            truncated_empty_summary.details_label().as_deref(),
            Some("Review requests unknown")
        );

        // Complete empty list omits the pending label.
        let empty = summarize_pending_reviews(&base_pr(), Some(&viewer));
        assert_eq!(empty.details_label(), None);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn readiness_items_show_coexisting_verdicts_partial_approvals_and_labeled_points() {
        let viewer = Viewer::new("jonas");
        let mut pr = base_pr();
        pr.author = "aiko".to_owned();
        pr.required_approvals = 2;
        pr.reviews = vec![
            Review {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::Approved,
                submitted_at: ts(1_766_300_300),
                is_bot: false,
                commit_sha: None,
            },
            Review {
                author: "jonas".to_owned(),
                verdict: ReviewVerdict::ChangesRequested,
                submitted_at: ts(1_766_300_400),
                is_bot: false,
                commit_sha: None,
            },
        ];
        pr.resolved_threads = 2;
        pr.total_threads = 3;

        let items = readiness_items_for_viewer(&pr, Some(&viewer));
        assert!(items.contains(&ReadinessItem::new(
            ReadinessKind::Approvals,
            ReadinessState::Pending,
            "1 of 2 approvals \u{00B7} Mina",
        )));
        assert!(items.contains(&ReadinessItem::new(
            ReadinessKind::ChangesRequested,
            ReadinessState::Fail,
            "You requested changes",
        )));
        assert!(items.contains(&ReadinessItem::new(
            ReadinessKind::Threads,
            ReadinessState::Fail,
            "2 of 3 threads resolved \u{00B7} 1 open",
        )));

        // Pending reviews are informational and do NOT block is_merge_ready.
        let mut ready_with_pending = base_pr();
        ready_with_pending.reviews.push(Review {
            author: "Mina".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: ts(1_766_300_300),
            is_bot: false,
            commit_sha: None,
        });
        ready_with_pending
            .review_requests
            .push(ReviewRequest::Direct {
                login: "Aiko".to_owned(),
                requested_at: None,
            });
        assert!(is_merge_ready(&ready_with_pending));
        let mina = Viewer::new("mina");
        let approvals = readiness_items_for_viewer(&ready_with_pending, Some(&mina));
        assert!(approvals.iter().any(|item| item.label == "You approved"));

        // ReviewProgress list and details labels cover singular/plural/partial forms.
        assert_eq!(
            ReviewProgress {
                resolved: 0,
                total: 1
            }
            .list_label(),
            "1 open point"
        );
        assert_eq!(
            ReviewProgress {
                resolved: 0,
                total: 1
            }
            .details_label(),
            "1 open point"
        );
        assert_eq!(
            ReviewProgress {
                resolved: 1,
                total: 1
            }
            .list_label(),
            "1 point resolved"
        );
        assert_eq!(
            ReviewProgress {
                resolved: 2,
                total: 2
            }
            .list_label(),
            "2 points resolved"
        );
        assert_eq!(
            ReviewProgress {
                resolved: 12,
                total: 15
            }
            .list_label(),
            "3 open points"
        );
        assert_eq!(
            ReviewProgress {
                resolved: 12,
                total: 15
            }
            .details_label(),
            "12 of 15 points resolved \u{00B7} 3 open"
        );
    }

    #[test]
    fn condense_history_events_merges_comment_review_bursts_symmetrically() {
        let utc = TimeZone::UTC;
        let helsinki = TimeZone::get("Europe/Helsinki").expect("tz");
        let make_comment_review = |id: &str, at: &str, author: &str, points_raised: u32| PrEvent {
            id: id.to_owned(),
            at: at.parse().expect("ts"),
            kind: PrEventKind::ReviewSubmitted {
                author: author.to_owned(),
                verdict: ReviewVerdict::Commented,
                is_bot: false,
                points_raised,
            },
        };

        // Four single inline comments posted within one minute condense into one 4-comment entry,
        // while interrupting commits, separate authors, >5m gaps, zero-point reviews, and
        // non-commented verdicts stay distinct.
        let oldest_first = vec![
            make_comment_review("r1", "2026-12-22T14:55:02Z", "mina", 1),
            make_comment_review("r2", "2026-12-22T14:55:10Z", "Mina", 1),
            make_comment_review("r3", "2026-12-22T14:55:18Z", "mina", 1),
            make_comment_review("r4", "2026-12-22T14:55:25Z", "Mina", 1),
            // Exactly 5 minutes (300 s) later still merges into the same burst.
            make_comment_review("r5", "2026-12-22T15:00:25Z", "Mina", 2),
            // 5 minutes + 1 second (301 s) later starts a separate entry.
            make_comment_review("r6", "2026-12-22T15:05:26Z", "Mina", 1),
            // Different author stays separate even within the same second.
            make_comment_review("r7", "2026-12-22T15:05:26Z", "Aiko", 1),
            // Zero-point comment review summary does NOT merge with inline-comment entries.
            make_comment_review("r8", "2026-12-22T15:05:30Z", "Aiko", 0),
            // Commit interrupts bursts from the same author.
            PrEvent {
                id: "c1".to_owned(),
                at: "2026-12-22T15:06:00Z".parse().expect("ts"),
                kind: PrEventKind::CommitPushed {
                    sha: "a1b2c3d000000000000000000000000000000000".to_owned(),
                    author: "jonas".to_owned(),
                },
            },
            make_comment_review("r9", "2026-12-22T15:06:10Z", "Aiko", 1),
            // Approved review never merges with prior comment review.
            PrEvent {
                id: "r10".to_owned(),
                at: "2026-12-22T15:06:20Z".parse().expect("ts"),
                kind: PrEventKind::ReviewSubmitted {
                    author: "Aiko".to_owned(),
                    verdict: ReviewVerdict::Approved,
                    is_bot: false,
                    points_raised: 1,
                },
            },
        ];

        let condensed_asc = condense_history_events(&oldest_first, &utc);
        assert_eq!(condensed_asc.len(), 7);
        assert_eq!(condensed_asc[0].id, "r5");
        assert_eq!(
            condensed_asc[0].at,
            "2026-12-22T15:00:25Z".parse::<Timestamp>().expect("ts")
        );
        assert_eq!(
            condensed_asc[0].kind,
            PrEventKind::ReviewSubmitted {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::Commented,
                is_bot: false,
                points_raised: 6,
            }
        );
        assert_eq!(condensed_asc[1].id, "r6");
        assert_eq!(condensed_asc[2].id, "r7");
        assert_eq!(condensed_asc[3].id, "r8");
        assert_eq!(condensed_asc[4].id, "c1");
        assert_eq!(condensed_asc[5].id, "r9");
        assert_eq!(condensed_asc[6].id, "r10");

        // Exact reversal symmetry between oldest-first and newest-first inputs.
        let mut newest_first = oldest_first;
        newest_first.reverse();
        let mut condensed_desc = condense_history_events(&newest_first, &utc);
        condensed_desc.reverse();
        assert_eq!(condensed_desc, condensed_asc);

        // Local calendar midnight splits bursts even when timestamps are 60 seconds apart.
        let cross_midnight = vec![
            make_comment_review("m1", "2026-12-22T21:59:30Z", "Mina", 1),
            make_comment_review("m2", "2026-12-22T22:00:30Z", "Mina", 1),
        ];
        assert_eq!(condense_history_events(&cross_midnight, &utc).len(), 1);
        assert_eq!(condense_history_events(&cross_midnight, &helsinki).len(), 2);

        // Sanitized-empty authors never coalesce together.
        let empty_authors = vec![
            make_comment_review("e1", "2026-12-22T14:55:00Z", "\u{001b}[31m", 1),
            make_comment_review("e2", "2026-12-22T14:55:05Z", "", 1),
        ];
        assert_eq!(condense_history_events(&empty_authors, &utc).len(), 2);
    }

    #[test]
    fn unstable_mergeability_distinguishes_pending_optional_checks_from_failures() {
        // 1. Optional checks running (0 failing, >=1 pending) -> ChecksRunning, not Check failures.
        let mut pending_opt = base_pr();
        pending_opt.mergeability = Mergeability::Unstable;
        pending_opt.checks = Some(vec![
            CheckStatus::optional("links", CheckConclusion::Passing),
            CheckStatus::optional("e2e", CheckConclusion::Pending),
        ]);
        assert_eq!(
            classify_unstable_checks(&pending_opt),
            Some(UnstableChecksState::Pending(vec!["e2e".to_owned()]))
        );
        assert!(!is_merge_ready(&pending_opt));
        let b = blockers(&pending_opt);
        assert!(b.contains(&Blocker::ChecksRunning {
            pending_checks: vec!["e2e".to_owned()],
        }));
        assert!(!b.contains(&Blocker::ChecksUnstable));
        let r = readiness_items(&pending_opt);
        assert!(r.iter().any(|i| i.kind == ReadinessKind::Checks
            && i.state == ReadinessState::Pass
            && i.label == "No required checks"));
        assert!(r.iter().any(|i| i.kind == ReadinessKind::Mergeability
            && i.state == ReadinessState::Pending
            && i.label == "Checks running"));
        assert!(!r.iter().any(|i| i.label == "Check failures reported"));

        // 2. Required check already running + optional check running -> no duplicate Checks running.
        let mut both_running = base_pr();
        both_running.mergeability = Mergeability::Unstable;
        both_running.checks = Some(vec![
            CheckStatus::required("ci/unit", CheckConclusion::Pending),
            CheckStatus::optional("e2e", CheckConclusion::Pending),
        ]);
        let r_both = readiness_items(&both_running);
        assert_eq!(
            r_both
                .iter()
                .filter(|i| i.label == "Checks running")
                .count(),
            1
        );
        assert!(!r_both.iter().any(|i| i.label == "Check failures reported"));

        // 3. Optional check actually failing (even alongside pending) -> Check failures reported.
        let mut failing_opt = base_pr();
        failing_opt.mergeability = Mergeability::Unstable;
        failing_opt.checks = Some(vec![
            CheckStatus::optional("fast", CheckConclusion::Failing),
            CheckStatus::optional("e2e", CheckConclusion::Pending),
        ]);
        assert_eq!(
            classify_unstable_checks(&failing_opt),
            Some(UnstableChecksState::Failing)
        );
        assert!(blockers(&failing_opt).contains(&Blocker::ChecksUnstable));
        let r_fail = readiness_items(&failing_opt);
        assert!(r_fail.iter().any(|i| i.kind == ReadinessKind::Mergeability
            && i.state == ReadinessState::Fail
            && i.label == "Check failures reported"));

        // 4. Missing or unexplained checks under Unstable -> fail closed as Failing.
        let mut missing_checks = base_pr();
        missing_checks.mergeability = Mergeability::Unstable;
        missing_checks.checks = None;
        assert_eq!(
            classify_unstable_checks(&missing_checks),
            Some(UnstableChecksState::Failing)
        );

        let mut unexplained = base_pr();
        unexplained.mergeability = Mergeability::Unstable;
        unexplained.checks = Some(vec![CheckStatus::optional(
            "fast",
            CheckConclusion::Passing,
        )]);
        assert_eq!(
            classify_unstable_checks(&unexplained),
            Some(UnstableChecksState::Failing)
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn repo_merge_methods_and_direct_merge_eligibility_rules() {
        let squash_only = RepoMergeMethods {
            merge_commit_allowed: false,
            squash_merge_allowed: true,
            rebase_merge_allowed: false,
            default_method: Some(MergeMethod::Squash),
        };
        assert_eq!(squash_only.allowed_methods(), vec![MergeMethod::Squash]);
        assert_eq!(squash_only.preferred_method(), Some(MergeMethod::Squash));
        assert!(squash_only.allows(MergeMethod::Squash));
        assert!(!squash_only.allows(MergeMethod::Merge));

        // Disallowed default falls back to allowed method in canonical order.
        let merge_rebase = RepoMergeMethods {
            merge_commit_allowed: true,
            squash_merge_allowed: false,
            rebase_merge_allowed: true,
            default_method: Some(MergeMethod::Squash),
        };
        assert_eq!(
            merge_rebase.allowed_methods(),
            vec![MergeMethod::Merge, MergeMethod::Rebase]
        );
        assert_eq!(merge_rebase.preferred_method(), Some(MergeMethod::Merge));

        let mut pr = base_pr();
        pr.head_sha = "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned();
        pr.repo_merge_methods = Some(squash_only);
        pr.reviews.push(Review {
            author: "mina".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: ts(1_000),
            is_bot: false,
            commit_sha: Some(pr.head_sha.clone()),
        });
        assert!(is_merge_ready(&pr));
        assert!(is_direct_merge_eligible(
            &pr,
            Role::Author,
            &[],
            false,
            false,
            false
        ));

        // Read-only authored PR fails closed on direct merge.
        let mut read_only_author = pr.clone();
        read_only_author.viewer_permission = Some(ViewerPermission::Read);
        assert_eq!(
            landing_owner(&read_only_author, Role::Author, &[]),
            LandingOwner::Maintainer
        );
        assert!(!viewer_can_land(&read_only_author, Role::Author, &[]));
        assert!(!is_direct_merge_eligible(
            &read_only_author,
            Role::Author,
            &[],
            false,
            false,
            false
        ));

        // Standard teammate PRs (author-landed) and bot PRs are ineligible.
        assert!(!is_direct_merge_eligible(
            &pr,
            Role::Reviewer,
            &[],
            false,
            false,
            false
        ));
        assert!(!is_direct_merge_eligible(
            &pr,
            Role::Lander,
            &[],
            false,
            false,
            false
        ));

        // Approved maintainer-landed reviewer PR with write/admin permission IS eligible.
        let mut oss_pr = pr.clone();
        oss_pr.author = "aiko".to_owned();
        oss_pr.is_cross_repository = true;
        oss_pr.author_association = Some(AuthorAssociation::FirstTimeContributor);
        oss_pr.viewer_permission = Some(ViewerPermission::Admin);
        assert!(is_external_contributor_pr(&oss_pr));
        assert_eq!(
            landing_owner(&oss_pr, Role::Reviewer, &[]),
            LandingOwner::Maintainer
        );
        assert!(viewer_can_land(&oss_pr, Role::Reviewer, &[]));
        assert!(is_direct_merge_eligible(
            &oss_pr,
            Role::Reviewer,
            &[],
            false,
            false,
            false
        ));

        // Missing or read-only permission on maintainer-landed reviewer PR fails closed.
        let mut oss_no_perm = oss_pr.clone();
        oss_no_perm.viewer_permission = None;
        assert!(!is_direct_merge_eligible(
            &oss_no_perm,
            Role::Reviewer,
            &[],
            false,
            false,
            false
        ));
        let mut oss_triage_perm = oss_pr.clone();
        oss_triage_perm.viewer_permission = Some(ViewerPermission::Triage);
        assert!(!is_direct_merge_eligible(
            &oss_triage_perm,
            Role::Reviewer,
            &[],
            false,
            false,
            false
        ));

        // Unapproved PR on a required_approvals == 0 maintainer repo stays ineligible for direct merge.
        let mut oss_unapproved = oss_pr.clone();
        oss_unapproved.required_approvals = 0;
        oss_unapproved.reviews.clear();
        assert!(is_merge_ready(&oss_unapproved));
        assert!(!is_direct_merge_eligible(
            &oss_unapproved,
            Role::Reviewer,
            &["acme/web-app".to_owned()],
            false,
            false,
            false
        ));

        // Trusted org member fork on a non-maintainer repo remains author-landed.
        let mut member_fork = oss_pr;
        member_fork.author_association = Some(AuthorAssociation::Member);
        assert!(!is_external_contributor_pr(&member_fork));
        assert_eq!(
            landing_owner(&member_fork, Role::Reviewer, &[]),
            LandingOwner::Author
        );
        assert!(!is_direct_merge_eligible(
            &member_fork,
            Role::Reviewer,
            &[],
            false,
            false,
            false
        ));
        // But on a `maintainer = true` repo with confirmed write/admin permission, it is maintainer-landed.
        assert_eq!(
            landing_owner(&member_fork, Role::Reviewer, &["acme/web-app".to_owned()]),
            LandingOwner::Maintainer
        );
        assert!(is_direct_merge_eligible(
            &member_fork,
            Role::Reviewer,
            &["acme/web-app".to_owned()],
            false,
            false,
            false
        ));

        // Active session, open question, or open hold blocks direct merge.
        assert!(!is_direct_merge_eligible(
            &pr,
            Role::Author,
            &[],
            true,
            false,
            false
        ));
        assert!(!is_direct_merge_eligible(
            &pr,
            Role::Author,
            &[],
            false,
            true,
            false
        ));
        assert!(!is_direct_merge_eligible(
            &pr,
            Role::Author,
            &[],
            false,
            false,
            true
        ));

        // Already in merge queue fails closed on both merge-ready and direct merge.
        let mut queued = pr.clone();
        queued.in_merge_queue = true;
        assert!(!is_merge_ready(&queued));
        assert!(!is_direct_merge_eligible(
            &queued,
            Role::Author,
            &[],
            false,
            false,
            false
        ));

        // Short/invalid SHA fails closed.
        let mut short_sha = pr.clone();
        short_sha.head_sha = "3f9c2ab".to_owned();
        assert!(!is_direct_merge_eligible(
            &short_sha,
            Role::Author,
            &[],
            false,
            false,
            false
        ));

        // Draft or stacked fails closed.
        let mut draft = pr.clone();
        draft.state = PrLifecycleState::Draft;
        assert!(!is_direct_merge_eligible(
            &draft,
            Role::Author,
            &[],
            false,
            false,
            false
        ));
        let mut stacked = pr.clone();
        stacked.base_branch = "feature/parent".to_owned();
        assert!(!is_direct_merge_eligible(
            &stacked,
            Role::Author,
            &[],
            false,
            false,
            false
        ));

        // Zero allowed merge methods without merge queue fails closed, while merge queue allows it.
        let mut none_allowed = pr.clone();
        none_allowed.repo_merge_methods = Some(RepoMergeMethods {
            merge_commit_allowed: false,
            squash_merge_allowed: false,
            rebase_merge_allowed: false,
            default_method: None,
        });
        assert!(!is_direct_merge_eligible(
            &none_allowed,
            Role::Author,
            &[],
            false,
            false,
            false
        ));
        none_allowed.merge_queue_enabled = true;
        assert!(is_direct_merge_eligible(
            &none_allowed,
            Role::Author,
            &[],
            false,
            false,
            false
        ));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn summarize_brief_history_collapses_commits_skips_bots_and_keeps_milestones() {
        let t = |secs: i64| Timestamp::from_second(1_770_000_000 + secs).expect("ts");
        let events = vec![
            PrEvent {
                id: "12".into(),
                at: t(700),
                kind: PrEventKind::ReviewRequested {
                    target: ReviewTarget::User {
                        login: "mina".into(),
                    },
                },
            },
            PrEvent {
                id: "11".into(),
                at: t(650),
                kind: PrEventKind::CommitPushed {
                    sha: "fd65447111111111111111111111111111111111".into(),
                    author: "jonas".into(),
                },
            },
            PrEvent {
                id: "10".into(),
                at: t(640),
                kind: PrEventKind::CommitPushed {
                    sha: "0486626111111111111111111111111111111111".into(),
                    author: "jonas".into(),
                },
            },
            PrEvent {
                id: "9".into(),
                at: t(630),
                kind: PrEventKind::CommitPushed {
                    sha: "607f03f111111111111111111111111111111111".into(),
                    author: "jonas".into(),
                },
            },
            PrEvent {
                id: "8".into(),
                at: t(620),
                kind: PrEventKind::CommitPushed {
                    sha: "2e0689e111111111111111111111111111111111".into(),
                    author: "jonas".into(),
                },
            },
            PrEvent {
                id: "7".into(),
                at: t(500),
                kind: PrEventKind::ReviewSubmitted {
                    author: "mina".into(),
                    verdict: ReviewVerdict::Commented,
                    is_bot: false,
                    points_raised: 2,
                },
            },
            PrEvent {
                id: "6".into(),
                at: t(400),
                kind: PrEventKind::CommentAdded {
                    author: "github-actions".into(),
                    is_bot: true,
                },
            },
            PrEvent {
                id: "5".into(),
                at: t(350),
                kind: PrEventKind::ReviewRequested {
                    target: ReviewTarget::User {
                        login: "mina".into(),
                    },
                },
            },
            PrEvent {
                id: "4".into(),
                at: t(340),
                kind: PrEventKind::CommentAdded {
                    author: "ci-bot".into(),
                    is_bot: true,
                },
            },
            PrEvent {
                id: "3".into(),
                at: t(330),
                kind: PrEventKind::ReviewRequested {
                    target: ReviewTarget::User {
                        login: "mina".into(),
                    },
                },
            },
            PrEvent {
                id: "2".into(),
                at: t(300),
                kind: PrEventKind::CommitPushed {
                    sha: "5b9f378111111111111111111111111111111111".into(),
                    author: "jonas".into(),
                },
            },
            PrEvent {
                id: "1".into(),
                at: t(200),
                kind: PrEventKind::CommitPushed {
                    sha: "a207457111111111111111111111111111111111".into(),
                    author: "jonas".into(),
                },
            },
        ];

        let tz = TimeZone::UTC;
        let brief = summarize_brief_history(&events, 5, &tz);
        assert_eq!(brief.len(), 4);
        assert!(matches!(
            &brief[0].event.kind,
            PrEventKind::ReviewRequested { target: ReviewTarget::User { login } } if login == "mina"
        ));
        assert_eq!(brief[1].count, 4);
        assert!(matches!(
            &brief[1].event.kind,
            PrEventKind::CommitPushed { sha, .. } if sha.starts_with("fd65447")
        ));
        assert!(matches!(
            &brief[2].event.kind,
            PrEventKind::ReviewSubmitted { author, verdict: ReviewVerdict::Commented, .. } if author == "mina"
        ));
        // Earlier review requests already fulfilled by mina's review are omitted, leaving the
        // collapsed initial commits right behind the review.
        assert_eq!(brief[3].count, 2);

        // Even with a tight cap (2), a human review milestone behind newer events stays visible.
        let tiny = summarize_brief_history(&events, 2, &tz);
        assert_eq!(tiny.len(), 2);
        assert!(matches!(
            &tiny[1].event.kind,
            PrEventKind::ReviewSubmitted { author, .. } if author == "mina"
        ));

        // Consecutive same-author single-comment review bursts condense into one summed review.
        let burst = vec![
            PrEvent {
                id: "b3".into(),
                at: t(560),
                kind: PrEventKind::ReviewSubmitted {
                    author: "mina".into(),
                    verdict: ReviewVerdict::Commented,
                    is_bot: false,
                    points_raised: 1,
                },
            },
            PrEvent {
                id: "b2".into(),
                at: t(530),
                kind: PrEventKind::ReviewSubmitted {
                    author: "mina".into(),
                    verdict: ReviewVerdict::Commented,
                    is_bot: false,
                    points_raised: 1,
                },
            },
            PrEvent {
                id: "b1".into(),
                at: t(500),
                kind: PrEventKind::ReviewSubmitted {
                    author: "mina".into(),
                    verdict: ReviewVerdict::Commented,
                    is_bot: false,
                    points_raised: 1,
                },
            },
        ];
        let condensed_burst = summarize_brief_history(&burst, 5, &tz);
        assert_eq!(condensed_burst.len(), 1);
        assert!(matches!(
            &condensed_burst[0].event.kind,
            PrEventKind::ReviewSubmitted {
                author,
                verdict: ReviewVerdict::Commented,
                points_raised: 3,
                ..
            } if author == "mina"
        ));
    }

    #[test]
    fn github_commit_url_validates_hex_sha_and_rejects_malformed_inputs() {
        let key = PrKey::parse("acme/web-app#42").expect("key");
        assert_eq!(
            key.github_commit_url("3f9c2ab49786adc0a21b56c0a556ea2193eb5d10")
                .as_deref(),
            Some(
                "https://github.com/acme/web-app/pull/42/commits/3f9c2ab49786adc0a21b56c0a556ea2193eb5d10"
            )
        );
        assert_eq!(
            key.github_commit_url("  E2F26DF  ").as_deref(),
            Some("https://github.com/acme/web-app/pull/42/commits/e2f26df")
        );
        assert!(key.github_commit_url("123456").is_none());
        assert!(key.github_commit_url(&"a".repeat(41)).is_none());
        assert!(key.github_commit_url("e2f26df/../../evil").is_none());
        assert!(key.github_commit_url("zzzzzzz").is_none());
    }

    #[test]
    fn normalize_display_history_strips_phantom_closed_on_merge_and_keeps_unmerged_closed() {
        let t = |secs: i64| Timestamp::from_second(1_773_840_000 + secs).expect("ts");

        // Co-emitted Closed within 5s of Merged is stripped; earlier Closed-before-reopen stays.
        let merged_events = vec![
            PrEvent {
                id: "m".into(),
                at: t(500),
                kind: PrEventKind::Merged {
                    by: Some("jonas".into()),
                },
            },
            PrEvent {
                id: "c-phantom".into(),
                at: t(499),
                kind: PrEventKind::Closed,
            },
            PrEvent {
                id: "reopen".into(),
                at: t(200),
                kind: PrEventKind::Reopened,
            },
            PrEvent {
                id: "c-earlier".into(),
                at: t(100),
                kind: PrEventKind::Closed,
            },
        ];
        let normalized = normalize_display_history(&merged_events);
        assert_eq!(normalized.len(), 3);
        assert!(normalized.iter().all(|e| e.id != "c-phantom"));
        assert!(normalized.iter().any(|e| e.id == "c-earlier"));

        // Unmerged Closed PR keeps its Closed event.
        let closed_only = vec![PrEvent {
            id: "c-only".into(),
            at: t(100),
            kind: PrEventKind::Closed,
        }];
        let normalized_closed = normalize_display_history(&closed_only);
        assert_eq!(normalized_closed.len(), 1);
        assert!(matches!(normalized_closed[0].kind, PrEventKind::Closed));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn summarize_brief_history_preserves_lifecycle_story_and_groups_active_review_requests() {
        let t = |secs: i64| Timestamp::from_second(1_773_840_000 + secs).expect("ts");
        let tz = TimeZone::UTC;

        // 1. Merged PR: drops phantom Closed, superseded ReviewDismissed, pre-merge
        //    ReviewRequested, and bot comments while keeping the full narrative arc.
        let merged_story = vec![
            PrEvent {
                id: "10".into(),
                at: t(1000),
                kind: PrEventKind::Merged {
                    by: Some("jonas".into()),
                },
            },
            PrEvent {
                id: "9".into(),
                at: t(999),
                kind: PrEventKind::Closed,
            },
            PrEvent {
                id: "8".into(),
                at: t(950),
                kind: PrEventKind::ReviewSubmitted {
                    author: "mina".into(),
                    verdict: ReviewVerdict::Approved,
                    is_bot: false,
                    points_raised: 0,
                },
            },
            PrEvent {
                id: "7".into(),
                at: t(800),
                kind: PrEventKind::ReviewRequested {
                    target: ReviewTarget::User {
                        login: "mina".into(),
                    },
                },
            },
            PrEvent {
                id: "6".into(),
                at: t(790),
                kind: PrEventKind::ReviewDismissed {
                    reviewer: Some("mina".into()),
                    dismissed_by: Some("jonas".into()),
                    previous_verdict: None,
                },
            },
            PrEvent {
                id: "5".into(),
                at: t(780),
                kind: PrEventKind::CommitPushed {
                    sha: "e2f26df111111111111111111111111111111111".into(),
                    author: "jonas".into(),
                },
            },
            PrEvent {
                id: "4".into(),
                at: t(600),
                kind: PrEventKind::ReviewSubmitted {
                    author: "mina".into(),
                    verdict: ReviewVerdict::ChangesRequested,
                    is_bot: false,
                    points_raised: 2,
                },
            },
            PrEvent {
                id: "3".into(),
                at: t(500),
                kind: PrEventKind::CommentAdded {
                    author: "ci-bot".into(),
                    is_bot: true,
                },
            },
            PrEvent {
                id: "2".into(),
                at: t(400),
                kind: PrEventKind::ReviewRequested {
                    target: ReviewTarget::User {
                        login: "aiko".into(),
                    },
                },
            },
            PrEvent {
                id: "1".into(),
                at: t(100),
                kind: PrEventKind::CommitPushed {
                    sha: "69ed1c1111111111111111111111111111111111".into(),
                    author: "jonas".into(),
                },
            },
        ];
        let brief = summarize_brief_history(&merged_story, 5, &tz);
        assert_eq!(brief.len(), 5);
        assert!(matches!(brief[0].event.kind, PrEventKind::Merged { .. }));
        assert!(matches!(
            brief[1].event.kind,
            PrEventKind::ReviewSubmitted {
                verdict: ReviewVerdict::Approved,
                ..
            }
        ));
        assert!(matches!(
            &brief[2].event.kind,
            PrEventKind::CommitPushed { sha, .. } if sha.starts_with("e2f26df")
        ));
        assert!(matches!(
            brief[3].event.kind,
            PrEventKind::ReviewSubmitted {
                verdict: ReviewVerdict::ChangesRequested,
                ..
            }
        ));
        assert!(matches!(
            &brief[4].event.kind,
            PrEventKind::CommitPushed { sha, .. } if sha.starts_with("69ed1c1")
        ));

        // 2. Open PR: groups unfulfilled review-request burst into grouped_targets while dropping
        //    fulfilled requests.
        let open_burst = vec![
            PrEvent {
                id: "r4".into(),
                at: t(500),
                kind: PrEventKind::ReviewSubmitted {
                    author: "mina".into(),
                    verdict: ReviewVerdict::Commented,
                    is_bot: false,
                    points_raised: 1,
                },
            },
            PrEvent {
                id: "r3".into(),
                at: t(400),
                kind: PrEventKind::ReviewRequested {
                    target: ReviewTarget::User {
                        login: "mina".into(),
                    },
                },
            },
            PrEvent {
                id: "r2".into(),
                at: t(395),
                kind: PrEventKind::ReviewRequested {
                    target: ReviewTarget::User {
                        login: "aiko".into(),
                    },
                },
            },
            PrEvent {
                id: "r1".into(),
                at: t(390),
                kind: PrEventKind::ReviewRequested {
                    target: ReviewTarget::Team {
                        team_slug: "WEB".into(),
                    },
                },
            },
        ];
        let open_brief = summarize_brief_history(&open_burst, 5, &tz);
        assert_eq!(open_brief.len(), 2);
        assert!(matches!(
            open_brief[0].event.kind,
            PrEventKind::ReviewSubmitted { .. }
        ));
        assert!(matches!(
            open_brief[1].event.kind,
            PrEventKind::ReviewRequested { .. }
        ));
        assert_eq!(open_brief[1].grouped_targets.len(), 2);
    }

    #[test]
    fn external_contributor_and_finish_clamp_distinguish_in_repo_bots_and_overview_only_prs() {
        let viewer = Viewer::new("jonas");
        let custom_bots = vec!["acme-renovate".to_owned()];

        // 1. In-repo Renovate app bot with AuthorAssociation::None is NOT an external fork and
        //    MUST NOT clamp finish = "auto" on /fleche.
        let mut renovate = base_pr();
        renovate.key = PrKey::parse("acme/web-app#501").expect("k");
        renovate.author = "renovate[bot]".to_owned();
        renovate.author_is_bot = true;
        renovate.is_cross_repository = false;
        renovate.author_association = Some(AuthorAssociation::None);
        assert!(!is_external_contributor_pr(&renovate));
        assert!(!should_clamp_default_finish_to_hold(
            &renovate,
            &viewer,
            &custom_bots
        ));

        // 2. Cross-repository bot fork STILL counts as untrusted external and clamps to Hold.
        let mut fork_bot = renovate;
        fork_bot.is_cross_repository = true;
        assert!(is_external_contributor_pr(&fork_bot));
        assert!(should_clamp_default_finish_to_hold(
            &fork_bot,
            &viewer,
            &custom_bots
        ));

        // 3. In-repo custom update_bot user with AuthorAssociation::None does not clamp finish.
        let mut custom_bot = base_pr();
        custom_bot.key = PrKey::parse("acme/web-app#502").expect("k");
        custom_bot.author = "acme-renovate".to_owned();
        custom_bot.author_is_bot = false;
        custom_bot.is_cross_repository = false;
        custom_bot.author_association = Some(AuthorAssociation::None);
        assert!(!should_clamp_default_finish_to_hold(
            &custom_bot,
            &viewer,
            &custom_bots
        ));

        // 4. Non-author, non-bot PRs without `author_association` fail CLOSED to Hold even when
        //    `detail_loaded = true` (pre-upgrade cached snapshot) or `detail_loaded = false`,
        //    while affirmatively trusted Member PRs and viewer's own PRs do not clamp.
        let mut legacy_cached_detailed = base_pr();
        legacy_cached_detailed.key = PrKey::parse("acme/api#503").expect("k");
        legacy_cached_detailed.author = "aiko".to_owned();
        legacy_cached_detailed.detail_loaded = true;
        legacy_cached_detailed.author_association = None;
        legacy_cached_detailed.is_cross_repository = false;
        assert!(should_clamp_default_finish_to_hold(
            &legacy_cached_detailed,
            &viewer,
            &custom_bots
        ));

        let mut ov_unknown = legacy_cached_detailed;
        ov_unknown.detail_loaded = false;
        assert!(should_clamp_default_finish_to_hold(
            &ov_unknown,
            &viewer,
            &custom_bots
        ));

        let mut ov_member = ov_unknown;
        ov_member.author_association = Some(AuthorAssociation::Member);
        assert!(!should_clamp_default_finish_to_hold(
            &ov_member,
            &viewer,
            &custom_bots
        ));

        let mut own_fork = base_pr();
        own_fork.key = PrKey::parse("acme/api#504").expect("k");
        own_fork.author = "jonas".to_owned();
        own_fork.detail_loaded = false;
        own_fork.is_cross_repository = true;
        own_fork.author_association = Some(AuthorAssociation::FirstTimeContributor);
        assert!(!should_clamp_default_finish_to_hold(
            &own_fork,
            &viewer,
            &custom_bots
        ));
    }
}
