//! Strictly read-only GitHub GraphQL client, query guard, and budgeted two-step refresh engine.
//!
//! Riposte contains zero GitHub write/mutation code. Every GraphQL document passes through
//! [`ReadOnlyQuery::parse`] before invoking `gh api graphql` via [`crate::program::ProgramRunner`].

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use riposte_core::agent::MergeMethod;
use riposte_core::clean::clean_single_line;
use riposte_core::pull::{
    AuthorAssociation, CheckConclusion, CheckStatus, Mergeability, PrEvent, PrEventKind, PrKey,
    PrLifecycleState, PullRequest, RepoMergeMethods, Review, ReviewDecision, ReviewRequest,
    ReviewTarget, ReviewThreadSummary, ReviewVerdict, Viewer, ViewerPermission, is_update_bot,
    is_valid_github_login, is_valid_github_owner,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tracing::debug;

use crate::program::{BoxFuture, Clock, ProgramError, ProgramRunner, ProgramSpec};
use crate::store::{
    BackfillWatermark, BudgetDecision, RefreshMetadata, SqliteStore, StoreError, StoredSnapshot,
    StoredStoryEvent,
};

/// Default steady-state refresh cadence while the dashboard is focused (`30 s`).
pub const FOCUSED_CADENCE: Duration = Duration::from_secs(30);

/// Default steady-state refresh cadence while the dashboard is unfocused (`2 min`).
pub const UNFOCUSED_CADENCE: Duration = Duration::from_secs(120);

/// Minimum cooldown coalescing non-hold immediate refreshes (`5 s`).
pub const IMMEDIATE_COALESCE_WINDOW: Duration = Duration::from_secs(5);

/// Minimum age threshold after which an unchanged quiet PR becomes eligible for stale detail
/// re-read (`2 min`).
pub const DETAIL_STALE_AFTER: Duration = Duration::from_secs(120);

/// Minimum age threshold for re-reading details of an open PR with in-progress checks or unknown
/// mergeability (`30 s`).
pub const ACTIVE_DETAIL_STALE_AFTER: Duration = Duration::from_secs(30);

/// Configured steady-state focused and unfocused refresh cadences.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshCadence {
    /// Steady-state interval while focused.
    pub focused: Duration,
    /// Steady-state interval while unfocused.
    pub unfocused: Duration,
}

impl Default for RefreshCadence {
    fn default() -> Self {
        Self {
            focused: FOCUSED_CADENCE,
            unfocused: UNFOCUSED_CADENCE,
        }
    }
}

/// Maximum number of stale PRs re-read per refresh cycle (`4`).
pub const MAX_STALE_PRS_PER_REFRESH: usize = 4;

/// Maximum number of PRs batched into one aliased cross-repo detail GraphQL query (`4`).
pub const DETAIL_BATCH_SIZE: usize = 4;

/// Remaining GitHub GraphQL quota below which refresh cadence backs off (`500`).
pub const LOW_QUOTA_BACKOFF_THRESHOLD: u32 = 500;

/// Remaining GitHub GraphQL quota below which historical backfill defers (`1,000`).
pub const BACKFILL_DEFER_THRESHOLD: u32 = 1_000;

/// Polling cadence used by `riposte watch` when `gh event listen` is unavailable (`60 s`).
pub const WATCH_POLL_FALLBACK_CADENCE: Duration = Duration::from_secs(60);

/// Worst-case estimated GraphQL point cost reserved for the 4-bucket overview query.
pub const ESTIMATED_OVERVIEW_COST: u32 = 2;

/// Worst-case estimated GraphQL point cost reserved when both `botPrs` and `maintainerPrs`
/// search buckets are active (5 search buckets with head check rollups = 500 nodes / 3 points).
pub const ESTIMATED_FIVE_BUCKET_OVERVIEW_COST: u32 = 3;

/// Maximum number of extra paginated `maintainerPrs` follow-up pages fetched per refresh cycle.
///
/// Five extra pages cover up to `300` open maintainer pull requests per refresh before stopping
/// and preserving unseen cached open snapshots until discovery completes.
pub const MAX_MAINTAINER_EXTRA_PAGES_PER_REFRESH: usize = 5;

/// Worst-case estimated GraphQL point cost reserved for a multi-PR (2..=4) detail batch.
pub const ESTIMATED_BATCH_DETAIL_COST: u32 = 2;

/// Worst-case estimated GraphQL point cost reserved for a single-PR detail query.
pub const ESTIMATED_SINGLE_DETAIL_COST: u32 = 1;

/// Worst-case estimated GraphQL point cost reserved per historical backfill search page.
pub const ESTIMATED_BACKFILL_COST: u32 = 2;

// ---------------------------------------------------------------------------
// ReadOnlyQuery guard
// ---------------------------------------------------------------------------

/// Error returned when a GraphQL document fails strict read-only validation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ReadOnlyQueryError {
    /// Document contains a GraphQL `mutation` operation.
    #[error("GraphQL mutation operations are strictly forbidden in Riposte")]
    MutationForbidden,
    /// Document contains a GraphQL `subscription` operation.
    #[error("GraphQL subscription operations are strictly forbidden in Riposte")]
    SubscriptionForbidden,
    /// Document was empty or contained no executable query operation.
    #[error("GraphQL document contains no executable query operation")]
    EmptyDocument,
    /// Document had malformed lexical or structural syntax (unterminated string, unbalanced braces,
    /// or unexpected top-level definition).
    #[error("invalid GraphQL document syntax: {0}")]
    InvalidSyntax(String),
}

/// Strictly validated read-only GraphQL document guaranteed to contain zero `mutation` or
/// `subscription` operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadOnlyQuery(String);

impl ReadOnlyQuery {
    /// Lexes `document` skipping `#` line comments, `"..."` strings, and `"""..."""` block
    /// strings, and accepts ONLY read-only GraphQL `query` operations (named or shorthand) plus
    /// optional `fragment` definitions.
    ///
    /// # Errors
    /// Returns [`ReadOnlyQueryError`] if the document contains any `mutation`, `subscription`,
    /// syntax error, or lacks a query operation.
    pub fn parse(document: impl Into<String>) -> Result<Self, ReadOnlyQueryError> {
        let doc = document.into();
        validate_read_only_graphql(&doc)?;
        Ok(Self(doc))
    }

    /// Underlying validated GraphQL document string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ReadOnlyQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum GqlToken<'a> {
    Name(&'a str),
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Punct,
    StringLiteral,
}

fn skip_block_string(bytes: &[u8], start: usize) -> Result<usize, ReadOnlyQueryError> {
    let len = bytes.len();
    let mut i = start + 3;
    while i < len {
        if i + 3 < len && &bytes[i..i + 4] == b"\\\"\"\"" {
            i += 4;
            continue;
        }
        if i + 2 < len && &bytes[i..i + 3] == b"\"\"\"" {
            return Ok(i + 3);
        }
        i += 1;
    }
    Err(ReadOnlyQueryError::InvalidSyntax(
        "unterminated triple-quoted block string".to_owned(),
    ))
}

fn skip_quoted_string(bytes: &[u8], start: usize) -> Result<usize, ReadOnlyQueryError> {
    let len = bytes.len();
    let mut i = start + 1;
    while i < len {
        match bytes[i] {
            b'\\' => {
                if i + 1 >= len {
                    return Err(ReadOnlyQueryError::InvalidSyntax(
                        "unterminated escape sequence in string literal".to_owned(),
                    ));
                }
                i += 2;
            }
            b'"' => return Ok(i + 1),
            b'\n' | b'\r' => {
                return Err(ReadOnlyQueryError::InvalidSyntax(
                    "unterminated single-line string literal".to_owned(),
                ));
            }
            _ => i += 1,
        }
    }
    Err(ReadOnlyQueryError::InvalidSyntax(
        "unterminated string literal".to_owned(),
    ))
}

fn lex_graphql(src: &str) -> Result<Vec<GqlToken<'_>>, ReadOnlyQueryError> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut tokens = Vec::new();

    while i < len {
        if i + 3 <= len && bytes[i] == 0xEF && bytes[i + 1] == 0xBB && bytes[i + 2] == 0xBF {
            i += 3;
            continue;
        }
        let b = bytes[i];
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b',') {
            i += 1;
            continue;
        }
        if b == b'#' {
            i += 1;
            while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if i + 2 < len && &bytes[i..i + 3] == b"\"\"\"" {
            i = skip_block_string(bytes, i)?;
            tokens.push(GqlToken::StringLiteral);
            continue;
        }
        if b == b'"' {
            i = skip_quoted_string(bytes, i)?;
            tokens.push(GqlToken::StringLiteral);
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            tokens.push(GqlToken::Name(&src[start..i]));
            continue;
        }
        if b.is_ascii_digit() || b == b'-' {
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'.' | b'+' | b'-'))
            {
                i += 1;
            }
            tokens.push(GqlToken::Punct);
            continue;
        }
        if i + 2 < len && &bytes[i..i + 3] == b"..." {
            i += 3;
            tokens.push(GqlToken::Punct);
            continue;
        }
        let tok = match b {
            b'{' => GqlToken::LBrace,
            b'}' => GqlToken::RBrace,
            b'(' => GqlToken::LParen,
            b')' => GqlToken::RParen,
            b'[' => GqlToken::LBracket,
            b']' => GqlToken::RBracket,
            b':' | b'=' | b'@' | b'$' | b'!' | b'&' | b'|' => GqlToken::Punct,
            other => {
                return Err(ReadOnlyQueryError::InvalidSyntax(format!(
                    "unexpected byte 0x{other:02x} in GraphQL document"
                )));
            }
        };
        i += 1;
        tokens.push(tok);
    }

    Ok(tokens)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopLevelState {
    ExpectDefinition,
    InQueryHeader,
    InFragmentHeader,
}

#[derive(Default)]
struct GqlValidator {
    brace_depth: usize,
    paren_depth: usize,
    bracket_depth: usize,
    has_query_operation: bool,
    saw_shorthand_query: bool,
    operation_count: usize,
}

impl GqlValidator {
    fn step(
        &mut self,
        state: &mut TopLevelState,
        token: GqlToken<'_>,
    ) -> Result<(), ReadOnlyQueryError> {
        match token {
            GqlToken::LParen => {
                self.paren_depth += 1;
                return Ok(());
            }
            GqlToken::RParen => {
                self.paren_depth = self.paren_depth.checked_sub(1).ok_or_else(|| {
                    ReadOnlyQueryError::InvalidSyntax("unbalanced ')'".to_owned())
                })?;
                return Ok(());
            }
            GqlToken::LBracket => {
                self.bracket_depth += 1;
                return Ok(());
            }
            GqlToken::RBracket => {
                self.bracket_depth = self.bracket_depth.checked_sub(1).ok_or_else(|| {
                    ReadOnlyQueryError::InvalidSyntax("unbalanced ']'".to_owned())
                })?;
                return Ok(());
            }
            _ => {}
        }
        if self.paren_depth > 0 || self.bracket_depth > 0 {
            return Ok(());
        }
        if self.brace_depth > 0 {
            match token {
                GqlToken::LBrace => self.brace_depth += 1,
                GqlToken::RBrace => {
                    self.brace_depth -= 1;
                    if self.brace_depth == 0 {
                        *state = TopLevelState::ExpectDefinition;
                    }
                }
                _ => {}
            }
            return Ok(());
        }
        match (*state, token) {
            (TopLevelState::ExpectDefinition, GqlToken::Name("query")) => {
                self.has_query_operation = true;
                self.operation_count += 1;
                *state = TopLevelState::InQueryHeader;
            }
            (TopLevelState::ExpectDefinition, GqlToken::Name("mutation")) => {
                return Err(ReadOnlyQueryError::MutationForbidden);
            }
            (TopLevelState::ExpectDefinition, GqlToken::Name("subscription")) => {
                return Err(ReadOnlyQueryError::SubscriptionForbidden);
            }
            (TopLevelState::ExpectDefinition, GqlToken::Name("fragment")) => {
                *state = TopLevelState::InFragmentHeader;
            }
            (TopLevelState::ExpectDefinition, GqlToken::LBrace) => {
                self.has_query_operation = true;
                self.saw_shorthand_query = true;
                self.operation_count += 1;
                self.brace_depth = 1;
            }
            (TopLevelState::ExpectDefinition, other) => {
                return Err(ReadOnlyQueryError::InvalidSyntax(format!(
                    "unexpected top-level token {other:?}; expected query, fragment, or '{{'"
                )));
            }
            (TopLevelState::InQueryHeader | TopLevelState::InFragmentHeader, GqlToken::LBrace) => {
                self.brace_depth = 1;
            }
            (TopLevelState::InQueryHeader | TopLevelState::InFragmentHeader, GqlToken::RBrace) => {
                return Err(ReadOnlyQueryError::InvalidSyntax(
                    "unbalanced '}'".to_owned(),
                ));
            }
            (TopLevelState::InQueryHeader | TopLevelState::InFragmentHeader, _) => {}
        }
        Ok(())
    }
}

fn validate_read_only_graphql(src: &str) -> Result<(), ReadOnlyQueryError> {
    let tokens = lex_graphql(src)?;
    let mut state = TopLevelState::ExpectDefinition;
    let mut validator = GqlValidator::default();
    for token in tokens {
        validator.step(&mut state, token)?;
    }
    if validator.brace_depth != 0 || validator.paren_depth != 0 || validator.bracket_depth != 0 {
        return Err(ReadOnlyQueryError::InvalidSyntax(
            "unclosed delimiter in GraphQL document".to_owned(),
        ));
    }
    if state != TopLevelState::ExpectDefinition {
        return Err(ReadOnlyQueryError::InvalidSyntax(
            "incomplete top-level GraphQL definition".to_owned(),
        ));
    }
    if !validator.has_query_operation {
        return Err(ReadOnlyQueryError::EmptyDocument);
    }
    if validator.saw_shorthand_query && validator.operation_count > 1 {
        return Err(ReadOnlyQueryError::InvalidSyntax(
            "anonymous query shorthand cannot be combined with other operations".to_owned(),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// GitHub errors, rate limits, overview/detail payloads, and event-stream probe
// ---------------------------------------------------------------------------

/// GitHub GraphQL rate-limit telemetry parsed from every response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimitInfo {
    /// Actual points charged by GitHub for this query (`rateLimit.cost`).
    pub cost: u32,
    /// Remaining points in GitHub's hourly budget (`rateLimit.remaining`).
    pub remaining: u32,
    /// Hourly reset timestamp (`rateLimit.resetAt`), if parsed.
    pub reset_at: Option<Timestamp>,
}

/// Runtime detection result for optional GitHub event streaming (spike `#1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventStreamSupport {
    /// Verified optional `gh` event extension/subcommand is available.
    Available {
        /// Subcommand or extension name.
        extension: String,
    },
    /// Built-in `gh event listen` is absent; fall back cleanly to 60-second GraphQL polling.
    PollingFallback {
        /// Fallback polling interval (`60 s`).
        interval: Duration,
    },
}

/// Errors produced by [`GitHubReader`] and [`RefreshEngine`].
#[derive(Debug, Error)]
pub enum GitHubError {
    /// GitHub CLI is unauthenticated or token expired (maps to CLI exit code `3`).
    #[error("GitHub authentication required (run `gh auth login`): {0}")]
    AuthRequired(String),
    /// GitHub rate limit exhausted or secondary rate limit triggered.
    #[error("GitHub rate limited ({message})")]
    RateLimited {
        /// Remaining points if known.
        remaining: u32,
        /// Reset timestamp if known.
        reset_at: Option<Timestamp>,
        /// Clean diagnostic text.
        message: String,
    },
    /// Connectivity unavailable or network timeout.
    #[error("GitHub unreachable (offline): {0}")]
    Offline(String),
    /// Read-only GraphQL guard rejected a query.
    #[error(transparent)]
    QueryRejected(#[from] ReadOnlyQueryError),
    /// Caller supplied an invalid owner or bot login before building a GitHub query.
    #[error("invalid GitHub query input: {0}")]
    InvalidInput(String),
    /// Subprocess runner error.
    #[error(transparent)]
    Program(#[from] ProgramError),
    /// Malformed or unexpected JSON/GraphQL payload.
    #[error("failed to decode GitHub response: {0}")]
    Decode(String),
    /// Local SQLite store error.
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl GitHubError {
    /// Returns `true` when this error requires CLI exit code `3` (`gh auth login`).
    pub const fn is_auth_required(&self) -> bool {
        matches!(self, Self::AuthRequired(_))
    }

    /// Returns `true` ONLY when `self` is guaranteed to have failed locally before transmitting
    /// a request to GitHub (read-only query guard rejection, local input validation, or missing
    /// `gh` binary before spawn).
    ///
    /// Timeouts, `Offline` / connection resets, `AuthRequired`, `Cancelled`, decode errors, I/O
    /// pipe errors, and non-zero exits retain reserved worst-case GraphQL points so potentially
    /// consumed queries are never silently refunded.
    pub const fn is_pre_network_failure(&self) -> bool {
        matches!(
            self,
            Self::QueryRejected(_)
                | Self::InvalidInput(_)
                | Self::Program(ProgramError::BinaryNotFound { .. })
        )
    }
}

/// Lightweight sanitized overview row from Step 1 (4-bucket aliased GraphQL search, no comments).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverviewItem {
    /// Validated GitHub pull request identifier.
    pub key: PrKey,
    /// Sanitized single-line PR title.
    pub title: String,
    /// Sanitized author login.
    pub author: String,
    /// Whether GitHub flagged the author as a bot account.
    pub author_is_bot: bool,
    /// Whether this PR appeared in a viewer-involved overview bucket (`authored`,
    /// `reviewRequested`, or `reviewed`) rather than only `botPrs`.
    #[serde(default)]
    pub viewer_involved: bool,
    /// Pull request lifecycle state.
    pub state: PrLifecycleState,
    /// Creation timestamp.
    pub created_at: Timestamp,
    /// Last update timestamp.
    pub updated_at: Timestamp,
    /// Merge timestamp when merged.
    pub merged_at: Option<Timestamp>,
    /// Target base branch name.
    pub base_branch: String,
    /// Repository default branch name.
    pub default_branch: String,
    /// Head commit SHA observed in overview.
    pub head_sha: String,
    /// Status check rollup state string (`SUCCESS`, `FAILURE`, `PENDING`, etc.) if present.
    pub check_rollup_state: Option<String>,
    /// GitHub `mergeStateStatus` string (`CLEAN`, `BLOCKED`, `BEHIND`, `DIRTY`, `UNSTABLE`, etc.)
    /// when reported by the overview query.
    #[serde(default)]
    pub merge_state_status: Option<String>,
    /// GitHub review decision string (`APPROVED`, `CHANGES_REQUESTED`, `REVIEW_REQUIRED`), if any.
    pub review_decision: Option<String>,
    /// Total review count from connection metadata.
    pub review_count: u32,
    /// Total review thread count from connection metadata.
    pub thread_count: u32,
    /// Total issue comment count from connection metadata.
    pub comment_count: u32,
    /// GitHub `authorAssociation` for the PR author when reported by the overview query.
    #[serde(default)]
    pub author_association: Option<AuthorAssociation>,
    /// Whether the PR head branch lives in a different repository (external fork).
    #[serde(default)]
    pub is_cross_repository: bool,
}

impl OverviewItem {
    /// Computes a deterministic canonical fingerprint detecting any overview-visible change.
    pub fn fingerprint(&self) -> String {
        format!(
            "v1|state={:?}|upd={}|merged={}|sha={}|base={}|default={}|title={}|checks={}|ms={}|dec={}|rev={}|thr={}|cmt={}|inv={}|assoc={:?}|xrepo={}",
            self.state,
            self.updated_at,
            self.merged_at.map_or_else(String::new, |t| t.to_string()),
            self.head_sha,
            self.base_branch,
            self.default_branch,
            self.title,
            self.check_rollup_state.as_deref().unwrap_or(""),
            self.merge_state_status.as_deref().unwrap_or(""),
            self.review_decision.as_deref().unwrap_or(""),
            self.review_count,
            self.thread_count,
            self.comment_count,
            u8::from(self.viewer_involved),
            self.author_association,
            u8::from(self.is_cross_repository),
        )
    }

    /// Converts this overview row into an overview-only sanitized [`PullRequest`] used when a
    /// new or changed PR's detail fetch is deferred by budget.
    pub fn to_overview_pull_request(&self) -> PullRequest {
        sanitize_pull_request(PullRequest {
            key: self.key.clone(),
            title: self.title.clone(),
            author: self.author.clone(),
            author_is_bot: self.author_is_bot,
            overview_viewer_involved: self.viewer_involved,
            detail_loaded: false,
            state: self.state,
            created_at: self.created_at,
            updated_at: self.updated_at,
            ready_at: (self.state != PrLifecycleState::Draft).then_some(self.created_at),
            merged_at: self.merged_at,
            base_branch: self.base_branch.clone(),
            default_branch: self.default_branch.clone(),
            head_sha: self.head_sha.clone(),
            head_pushed_at: None,
            checks: None,
            mergeability: Mergeability::Unknown,
            review_decision: parse_review_decision(self.review_decision.as_deref()),
            required_approvals: 1,
            reviews: Vec::new(),
            review_requests: Vec::new(),
            review_requests_total: None,
            review_requests_truncated: false,
            resolved_threads: 0,
            total_threads: self.thread_count,
            review_threads: Vec::new(),
            threads_truncated: false,
            reviews_truncated: false,
            repo_merge_methods: None,
            merge_queue_enabled: false,
            in_merge_queue: false,
            viewer_permission: None,
            author_association: self.author_association,
            is_cross_repository: self.is_cross_repository,
            timeline: Vec::new(),
        })
    }
}

/// Result of Step 1 (4- or 5-bucket aliased overview query).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverviewResponse {
    /// Authenticated GitHub viewer identity.
    pub viewer: Viewer,
    /// Deduplicated overview rows matching configured owners and viewer involvement.
    pub items: Vec<OverviewItem>,
    /// Reported GraphQL rate limit telemetry.
    pub rate_limit: RateLimitInfo,
    /// Next GraphQL cursor when `maintainerPrs` reported `pageInfo.hasNextPage == true` with a
    /// non-empty `endCursor`.
    pub maintainer_next_cursor: Option<String>,
    /// `true` when `maintainerPrs` reported `pageInfo.hasNextPage == true` (so additional open
    /// pull requests may exist beyond the first 50 results).
    pub maintainer_discovery_incomplete: bool,
}

/// Result of one paginated `maintainerPrs` follow-up page (`first: 50, after: $after`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintainerOverviewPageResponse {
    /// Sanitized overview rows from this page.
    pub items: Vec<OverviewItem>,
    /// Next GraphQL cursor when `has_next_page` is `true` and `endCursor` is non-empty.
    pub next_cursor: Option<String>,
    /// Whether additional pages remain in `maintainerPrs`.
    pub has_next_page: bool,
    /// Reported GraphQL rate limit telemetry.
    pub rate_limit: RateLimitInfo,
}

/// Result of Step 2 (batched up to 4 PRs incremental detail query).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailResponse {
    /// Detailed sanitized pull request records.
    pub pull_requests: Vec<PullRequest>,
    /// Reported GraphQL rate limit telemetry.
    pub rate_limit: RateLimitInfo,
}

/// Result of a strictly read-only authenticated viewer query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewerResponse {
    /// Authenticated GitHub viewer login and accessible team slugs.
    pub viewer: Viewer,
    /// Latest reported GitHub GraphQL rate limit, if present in the payload.
    pub rate_limit: Option<RateLimitInfo>,
    /// Total GraphQL points consumed across the viewer lookup queries.
    pub cost: u32,
}

/// Lightweight summary of a recent pull request (last 90 days) discovered by `riposte setup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentPrSummary {
    /// Validated GitHub pull request identifier.
    pub key: PrKey,
    /// Sanitized single-line pull request title.
    pub title: String,
    /// Sanitized author login.
    pub author: String,
    /// Whether the author account is a bot.
    pub author_is_bot: bool,
}

/// Result of a strictly read-only 90-day pull request discovery query (`riposte setup`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentPrsResponse {
    /// Authenticated GitHub viewer identity.
    pub viewer: Viewer,
    /// Deduplicated recent pull request summaries (never includes comment bodies).
    pub items: Vec<RecentPrSummary>,
    /// Reported GraphQL rate limit telemetry.
    pub rate_limit: RateLimitInfo,
}

/// Relay-style GraphQL pagination cursor state for a single connection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageCursor {
    /// Whether additional pages exist after this page.
    pub has_next_page: bool,
    /// Opaque GraphQL cursor passed as `after:` to fetch the next page.
    pub end_cursor: Option<String>,
}

/// Pagination parameters for a single read-only historical backfill search page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackfillSearchPageRequest {
    /// Whether to query a page of `author:@me` PRs.
    pub include_authored: bool,
    /// Optional GraphQL cursor (`after:`) for `authored`.
    pub authored_after: Option<String>,
    /// Whether to query a page of `reviewed-by:@me` PRs.
    pub include_reviewed: bool,
    /// Optional GraphQL cursor (`after:`) for `reviewed`.
    pub reviewed_after: Option<String>,
}

impl BackfillSearchPageRequest {
    /// Initial first page fetching both `authored` and `reviewed` search buckets.
    pub const fn first_page() -> Self {
        Self {
            include_authored: true,
            authored_after: None,
            include_reviewed: true,
            reviewed_after: None,
        }
    }
}

/// Per-PR pagination cursors for `reviews` and `timelineItems` connections during backfill.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrHistoryCursors {
    /// Pagination state for `reviews(first: 50)`.
    pub reviews: PageCursor,
    /// Pagination state for `timelineItems(first: 50)`.
    pub timeline: PageCursor,
    /// Additional distinct `reviews` cursors observed when the same PR appears in multiple search
    /// buckets or pages with diverging cursors.
    pub extra_reviews: Vec<PageCursor>,
    /// Additional distinct `timelineItems` cursors observed when the same PR appears in multiple
    /// search buckets or pages with diverging cursors.
    pub extra_timeline: Vec<PageCursor>,
}

impl PrHistoryCursors {
    /// Returns `true` when either `reviews` or `timelineItems` still has additional pages.
    pub fn has_more(&self) -> bool {
        self.reviews.has_next_page
            || self.timeline.has_next_page
            || self.extra_reviews.iter().any(|c| c.has_next_page)
            || self.extra_timeline.iter().any(|c| c.has_next_page)
    }

    /// Merges pagination cursors from a duplicate PR occurrence without ever dropping an
    /// outstanding `has_next_page == true` cursor from either occurrence.
    pub fn merge(&mut self, incoming: Self) {
        merge_page_cursor(&mut self.reviews, &mut self.extra_reviews, incoming.reviews);
        for extra in incoming.extra_reviews {
            merge_page_cursor(&mut self.reviews, &mut self.extra_reviews, extra);
        }
        merge_page_cursor(
            &mut self.timeline,
            &mut self.extra_timeline,
            incoming.timeline,
        );
        for extra in incoming.extra_timeline {
            merge_page_cursor(&mut self.timeline, &mut self.extra_timeline, extra);
        }
    }
}

fn merge_page_cursor(primary: &mut PageCursor, extras: &mut Vec<PageCursor>, incoming: PageCursor) {
    if !incoming.has_next_page {
        return;
    }
    if !primary.has_next_page {
        *primary = incoming;
        return;
    }
    if primary.end_cursor == incoming.end_cursor {
        return;
    }
    if !extras
        .iter()
        .any(|c| c.has_next_page && c.end_cursor == incoming.end_cursor)
    {
        extras.push(incoming);
    }
}

/// Decoded strictly read-only eight-week historical backfill search page (zero comment bodies).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackfillResponse {
    /// Authenticated GitHub viewer identity.
    pub viewer: Viewer,
    /// Deduplicated sanitized historical pull requests with raw timeline events.
    pub pull_requests: Vec<PullRequest>,
    /// Pagination state for the `authored` search connection.
    pub authored_page: PageCursor,
    /// Pagination state for the `reviewed` search connection.
    pub reviewed_page: PageCursor,
    /// Per-PR pagination state for truncated `reviews` and `timelineItems` connections.
    pub pr_cursors: BTreeMap<PrKey, PrHistoryCursors>,
    /// Reported GraphQL rate limit telemetry.
    pub rate_limit: RateLimitInfo,
}

/// Decoded strictly read-only per-PR history pagination page (`reviews` + `timelineItems`, zero
/// comment bodies).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackfillPrHistoryResponse {
    /// Additional sanitized reviews from this page.
    pub reviews: Vec<Review>,
    /// Additional sanitized timeline events from this page.
    pub timeline: Vec<PrEvent>,
    /// Updated pagination cursors for `reviews` and `timelineItems`.
    pub cursors: PrHistoryCursors,
    /// Reported GraphQL rate limit telemetry.
    pub rate_limit: RateLimitInfo,
}

/// Outcome of a strictly read-only budgeted eight-week historical backfill pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackfillOutcome {
    /// All configured owners already have watermarks covering the requested eight-week window.
    AlreadyCurrent,
    /// Historical raw PR metadata and timeline events were fetched and stored cleanly.
    Completed {
        /// Number of historical pull requests persisted into `past_prs`.
        prs_stored: usize,
        /// Number of newly inserted raw events persisted into `stories`.
        events_stored: usize,
        /// Latest rate-limit telemetry observed during backfill.
        rate_limit: Option<RateLimitInfo>,
    },
    /// Backfill deferred cleanly because remaining GitHub quota fell below `1,000` points.
    DeferredLowQuota {
        /// Remaining hourly GitHub GraphQL quota points.
        remaining: u32,
    },
    /// Backfill deferred cleanly because the shared hourly GraphQL budget reached its background
    /// threshold (`>= 400` points/hour).
    DeferredByBudget {
        /// Current rolling 60-minute reserved+spent GraphQL points.
        rolling_used: u32,
    },
}

/// Strictly read-only GitHub data source trait.
pub trait GitHubReader: fmt::Debug + Send + Sync {
    /// Resolves the authenticated GitHub viewer identity (login and optional team slugs).
    fn fetch_viewer(&self) -> BoxFuture<'_, Result<ViewerResponse, GitHubError>>;

    /// Step 1: Overview query (authored, review-requested, reviewed, update-bot PRs scoped to
    /// non-maintainer `configured_repos`, and open PRs in opt-in `maintainer_repos`).
    fn fetch_overview<'a>(
        &'a self,
        owners: &'a [String],
        update_bots: &'a [String],
        configured_repos: &'a [String],
        maintainer_repos: &'a [String],
    ) -> BoxFuture<'a, Result<OverviewResponse, GitHubError>>;

    /// Step 1b: Optional follow-up page for `maintainerPrs` when the initial overview page
    /// reported `pageInfo.hasNextPage == true`.
    ///
    /// Default implementation fails closed (`has_next_page = true`) so callers preserve unseen
    /// cached open snapshots in maintained repositories if pagination is unsupported.
    fn fetch_maintainer_overview_page<'a>(
        &'a self,
        _owners: &'a [String],
        _maintainer_repos: &'a [String],
        _after: &'a str,
    ) -> BoxFuture<'a, Result<MaintainerOverviewPageResponse, GitHubError>> {
        Box::pin(async {
            Ok(MaintainerOverviewPageResponse {
                items: Vec::new(),
                next_cursor: None,
                has_next_page: true,
                rate_limit: RateLimitInfo {
                    cost: 0,
                    remaining: 5_000,
                    reset_at: None,
                },
            })
        })
    }

    /// Step 2: Batched incremental detail query (caller passes `1..=4` PR keys per batch).
    fn fetch_details_batch<'a>(
        &'a self,
        keys: &'a [PrKey],
    ) -> BoxFuture<'a, Result<DetailResponse, GitHubError>>;

    /// Strictly read-only 90-day pull request discovery used by `riposte setup` to infer GitHub
    /// owners, title issue-key team prefixes, and active repositories.
    fn fetch_recent_prs_90d<'a>(
        &'a self,
        _since_date: &'a str,
    ) -> BoxFuture<'a, Result<RecentPrsResponse, GitHubError>> {
        Box::pin(async {
            Ok(RecentPrsResponse {
                viewer: Viewer::new(""),
                items: Vec::new(),
                rate_limit: RateLimitInfo {
                    cost: 0,
                    remaining: 5_000,
                    reset_at: None,
                },
            })
        })
    }

    /// Strictly read-only paginated eight-week historical pull request backfill search page for
    /// one configured owner (metadata, reviews, review requests, and raw timeline events only —
    /// zero comment bodies).
    fn fetch_backfill_prs_page<'a>(
        &'a self,
        _owner: &'a str,
        _since_date: &'a str,
        _page: &'a BackfillSearchPageRequest,
    ) -> BoxFuture<'a, Result<BackfillResponse, GitHubError>> {
        Box::pin(async {
            Ok(BackfillResponse {
                viewer: Viewer::new(""),
                pull_requests: Vec::new(),
                authored_page: PageCursor::default(),
                reviewed_page: PageCursor::default(),
                pr_cursors: BTreeMap::new(),
                rate_limit: RateLimitInfo {
                    cost: 0,
                    remaining: 5_000,
                    reset_at: None,
                },
            })
        })
    }

    /// Strictly read-only per-PR history pagination page fetching additional `reviews` and/or
    /// `timelineItems` after the supplied cursors (zero comment bodies).
    fn fetch_backfill_pr_history<'a>(
        &'a self,
        _key: &'a PrKey,
        _reviews_after: Option<&'a str>,
        _timeline_after: Option<&'a str>,
    ) -> BoxFuture<'a, Result<BackfillPrHistoryResponse, GitHubError>> {
        Box::pin(async {
            Ok(BackfillPrHistoryResponse {
                reviews: Vec::new(),
                timeline: Vec::new(),
                cursors: PrHistoryCursors::default(),
                rate_limit: RateLimitInfo {
                    cost: 0,
                    remaining: 5_000,
                    reset_at: None,
                },
            })
        })
    }

    /// Runtime probe for optional GitHub event-stream support (defaults cleanly to 60 s polling).
    fn detect_event_stream_support(&self) -> BoxFuture<'_, EventStreamSupport>;
}

// ---------------------------------------------------------------------------
// External text sanitization helper for PullRequest snapshots
// ---------------------------------------------------------------------------

/// Sanitizes every untrusted string field inside a [`PullRequest`] via `riposte_core::clean`
/// before persisting to SQLite or publishing to frontends.
pub fn sanitize_pull_request(mut pr: PullRequest) -> PullRequest {
    let raw_base = pr.base_branch.clone();
    let raw_default = pr.default_branch.clone();

    pr.title = clean_single_line(&pr.title);
    pr.author = clean_single_line(&pr.author);
    pr.base_branch = clean_single_line(&pr.base_branch);
    pr.default_branch = clean_single_line(&pr.default_branch);
    // Preserve stacked-base distinction if invisible characters or escapes made distinct raw
    // branch refs collapse identically or become empty after display sanitization.
    if !raw_base.is_empty() && !raw_default.is_empty() && raw_base != raw_default {
        if pr.default_branch.is_empty() {
            "[default]".clone_into(&mut pr.default_branch);
        }
        if pr.base_branch.is_empty() {
            "[non-default]".clone_into(&mut pr.base_branch);
        } else if pr.base_branch == pr.default_branch {
            pr.base_branch = format!("{} [non-default]", pr.base_branch);
        }
    }
    pr.head_sha = clean_single_line(&pr.head_sha);

    if let Some(checks) = &mut pr.checks {
        for check in checks {
            check.name = clean_single_line(&check.name);
        }
    }

    for review in &mut pr.reviews {
        review.author = clean_single_line(&review.author);
        if let Some(sha) = &mut review.commit_sha {
            *sha = clean_single_line(sha);
        }
    }

    for req in &mut pr.review_requests {
        match req {
            ReviewRequest::Direct { login, .. } => *login = clean_single_line(login),
            ReviewRequest::Team { team_slug, .. } => *team_slug = clean_single_line(team_slug),
        }
    }

    for thread in &mut pr.review_threads {
        if let Some(id) = &mut thread.id {
            let cleaned = clean_single_line(id);
            if cleaned.is_empty() {
                thread.id = None;
            } else {
                *id = cleaned;
            }
        }
        if let Some(author) = &mut thread.author {
            let cleaned = clean_single_line(author);
            if cleaned.is_empty() {
                thread.author = None;
            } else {
                *author = cleaned;
            }
        }
    }

    for ev in &mut pr.timeline {
        ev.id = clean_single_line(&ev.id);
        match &mut ev.kind {
            PrEventKind::CommitPushed { sha, author } => {
                *sha = clean_single_line(sha);
                *author = clean_single_line(author);
            }
            PrEventKind::ReviewSubmitted { author, .. }
            | PrEventKind::CommentAdded { author, .. } => {
                *author = clean_single_line(author);
            }
            PrEventKind::ReviewDismissed {
                reviewer,
                dismissed_by,
                ..
            } => {
                if let Some(rev) = reviewer {
                    *rev = clean_single_line(rev);
                }
                if let Some(by) = dismissed_by {
                    *by = clean_single_line(by);
                }
            }
            PrEventKind::ReviewRequested { target } => match target {
                ReviewTarget::User { login } => *login = clean_single_line(login),
                ReviewTarget::Team { team_slug } => *team_slug = clean_single_line(team_slug),
            },
            PrEventKind::ThreadResolved { thread_id } => {
                *thread_id = clean_single_line(thread_id);
            }
            PrEventKind::Merged { by } => {
                if let Some(merger) = by {
                    *merger = clean_single_line(merger);
                }
            }
            PrEventKind::MarkedReadyForReview
            | PrEventKind::ConvertedToDraft
            | PrEventKind::Closed
            | PrEventKind::Reopened => {}
        }
    }

    pr
}

// ---------------------------------------------------------------------------
// Production GhCliReader (wraps ProgramRunner + ReadOnlyQuery)
// ---------------------------------------------------------------------------

/// Strictly read-only GitHub reader backed by `gh api graphql` through [`ProgramRunner`].
#[derive(Debug, Clone)]
pub struct GhCliReader {
    runner: Arc<dyn ProgramRunner>,
    gh_binary: String,
    timeout: Duration,
}

impl GhCliReader {
    /// Creates a [`GhCliReader`] invoking `gh` through `runner`.
    pub fn new(runner: Arc<dyn ProgramRunner>) -> Self {
        Self {
            runner,
            gh_binary: "gh".to_owned(),
            timeout: Duration::from_secs(30),
        }
    }

    /// Overrides the `gh` executable name/path (primarily for testing).
    #[must_use]
    pub fn with_binary(mut self, binary: impl Into<String>) -> Self {
        self.gh_binary = binary.into();
        self
    }

    /// Executes a validated [`ReadOnlyQuery`] via `gh api graphql` and decodes the JSON response.
    ///
    /// # Errors
    /// Returns [`GitHubError::AuthRequired`], [`GitHubError::RateLimited`],
    /// [`GitHubError::Offline`], [`GitHubError::Decode`], or [`GitHubError::Program`].
    pub async fn execute_read_only_graphql(
        &self,
        query: &ReadOnlyQuery,
        variables: &[(&str, &str)],
    ) -> Result<Value, GitHubError> {
        let mut spec = ProgramSpec::new(&self.gh_binary)
            .args(["api", "graphql", "-f", &format!("query={}", query.as_str())])
            .timeout(Some(self.timeout));
        for (k, v) in variables {
            spec = spec.args(["-f", &format!("{k}={v}")]);
        }

        let output = self.runner.run(&spec).await.map_err(|err| match err {
            ProgramError::TimedOut { program, timeout } => {
                GitHubError::Offline(format!("{program} timed out after {timeout:?}"))
            }
            other => GitHubError::Program(other),
        })?;

        if !output.success() {
            return Err(classify_gh_cli_failure(
                output.status_code,
                &output.stdout_lossy(),
                &output.stderr_lossy(),
            ));
        }

        let payload: Value = serde_json::from_slice(&output.stdout)
            .map_err(|err| GitHubError::Decode(format!("invalid JSON from gh: {err}")))?;

        if let Some(errors) = payload.get("errors").and_then(Value::as_array)
            && !errors.is_empty()
        {
            return Err(classify_graphql_errors(errors));
        }

        Ok(payload)
    }
}

impl GitHubReader for GhCliReader {
    fn fetch_viewer(&self) -> BoxFuture<'_, Result<ViewerResponse, GitHubError>> {
        Box::pin(async move {
            let doc = build_viewer_query()?;
            let payload = self.execute_read_only_graphql(&doc, &[]).await?;
            let mut rate_limit = parse_rate_limit(&payload);
            let mut cost = rate_limit.cost.max(1);
            let mut viewer = parse_viewer_payload(&payload)?;
            if viewer.teams.is_empty() && is_valid_github_login(&viewer.login) {
                let teams_doc = build_viewer_teams_query()?;
                match self
                    .execute_read_only_graphql(&teams_doc, &[("login", viewer.login.as_str())])
                    .await
                {
                    Ok(teams_payload) => {
                        let teams_rl = parse_rate_limit(&teams_payload);
                        cost = cost.saturating_add(teams_rl.cost.max(1));
                        rate_limit = teams_rl;
                        viewer.teams = parse_viewer_teams_payload(&teams_payload);
                    }
                    Err(GitHubError::AuthRequired(msg)) => {
                        return Err(GitHubError::AuthRequired(msg));
                    }
                    Err(err) => {
                        cost = cost.saturating_add(1);
                        debug!(
                            error = %err,
                            "optional viewer team membership query unavailable; continuing with login only"
                        );
                    }
                }
            }
            Ok(ViewerResponse {
                viewer,
                rate_limit: Some(rate_limit),
                cost,
            })
        })
    }

    fn fetch_overview<'a>(
        &'a self,
        owners: &'a [String],
        update_bots: &'a [String],
        configured_repos: &'a [String],
        maintainer_repos: &'a [String],
    ) -> BoxFuture<'a, Result<OverviewResponse, GitHubError>> {
        Box::pin(async move {
            validate_refresh_inputs(owners, update_bots, configured_repos, maintainer_repos)?;
            let owner_qualifier = build_owner_search_qualifier(owners)?;
            let authored_q = format!("is:pr author:@me {owner_qualifier} sort:updated-desc");
            let review_req_q =
                format!("is:pr is:open review-requested:@me {owner_qualifier} sort:updated-desc");
            let reviewed_q =
                format!("is:pr is:open reviewed-by:@me {owner_qualifier} sort:updated-desc");
            let maintainer_q = build_maintainer_search_query(owners, maintainer_repos)?;
            let bot_q = build_bot_search_query_excluding_maintainers(
                owners,
                configured_repos,
                maintainer_repos,
                update_bots,
            )?;
            let doc = build_overview_query_with_buckets(bot_q.is_some(), maintainer_q.is_some())?;

            let mut vars: Vec<(&str, &str)> = vec![
                ("authoredQuery", &authored_q),
                ("reviewRequestedQuery", &review_req_q),
                ("reviewedQuery", &reviewed_q),
            ];
            if let Some(q) = bot_q.as_deref() {
                vars.push(("botQuery", q));
            }
            if let Some(q) = maintainer_q.as_deref() {
                vars.push(("maintainerQuery", q));
            }

            let payload = self.execute_read_only_graphql(&doc, &vars).await?;

            parse_overview_payload_with_maintainers(
                &payload,
                owners,
                update_bots,
                configured_repos,
                maintainer_repos,
            )
        })
    }

    fn fetch_maintainer_overview_page<'a>(
        &'a self,
        owners: &'a [String],
        maintainer_repos: &'a [String],
        after: &'a str,
    ) -> BoxFuture<'a, Result<MaintainerOverviewPageResponse, GitHubError>> {
        Box::pin(async move {
            validate_refresh_inputs(owners, &[], &[], maintainer_repos)?;
            let Some(maintainer_q) = build_maintainer_search_query(owners, maintainer_repos)?
            else {
                return Ok(MaintainerOverviewPageResponse {
                    items: Vec::new(),
                    next_cursor: None,
                    has_next_page: false,
                    rate_limit: RateLimitInfo {
                        cost: 0,
                        remaining: 5_000,
                        reset_at: None,
                    },
                });
            };
            let cursor = after.trim();
            if cursor.is_empty() {
                return Err(GitHubError::InvalidInput(
                    "empty maintainer overview pagination cursor".to_owned(),
                ));
            }
            let doc = build_maintainer_overview_page_query()?;
            let payload = self
                .execute_read_only_graphql(
                    &doc,
                    &[("maintainerQuery", &maintainer_q), ("after", cursor)],
                )
                .await?;
            parse_maintainer_overview_page_payload(&payload, owners, maintainer_repos)
        })
    }

    fn fetch_details_batch<'a>(
        &'a self,
        keys: &'a [PrKey],
    ) -> BoxFuture<'a, Result<DetailResponse, GitHubError>> {
        Box::pin(async move {
            if keys.is_empty() {
                return Ok(DetailResponse {
                    pull_requests: Vec::new(),
                    rate_limit: RateLimitInfo {
                        cost: 0,
                        remaining: 5_000,
                        reset_at: None,
                    },
                });
            }
            let doc = build_batched_detail_query(keys)?;
            let payload = self.execute_read_only_graphql(&doc, &[]).await?;
            parse_details_payload(&payload, keys)
        })
    }

    fn fetch_recent_prs_90d<'a>(
        &'a self,
        since_date: &'a str,
    ) -> BoxFuture<'a, Result<RecentPrsResponse, GitHubError>> {
        Box::pin(async move {
            validate_iso_date_str(since_date)?;
            let doc = build_recent_prs_query()?;
            let authored_q = format!("is:pr author:@me updated:>={since_date} sort:updated-desc");
            let reviewed_q =
                format!("is:pr reviewed-by:@me updated:>={since_date} sort:updated-desc");
            let review_req_q =
                format!("is:pr review-requested:@me updated:>={since_date} sort:updated-desc");

            let payload = self
                .execute_read_only_graphql(
                    &doc,
                    &[
                        ("authoredQuery", &authored_q),
                        ("reviewedQuery", &reviewed_q),
                        ("reviewRequestedQuery", &review_req_q),
                    ],
                )
                .await?;
            parse_recent_prs_payload(&payload)
        })
    }

    fn fetch_backfill_prs_page<'a>(
        &'a self,
        owner: &'a str,
        since_date: &'a str,
        page: &'a BackfillSearchPageRequest,
    ) -> BoxFuture<'a, Result<BackfillResponse, GitHubError>> {
        Box::pin(async move {
            if !is_valid_github_owner(owner) {
                return Err(GitHubError::InvalidInput(format!(
                    "invalid GitHub owner {:?}",
                    clean_single_line(owner)
                )));
            }
            validate_iso_date_str(since_date)?;
            if !page.include_authored && !page.include_reviewed {
                return Err(GitHubError::InvalidInput(
                    "backfill search page must request at least one bucket".to_owned(),
                ));
            }
            let doc = build_backfill_page_query(page.include_authored, page.include_reviewed)?;
            let authored_q =
                format!("is:pr author:@me user:{owner} updated:>={since_date} sort:updated-desc");
            let reviewed_q = format!(
                "is:pr reviewed-by:@me user:{owner} updated:>={since_date} sort:updated-desc"
            );

            let mut vars: Vec<(&str, &str)> = Vec::new();
            if page.include_authored {
                vars.push(("authoredQuery", &authored_q));
                if let Some(cursor) = page.authored_after.as_deref() {
                    vars.push(("authoredAfter", cursor));
                }
            }
            if page.include_reviewed {
                vars.push(("reviewedQuery", &reviewed_q));
                if let Some(cursor) = page.reviewed_after.as_deref() {
                    vars.push(("reviewedAfter", cursor));
                }
            }

            let payload = self.execute_read_only_graphql(&doc, &vars).await?;
            parse_backfill_payload_checked(
                &payload,
                owner,
                page.include_authored,
                page.include_reviewed,
            )
        })
    }

    fn fetch_backfill_pr_history<'a>(
        &'a self,
        key: &'a PrKey,
        reviews_after: Option<&'a str>,
        timeline_after: Option<&'a str>,
    ) -> BoxFuture<'a, Result<BackfillPrHistoryResponse, GitHubError>> {
        Box::pin(async move {
            let include_reviews = reviews_after.is_some();
            let include_timeline = timeline_after.is_some();
            if !include_reviews && !include_timeline {
                return Err(GitHubError::InvalidInput(
                    "backfill PR history query requires a reviews or timeline cursor".to_owned(),
                ));
            }
            let doc = build_backfill_pr_history_query(key, include_reviews, include_timeline)?;
            let mut vars: Vec<(&str, &str)> = Vec::new();
            if let Some(cursor) = reviews_after {
                vars.push(("reviewsAfter", cursor));
            }
            if let Some(cursor) = timeline_after {
                vars.push(("timelineAfter", cursor));
            }
            let payload = self.execute_read_only_graphql(&doc, &vars).await?;
            parse_backfill_pr_history_payload_checked(
                &payload,
                timeline_after.unwrap_or("hist"),
                include_reviews,
                include_timeline,
            )
        })
    }

    fn detect_event_stream_support(&self) -> BoxFuture<'_, EventStreamSupport> {
        Box::pin(async move {
            // Spike #1 verified built-in `gh event listen` does not exist in gh 2.100.0.
            // Probe `gh event --help` with a short timeout; default cleanly to 60 s polling.
            let spec = ProgramSpec::new(&self.gh_binary)
                .args(["event", "--help"])
                .timeout(Some(Duration::from_secs(3)));
            if let Ok(output) = self.runner.run(&spec).await
                && output.success()
                && output.stdout_lossy().contains("listen")
            {
                return EventStreamSupport::Available {
                    extension: "gh event listen".to_owned(),
                };
            }
            EventStreamSupport::PollingFallback {
                interval: WATCH_POLL_FALLBACK_CADENCE,
            }
        })
    }
}

/// Conservative maximum length for a single GitHub issue/PR search query string.
const MAX_GITHUB_SEARCH_QUERY_LEN: usize = 256;

fn parse_valid_repo_slug(slug: &str) -> Result<(&str, &str), GitHubError> {
    let Some((owner, repo)) = slug.split_once('/') else {
        return Err(GitHubError::InvalidInput(format!(
            "invalid GitHub repository {:?}",
            clean_single_line(slug)
        )));
    };
    if repo.contains('/') || PrKey::new(owner, repo, 1).is_err() {
        return Err(GitHubError::InvalidInput(format!(
            "invalid GitHub repository {:?}",
            clean_single_line(slug)
        )));
    }
    Ok((owner, repo))
}

fn eligible_bot_repos(
    owners: &[String],
    configured_repos: &[String],
) -> Result<Vec<String>, GitHubError> {
    let mut seen = BTreeSet::new();
    let mut eligible = Vec::new();
    for slug in configured_repos {
        let (owner, repo) = parse_valid_repo_slug(slug)?;
        if !owners
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(owner))
        {
            continue;
        }
        let canonical = format!("{owner}/{repo}");
        if seen.insert(canonical.to_ascii_lowercase()) {
            eligible.push(canonical);
        }
    }
    Ok(eligible)
}

fn validate_refresh_inputs(
    owners: &[String],
    update_bots: &[String],
    configured_repos: &[String],
    maintainer_repos: &[String],
) -> Result<(), GitHubError> {
    if owners.is_empty() {
        return Err(GitHubError::InvalidInput(
            "at least one GitHub owner is required".to_owned(),
        ));
    }
    for owner in owners {
        if !is_valid_github_owner(owner) {
            return Err(GitHubError::InvalidInput(format!(
                "invalid GitHub owner {:?}",
                clean_single_line(owner)
            )));
        }
    }
    for bot in update_bots {
        if !is_valid_github_login(bot) {
            return Err(GitHubError::InvalidInput(format!(
                "invalid GitHub bot login {:?}",
                clean_single_line(bot)
            )));
        }
    }
    for slug in configured_repos {
        let _ = parse_valid_repo_slug(slug)?;
    }
    for slug in maintainer_repos {
        let _ = parse_valid_repo_slug(slug)?;
    }
    Ok(())
}

fn eligible_maintainer_repos(
    owners: &[String],
    maintainer_repos: &[String],
) -> Result<Vec<String>, GitHubError> {
    eligible_bot_repos(owners, maintainer_repos)
}

fn eligible_bot_repos_excluding_maintainers(
    owners: &[String],
    configured_repos: &[String],
    maintainer_repos: &[String],
) -> Result<Vec<String>, GitHubError> {
    let maint_set: BTreeSet<String> = eligible_maintainer_repos(owners, maintainer_repos)?
        .into_iter()
        .map(|slug| slug.to_ascii_lowercase())
        .collect();
    let eligible = eligible_bot_repos(owners, configured_repos)?;
    Ok(eligible
        .into_iter()
        .filter(|slug| !maint_set.contains(&slug.to_ascii_lowercase()))
        .collect())
}

fn build_maintainer_search_query(
    owners: &[String],
    maintainer_repos: &[String],
) -> Result<Option<String>, GitHubError> {
    let eligible_repos = eligible_maintainer_repos(owners, maintainer_repos)?;
    if eligible_repos.is_empty() {
        return Ok(None);
    }

    let repo_qualifier = eligible_repos
        .iter()
        .map(|repo| format!("repo:{repo}"))
        .collect::<Vec<_>>()
        .join(" ");
    let repo_scoped = format!("is:pr is:open {repo_qualifier} sort:updated-desc");
    if repo_scoped.len() <= MAX_GITHUB_SEARCH_QUERY_LEN {
        return Ok(Some(repo_scoped));
    }

    let mut seen_owners = BTreeSet::new();
    let mut fallback_owners = Vec::new();
    for slug in &eligible_repos {
        if let Some((owner, _)) = slug.split_once('/')
            && seen_owners.insert(owner.to_ascii_lowercase())
        {
            fallback_owners.push(owner.to_owned());
        }
    }
    let owner_qualifier = build_owner_search_qualifier(&fallback_owners)?;
    Ok(Some(format!(
        "is:pr is:open {owner_qualifier} sort:updated-desc"
    )))
}

fn build_bot_search_query_excluding_maintainers(
    owners: &[String],
    configured_repos: &[String],
    maintainer_repos: &[String],
    update_bots: &[String],
) -> Result<Option<String>, GitHubError> {
    let non_maintainer_repos =
        eligible_bot_repos_excluding_maintainers(owners, configured_repos, maintainer_repos)?;
    build_bot_search_query(owners, &non_maintainer_repos, update_bots)
}

fn build_owner_search_qualifier(owners: &[String]) -> Result<String, GitHubError> {
    if owners.is_empty() {
        return Err(GitHubError::InvalidInput(
            "at least one GitHub owner is required".to_owned(),
        ));
    }
    let mut parts = Vec::with_capacity(owners.len());
    for owner in owners {
        if !is_valid_github_owner(owner) {
            return Err(GitHubError::InvalidInput(format!(
                "invalid GitHub owner {:?}",
                clean_single_line(owner)
            )));
        }
        parts.push(format!("user:{owner}"));
    }
    Ok(parts.join(" "))
}

fn build_bot_search_query(
    owners: &[String],
    configured_repos: &[String],
    update_bots: &[String],
) -> Result<Option<String>, GitHubError> {
    let eligible_repos = eligible_bot_repos(owners, configured_repos)?;
    let mut authors = vec![
        "author:app/renovate".to_owned(),
        "author:app/dependabot".to_owned(),
    ];
    for bot in update_bots {
        if !is_valid_github_login(bot) {
            return Err(GitHubError::InvalidInput(format!(
                "invalid GitHub bot login {:?}",
                clean_single_line(bot)
            )));
        }
        if let Some(app_name) = bot.strip_suffix("[bot]") {
            authors.push(format!("author:app/{app_name}"));
        } else {
            authors.push(format!("author:{bot}"));
        }
    }

    if eligible_repos.is_empty() {
        return Ok(None);
    }

    let author_clause = authors.join(" ");
    let repo_qualifier = eligible_repos
        .iter()
        .map(|repo| format!("repo:{repo}"))
        .collect::<Vec<_>>()
        .join(" ");
    let repo_scoped = format!("is:pr is:open {repo_qualifier} {author_clause} sort:updated-desc");
    if repo_scoped.len() <= MAX_GITHUB_SEARCH_QUERY_LEN {
        return Ok(Some(repo_scoped));
    }

    // Large configured repository lists can exceed GitHub's 256-character search query limit.
    // Fall back to owner-scoped qualifiers for only the owners that have configured repositories,
    // and rely on strict post-filtering of `botPrs` nodes in `parse_overview_payload`.
    let mut seen_owners = BTreeSet::new();
    let mut fallback_owners = Vec::new();
    for slug in &eligible_repos {
        if let Some((owner, _)) = slug.split_once('/')
            && seen_owners.insert(owner.to_ascii_lowercase())
        {
            fallback_owners.push(owner.to_owned());
        }
    }
    let owner_qualifier = build_owner_search_qualifier(&fallback_owners)?;
    Ok(Some(format!(
        "is:pr is:open {owner_qualifier} {author_clause} sort:updated-desc"
    )))
}

/// Builds the strictly read-only GraphQL query resolving the authenticated viewer's login.
///
/// # Errors
/// Returns [`ReadOnlyQueryError`] if validation ever fails (covered by automated tests).
pub fn build_viewer_query() -> Result<ReadOnlyQuery, ReadOnlyQueryError> {
    ReadOnlyQuery::parse(
        r"
query RiposteViewer {
  rateLimit {
    cost
    remaining
    resetAt
  }
  viewer {
    login
  }
}
",
    )
}

/// Builds the strictly read-only GraphQL query listing team slugs the authenticated viewer belongs
/// to across accessible organizations.
///
/// # Errors
/// Returns [`ReadOnlyQueryError`] if validation ever fails (covered by automated tests).
pub fn build_viewer_teams_query() -> Result<ReadOnlyQuery, ReadOnlyQueryError> {
    ReadOnlyQuery::parse(
        r"
query RiposteViewerTeams($login: String!) {
  rateLimit {
    cost
    remaining
    resetAt
  }
  viewer {
    organizations(first: 20) {
      nodes {
        teams(first: 50, userLogins: [$login]) {
          nodes {
            slug
          }
        }
      }
    }
  }
}
",
    )
}

/// Parses a read-only viewer GraphQL JSON payload into a sanitized [`Viewer`].
///
/// # Errors
/// Returns [`GitHubError::Decode`] if `data.viewer.login` is absent or empty.
pub fn parse_viewer_payload(payload: &Value) -> Result<Viewer, GitHubError> {
    let data = payload
        .get("data")
        .ok_or_else(|| GitHubError::Decode("missing top-level \"data\" object".to_owned()))?;
    let login = data
        .get("viewer")
        .and_then(|v| v.get("login"))
        .and_then(Value::as_str)
        .map(clean_single_line)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| GitHubError::Decode("missing viewer.login".to_owned()))?;
    let teams = parse_viewer_teams_payload(payload);
    Ok(Viewer::with_teams(login, teams))
}

fn parse_viewer_teams_payload(payload: &Value) -> Vec<String> {
    let mut slugs = BTreeSet::new();
    let Some(orgs) = payload
        .get("data")
        .and_then(|d| d.get("viewer"))
        .and_then(|v| v.get("organizations"))
        .and_then(|o| o.get("nodes"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    for org in orgs {
        let Some(teams) = org
            .get("teams")
            .and_then(|t| t.get("nodes"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for team in teams {
            if let Some(slug) = team
                .get("slug")
                .and_then(Value::as_str)
                .map(clean_single_line)
                .filter(|s| !s.is_empty())
            {
                slugs.insert(slug);
            }
        }
    }
    slugs.into_iter().collect()
}

/// Builds the strictly read-only 90-day pull request discovery GraphQL query for `riposte setup`
/// (zero comment bodies).
///
/// # Errors
/// Returns [`ReadOnlyQueryError`] if validation ever fails (covered by automated tests).
pub fn build_recent_prs_query() -> Result<ReadOnlyQuery, ReadOnlyQueryError> {
    ReadOnlyQuery::parse(
        r"
query RiposteRecentPrs(
  $authoredQuery: String!
  $reviewedQuery: String!
  $reviewRequestedQuery: String!
) {
  viewer {
    login
  }
  rateLimit {
    cost
    remaining
    resetAt
  }
  authored: search(query: $authoredQuery, type: ISSUE, first: 50) {
    nodes { ...RecentPrFields }
  }
  reviewed: search(query: $reviewedQuery, type: ISSUE, first: 50) {
    nodes { ...RecentPrFields }
  }
  reviewRequested: search(query: $reviewRequestedQuery, type: ISSUE, first: 50) {
    nodes { ...RecentPrFields }
  }
}

fragment RecentPrFields on PullRequest {
  number
  title
  author {
    __typename
    login
  }
  repository {
    name
    owner { login }
  }
}
",
    )
}

fn validate_iso_date_str(date: &str) -> Result<(), GitHubError> {
    let bytes = date.as_bytes();
    let valid = bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit());
    if !valid {
        return Err(GitHubError::InvalidInput(format!(
            "invalid discovery date {:?}; expected YYYY-MM-DD",
            clean_single_line(date)
        )));
    }
    Ok(())
}

/// Parses a strictly read-only 90-day discovery GraphQL response into sanitized [`RecentPrSummary`]
/// items.
///
/// # Errors
/// Returns [`GitHubError::Decode`] if the top-level `data` object is absent.
pub fn parse_recent_prs_payload(payload: &Value) -> Result<RecentPrsResponse, GitHubError> {
    let data = payload
        .get("data")
        .ok_or_else(|| GitHubError::Decode("missing top-level \"data\" object".to_owned()))?;
    let viewer_login = data
        .get("viewer")
        .and_then(|v| v.get("login"))
        .and_then(Value::as_str)
        .map_or_default(clean_single_line);
    let rate_limit = parse_rate_limit(data);

    let mut by_key: BTreeMap<PrKey, RecentPrSummary> = BTreeMap::new();
    for bucket in ["authored", "reviewed", "reviewRequested"] {
        let Some(nodes) = data
            .get(bucket)
            .and_then(|b| b.get("nodes"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for node in nodes {
            let Some(repo_obj) = node.get("repository") else {
                continue;
            };
            let Some(owner) = repo_obj
                .get("owner")
                .and_then(|o| o.get("login"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let Some(repo) = repo_obj.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(number) = node.get("number").and_then(Value::as_u64) else {
                continue;
            };
            let Ok(key) = PrKey::new(owner, repo, number) else {
                continue;
            };
            let title = node
                .get("title")
                .and_then(Value::as_str)
                .map_or_default(clean_single_line);
            let (author, author_is_bot) = parse_author_fields(node);
            by_key.entry(key.clone()).or_insert(RecentPrSummary {
                key,
                title,
                author,
                author_is_bot,
            });
        }
    }

    Ok(RecentPrsResponse {
        viewer: Viewer::new(viewer_login),
        items: by_key.into_values().collect(),
        rate_limit,
    })
}

const BACKFILL_TIMELINE_NODE_FIELDS: &str = r"      __typename
      ... on PullRequestCommit {
        id
        commit {
          oid
          committedDate
          author {
            user { login }
            name
          }
        }
      }
      ... on PullRequestReview {
        id
        state
        submittedAt
        author {
          __typename
          login
        }
        comments { totalCount }
      }
      ... on ReviewDismissedEvent {
        id
        createdAt
        previousReviewState
        actor { login }
        review {
          author {
            __typename
            login
          }
        }
      }
      ... on ReviewRequestedEvent {
        id
        createdAt
        requestedReviewer {
          __typename
          ... on User { login }
          ... on Team { slug }
        }
      }
      ... on IssueComment {
        id
        createdAt
        author {
          __typename
          login
        }
      }
      ... on ReadyForReviewEvent {
        id
        createdAt
      }
      ... on ConvertToDraftEvent {
        id
        createdAt
      }
      ... on MergedEvent {
        id
        createdAt
        actor { login }
      }
      ... on ClosedEvent {
        id
        createdAt
      }
      ... on ReopenedEvent {
        id
        createdAt
      }";

/// Builds the strictly read-only eight-week historical backfill GraphQL query.
///
/// Covers both `authored` and `reviewed` search buckets with `pageInfo` cursors, metadata,
/// reviews, review requests, and raw timeline events (zero comment bodies and zero mutations).
///
/// # Errors
/// Returns [`ReadOnlyQueryError`] if validation ever fails (covered by automated tests).
pub fn build_backfill_query() -> Result<ReadOnlyQuery, ReadOnlyQueryError> {
    build_backfill_page_query(true, true)
}

/// Builds a strictly read-only paginated eight-week historical backfill GraphQL query selecting
/// whichever search buckets (`authored` and/or `reviewed`) still have unfetched pages.
///
/// # Errors
/// Returns [`ReadOnlyQueryError`] if neither bucket is enabled or read-only validation fails.
#[allow(clippy::too_many_lines)]
pub fn build_backfill_page_query(
    include_authored: bool,
    include_reviewed: bool,
) -> Result<ReadOnlyQuery, ReadOnlyQueryError> {
    if !include_authored && !include_reviewed {
        return Err(ReadOnlyQueryError::EmptyDocument);
    }
    let mut vars = Vec::new();
    let mut buckets = String::new();
    if include_authored {
        vars.push("  $authoredQuery: String!\n  $authoredAfter: String");
        buckets.push_str(
            "  authored: search(query: $authoredQuery, type: ISSUE, first: 50, after: $authoredAfter) {\n\
             \x20   pageInfo {\n\
             \x20     hasNextPage\n\
             \x20     endCursor\n\
             \x20   }\n\
             \x20   nodes { ...BackfillPrFields }\n\
             \x20 }\n",
        );
    }
    if include_reviewed {
        vars.push("  $reviewedQuery: String!\n  $reviewedAfter: String");
        buckets.push_str(
            "  reviewed: search(query: $reviewedQuery, type: ISSUE, first: 50, after: $reviewedAfter) {\n\
             \x20   pageInfo {\n\
             \x20     hasNextPage\n\
             \x20     endCursor\n\
             \x20   }\n\
             \x20   nodes { ...BackfillPrFields }\n\
             \x20 }\n",
        );
    }

    let doc = format!(
        r"query RiposteWeeklyBackfill(
{}
) {{
  viewer {{
    login
  }}
  rateLimit {{
    cost
    remaining
    resetAt
  }}
{buckets}}}

fragment BackfillPrFields on PullRequest {{
  number
  title
  state
  isDraft
  createdAt
  updatedAt
  mergedAt
  baseRefName
  headRefOid
  mergeable
  author {{
    __typename
    login
  }}
  repository {{
    name
    owner {{ login }}
    defaultBranchRef {{ name }}
  }}
  reviews(first: 50) {{
    pageInfo {{
      hasNextPage
      endCursor
    }}
    nodes {{
      state
      submittedAt
      author {{
        __typename
        login
      }}
      commit {{ oid }}
    }}
  }}
  reviewRequests(first: 20) {{
    totalCount
    pageInfo {{
      hasNextPage
    }}
    nodes {{
      requestedReviewer {{
        __typename
        ... on User {{ login }}
        ... on Team {{ slug }}
      }}
    }}
  }}
  timelineItems(first: 50) {{
    pageInfo {{
      hasNextPage
      endCursor
    }}
    nodes {{
{BACKFILL_TIMELINE_NODE_FIELDS}
    }}
  }}
}}
",
        vars.join("\n"),
    );
    ReadOnlyQuery::parse(doc)
}

/// Builds a strictly read-only per-PR pagination query fetching subsequent `reviews` and/or
/// `timelineItems` pages (`after: $cursor`, zero comment bodies, zero mutations).
///
/// # Errors
/// Returns [`ReadOnlyQueryError`] if neither connection is enabled or validation fails.
pub fn build_backfill_pr_history_query(
    key: &PrKey,
    include_reviews: bool,
    include_timeline: bool,
) -> Result<ReadOnlyQuery, ReadOnlyQueryError> {
    if !include_reviews && !include_timeline {
        return Err(ReadOnlyQueryError::EmptyDocument);
    }
    let mut vars = Vec::new();
    let mut fields = String::new();
    if include_reviews {
        vars.push("  $reviewsAfter: String!");
        fields.push_str(
            "      reviews(first: 50, after: $reviewsAfter) {\n\
             \x20       pageInfo {\n\
             \x20         hasNextPage\n\
             \x20         endCursor\n\
             \x20       }\n\
             \x20       nodes {\n\
             \x20         state\n\
             \x20         submittedAt\n\
             \x20         author {\n\
             \x20           __typename\n\
             \x20           login\n\
             \x20         }\n\
             \x20         commit { oid }\n\
             \x20       }\n\
             \x20     }\n",
        );
    }
    if include_timeline {
        vars.push("  $timelineAfter: String!");
        let _ = write!(
            fields,
            "      timelineItems(first: 50, after: $timelineAfter) {{\n\
             \x20       pageInfo {{\n\
             \x20         hasNextPage\n\
             \x20         endCursor\n\
             \x20       }}\n\
             \x20       nodes {{\n\
             {BACKFILL_TIMELINE_NODE_FIELDS}\n\
             \x20       }}\n\
             \x20     }}\n"
        );
    }

    let doc = format!(
        r#"query RiposteBackfillPrHistory(
{}
) {{
  rateLimit {{
    cost
    remaining
    resetAt
  }}
  repository(owner: "{}", name: "{}") {{
    pullRequest(number: {}) {{
{fields}    }}
  }}
}}
"#,
        vars.join("\n"),
        key.owner(),
        key.repo(),
        key.number(),
    );
    ReadOnlyQuery::parse(doc)
}

fn parse_page_cursor(conn: Option<&Value>) -> PageCursor {
    let page_info = conn.and_then(|c| c.get("pageInfo"));
    let has_next_page = page_info
        .and_then(|p| p.get("hasNextPage"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let end_cursor = page_info
        .and_then(|p| p.get("endCursor"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    PageCursor {
        has_next_page,
        end_cursor,
    }
}

/// Strictly parses a required Relay connection's `pageInfo` (`hasNextPage` boolean and non-empty
/// `endCursor` when `hasNextPage == true`) plus optional `nodes` array check, failing closed on
/// null or omitted connections so incomplete responses can never silently appear complete.
fn parse_required_page_cursor(
    conn: Option<&Value>,
    label: &str,
    require_nodes_array: bool,
) -> Result<PageCursor, GitHubError> {
    let Some(obj) = conn.and_then(Value::as_object) else {
        return Err(GitHubError::Decode(format!(
            "backfill response missing or null {label} connection"
        )));
    };
    if require_nodes_array && !obj.get("nodes").is_some_and(Value::is_array) {
        return Err(GitHubError::Decode(format!(
            "backfill response missing {label}.nodes array"
        )));
    }
    let Some(page_info) = obj.get("pageInfo").and_then(Value::as_object) else {
        return Err(GitHubError::Decode(format!(
            "backfill response missing {label}.pageInfo"
        )));
    };
    let Some(has_next_page) = page_info.get("hasNextPage").and_then(Value::as_bool) else {
        return Err(GitHubError::Decode(format!(
            "backfill response missing {label}.pageInfo.hasNextPage"
        )));
    };
    let end_cursor = page_info
        .get("endCursor")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if has_next_page && end_cursor.is_none() {
        return Err(GitHubError::Decode(format!(
            "truncated {label} connection returned hasNextPage=true without endCursor"
        )));
    }
    Ok(PageCursor {
        has_next_page,
        end_cursor,
    })
}

fn parse_pr_history_cursors(node: &Value) -> PrHistoryCursors {
    PrHistoryCursors {
        reviews: parse_page_cursor(node.get("reviews")),
        timeline: parse_page_cursor(node.get("timelineItems")),
        extra_reviews: Vec::new(),
        extra_timeline: Vec::new(),
    }
}

/// Parses a strictly read-only eight-week historical backfill GraphQL payload into sanitized
/// [`PullRequest`] values and Relay pagination cursors scoped strictly to `expected_owner`.
///
/// # Errors
/// Returns [`GitHubError::Decode`] if the top-level `data` object is absent or a connection is
/// explicitly null.
pub fn parse_backfill_payload(
    payload: &Value,
    expected_owner: &str,
) -> Result<BackfillResponse, GitHubError> {
    parse_backfill_payload_checked(payload, expected_owner, false, false)
}

#[allow(clippy::too_many_lines)]
fn parse_backfill_payload_checked(
    payload: &Value,
    expected_owner: &str,
    expect_authored: bool,
    expect_reviewed: bool,
) -> Result<BackfillResponse, GitHubError> {
    let data = payload
        .get("data")
        .ok_or_else(|| GitHubError::Decode("missing top-level \"data\" object".to_owned()))?;
    let viewer_login = data
        .get("viewer")
        .and_then(|v| v.get("login"))
        .and_then(Value::as_str)
        .map_or_default(clean_single_line);
    let rate_limit = parse_rate_limit(data);

    let strict_connections = expect_authored || expect_reviewed;
    let authored_page = if expect_authored {
        parse_required_page_cursor(data.get("authored"), "authored search", true)?
    } else {
        if data.get("authored").is_some_and(Value::is_null) {
            return Err(GitHubError::Decode(
                "backfill response returned null authored search connection".to_owned(),
            ));
        }
        parse_page_cursor(data.get("authored"))
    };
    let reviewed_page = if expect_reviewed {
        parse_required_page_cursor(data.get("reviewed"), "reviewed search", true)?
    } else {
        if data.get("reviewed").is_some_and(Value::is_null) {
            return Err(GitHubError::Decode(
                "backfill response returned null reviewed search connection".to_owned(),
            ));
        }
        parse_page_cursor(data.get("reviewed"))
    };

    let mut by_key: BTreeMap<PrKey, PullRequest> = BTreeMap::new();
    let mut pr_cursors: BTreeMap<PrKey, PrHistoryCursors> = BTreeMap::new();
    for (bucket, expected) in [("authored", expect_authored), ("reviewed", expect_reviewed)] {
        let Some(nodes) = data
            .get(bucket)
            .and_then(|b| b.get("nodes"))
            .and_then(Value::as_array)
        else {
            if expected {
                return Err(GitHubError::Decode(format!(
                    "backfill {bucket} search connection missing nodes array"
                )));
            }
            continue;
        };
        for node in nodes {
            if node.is_null() {
                return Err(GitHubError::Decode(format!(
                    "backfill {bucket} search returned null node"
                )));
            }
            if node.as_object().is_some_and(serde_json::Map::is_empty) {
                // Empty `{}` node from non-PullRequest union member in `type: ISSUE` search.
                continue;
            }
            let repo_obj = node.get("repository").ok_or_else(|| {
                GitHubError::Decode(format!(
                    "backfill {bucket} PR node missing repository object"
                ))
            })?;
            let owner = repo_obj
                .get("owner")
                .and_then(|o| o.get("login"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    GitHubError::Decode(format!("backfill {bucket} PR node missing owner login"))
                })?;
            if !owner.eq_ignore_ascii_case(expected_owner) {
                continue;
            }
            let repo = repo_obj
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    GitHubError::Decode(format!("backfill {bucket} PR node missing repo name"))
                })?;
            let number = node.get("number").and_then(Value::as_u64).ok_or_else(|| {
                GitHubError::Decode(format!("backfill {bucket} PR node missing number"))
            })?;
            let key = PrKey::new(owner, repo, number).map_err(|err| {
                GitHubError::Decode(format!("invalid backfill PR key in {bucket}: {err}"))
            })?;
            let cursors = if strict_connections {
                PrHistoryCursors {
                    reviews: parse_required_page_cursor(node.get("reviews"), "PR reviews", true)?,
                    timeline: parse_required_page_cursor(
                        node.get("timelineItems"),
                        "PR timelineItems",
                        true,
                    )?,
                    extra_reviews: Vec::new(),
                    extra_timeline: Vec::new(),
                }
            } else {
                if node.get("reviews").is_some_and(Value::is_null) {
                    return Err(GitHubError::Decode(
                        "backfill PR node returned null reviews connection".to_owned(),
                    ));
                }
                if node.get("timelineItems").is_some_and(Value::is_null) {
                    return Err(GitHubError::Decode(
                        "backfill PR node returned null timelineItems connection".to_owned(),
                    ));
                }
                parse_pr_history_cursors(node)
            };
            let default_branch = repo_obj
                .get("defaultBranchRef")
                .and_then(|r| r.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("main");
            // Fail closed on any malformed PR node (for example `updatedAt: null` on a duplicate
            // occurrence carrying an outstanding reviews/timeline cursor) so we never silently
            // drop history cursors and advance the owner's watermark over incomplete data.
            let pr = parse_detail_pr_node(key.clone(), default_branch, node)?;
            let clean_pr = sanitize_pull_request(pr);
            if let Some(existing) = by_key.get_mut(&key) {
                merge_pr_history_page(existing, clean_pr.reviews, clean_pr.timeline);
                pr_cursors.entry(key).or_default().merge(cursors);
            } else {
                by_key.insert(key.clone(), clean_pr);
                pr_cursors.insert(key, cursors);
            }
        }
    }

    Ok(BackfillResponse {
        viewer: Viewer::new(viewer_login),
        pull_requests: by_key.into_values().collect(),
        authored_page,
        reviewed_page,
        pr_cursors,
        rate_limit,
    })
}

/// Parses a strictly read-only per-PR history pagination response into sanitized reviews,
/// timeline events, and updated cursors.
///
/// Fails closed with [`GitHubError::Decode`] whenever `repository`, `pullRequest`, or any
/// returned/requested history connection is null or omits valid `pageInfo`.
///
/// # Errors
/// Returns [`GitHubError::Decode`] if the payload is missing `data`, `repository.pullRequest`, or
/// required connection `pageInfo`.
pub fn parse_backfill_pr_history_payload(
    payload: &Value,
    timeline_id_prefix: &str,
) -> Result<BackfillPrHistoryResponse, GitHubError> {
    parse_backfill_pr_history_payload_checked(payload, timeline_id_prefix, false, false)
}

fn parse_backfill_pr_history_payload_checked(
    payload: &Value,
    timeline_id_prefix: &str,
    expect_reviews: bool,
    expect_timeline: bool,
) -> Result<BackfillPrHistoryResponse, GitHubError> {
    let data = payload
        .get("data")
        .ok_or_else(|| GitHubError::Decode("missing top-level \"data\" object".to_owned()))?;
    let rate_limit = parse_rate_limit(data);
    let repo = data
        .get("repository")
        .filter(|v| v.is_object())
        .ok_or_else(|| {
            GitHubError::Decode(
                "backfill PR history response returned null or missing repository".to_owned(),
            )
        })?;
    let node = repo
        .get("pullRequest")
        .filter(|v| v.is_object())
        .ok_or_else(|| {
            GitHubError::Decode(
                "backfill PR history response returned null or missing pullRequest".to_owned(),
            )
        })?;

    let reviews_cursor = if expect_reviews {
        parse_required_page_cursor(node.get("reviews"), "PR reviews", true)?
    } else if let Some(val) = node.get("reviews") {
        parse_required_page_cursor(Some(val), "PR reviews", true)?
    } else {
        PageCursor::default()
    };

    let timeline_cursor = if expect_timeline {
        parse_required_page_cursor(node.get("timelineItems"), "PR timelineItems", true)?
    } else if let Some(val) = node.get("timelineItems") {
        parse_required_page_cursor(Some(val), "PR timelineItems", true)?
    } else {
        PageCursor::default()
    };

    if !expect_reviews
        && !expect_timeline
        && node.get("reviews").is_none()
        && node.get("timelineItems").is_none()
    {
        return Err(GitHubError::Decode(
            "backfill PR history response missing reviews and timelineItems connections".to_owned(),
        ));
    }

    let reviews: Vec<Review> = parse_review_nodes(node)
        .into_iter()
        .map(|mut r| {
            r.author = clean_single_line(&r.author);
            if let Some(sha) = &mut r.commit_sha {
                *sha = clean_single_line(sha);
            }
            r
        })
        .collect();
    let timeline = parse_timeline_nodes_with_prefix(node, timeline_id_prefix);
    let cursors = PrHistoryCursors {
        reviews: reviews_cursor,
        timeline: timeline_cursor,
        extra_reviews: Vec::new(),
        extra_timeline: Vec::new(),
    };

    Ok(BackfillPrHistoryResponse {
        reviews,
        timeline,
        cursors,
        rate_limit,
    })
}

fn merge_pr_history_page(
    pr: &mut PullRequest,
    extra_reviews: Vec<Review>,
    extra_timeline: Vec<PrEvent>,
) {
    if !extra_reviews.is_empty() {
        let mut seen: BTreeSet<(String, u8, i64, Option<String>)> =
            pr.reviews.iter().map(review_dedup_key).collect();
        for rev in extra_reviews {
            if seen.insert(review_dedup_key(&rev)) {
                pr.reviews.push(rev);
            }
        }
        pr.reviews.sort_by(|a, b| {
            a.submitted_at
                .cmp(&b.submitted_at)
                .then_with(|| a.author.cmp(&b.author))
        });
    }

    if !extra_timeline.is_empty() {
        let mut by_id: BTreeMap<String, PrEvent> = BTreeMap::new();
        for ev in pr.timeline.drain(..) {
            by_id.insert(ev.id.clone(), ev);
        }
        for ev in extra_timeline {
            by_id.entry(ev.id.clone()).or_insert(ev);
        }
        let mut merged: Vec<PrEvent> = by_id.into_values().collect();
        merged.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
        pr.timeline = merged;
    }

    // Recompute `ready_at` from the full merged timeline in case `ReadyForReviewEvent` arrived
    // on a subsequent pagination page.
    pr.ready_at = pr
        .timeline
        .iter()
        .filter(|ev| matches!(ev.kind, PrEventKind::MarkedReadyForReview))
        .map(|ev| ev.at)
        .max()
        .or_else(|| (pr.state != PrLifecycleState::Draft).then_some(pr.created_at));
}

fn review_dedup_key(rev: &Review) -> (String, u8, i64, Option<String>) {
    let verdict_tag = match rev.verdict {
        ReviewVerdict::Approved => 0,
        ReviewVerdict::ChangesRequested => 1,
        ReviewVerdict::Commented => 2,
        ReviewVerdict::Dismissed => 3,
    };
    (
        rev.author.to_ascii_lowercase(),
        verdict_tag,
        rev.submitted_at.as_second(),
        rev.commit_sha.clone(),
    )
}

fn advance_cursor(
    label: &str,
    seen: &BTreeSet<String>,
    page: &PageCursor,
) -> Result<Option<String>, GitHubError> {
    if !page.has_next_page {
        return Ok(None);
    }
    let Some(next) = page.end_cursor.as_deref().filter(|c| !c.is_empty()) else {
        return Err(GitHubError::Decode(format!(
            "truncated {label} connection returned hasNextPage=true without endCursor"
        )));
    };
    if seen.contains(next) {
        return Err(GitHubError::Decode(format!(
            "truncated {label} connection repeated cursor without advancing"
        )));
    }
    Ok(Some(next.to_owned()))
}

async fn settle_backfill_error(
    store: &SqliteStore,
    reservation_id: i64,
    estimated_cost: u32,
    err: &GitHubError,
) {
    let settled = if err.is_pre_network_failure() {
        0
    } else {
        estimated_cost
    };
    let _ = store
        .reconcile_graphql_points(reservation_id, settled)
        .await;
}

/// Runs one strictly read-only, fully paginated, budget-guarded historical backfill pass across
/// `owners` covering `window_start..now`.
///
/// - Defers immediately with [`BackfillOutcome::DeferredLowQuota`] whenever remaining GitHub
///   GraphQL quota is below `1,000` points.
/// - Atomically reserves every search and per-PR pagination query against the shared SQLite
///   GraphQL budget ledger with `is_stale_reread = true`, yielding cleanly once rolling spend
///   reaches `400` points/hour so live refreshes and `riposte watch` are never starved.
/// - Retains reserved GraphQL points on potentially transmitted failures (timeouts, auth failures,
///   offline resets, cancellations, non-zero exits, decode errors) and refunds to `0` ONLY on
///   provably pre-transmission failures (read-only rejection, invalid input, missing binary).
/// - Advances an owner's watermark in `past` ONLY after EVERY search page AND EVERY PR's
///   truncated `reviews` and `timelineItems` connections for that owner complete cleanly.
/// - Persists ONLY raw sanitized PR metadata (`past_prs`), raw timeline events (`stories`), and
///   per-owner watermarks (`past`) — never derived weekly aggregates.
///
/// # Errors
/// Returns [`GitHubError`] on authentication failure, offline error, invalid owner input,
/// truncated cursor decode error, or SQLite persistence failure.
#[allow(clippy::too_many_lines)]
pub async fn run_historical_backfill(
    reader: &dyn GitHubReader,
    store: &SqliteStore,
    clock: &dyn Clock,
    owners: &[String],
    window_start: Timestamp,
    time_zone: &TimeZone,
) -> Result<BackfillOutcome, GitHubError> {
    if owners.is_empty() {
        return Ok(BackfillOutcome::AlreadyCurrent);
    }
    for owner in owners {
        if !is_valid_github_owner(owner) {
            return Err(GitHubError::InvalidInput(format!(
                "invalid GitHub owner {:?}",
                clean_single_line(owner)
            )));
        }
    }

    let now = clock.now();
    let mut meta = store.load_refresh_metadata().await?;
    if let Some(rem) = meta.rate_limit_remaining
        && RefreshEngine::<FixtureReader, crate::program::SystemClock>::should_defer_backfill(Some(
            rem,
        ))
    {
        return Ok(BackfillOutcome::DeferredLowQuota { remaining: rem });
    }

    let since_civil = time_zone.to_datetime(window_start).date();
    let since_date = format!(
        "{:04}-{:02}-{:02}",
        since_civil.year(),
        since_civil.month(),
        since_civil.day()
    );

    let mut pending_owners = Vec::new();
    for owner in owners {
        let wm = store.load_backfill_watermark(owner.clone()).await?;
        let covered = wm.is_some_and(|w| w.backfilled_before <= window_start);
        if !covered {
            pending_owners.push(owner.clone());
        }
    }
    if pending_owners.is_empty() {
        return Ok(BackfillOutcome::AlreadyCurrent);
    }

    let mut prs_stored = 0usize;
    let mut events_stored = 0usize;
    let mut latest_rl: Option<RateLimitInfo> = None;

    for owner in pending_owners {
        let mut owner_prs: BTreeMap<PrKey, (PullRequest, PrHistoryCursors)> = BTreeMap::new();
        let mut page_req = BackfillSearchPageRequest::first_page();
        let mut seen_authored_cursors: BTreeSet<String> = BTreeSet::new();
        let mut seen_reviewed_cursors: BTreeSet<String> = BTreeSet::new();

        // 1. Fetch ALL search pages (`authored` + `reviewed`) for this owner before finalizing.
        while page_req.include_authored || page_req.include_reviewed {
            if let Some(rem) = meta.rate_limit_remaining
                && RefreshEngine::<FixtureReader, crate::program::SystemClock>::should_defer_backfill(
                    Some(rem),
                )
            {
                return Ok(BackfillOutcome::DeferredLowQuota { remaining: rem });
            }

            let reservation = match store
                .reserve_graphql_points(now, ESTIMATED_BACKFILL_COST, false, true)
                .await?
            {
                BudgetDecision::Reserved(res) => res,
                BudgetDecision::PausedStale { rolling_used, .. }
                | BudgetDecision::DeferredCap { rolling_used, .. } => {
                    return Ok(BackfillOutcome::DeferredByBudget { rolling_used });
                }
            };

            if let Some(cur) = page_req.authored_after.as_deref() {
                seen_authored_cursors.insert(cur.to_owned());
            }
            if let Some(cur) = page_req.reviewed_after.as_deref() {
                seen_reviewed_cursors.insert(cur.to_owned());
            }

            let resp = match reader
                .fetch_backfill_prs_page(&owner, &since_date, &page_req)
                .await
            {
                Ok(resp) => {
                    let _ = store
                        .reconcile_graphql_points(reservation.reservation_id, resp.rate_limit.cost)
                        .await?;
                    resp
                }
                Err(err) => {
                    settle_backfill_error(
                        store,
                        reservation.reservation_id,
                        reservation.estimated_cost,
                        &err,
                    )
                    .await;
                    return Err(err);
                }
            };

            latest_rl = Some(resp.rate_limit);
            meta.rate_limit_remaining = Some(resp.rate_limit.remaining);
            meta.rate_limit_reset_at = resp.rate_limit.reset_at;
            let login = clean_single_line(&resp.viewer.login);
            if meta.viewer_login.is_none() && !login.is_empty() {
                meta.viewer_login = Some(login);
            }
            store.save_refresh_metadata(meta.clone()).await?;

            let mut resp_cursors = resp.pr_cursors;
            for pr in resp.pull_requests {
                let key = pr.key.clone();
                let cursors = resp_cursors.remove(&key).unwrap_or_default();
                let clean = sanitize_pull_request(pr);
                if let Some((existing, existing_cursors)) = owner_prs.get_mut(&key) {
                    merge_pr_history_page(existing, clean.reviews, clean.timeline);
                    existing_cursors.merge(cursors);
                } else {
                    owner_prs.insert(key, (clean, cursors));
                }
            }

            let next_authored = if page_req.include_authored {
                advance_cursor(
                    "authored search",
                    &seen_authored_cursors,
                    &resp.authored_page,
                )?
            } else {
                None
            };
            let next_reviewed = if page_req.include_reviewed {
                advance_cursor(
                    "reviewed search",
                    &seen_reviewed_cursors,
                    &resp.reviewed_page,
                )?
            } else {
                None
            };

            page_req = BackfillSearchPageRequest {
                include_authored: next_authored.is_some(),
                authored_after: next_authored,
                include_reviewed: next_reviewed.is_some(),
                reviewed_after: next_reviewed,
            };
        }

        // 2. Fetch ALL remaining `reviews` and `timelineItems` pages for every truncated PR
        //    (including any distinct cursors preserved across duplicate PR occurrences),
        //    persisting each PR only once its history is 100% complete.
        for (key, (mut pr, cursors)) in owner_prs {
            let mut pending_rev_chains: VecDeque<PageCursor> = VecDeque::new();
            if cursors.reviews.has_next_page {
                pending_rev_chains.push_back(cursors.reviews);
            }
            for extra in cursors.extra_reviews {
                if extra.has_next_page {
                    pending_rev_chains.push_back(extra);
                }
            }

            let mut pending_tl_chains: VecDeque<PageCursor> = VecDeque::new();
            if cursors.timeline.has_next_page {
                pending_tl_chains.push_back(cursors.timeline);
            }
            for extra in cursors.extra_timeline {
                if extra.has_next_page {
                    pending_tl_chains.push_back(extra);
                }
            }

            let mut active_rev: Option<PageCursor> = None;
            let mut active_tl: Option<PageCursor> = None;
            let mut seen_rev_cursors: BTreeSet<String> = BTreeSet::new();
            let mut seen_tl_cursors: BTreeSet<String> = BTreeSet::new();

            loop {
                while active_rev.is_none() {
                    let Some(candidate) = pending_rev_chains.pop_front() else {
                        break;
                    };
                    if candidate
                        .end_cursor
                        .as_deref()
                        .is_some_and(|c| !c.is_empty() && seen_rev_cursors.contains(c))
                    {
                        continue;
                    }
                    active_rev = Some(candidate);
                }
                while active_tl.is_none() {
                    let Some(candidate) = pending_tl_chains.pop_front() else {
                        break;
                    };
                    if candidate
                        .end_cursor
                        .as_deref()
                        .is_some_and(|c| !c.is_empty() && seen_tl_cursors.contains(c))
                    {
                        continue;
                    }
                    active_tl = Some(candidate);
                }
                if active_rev.is_none() && active_tl.is_none() {
                    break;
                }

                let rev_after = active_rev
                    .as_ref()
                    .map(|c| advance_cursor("PR reviews", &seen_rev_cursors, c))
                    .transpose()?
                    .flatten();
                let tl_after = active_tl
                    .as_ref()
                    .map(|c| advance_cursor("PR timelineItems", &seen_tl_cursors, c))
                    .transpose()?
                    .flatten();

                if let Some(rem) = meta.rate_limit_remaining
                    && RefreshEngine::<FixtureReader, crate::program::SystemClock>::should_defer_backfill(
                        Some(rem),
                    )
                {
                    return Ok(BackfillOutcome::DeferredLowQuota { remaining: rem });
                }

                let reservation = match store
                    .reserve_graphql_points(now, ESTIMATED_SINGLE_DETAIL_COST, false, true)
                    .await?
                {
                    BudgetDecision::Reserved(res) => res,
                    BudgetDecision::PausedStale { rolling_used, .. }
                    | BudgetDecision::DeferredCap { rolling_used, .. } => {
                        return Ok(BackfillOutcome::DeferredByBudget { rolling_used });
                    }
                };

                if let Some(cur) = rev_after.as_deref() {
                    seen_rev_cursors.insert(cur.to_owned());
                }
                if let Some(cur) = tl_after.as_deref() {
                    seen_tl_cursors.insert(cur.to_owned());
                }

                let hist = match reader
                    .fetch_backfill_pr_history(&key, rev_after.as_deref(), tl_after.as_deref())
                    .await
                {
                    Ok(resp) => {
                        let _ = store
                            .reconcile_graphql_points(
                                reservation.reservation_id,
                                resp.rate_limit.cost,
                            )
                            .await?;
                        resp
                    }
                    Err(err) => {
                        settle_backfill_error(
                            store,
                            reservation.reservation_id,
                            reservation.estimated_cost,
                            &err,
                        )
                        .await;
                        return Err(err);
                    }
                };

                latest_rl = Some(hist.rate_limit);
                meta.rate_limit_remaining = Some(hist.rate_limit.remaining);
                meta.rate_limit_reset_at = hist.rate_limit.reset_at;
                store.save_refresh_metadata(meta.clone()).await?;

                merge_pr_history_page(&mut pr, hist.reviews, hist.timeline);

                if rev_after.is_some() {
                    if hist.cursors.reviews.has_next_page {
                        let _ =
                            advance_cursor("PR reviews", &seen_rev_cursors, &hist.cursors.reviews)?;
                        active_rev = Some(hist.cursors.reviews);
                    } else {
                        active_rev = None;
                    }
                    for extra in hist.cursors.extra_reviews {
                        if extra.has_next_page {
                            pending_rev_chains.push_back(extra);
                        }
                    }
                }
                if tl_after.is_some() {
                    if hist.cursors.timeline.has_next_page {
                        let _ = advance_cursor(
                            "PR timelineItems",
                            &seen_tl_cursors,
                            &hist.cursors.timeline,
                        )?;
                        active_tl = Some(hist.cursors.timeline);
                    } else {
                        active_tl = None;
                    }
                    for extra in hist.cursors.extra_timeline {
                        if extra.has_next_page {
                            pending_tl_chains.push_back(extra);
                        }
                    }
                }
            }

            let clean = sanitize_pull_request(pr);
            let story_batch: Vec<StoredStoryEvent> = clean
                .timeline
                .iter()
                .map(|ev| StoredStoryEvent {
                    pr_key: clean.key.clone(),
                    event: ev.clone(),
                })
                .collect();
            prs_stored += store.upsert_past_prs_batch(vec![(clean, now)]).await?;
            events_stored += store.insert_story_events_batch(story_batch).await?;
        }

        // 3. Advance the owner watermark ONLY after EVERY search page AND EVERY PR's truncated
        //    reviews/timeline connections have completed without interruption.
        store
            .upsert_backfill_watermark(BackfillWatermark {
                owner,
                backfilled_before: window_start,
                updated_at: now,
            })
            .await?;
    }

    Ok(BackfillOutcome::Completed {
        prs_stored,
        events_stored,
        rate_limit: latest_rl,
    })
}

/// Builds the strictly read-only 4-bucket aliased GraphQL overview query (zero comment bodies).
///
/// # Errors
/// Returns [`ReadOnlyQueryError`] if validation ever fails (covered by automated tests).
pub fn build_overview_query() -> Result<ReadOnlyQuery, ReadOnlyQueryError> {
    build_overview_query_with_bots(true)
}

/// Builds the strictly read-only aliased GraphQL overview query, optionally omitting the `botPrs`
/// search bucket when no repositories are configured under `owners`.
///
/// # Errors
/// Returns [`ReadOnlyQueryError`] if validation ever fails (covered by automated tests).
pub fn build_overview_query_with_bots(
    include_bots: bool,
) -> Result<ReadOnlyQuery, ReadOnlyQueryError> {
    build_overview_query_with_buckets(include_bots, false)
}

/// Builds the strictly read-only aliased GraphQL overview query selecting optional `botPrs` and
/// `maintainerPrs` search buckets.
///
/// # Errors
/// Returns [`ReadOnlyQueryError`] if validation ever fails (covered by automated tests).
pub fn build_overview_query_with_buckets(
    include_bots: bool,
    include_maintainers: bool,
) -> Result<ReadOnlyQuery, ReadOnlyQueryError> {
    let mut extra_vars = String::new();
    let mut extra_buckets = String::new();
    if include_bots {
        extra_vars.push_str("\n  $botQuery: String!");
        extra_buckets.push_str(
            "\n  botPrs: search(query: $botQuery, type: ISSUE, first: 50) {\n    nodes { ...OverviewPrFields }\n  }",
        );
    }
    if include_maintainers {
        extra_vars.push_str("\n  $maintainerQuery: String!");
        extra_buckets.push_str(
            "\n  maintainerPrs: search(query: $maintainerQuery, type: ISSUE, first: 50) {\n    pageInfo {\n      hasNextPage\n      endCursor\n    }\n    nodes { ...OverviewPrFields }\n  }",
        );
    }
    let doc = format!(
        r"
query RiposteOverview(
  $authoredQuery: String!
  $reviewRequestedQuery: String!
  $reviewedQuery: String!{extra_vars}
) {{
  viewer {{
    login
  }}
  rateLimit {{
    cost
    remaining
    resetAt
  }}
  authored: search(query: $authoredQuery, type: ISSUE, first: 50) {{
    nodes {{ ...OverviewPrFields }}
  }}
  reviewRequested: search(query: $reviewRequestedQuery, type: ISSUE, first: 50) {{
    nodes {{ ...OverviewPrFields }}
  }}
  reviewed: search(query: $reviewedQuery, type: ISSUE, first: 50) {{
    nodes {{ ...OverviewPrFields }}
  }}{extra_buckets}
}}

fragment OverviewPrFields on PullRequest {{
  number
  title
  state
  isDraft
  createdAt
  updatedAt
  mergedAt
  baseRefName
  headRefOid
  mergeStateStatus
  reviewDecision
  isCrossRepository
  authorAssociation
  author {{
    __typename
    login
  }}
  repository {{
    name
    owner {{ login }}
    defaultBranchRef {{ name }}
  }}
  commits(last: 1) {{
    nodes {{
      commit {{
        statusCheckRollup {{ state }}
      }}
    }}
  }}
  reviews {{ totalCount }}
  reviewThreads {{ totalCount }}
  comments {{ totalCount }}
}}
"
    );
    ReadOnlyQuery::parse(doc)
}

/// Builds the strictly read-only paginated GraphQL follow-up query for `maintainerPrs` beyond the
/// first 50 open pull requests (`cost = 1` point / `nodeCount = 100` per 50-PR page).
///
/// # Errors
/// Returns [`ReadOnlyQueryError`] if validation ever fails (covered by automated tests).
pub fn build_maintainer_overview_page_query() -> Result<ReadOnlyQuery, ReadOnlyQueryError> {
    ReadOnlyQuery::parse(
        r"
query RiposteMaintainerOverviewPage(
  $maintainerQuery: String!
  $after: String!
) {
  rateLimit {
    cost
    remaining
    resetAt
  }
  maintainerPrs: search(query: $maintainerQuery, type: ISSUE, first: 50, after: $after) {
    pageInfo {
      hasNextPage
      endCursor
    }
    nodes { ...OverviewPrFields }
  }
}

fragment OverviewPrFields on PullRequest {
  number
  title
  state
  isDraft
  createdAt
  updatedAt
  mergedAt
  baseRefName
  headRefOid
  mergeStateStatus
  reviewDecision
  isCrossRepository
  authorAssociation
  author {
    __typename
    login
  }
  repository {
    name
    owner { login }
    defaultBranchRef { name }
  }
  commits(last: 1) {
    nodes {
      commit {
        statusCheckRollup { state }
      }
    }
  }
  reviews { totalCount }
  reviewThreads { totalCount }
  comments { totalCount }
}
",
    )
}

const DETAIL_PR_FIELDS_FRAGMENT: &str = r"}

fragment DetailPrFields on PullRequest {
  number
  title
  state
  isDraft
  createdAt
  updatedAt
  mergedAt
  baseRefName
  baseRef {
    branchProtectionRule {
      requiredApprovingReviewCount
      requiresApprovingReviews
      requiresStatusChecks
      requiredStatusCheckContexts
      requiredStatusChecks {
        context
      }
    }
  }
  headRefOid
  mergeable
  mergeStateStatus
  reviewDecision
  isMergeQueueEnabled
  isInMergeQueue
  isCrossRepository
  authorAssociation
  author {
    __typename
    login
  }
  reviews(last: 30) {
    pageInfo {
      hasPreviousPage
    }
    nodes {
      state
      submittedAt
      author {
        __typename
        login
      }
      commit { oid }
    }
  }
  reviewRequests(first: 20) {
    totalCount
    pageInfo {
      hasNextPage
    }
    nodes {
      requestedReviewer {
        __typename
        ... on User { login }
        ... on Team { slug }
      }
    }
  }
  reviewThreads(first: 50) {
    totalCount
    pageInfo {
      hasNextPage
    }
    nodes {
      id
      isResolved
      comments(first: 1) {
        nodes {
          author {
            __typename
            login
          }
        }
      }
    }
  }
  timelineItems(last: 50) {
    nodes {
      __typename
      ... on PullRequestCommit {
        id
        commit {
          oid
          committedDate
          author {
            user { login }
            name
          }
        }
      }
      ... on PullRequestReview {
        id
        state
        submittedAt
        author {
          __typename
          login
        }
        comments { totalCount }
      }
      ... on ReviewDismissedEvent {
        id
        createdAt
        previousReviewState
        actor { login }
        review {
          author {
            __typename
            login
          }
        }
      }
      ... on ReviewRequestedEvent {
        id
        createdAt
        requestedReviewer {
          __typename
          ... on User { login }
          ... on Team { slug }
        }
      }
      ... on IssueComment {
        id
        createdAt
        author {
          __typename
          login
        }
      }
      ... on ReadyForReviewEvent {
        id
        createdAt
      }
      ... on ConvertToDraftEvent {
        id
        createdAt
      }
      ... on MergedEvent {
        id
        createdAt
        actor { login }
      }
      ... on ClosedEvent {
        id
        createdAt
      }
      ... on ReopenedEvent {
        id
        createdAt
      }
    }
  }
}
";

/// Builds a strictly read-only aliased cross-repo detail GraphQL query for `1..=4` validated
/// [`PrKey`]s (zero comment bodies).
///
/// # Errors
/// Returns [`ReadOnlyQueryError`] if the key slice is empty or validation fails.
pub fn build_batched_detail_query(keys: &[PrKey]) -> Result<ReadOnlyQuery, ReadOnlyQueryError> {
    if keys.is_empty() {
        return Err(ReadOnlyQueryError::EmptyDocument);
    }
    let mut body = String::from(
        "query RiposteDetailBatch {\n  rateLimit {\n    cost\n    remaining\n    resetAt\n  }\n",
    );
    for (idx, key) in keys.iter().enumerate() {
        // PrKey fields are strictly validated ASCII identifiers and positive integers.
        let num = key.number();
        let _ = write!(
            body,
            r#"  pr{idx}: repository(owner: "{}", name: "{}") {{
    defaultBranchRef {{ name }}
    viewerPermission
    mergeCommitAllowed
    squashMergeAllowed
    rebaseMergeAllowed
    viewerDefaultMergeMethod
    pullRequest(number: {num}) {{
      ...DetailPrFields
      commits(last: 1) {{
        nodes {{
          commit {{
            committedDate
            statusCheckRollup {{
              state
              contexts(first: 50) {{
                totalCount
                pageInfo {{
                  hasNextPage
                }}
                nodes {{
                  __typename
                  ... on CheckRun {{
                    name
                    status
                    conclusion
                    isRequired(pullRequestNumber: {num})
                  }}
                  ... on StatusContext {{
                    context
                    state
                    isRequired(pullRequestNumber: {num})
                  }}
                }}
              }}
            }}
          }}
        }}
      }}
    }}
  }}
"#,
            key.owner(),
            key.repo(),
        );
    }
    body.push_str(DETAIL_PR_FIELDS_FRAGMENT);
    ReadOnlyQuery::parse(body)
}

fn classify_gh_cli_failure(status_code: i32, stdout: &str, stderr: &str) -> GitHubError {
    let combined = format!("{stderr} {stdout}").to_ascii_lowercase();
    let clean_msg = clean_single_line(if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    });

    if combined.contains("gh auth login")
        || combined.contains("not logged into")
        || combined.contains("bad credentials")
        || combined.contains("http 401")
        || combined.contains("requires authentication")
        || combined.contains("token is expired")
        || combined.contains("unauthorized")
    {
        return GitHubError::AuthRequired(clean_msg);
    }

    if combined.contains("rate limit")
        || combined.contains("http 429")
        || (combined.contains("http 403") && combined.contains("limit"))
    {
        return GitHubError::RateLimited {
            remaining: 0,
            reset_at: None,
            message: clean_msg,
        };
    }

    if combined.contains("error connecting to")
        || combined.contains("no such host")
        || combined.contains("network is unreachable")
        || combined.contains("connection refused")
        || combined.contains("connection reset")
        || combined.contains("i/o timeout")
        || combined.contains("tls handshake timeout")
        || combined.contains("dial tcp")
        || combined.contains("temporary failure in name resolution")
    {
        return GitHubError::Offline(clean_msg);
    }

    GitHubError::Program(ProgramError::NonZeroExit {
        program: "gh".to_owned(),
        status_code,
        stdout: clean_single_line(stdout),
        stderr: clean_msg,
    })
}

fn classify_graphql_errors(errors: &[Value]) -> GitHubError {
    let first_msg = errors
        .first()
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .map_or_else(|| "unknown GraphQL error".to_owned(), clean_single_line);
    let first_type = errors
        .first()
        .and_then(|e| e.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_uppercase();
    let lower_msg = first_msg.to_ascii_lowercase();

    if first_type == "RATE_LIMITED" || lower_msg.contains("rate limit") {
        return GitHubError::RateLimited {
            remaining: 0,
            reset_at: None,
            message: first_msg,
        };
    }
    if first_type == "UNAUTHORIZED" || lower_msg.contains("bad credentials") {
        return GitHubError::AuthRequired(first_msg);
    }
    GitHubError::Decode(format!("GraphQL returned error: {first_msg}"))
}

fn parse_rate_limit(data: &Value) -> RateLimitInfo {
    let rl = data.get("rateLimit");
    let cost = rl
        .and_then(|v| v.get("cost"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(1);
    let remaining = rl
        .and_then(|v| v.get("remaining"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(5_000);
    let reset_at = rl
        .and_then(|v| v.get("resetAt"))
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<Timestamp>().ok());
    RateLimitInfo {
        cost,
        remaining,
        reset_at,
    }
}

fn parse_timestamp_field(obj: &Value, field: &str) -> Result<Timestamp, GitHubError> {
    let raw = obj
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| GitHubError::Decode(format!("missing timestamp field {field:?}")))?;
    raw.parse::<Timestamp>()
        .map_err(|err| GitHubError::Decode(format!("invalid timestamp in {field:?}: {err}")))
}

fn parse_opt_timestamp_field(obj: &Value, field: &str) -> Option<Timestamp> {
    obj.get(field)
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<Timestamp>().ok())
}

fn parse_lifecycle_state(state_str: &str, is_draft: bool) -> PrLifecycleState {
    match state_str {
        "MERGED" => PrLifecycleState::Merged,
        "CLOSED" => PrLifecycleState::Closed,
        _ if is_draft => PrLifecycleState::Draft,
        _ => PrLifecycleState::Open,
    }
}

fn parse_author_fields(node: &Value) -> (String, bool) {
    let Some(author) = node.get("author").filter(|v| !v.is_null()) else {
        return ("ghost".to_owned(), false);
    };
    let login = author
        .get("login")
        .and_then(Value::as_str)
        .map(clean_single_line)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "ghost".to_owned());
    let is_bot = author
        .get("__typename")
        .and_then(Value::as_str)
        .is_some_and(|t| t == "Bot" || t == "Mannequin");
    (login, is_bot)
}

fn repo_in_eligible_list(key: &PrKey, eligible_repos: &[String]) -> bool {
    let repo_slug = key.repo_slug();
    eligible_repos
        .iter()
        .any(|configured| configured.eq_ignore_ascii_case(&repo_slug))
}

#[allow(clippy::too_many_lines)]
fn parse_overview_node(
    node: &Value,
    bucket: &str,
    owners: &[String],
    update_bots: &[String],
    eligible_repos: &[String],
    eligible_maintainers: &[String],
) -> Result<Option<OverviewItem>, GitHubError> {
    if node.is_null() {
        return Ok(None);
    }
    let Some(repo_obj) = node.get("repository") else {
        return Ok(None);
    };
    let Some(owner) = repo_obj
        .get("owner")
        .and_then(|o| o.get("login"))
        .and_then(Value::as_str)
    else {
        return Ok(None);
    };
    if !owners
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(owner))
    {
        return Ok(None);
    }
    let Some(repo) = repo_obj.get("name").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(number) = node.get("number").and_then(Value::as_u64) else {
        return Ok(None);
    };
    let Ok(key) = PrKey::new(owner, repo, number) else {
        return Ok(None);
    };

    let (author, author_is_bot_flag) = parse_author_fields(node);
    let author_is_bot = author_is_bot_flag || is_update_bot(&author, update_bots);
    if bucket == "botPrs" && (!author_is_bot || !repo_in_eligible_list(&key, eligible_repos)) {
        return Ok(None);
    }
    if bucket == "maintainerPrs" && !repo_in_eligible_list(&key, eligible_maintainers) {
        return Ok(None);
    }

    let is_draft = node
        .get("isDraft")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let state = parse_lifecycle_state(
        node.get("state").and_then(Value::as_str).unwrap_or("OPEN"),
        is_draft,
    );
    let title = node
        .get("title")
        .and_then(Value::as_str)
        .map_or_default(clean_single_line);
    let created_at = parse_timestamp_field(node, "createdAt")?;
    let updated_at = parse_timestamp_field(node, "updatedAt")?;
    let merged_at = parse_opt_timestamp_field(node, "mergedAt");
    // Keep raw branch names until `sanitize_pull_request` compares them for stacked-base protection.
    let base_branch = node
        .get("baseRefName")
        .and_then(Value::as_str)
        .unwrap_or("main")
        .to_owned();
    let default_branch = repo_obj
        .get("defaultBranchRef")
        .and_then(|r| r.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("main")
        .to_owned();
    let head_sha = node
        .get("headRefOid")
        .and_then(Value::as_str)
        .map_or_default(clean_single_line);
    let check_rollup_state = node
        .get("commits")
        .and_then(|c| c.get("nodes"))
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|n| n.get("commit"))
        .and_then(|c| c.get("statusCheckRollup"))
        .and_then(|r| r.get("state"))
        .and_then(Value::as_str)
        .map(clean_single_line);
    let merge_state_status = node
        .get("mergeStateStatus")
        .and_then(Value::as_str)
        .map(clean_single_line);
    let review_decision = node
        .get("reviewDecision")
        .and_then(Value::as_str)
        .map(clean_single_line);
    let author_association =
        parse_author_association(node.get("authorAssociation").and_then(Value::as_str));
    let is_cross_repository = node
        .get("isCrossRepository")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    Ok(Some(OverviewItem {
        key,
        title,
        author,
        author_is_bot,
        viewer_involved: matches!(bucket, "authored" | "reviewRequested" | "reviewed"),
        state,
        created_at,
        updated_at,
        merged_at,
        base_branch,
        default_branch,
        head_sha,
        check_rollup_state,
        merge_state_status,
        review_decision,
        review_count: extract_total_count(node, "reviews"),
        thread_count: extract_total_count(node, "reviewThreads"),
        comment_count: extract_total_count(node, "comments"),
        author_association,
        is_cross_repository,
    }))
}

/// Parses a GitHub GraphQL overview JSON payload into a deduplicated, sanitized
/// [`OverviewResponse`] filtered to configured `owners`, `update_bots`, and `configured_repos`
/// (for the `botPrs` bucket).
///
/// # Errors
/// Returns [`GitHubError::Decode`] if required fields are absent or invalid, or
/// [`GitHubError::InvalidInput`] if any configured repository slug is malformed.
pub fn parse_overview_payload(
    payload: &Value,
    owners: &[String],
    update_bots: &[String],
    configured_repos: &[String],
) -> Result<OverviewResponse, GitHubError> {
    parse_overview_payload_with_maintainers(payload, owners, update_bots, configured_repos, &[])
}

/// Parses a GitHub GraphQL overview JSON payload into a deduplicated, sanitized
/// [`OverviewResponse`].
///
/// Filters nodes to configured `owners`, `update_bots`, `configured_repos` (for the `botPrs`
/// bucket), and `maintainer_repos` (for the `maintainerPrs` bucket).
///
/// # Errors
/// Returns [`GitHubError::Decode`] if required fields are absent or invalid, or
/// [`GitHubError::InvalidInput`] if any configured repository slug is malformed.
pub fn parse_overview_payload_with_maintainers(
    payload: &Value,
    owners: &[String],
    update_bots: &[String],
    configured_repos: &[String],
    maintainer_repos: &[String],
) -> Result<OverviewResponse, GitHubError> {
    let eligible_repos = eligible_bot_repos(owners, configured_repos)?;
    let eligible_maintainers = eligible_maintainer_repos(owners, maintainer_repos)?;
    let data = payload
        .get("data")
        .ok_or_else(|| GitHubError::Decode("missing top-level \"data\" object".to_owned()))?;

    let viewer_login = data
        .get("viewer")
        .and_then(|v| v.get("login"))
        .and_then(Value::as_str)
        .map(clean_single_line)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| GitHubError::Decode("missing viewer.login".to_owned()))?;
    let rate_limit = parse_rate_limit(data);

    let mut by_key: BTreeMap<PrKey, OverviewItem> = BTreeMap::new();
    for bucket in [
        "authored",
        "reviewRequested",
        "reviewed",
        "botPrs",
        "maintainerPrs",
    ] {
        let Some(nodes) = data
            .get(bucket)
            .and_then(|b| b.get("nodes"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for node in nodes {
            if let Some(item) = parse_overview_node(
                node,
                bucket,
                owners,
                update_bots,
                &eligible_repos,
                &eligible_maintainers,
            )? {
                by_key
                    .entry(item.key.clone())
                    .and_modify(|existing| {
                        existing.viewer_involved |= item.viewer_involved;
                    })
                    .or_insert(item);
            }
        }
    }

    let (maintainer_next_cursor, maintainer_discovery_incomplete) = data
        .get("maintainerPrs")
        .map_or((None, false), parse_maintainer_page_info);

    Ok(OverviewResponse {
        viewer: Viewer::new(viewer_login),
        items: by_key.into_values().collect(),
        rate_limit,
        maintainer_next_cursor,
        maintainer_discovery_incomplete,
    })
}

fn parse_maintainer_page_info(bucket_obj: &Value) -> (Option<String>, bool) {
    let has_next_page = bucket_obj
        .get("pageInfo")
        .and_then(|p| p.get("hasNextPage"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let next_cursor = if has_next_page {
        bucket_obj
            .get("pageInfo")
            .and_then(|p| p.get("endCursor"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    } else {
        None
    };
    (next_cursor, has_next_page)
}

/// Parses one paginated `maintainerPrs` GraphQL overview follow-up page into sanitized
/// [`MaintainerOverviewPageResponse`].
///
/// # Errors
/// Returns [`GitHubError::Decode`] if required fields are malformed, or
/// [`GitHubError::InvalidInput`] if any maintainer repository slug is invalid.
pub fn parse_maintainer_overview_page_payload(
    payload: &Value,
    owners: &[String],
    maintainer_repos: &[String],
) -> Result<MaintainerOverviewPageResponse, GitHubError> {
    let eligible_maintainers = eligible_maintainer_repos(owners, maintainer_repos)?;
    let data = payload
        .get("data")
        .ok_or_else(|| GitHubError::Decode("missing top-level \"data\" object".to_owned()))?;
    let rate_limit = parse_rate_limit(data);

    let Some(bucket_obj) = data.get("maintainerPrs") else {
        return Err(GitHubError::Decode(
            "missing \"maintainerPrs\" object in paginated overview response".to_owned(),
        ));
    };
    let (next_cursor, has_next_page) = parse_maintainer_page_info(bucket_obj);
    let mut by_key: BTreeMap<PrKey, OverviewItem> = BTreeMap::new();
    if let Some(nodes) = bucket_obj.get("nodes").and_then(Value::as_array) {
        for node in nodes {
            if let Some(item) = parse_overview_node(
                node,
                "maintainerPrs",
                owners,
                &[],
                &[],
                &eligible_maintainers,
            )? {
                by_key.entry(item.key.clone()).or_insert(item);
            }
        }
    }

    Ok(MaintainerOverviewPageResponse {
        items: by_key.into_values().collect(),
        next_cursor,
        has_next_page,
        rate_limit,
    })
}

fn extract_total_count(node: &Value, field: &str) -> u32 {
    node.get(field)
        .and_then(|v| v.get("totalCount"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0)
}

/// Parses a GitHub GraphQL batched detail JSON payload into sanitized [`PullRequest`] values
/// (never reading or storing comment bodies).
///
/// # Errors
/// Returns [`GitHubError::Decode`] if required top-level fields are malformed.
pub fn parse_details_payload(
    payload: &Value,
    keys: &[PrKey],
) -> Result<DetailResponse, GitHubError> {
    let data = payload
        .get("data")
        .ok_or_else(|| GitHubError::Decode("missing top-level \"data\" object".to_owned()))?;
    let rate_limit = parse_rate_limit(data);

    let mut pull_requests = Vec::with_capacity(keys.len());
    for (idx, key) in keys.iter().enumerate() {
        let alias = format!("pr{idx}");
        let Some(repo_obj) = data.get(&alias).filter(|v| !v.is_null()) else {
            continue;
        };
        let Some(pr_node) = repo_obj.get("pullRequest").filter(|v| !v.is_null()) else {
            continue;
        };

        // Keep raw default branch name so `sanitize_pull_request` compares raw branch identity.
        let default_branch = repo_obj
            .get("defaultBranchRef")
            .and_then(|r| r.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("main");

        let mut pr = parse_detail_pr_node(key.clone(), default_branch, pr_node)?;
        pr.repo_merge_methods = parse_repo_merge_methods(repo_obj);
        pr.viewer_permission =
            parse_viewer_permission(repo_obj.get("viewerPermission").and_then(Value::as_str));
        pull_requests.push(sanitize_pull_request(pr));
    }

    Ok(DetailResponse {
        pull_requests,
        rate_limit,
    })
}

fn parse_graphql_merge_method(raw: Option<&str>) -> Option<MergeMethod> {
    match raw {
        Some("MERGE") => Some(MergeMethod::Merge),
        Some("SQUASH") => Some(MergeMethod::Squash),
        Some("REBASE") => Some(MergeMethod::Rebase),
        _ => None,
    }
}

fn parse_repo_merge_methods(repo_obj: &Value) -> Option<RepoMergeMethods> {
    let merge_commit_allowed = repo_obj
        .get("mergeCommitAllowed")
        .and_then(Value::as_bool)?;
    let squash_merge_allowed = repo_obj
        .get("squashMergeAllowed")
        .and_then(Value::as_bool)?;
    let rebase_merge_allowed = repo_obj
        .get("rebaseMergeAllowed")
        .and_then(Value::as_bool)?;
    let default_method = parse_graphql_merge_method(
        repo_obj
            .get("viewerDefaultMergeMethod")
            .and_then(Value::as_str),
    );
    Some(RepoMergeMethods {
        merge_commit_allowed,
        squash_merge_allowed,
        rebase_merge_allowed,
        default_method,
    })
}

fn count_active_approvals(pr_author: &str, reviews: &[Review]) -> u32 {
    let mut latest: BTreeMap<String, (ReviewVerdict, Timestamp)> = BTreeMap::new();
    for review in reviews {
        if review.author.eq_ignore_ascii_case(pr_author)
            || review.verdict == ReviewVerdict::Commented
        {
            continue;
        }
        let key = review.author.to_ascii_lowercase();
        let replace = latest
            .get(&key)
            .is_none_or(|(_, prev_at)| review.submitted_at >= *prev_at);
        if replace {
            latest.insert(key, (review.verdict, review.submitted_at));
        }
    }
    let count = latest
        .into_values()
        .filter(|(verdict, _)| *verdict == ReviewVerdict::Approved)
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequiredStatusChecksPolicy {
    /// Branch protection is absent or requires zero specific status check contexts.
    NoneConfigured,
    /// Branch protection requires status checks and at least one required check context is
    /// configured (or the required-check list was omitted/unavailable in the payload).
    Required,
}

fn resolve_required_status_checks_policy(
    protection_rule: Option<&Value>,
) -> RequiredStatusChecksPolicy {
    let Some(rule) = protection_rule else {
        return RequiredStatusChecksPolicy::NoneConfigured;
    };
    if rule.get("requiresStatusChecks").and_then(Value::as_bool) != Some(true) {
        return RequiredStatusChecksPolicy::NoneConfigured;
    }

    // Both `requiredStatusCheckContexts` and `requiredStatusChecks` are requested in the detail
    // query. Require both keys to be present, neither non-empty, and at least one an explicit empty
    // array before treating `requiresStatusChecks: true` (for example, up-to-date-branch-only
    // protection) as having zero required status checks; otherwise fail closed.
    let (Some(contexts_val), Some(checks_val)) = (
        rule.get("requiredStatusCheckContexts"),
        rule.get("requiredStatusChecks"),
    ) else {
        return RequiredStatusChecksPolicy::Required;
    };
    let contexts_empty_arr = contexts_val.as_array().is_some_and(Vec::is_empty);
    let checks_empty_arr = checks_val.as_array().is_some_and(Vec::is_empty);
    let contexts_no_entries = contexts_val.is_null() || contexts_empty_arr;
    let checks_no_entries = checks_val.is_null() || checks_empty_arr;

    if contexts_no_entries && checks_no_entries && (contexts_empty_arr || checks_empty_arr) {
        RequiredStatusChecksPolicy::NoneConfigured
    } else {
        RequiredStatusChecksPolicy::Required
    }
}

fn parse_detail_checks(
    head_commit: Option<&Value>,
    required_status_checks: RequiredStatusChecksPolicy,
) -> Option<Vec<CheckStatus>> {
    let rollup_value = head_commit?.get("statusCheckRollup")?;
    if rollup_value.is_null() {
        // GitHub GraphQL returns `statusCheckRollup: null` whenever a commit has zero CheckRuns
        // and zero StatusContexts (because `StatusCheckRollup.state` is a non-null enum with no
        // empty variant). Fail closed only when branch protection requires specific status checks
        // that have not reported yet.
        return match required_status_checks {
            RequiredStatusChecksPolicy::Required => None,
            RequiredStatusChecksPolicy::NoneConfigured => Some(Vec::new()),
        };
    }

    let rollup = rollup_value.as_object()?;
    let rollup_state = rollup.get("state").and_then(Value::as_str);
    let contexts = rollup.get("contexts").filter(|v| !v.is_null());
    let contexts_has_next_page = contexts
        .and_then(|c| c.get("pageInfo"))
        .and_then(|p| p.get("hasNextPage"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let contexts_total_count = contexts
        .and_then(|c| c.get("totalCount"))
        .and_then(Value::as_u64);
    let context_nodes = contexts
        .and_then(|c| c.get("nodes"))
        .and_then(Value::as_array);
    let contexts_truncated = contexts_has_next_page
        || match (contexts_total_count, context_nodes) {
            (Some(total), Some(nodes)) => {
                u64::try_from(nodes.len()).is_ok_and(|loaded| total > loaded)
            }
            _ => false,
        };
    if contexts_truncated {
        // Truncated check contexts cannot establish that every required check passed; fail closed.
        return None;
    }
    let nodes = context_nodes?;
    // Fail closed if any context node is null or undecodable so incomplete check evidence can never
    // appear merge-ready.
    let parsed = parse_check_nodes(nodes)?;
    if contexts_total_count
        .is_some_and(|total| u64::try_from(parsed.len()).is_ok_and(|loaded| total > loaded))
    {
        return None;
    }
    if required_status_checks == RequiredStatusChecksPolicy::Required
        && !parsed.iter().any(|c| c.required)
        && (parsed.is_empty() || rollup_state != Some("SUCCESS"))
    {
        return None;
    }
    Some(parsed)
}

fn parse_review_decision(raw: Option<&str>) -> Option<ReviewDecision> {
    match raw {
        Some("APPROVED") => Some(ReviewDecision::Approved),
        Some("CHANGES_REQUESTED") => Some(ReviewDecision::ChangesRequested),
        Some("REVIEW_REQUIRED") => Some(ReviewDecision::ReviewRequired),
        _ => None,
    }
}

fn parse_viewer_permission(raw: Option<&str>) -> Option<ViewerPermission> {
    match raw {
        Some("ADMIN") => Some(ViewerPermission::Admin),
        Some("MAINTAIN") => Some(ViewerPermission::Maintain),
        Some("WRITE") => Some(ViewerPermission::Write),
        Some("TRIAGE") => Some(ViewerPermission::Triage),
        Some("READ") => Some(ViewerPermission::Read),
        _ => None,
    }
}

fn parse_author_association(raw: Option<&str>) -> Option<AuthorAssociation> {
    match raw {
        Some("OWNER") => Some(AuthorAssociation::Owner),
        Some("MEMBER") => Some(AuthorAssociation::Member),
        Some("COLLABORATOR") => Some(AuthorAssociation::Collaborator),
        Some("CONTRIBUTOR") => Some(AuthorAssociation::Contributor),
        Some("FIRST_TIME_CONTRIBUTOR") => Some(AuthorAssociation::FirstTimeContributor),
        Some("FIRST_TIMER") => Some(AuthorAssociation::FirstTimer),
        Some("MANNEQUIN") => Some(AuthorAssociation::Mannequin),
        Some("NONE") => Some(AuthorAssociation::None),
        _ => None,
    }
}

fn resolve_detail_approval_policy(
    node: &Value,
    author: &str,
    reviews: &[Review],
) -> (u32, RequiredStatusChecksPolicy, Option<ReviewDecision>) {
    let protection_rule = node
        .get("baseRef")
        .and_then(|b| b.get("branchProtectionRule"))
        .filter(|v| !v.is_null());
    let requires_approving_reviews = protection_rule
        .and_then(|r| r.get("requiresApprovingReviews"))
        .and_then(Value::as_bool);
    let required_approving_review_count = protection_rule
        .and_then(|r| r.get("requiredApprovingReviewCount"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok());
    let required_status_checks = resolve_required_status_checks_policy(protection_rule);

    let review_decision = parse_review_decision(node.get("reviewDecision").and_then(Value::as_str));
    let active_approvals = count_active_approvals(author, reviews);

    let mut required_approvals = match (requires_approving_reviews, required_approving_review_count)
    {
        (Some(true), Some(n)) => n.max(1),
        (Some(true) | None, None) => 1,
        (Some(false), _) => 0,
        (None, Some(n)) => n,
    };
    if matches!(
        review_decision,
        Some(ReviewDecision::ReviewRequired | ReviewDecision::ChangesRequested)
    ) {
        required_approvals = required_approvals.max(active_approvals.saturating_add(1));
    }

    (required_approvals, required_status_checks, review_decision)
}

#[allow(clippy::too_many_lines)]
fn parse_detail_pr_node(
    key: PrKey,
    default_branch: &str,
    node: &Value,
) -> Result<PullRequest, GitHubError> {
    let (author, author_is_bot) = parse_author_fields(node);
    let is_draft = node
        .get("isDraft")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let state = parse_lifecycle_state(
        node.get("state").and_then(Value::as_str).unwrap_or("OPEN"),
        is_draft,
    );
    let title = node
        .get("title")
        .and_then(Value::as_str)
        .map_or_default(clean_single_line);
    let created_at = parse_timestamp_field(node, "createdAt")?;
    let updated_at = parse_timestamp_field(node, "updatedAt")?;
    let merged_at = parse_opt_timestamp_field(node, "mergedAt");
    let raw_base = node
        .get("baseRefName")
        .and_then(Value::as_str)
        .unwrap_or(default_branch);
    let base_branch = raw_base.to_owned();
    let head_sha = node
        .get("headRefOid")
        .and_then(Value::as_str)
        .map_or_default(clean_single_line);

    let raw_mergeable = node.get("mergeable").and_then(Value::as_str);
    let merge_state_status = node.get("mergeStateStatus").and_then(Value::as_str);
    let mergeability = match (raw_mergeable, merge_state_status) {
        (Some("CONFLICTING"), _) | (_, Some("DIRTY")) => Mergeability::Conflicting,
        (Some("MERGEABLE"), Some("CLEAN" | "HAS_HOOKS")) => Mergeability::Mergeable,
        (_, Some("BEHIND")) => Mergeability::Behind,
        (_, Some("BLOCKED")) => Mergeability::Blocked,
        (_, Some("UNSTABLE")) => Mergeability::Unstable,
        // Unknown, unavailable, missing, inconsistent clean evidence, or draft calculation.
        _ => Mergeability::Unknown,
    };

    let (reviews, reviews_truncated) = parse_detail_reviews(node);
    let (required_approvals, requires_status_checks, review_decision) =
        resolve_detail_approval_policy(node, &author, &reviews);

    let head_commit = node
        .get("commits")
        .and_then(|c| c.get("nodes"))
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|n| n.get("commit"));
    let head_pushed_at = head_commit.and_then(|c| parse_opt_timestamp_field(c, "committedDate"));
    let checks = parse_detail_checks(head_commit, requires_status_checks);

    let review_requests = parse_review_request_nodes(node);
    let (review_requests_total, review_requests_truncated) =
        parse_review_request_completeness(node, review_requests.len());
    let (resolved_threads, total_threads, review_threads, threads_truncated) =
        parse_thread_details(node);
    let timeline = parse_timeline_nodes(node);

    let ready_at = timeline
        .iter()
        .filter(|ev| matches!(ev.kind, PrEventKind::MarkedReadyForReview))
        .map(|ev| ev.at)
        .max()
        .or_else(|| (state != PrLifecycleState::Draft).then_some(created_at));

    let merge_queue_enabled = node
        .get("isMergeQueueEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let in_merge_queue = node
        .get("isInMergeQueue")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_cross_repository = node
        .get("isCrossRepository")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let author_association =
        parse_author_association(node.get("authorAssociation").and_then(Value::as_str));

    Ok(PullRequest {
        key,
        title,
        author,
        author_is_bot,
        overview_viewer_involved: false,
        detail_loaded: true,
        state,
        created_at,
        updated_at,
        ready_at,
        merged_at,
        base_branch,
        default_branch: default_branch.to_owned(),
        head_sha,
        head_pushed_at,
        checks,
        mergeability,
        review_decision,
        required_approvals,
        reviews,
        review_requests,
        review_requests_total,
        review_requests_truncated,
        resolved_threads,
        total_threads,
        review_threads,
        threads_truncated,
        reviews_truncated,
        repo_merge_methods: None,
        merge_queue_enabled,
        in_merge_queue,
        viewer_permission: None,
        author_association,
        is_cross_repository,
        timeline,
    })
}

fn parse_check_nodes(nodes: &[Value]) -> Option<Vec<CheckStatus>> {
    let mut out = Vec::with_capacity(nodes.len());
    for node in nodes {
        let typename = node.get("__typename").and_then(Value::as_str)?;
        let required = node
            .get("isRequired")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        match typename {
            "CheckRun" => {
                let name = node
                    .get("name")
                    .and_then(Value::as_str)
                    .map_or_else(|| "check".to_owned(), clean_single_line);
                let status = node.get("status").and_then(Value::as_str).unwrap_or("");
                let conclusion = if status == "COMPLETED" {
                    match node.get("conclusion").and_then(Value::as_str) {
                        Some("SUCCESS") => CheckConclusion::Passing,
                        Some("SKIPPED") => CheckConclusion::Skipped,
                        Some("NEUTRAL") => CheckConclusion::Neutral,
                        _ => CheckConclusion::Failing,
                    }
                } else {
                    CheckConclusion::Pending
                };
                out.push(CheckStatus {
                    name,
                    required,
                    conclusion,
                });
            }
            "StatusContext" => {
                let name = node
                    .get("context")
                    .and_then(Value::as_str)
                    .map_or_else(|| "status".to_owned(), clean_single_line);
                let conclusion = match node.get("state").and_then(Value::as_str) {
                    Some("SUCCESS") => CheckConclusion::Passing,
                    Some("PENDING" | "EXPECTED") => CheckConclusion::Pending,
                    _ => CheckConclusion::Failing,
                };
                out.push(CheckStatus {
                    name,
                    required,
                    conclusion,
                });
            }
            _ => return None,
        }
    }
    Some(out)
}

fn parse_review_verdict(raw: &str) -> ReviewVerdict {
    match raw {
        "APPROVED" => ReviewVerdict::Approved,
        "CHANGES_REQUESTED" => ReviewVerdict::ChangesRequested,
        "DISMISSED" => ReviewVerdict::Dismissed,
        _ => ReviewVerdict::Commented,
    }
}

fn parse_detail_reviews(node: &Value) -> (Vec<Review>, bool) {
    let Some(reviews_conn) = node.get("reviews").filter(|v| v.is_object()) else {
        // Missing or null `reviews` connection in a live detail payload is incomplete evidence.
        return (Vec::new(), true);
    };
    let has_previous_page_opt = reviews_conn
        .get("pageInfo")
        .and_then(|p| p.get("hasPreviousPage"))
        .and_then(Value::as_bool);
    let Some(nodes) = reviews_conn.get("nodes").and_then(Value::as_array) else {
        return (Vec::new(), true);
    };

    let mut out = Vec::with_capacity(nodes.len());
    let mut incomplete = has_previous_page_opt != Some(false);
    for rev in nodes {
        if !rev.is_object() {
            incomplete = true;
            continue;
        }
        let Some(raw_state) = rev.get("state").and_then(Value::as_str) else {
            incomplete = true;
            continue;
        };
        if raw_state == "PENDING" {
            // Unsubmitted draft reviews legitimately omit `submittedAt` and do not represent
            // submitted review evidence.
            continue;
        }
        let verdict = match raw_state {
            "APPROVED" => ReviewVerdict::Approved,
            "CHANGES_REQUESTED" => ReviewVerdict::ChangesRequested,
            "COMMENTED" => ReviewVerdict::Commented,
            "DISMISSED" => ReviewVerdict::Dismissed,
            _ => {
                incomplete = true;
                continue;
            }
        };
        let Some(submitted_at) = parse_opt_timestamp_field(rev, "submittedAt") else {
            incomplete = true;
            continue;
        };
        let (author, is_bot) = parse_author_fields(rev);
        let commit_sha = rev
            .get("commit")
            .and_then(|c| c.get("oid"))
            .and_then(Value::as_str)
            .map(clean_single_line);
        out.push(Review {
            author,
            verdict,
            submitted_at,
            is_bot,
            commit_sha,
        });
    }
    (out, incomplete)
}

fn parse_review_nodes(node: &Value) -> Vec<Review> {
    parse_detail_reviews(node).0
}

fn parse_review_request_nodes(node: &Value) -> Vec<ReviewRequest> {
    let Some(nodes) = node
        .get("reviewRequests")
        .and_then(|r| r.get("nodes"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for req in nodes {
        let Some(reviewer) = req.get("requestedReviewer") else {
            continue;
        };
        match reviewer.get("__typename").and_then(Value::as_str) {
            Some("User") => {
                if let Some(login) = reviewer
                    .get("login")
                    .and_then(Value::as_str)
                    .map(clean_single_line)
                    .filter(|s| !s.is_empty())
                {
                    out.push(ReviewRequest::Direct {
                        login,
                        requested_at: None,
                    });
                }
            }
            Some("Team") => {
                if let Some(slug) = reviewer
                    .get("slug")
                    .and_then(Value::as_str)
                    .map(clean_single_line)
                    .filter(|s| !s.is_empty())
                {
                    out.push(ReviewRequest::Team {
                        team_slug: slug,
                        requested_at: None,
                    });
                }
            }
            _ => {}
        }
    }
    out
}

fn parse_review_request_completeness(node: &Value, parsed_count: usize) -> (Option<u32>, bool) {
    let Some(requests) = node.get("reviewRequests").filter(|v| v.is_object()) else {
        // Missing or null `reviewRequests` in a live GraphQL detail response is incomplete evidence.
        return (None, true);
    };
    let total = requests
        .get("totalCount")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok());
    let Some(nodes) = requests.get("nodes").and_then(Value::as_array) else {
        return (total, true);
    };
    let has_next_page_opt = requests
        .get("pageInfo")
        .and_then(|p| p.get("hasNextPage"))
        .and_then(Value::as_bool);
    let truncated = has_next_page_opt != Some(false)
        || nodes.len() != parsed_count
        || total.is_none_or(|n| usize::try_from(n).ok() != Some(parsed_count));
    (total, truncated)
}

fn parse_thread_details(node: &Value) -> (u32, u32, Vec<ReviewThreadSummary>, bool) {
    let Some(threads) = node.get("reviewThreads").filter(|v| v.is_object()) else {
        // Missing or null `reviewThreads` in a live GraphQL detail response is incomplete evidence.
        return (0, 0, Vec::new(), true);
    };
    let total_opt = threads
        .get("totalCount")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok());
    let has_next_page_opt = threads
        .get("pageInfo")
        .and_then(|p| p.get("hasNextPage"))
        .and_then(Value::as_bool);
    let Some(arr) = threads.get("nodes").and_then(Value::as_array) else {
        let total = total_opt.unwrap_or(0);
        return (0, total, Vec::new(), true);
    };

    let mut parsed_threads = Vec::with_capacity(arr.len());
    let mut seen_ids = BTreeSet::new();
    let mut resolved = 0u32;
    let mut malformed = total_opt.is_none() || has_next_page_opt.is_none();
    for entry in arr {
        let Some(is_resolved) = entry.get("isResolved").and_then(Value::as_bool) else {
            malformed = true;
            continue;
        };
        let id = entry
            .get("id")
            .and_then(Value::as_str)
            .map(clean_single_line)
            .filter(|s| !s.is_empty());
        match &id {
            Some(clean_id) => {
                if !seen_ids.insert(clean_id.clone()) {
                    // Duplicate thread IDs cannot represent complete distinct thread evidence.
                    malformed = true;
                }
            }
            None => {
                malformed = true;
            }
        }
        if is_resolved {
            resolved = resolved.saturating_add(1);
        }
        let author = entry
            .get("comments")
            .and_then(|c| c.get("nodes"))
            .and_then(Value::as_array)
            .and_then(|comments| comments.first())
            .and_then(|first| first.get("author"))
            .and_then(|a| a.get("login"))
            .and_then(Value::as_str)
            .map(clean_single_line)
            .filter(|s| !s.is_empty());
        parsed_threads.push(ReviewThreadSummary {
            id,
            is_resolved,
            author,
        });
    }
    let loaded = u32::try_from(parsed_threads.len()).unwrap_or(u32::MAX);
    let total = total_opt.unwrap_or(loaded);
    let has_next_page = has_next_page_opt.unwrap_or(true);
    let truncated = has_next_page || malformed || total != loaded;
    let total_effective = total.max(loaded);
    (
        resolved.min(total_effective),
        total_effective,
        parsed_threads,
        truncated,
    )
}

fn parse_review_dismissed_node(id: String, item: &Value) -> Option<PrEvent> {
    let at = parse_opt_timestamp_field(item, "createdAt")?;
    let reviewer = item
        .get("review")
        .and_then(|r| r.get("author"))
        .and_then(|a| a.get("login"))
        .and_then(Value::as_str)
        .map(clean_single_line)
        .filter(|s| !s.is_empty());
    let dismissed_by = item
        .get("actor")
        .and_then(|a| a.get("login"))
        .and_then(Value::as_str)
        .map(clean_single_line)
        .filter(|s| !s.is_empty());
    let previous_verdict = item
        .get("previousReviewState")
        .and_then(Value::as_str)
        .map(parse_review_verdict);
    Some(PrEvent {
        id,
        at,
        kind: PrEventKind::ReviewDismissed {
            reviewer,
            dismissed_by,
            previous_verdict,
        },
    })
}

#[allow(clippy::too_many_lines)]
fn parse_single_timeline_node(idx: usize, item: &Value) -> Option<PrEvent> {
    let typename = item.get("__typename").and_then(Value::as_str)?;
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .map_or_else(|| format!("tl-{idx}"), clean_single_line);

    match typename {
        "PullRequestCommit" => {
            let commit = item.get("commit")?;
            let at = parse_opt_timestamp_field(commit, "committedDate")?;
            let sha = commit
                .get("oid")
                .and_then(Value::as_str)
                .map_or_default(clean_single_line);
            let author = commit
                .get("author")
                .and_then(|a| {
                    a.get("user")
                        .and_then(|u| u.get("login"))
                        .and_then(Value::as_str)
                        .or_else(|| a.get("name").and_then(Value::as_str))
                })
                .map_or_default(clean_single_line);
            Some(PrEvent {
                id,
                at,
                kind: PrEventKind::CommitPushed { sha, author },
            })
        }
        "PullRequestReview" => {
            let at = parse_opt_timestamp_field(item, "submittedAt")?;
            let (author, is_bot) = parse_author_fields(item);
            let verdict = parse_review_verdict(
                item.get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("COMMENTED"),
            );
            let points_raised = extract_total_count(item, "comments");
            Some(PrEvent {
                id,
                at,
                kind: PrEventKind::ReviewSubmitted {
                    author,
                    verdict,
                    is_bot,
                    points_raised,
                },
            })
        }
        "ReviewDismissedEvent" => parse_review_dismissed_node(id, item),
        "ReviewRequestedEvent" => {
            let at = parse_opt_timestamp_field(item, "createdAt")?;
            let reviewer = item.get("requestedReviewer")?;
            let target = if reviewer.get("__typename").and_then(Value::as_str) == Some("Team") {
                let slug = reviewer
                    .get("slug")
                    .and_then(Value::as_str)
                    .map(clean_single_line)
                    .filter(|s| !s.is_empty())?;
                ReviewTarget::Team { team_slug: slug }
            } else {
                let login = reviewer
                    .get("login")
                    .and_then(Value::as_str)
                    .map(clean_single_line)
                    .filter(|s| !s.is_empty())?;
                ReviewTarget::User { login }
            };
            Some(PrEvent {
                id,
                at,
                kind: PrEventKind::ReviewRequested { target },
            })
        }
        "IssueComment" => {
            let at = parse_opt_timestamp_field(item, "createdAt")?;
            let (author, is_bot) = parse_author_fields(item);
            Some(PrEvent {
                id,
                at,
                kind: PrEventKind::CommentAdded { author, is_bot },
            })
        }
        "ReadyForReviewEvent" => parse_opt_timestamp_field(item, "createdAt").map(|at| PrEvent {
            id,
            at,
            kind: PrEventKind::MarkedReadyForReview,
        }),
        "ConvertToDraftEvent" => parse_opt_timestamp_field(item, "createdAt").map(|at| PrEvent {
            id,
            at,
            kind: PrEventKind::ConvertedToDraft,
        }),
        "MergedEvent" => parse_opt_timestamp_field(item, "createdAt").map(|at| {
            let by = item
                .get("actor")
                .and_then(|a| a.get("login"))
                .and_then(Value::as_str)
                .map(clean_single_line);
            PrEvent {
                id,
                at,
                kind: PrEventKind::Merged { by },
            }
        }),
        "ClosedEvent" => parse_opt_timestamp_field(item, "createdAt").map(|at| PrEvent {
            id,
            at,
            kind: PrEventKind::Closed,
        }),
        "ReopenedEvent" => parse_opt_timestamp_field(item, "createdAt").map(|at| PrEvent {
            id,
            at,
            kind: PrEventKind::Reopened,
        }),
        _ => None,
    }
}

fn parse_timeline_nodes(node: &Value) -> Vec<PrEvent> {
    parse_timeline_nodes_with_prefix(node, "tl")
}

fn parse_timeline_nodes_with_prefix(node: &Value, fallback_prefix: &str) -> Vec<PrEvent> {
    let Some(nodes) = node
        .get("timelineItems")
        .and_then(|t| t.get("nodes"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    nodes
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            let mut ev = parse_single_timeline_node(idx, item)?;
            if item.get("id").and_then(Value::as_str).is_none() && fallback_prefix != "tl" {
                ev.id = clean_single_line(&format!("{fallback_prefix}-{idx}"));
            }
            Some(ev)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Deterministic FixtureReader for offline tests
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct FixtureState {
    viewer: Viewer,
    viewer_cost: u32,
    overview: Option<Result<OverviewResponse, String>>,
    maintainer_overview_pages: VecDeque<MaintainerOverviewPageResponse>,
    recent_prs: Option<Vec<RecentPrSummary>>,
    recent_prs_cost: u32,
    backfill_prs: BTreeMap<String, Vec<PullRequest>>,
    backfill_pages: BTreeMap<String, VecDeque<BackfillResponse>>,
    backfill_pr_history_pages: BTreeMap<PrKey, VecDeque<BackfillPrHistoryResponse>>,
    backfill_rate_limit: RateLimitInfo,
    details: BTreeMap<PrKey, PullRequest>,
    detail_rate_limit: RateLimitInfo,
    viewer_calls: usize,
    overview_calls: usize,
    maintainer_page_calls: usize,
    recent_prs_calls: usize,
    backfill_calls: usize,
    backfill_pr_history_calls: usize,
    detail_batches: Vec<Vec<PrKey>>,
    event_stream: EventStreamSupport,
    fail_overview_with_auth: bool,
    fail_overview_with_offline: bool,
}

/// Deterministic in-memory [`GitHubReader`] backed by sanitized invented fixtures.
#[derive(Debug, Clone)]
pub struct FixtureReader {
    state: Arc<Mutex<FixtureState>>,
}

impl FixtureReader {
    /// Creates an empty fixture reader defaulting to 90-second polling fallback.
    pub fn new(viewer: Viewer) -> Self {
        Self {
            state: Arc::new(Mutex::new(FixtureState {
                viewer: viewer.clone(),
                viewer_cost: 1,
                overview: Some(Ok(OverviewResponse {
                    viewer,
                    items: Vec::new(),
                    rate_limit: RateLimitInfo {
                        cost: 1,
                        remaining: 4_900,
                        reset_at: None,
                    },
                    maintainer_next_cursor: None,
                    maintainer_discovery_incomplete: false,
                })),
                maintainer_overview_pages: VecDeque::new(),
                recent_prs: None,
                recent_prs_cost: 1,
                backfill_prs: BTreeMap::new(),
                backfill_pages: BTreeMap::new(),
                backfill_pr_history_pages: BTreeMap::new(),
                backfill_rate_limit: RateLimitInfo {
                    cost: 2,
                    remaining: 4_890,
                    reset_at: None,
                },
                details: BTreeMap::new(),
                detail_rate_limit: RateLimitInfo {
                    cost: 2,
                    remaining: 4_898,
                    reset_at: None,
                },
                viewer_calls: 0,
                overview_calls: 0,
                maintainer_page_calls: 0,
                recent_prs_calls: 0,
                backfill_calls: 0,
                backfill_pr_history_calls: 0,
                detail_batches: Vec::new(),
                event_stream: EventStreamSupport::PollingFallback {
                    interval: WATCH_POLL_FALLBACK_CADENCE,
                },
                fail_overview_with_auth: false,
                fail_overview_with_offline: false,
            })),
        }
    }

    /// Updates the authenticated viewer identity returned by `fetch_viewer`.
    pub fn set_viewer(&self, viewer: Viewer) {
        if let Ok(mut guard) = self.state.lock() {
            guard.viewer = viewer.clone();
            if let Some(Ok(resp)) = &mut guard.overview {
                resp.viewer = viewer;
            }
        }
    }

    /// Number of `fetch_viewer` calls received.
    pub fn viewer_calls(&self) -> usize {
        self.state.lock().map_or(0, |g| g.viewer_calls)
    }

    /// Configures total GraphQL cost reported by `fetch_viewer` (for example `2` when the
    /// optional viewer-team query also executes).
    pub fn set_viewer_cost(&self, cost: u32) {
        if let Ok(mut guard) = self.state.lock() {
            guard.viewer_cost = cost;
        }
    }

    /// Number of `fetch_recent_prs_90d` calls received.
    pub fn recent_prs_calls(&self) -> usize {
        self.state.lock().map_or(0, |g| g.recent_prs_calls)
    }

    /// Configures GraphQL cost reported by `fetch_recent_prs_90d`.
    pub fn set_recent_prs_cost(&self, cost: u32) {
        if let Ok(mut guard) = self.state.lock() {
            guard.recent_prs_cost = cost;
        }
    }

    /// Replaces the overview response served on subsequent `fetch_overview` calls.
    pub fn set_overview(&self, response: OverviewResponse) {
        if let Ok(mut guard) = self.state.lock() {
            guard.fail_overview_with_auth = false;
            guard.fail_overview_with_offline = false;
            guard.viewer = response.viewer.clone();
            guard.overview = Some(Ok(response));
        }
    }

    /// Configures `fetch_overview` and `fetch_details_batch` to simulate an authentication error
    /// (`gh auth login`).
    pub fn set_auth_error(&self, enabled: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.fail_overview_with_auth = enabled;
        }
    }

    /// Configures `fetch_overview` and `fetch_details_batch` to simulate an offline network
    /// failure.
    pub fn set_offline_error(&self, enabled: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.fail_overview_with_offline = enabled;
        }
    }

    /// Configures explicit 90-day recent PR summaries served by `fetch_recent_prs_90d`.
    pub fn set_recent_prs(&self, items: Vec<RecentPrSummary>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.recent_prs = Some(items);
        }
    }

    /// Configures historical pull requests served by `fetch_backfill_prs_page` for `owner`.
    pub fn set_backfill_prs(&self, owner: impl Into<String>, prs: Vec<PullRequest>) {
        if let Ok(mut guard) = self.state.lock() {
            let key = owner.into().to_ascii_lowercase();
            guard.backfill_pages.remove(&key);
            guard.backfill_prs.insert(key, prs);
        }
    }

    /// Configures a deterministic sequence of paginated [`BackfillResponse`] pages served by
    /// `fetch_backfill_prs_page` for `owner`.
    pub fn set_backfill_pages(&self, owner: impl Into<String>, pages: Vec<BackfillResponse>) {
        if let Ok(mut guard) = self.state.lock() {
            guard
                .backfill_pages
                .insert(owner.into().to_ascii_lowercase(), pages.into());
        }
    }

    /// Configures a deterministic sequence of per-PR history pagination responses served by
    /// `fetch_backfill_pr_history` for `key`.
    pub fn set_backfill_pr_history_pages(&self, key: PrKey, pages: Vec<BackfillPrHistoryResponse>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.backfill_pr_history_pages.insert(key, pages.into());
        }
    }

    /// Configures the `RateLimitInfo` returned by `fetch_backfill_prs_page`.
    pub fn set_backfill_rate_limit(&self, rate_limit: RateLimitInfo) {
        if let Ok(mut guard) = self.state.lock() {
            guard.backfill_rate_limit = rate_limit;
        }
    }

    /// Number of `fetch_backfill_prs_page` calls received.
    pub fn backfill_calls(&self) -> usize {
        self.state.lock().map_or(0, |g| g.backfill_calls)
    }

    /// Number of `fetch_backfill_pr_history` calls received.
    pub fn backfill_pr_history_calls(&self) -> usize {
        self.state.lock().map_or(0, |g| g.backfill_pr_history_calls)
    }

    /// Inserts or replaces a detailed fixture pull request.
    pub fn set_detail(&self, pr: PullRequest) {
        if let Ok(mut guard) = self.state.lock() {
            guard.details.insert(pr.key.clone(), pr);
        }
    }

    /// Removes a detailed fixture pull request.
    pub fn remove_detail(&self, key: &PrKey) {
        if let Ok(mut guard) = self.state.lock() {
            guard.details.remove(key);
        }
    }

    /// Configures the event-stream detection result returned by `detect_event_stream_support`.
    pub fn set_event_stream_support(&self, support: EventStreamSupport) {
        if let Ok(mut guard) = self.state.lock() {
            guard.event_stream = support;
        }
    }

    /// Configures the `RateLimitInfo` returned by detail batch calls.
    pub fn set_detail_rate_limit(&self, rate_limit: RateLimitInfo) {
        if let Ok(mut guard) = self.state.lock() {
            guard.detail_rate_limit = rate_limit;
        }
    }

    /// Configures a deterministic sequence of paginated `maintainerPrs` follow-up pages.
    pub fn set_maintainer_overview_pages(&self, pages: Vec<MaintainerOverviewPageResponse>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.maintainer_overview_pages = pages.into();
        }
    }

    /// Number of `fetch_maintainer_overview_page` calls received.
    pub fn maintainer_page_calls(&self) -> usize {
        self.state.lock().map_or(0, |g| g.maintainer_page_calls)
    }

    /// Number of overview calls received.
    pub fn overview_calls(&self) -> usize {
        self.state.lock().map_or(0, |g| g.overview_calls)
    }

    /// Exact sequence of detail batches requested so tests can assert 4-PR batching and rotation.
    pub fn recorded_detail_batches(&self) -> Vec<Vec<PrKey>> {
        self.state
            .lock()
            .map_or_else(|_| Vec::new(), |g| g.detail_batches.clone())
    }

    /// Clears recorded call counters and batch history.
    pub fn reset_call_log(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.viewer_calls = 0;
            guard.overview_calls = 0;
            guard.maintainer_page_calls = 0;
            guard.recent_prs_calls = 0;
            guard.backfill_calls = 0;
            guard.backfill_pr_history_calls = 0;
            guard.detail_batches.clear();
        }
    }
}

impl GitHubReader for FixtureReader {
    fn fetch_viewer(&self) -> BoxFuture<'_, Result<ViewerResponse, GitHubError>> {
        Box::pin(async move {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| GitHubError::Decode("fixture lock poisoned".to_owned()))?;
            guard.viewer_calls += 1;
            if guard.fail_overview_with_auth {
                return Err(GitHubError::AuthRequired(
                    "To get started with GitHub CLI, please run: gh auth login".to_owned(),
                ));
            }
            if guard.fail_overview_with_offline {
                return Err(GitHubError::Offline(
                    "error connecting to api.github.com".to_owned(),
                ));
            }
            Ok(ViewerResponse {
                viewer: guard.viewer.clone(),
                rate_limit: Some(RateLimitInfo {
                    cost: guard.viewer_cost,
                    remaining: guard.detail_rate_limit.remaining,
                    reset_at: guard.detail_rate_limit.reset_at,
                }),
                cost: guard.viewer_cost,
            })
        })
    }

    fn fetch_overview<'a>(
        &'a self,
        owners: &'a [String],
        update_bots: &'a [String],
        configured_repos: &'a [String],
        maintainer_repos: &'a [String],
    ) -> BoxFuture<'a, Result<OverviewResponse, GitHubError>> {
        Box::pin(async move {
            validate_refresh_inputs(owners, update_bots, configured_repos, maintainer_repos)?;
            let mut guard = self
                .state
                .lock()
                .map_err(|_| GitHubError::Decode("fixture lock poisoned".to_owned()))?;
            guard.overview_calls += 1;
            if guard.fail_overview_with_auth {
                return Err(GitHubError::AuthRequired(
                    "To get started with GitHub CLI, please run: gh auth login".to_owned(),
                ));
            }
            if guard.fail_overview_with_offline {
                return Err(GitHubError::Offline(
                    "error connecting to api.github.com".to_owned(),
                ));
            }
            let Some(Ok(resp)) = guard.overview.clone() else {
                return Err(GitHubError::Decode(
                    "no overview fixture configured".to_owned(),
                ));
            };
            drop(guard);
            let filtered = resp
                .items
                .into_iter()
                .filter(|item| {
                    owners
                        .iter()
                        .any(|o| o.eq_ignore_ascii_case(item.key.owner()))
                })
                .collect();
            Ok(OverviewResponse {
                viewer: resp.viewer,
                items: filtered,
                rate_limit: resp.rate_limit,
                maintainer_next_cursor: resp.maintainer_next_cursor,
                maintainer_discovery_incomplete: resp.maintainer_discovery_incomplete,
            })
        })
    }

    fn fetch_maintainer_overview_page<'a>(
        &'a self,
        owners: &'a [String],
        maintainer_repos: &'a [String],
        _after: &'a str,
    ) -> BoxFuture<'a, Result<MaintainerOverviewPageResponse, GitHubError>> {
        Box::pin(async move {
            validate_refresh_inputs(owners, &[], &[], maintainer_repos)?;
            let mut guard = self
                .state
                .lock()
                .map_err(|_| GitHubError::Decode("fixture lock poisoned".to_owned()))?;
            guard.maintainer_page_calls += 1;
            if guard.fail_overview_with_auth {
                return Err(GitHubError::AuthRequired(
                    "To get started with GitHub CLI, please run: gh auth login".to_owned(),
                ));
            }
            if guard.fail_overview_with_offline {
                return Err(GitHubError::Offline(
                    "error connecting to api.github.com".to_owned(),
                ));
            }
            let Some(page) = guard.maintainer_overview_pages.pop_front() else {
                // Fail closed if no follow-up page fixture was supplied while caller expected one.
                return Ok(MaintainerOverviewPageResponse {
                    items: Vec::new(),
                    next_cursor: None,
                    has_next_page: true,
                    rate_limit: guard.detail_rate_limit,
                });
            };
            drop(guard);
            let filtered = page
                .items
                .into_iter()
                .filter(|item| {
                    owners
                        .iter()
                        .any(|o| o.eq_ignore_ascii_case(item.key.owner()))
                })
                .collect();
            Ok(MaintainerOverviewPageResponse {
                items: filtered,
                next_cursor: page.next_cursor,
                has_next_page: page.has_next_page,
                rate_limit: page.rate_limit,
            })
        })
    }

    fn fetch_details_batch<'a>(
        &'a self,
        keys: &'a [PrKey],
    ) -> BoxFuture<'a, Result<DetailResponse, GitHubError>> {
        Box::pin(async move {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| GitHubError::Decode("fixture lock poisoned".to_owned()))?;
            guard.detail_batches.push(keys.to_vec());
            if guard.fail_overview_with_auth {
                return Err(GitHubError::AuthRequired(
                    "To get started with GitHub CLI, please run: gh auth login".to_owned(),
                ));
            }
            if guard.fail_overview_with_offline {
                return Err(GitHubError::Offline(
                    "error connecting to api.github.com".to_owned(),
                ));
            }
            let mut prs = Vec::with_capacity(keys.len());
            for key in keys {
                if let Some(pr) = guard.details.get(key) {
                    prs.push(sanitize_pull_request(pr.clone()));
                }
            }
            let mut rate_limit = guard.detail_rate_limit;
            drop(guard);
            if keys.len() <= 1 && rate_limit.cost > 1 {
                rate_limit.cost = 1;
            }
            Ok(DetailResponse {
                pull_requests: prs,
                rate_limit,
            })
        })
    }

    fn fetch_recent_prs_90d<'a>(
        &'a self,
        since_date: &'a str,
    ) -> BoxFuture<'a, Result<RecentPrsResponse, GitHubError>> {
        Box::pin(async move {
            validate_iso_date_str(since_date)?;
            let mut guard = self
                .state
                .lock()
                .map_err(|_| GitHubError::Decode("fixture lock poisoned".to_owned()))?;
            guard.recent_prs_calls += 1;
            if guard.fail_overview_with_auth {
                return Err(GitHubError::AuthRequired(
                    "To get started with GitHub CLI, please run: gh auth login".to_owned(),
                ));
            }
            if guard.fail_overview_with_offline {
                return Err(GitHubError::Offline(
                    "error connecting to api.github.com".to_owned(),
                ));
            }
            let items = guard.recent_prs.as_ref().map_or_else(
                || {
                    let mut by_key: BTreeMap<PrKey, RecentPrSummary> = BTreeMap::new();
                    if let Some(Ok(overview)) = &guard.overview {
                        for item in &overview.items {
                            by_key.insert(
                                item.key.clone(),
                                RecentPrSummary {
                                    key: item.key.clone(),
                                    title: clean_single_line(&item.title),
                                    author: clean_single_line(&item.author),
                                    author_is_bot: item.author_is_bot,
                                },
                            );
                        }
                    }
                    for pr in guard.details.values() {
                        by_key
                            .entry(pr.key.clone())
                            .or_insert_with(|| RecentPrSummary {
                                key: pr.key.clone(),
                                title: clean_single_line(&pr.title),
                                author: clean_single_line(&pr.author),
                                author_is_bot: pr.author_is_bot,
                            });
                    }
                    by_key.into_values().collect()
                },
                Clone::clone,
            );
            Ok(RecentPrsResponse {
                viewer: guard.viewer.clone(),
                items,
                rate_limit: RateLimitInfo {
                    cost: guard.recent_prs_cost,
                    remaining: guard.detail_rate_limit.remaining,
                    reset_at: guard.detail_rate_limit.reset_at,
                },
            })
        })
    }

    fn fetch_backfill_prs_page<'a>(
        &'a self,
        owner: &'a str,
        since_date: &'a str,
        page: &'a BackfillSearchPageRequest,
    ) -> BoxFuture<'a, Result<BackfillResponse, GitHubError>> {
        Box::pin(async move {
            if !is_valid_github_owner(owner) {
                return Err(GitHubError::InvalidInput(format!(
                    "invalid GitHub owner {:?}",
                    clean_single_line(owner)
                )));
            }
            validate_iso_date_str(since_date)?;
            if !page.include_authored && !page.include_reviewed {
                return Err(GitHubError::InvalidInput(
                    "backfill search page must request at least one bucket".to_owned(),
                ));
            }
            let mut guard = self
                .state
                .lock()
                .map_err(|_| GitHubError::Decode("fixture lock poisoned".to_owned()))?;
            guard.backfill_calls += 1;
            if guard.fail_overview_with_auth {
                return Err(GitHubError::AuthRequired(
                    "To get started with GitHub CLI, please run: gh auth login".to_owned(),
                ));
            }
            if guard.fail_overview_with_offline {
                return Err(GitHubError::Offline(
                    "error connecting to api.github.com".to_owned(),
                ));
            }
            let owner_key = owner.to_ascii_lowercase();
            if let Some(queue) = guard.backfill_pages.get_mut(&owner_key)
                && let Some(mut resp) = queue.pop_front()
            {
                resp.pull_requests = resp
                    .pull_requests
                    .into_iter()
                    .map(sanitize_pull_request)
                    .collect();
                drop(guard);
                return Ok(resp);
            }
            let prs: Vec<PullRequest> = guard
                .backfill_prs
                .get(&owner_key)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(sanitize_pull_request)
                .collect();
            let resp = BackfillResponse {
                viewer: guard.viewer.clone(),
                pull_requests: prs,
                authored_page: PageCursor::default(),
                reviewed_page: PageCursor::default(),
                pr_cursors: BTreeMap::new(),
                rate_limit: guard.backfill_rate_limit,
            };
            drop(guard);
            Ok(resp)
        })
    }

    fn fetch_backfill_pr_history<'a>(
        &'a self,
        key: &'a PrKey,
        reviews_after: Option<&'a str>,
        timeline_after: Option<&'a str>,
    ) -> BoxFuture<'a, Result<BackfillPrHistoryResponse, GitHubError>> {
        Box::pin(async move {
            if reviews_after.is_none() && timeline_after.is_none() {
                return Err(GitHubError::InvalidInput(
                    "backfill PR history query requires a reviews or timeline cursor".to_owned(),
                ));
            }
            let mut guard = self
                .state
                .lock()
                .map_err(|_| GitHubError::Decode("fixture lock poisoned".to_owned()))?;
            guard.backfill_pr_history_calls += 1;
            if guard.fail_overview_with_auth {
                return Err(GitHubError::AuthRequired(
                    "To get started with GitHub CLI, please run: gh auth login".to_owned(),
                ));
            }
            if guard.fail_overview_with_offline {
                return Err(GitHubError::Offline(
                    "error connecting to api.github.com".to_owned(),
                ));
            }
            if let Some(queue) = guard.backfill_pr_history_pages.get_mut(key)
                && let Some(resp) = queue.pop_front()
            {
                drop(guard);
                return Ok(resp);
            }
            let rate_limit = guard.backfill_rate_limit;
            drop(guard);
            Ok(BackfillPrHistoryResponse {
                reviews: Vec::new(),
                timeline: Vec::new(),
                cursors: PrHistoryCursors::default(),
                rate_limit,
            })
        })
    }

    fn detect_event_stream_support(&self) -> BoxFuture<'_, EventStreamSupport> {
        Box::pin(async move {
            self.state.lock().map_or(
                EventStreamSupport::PollingFallback {
                    interval: WATCH_POLL_FALLBACK_CADENCE,
                },
                |g| g.event_stream.clone(),
            )
        })
    }
}

// ---------------------------------------------------------------------------
// Two-step budgeted RefreshEngine
// ---------------------------------------------------------------------------

/// Reason a refresh cycle was requested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshTrigger {
    /// Normal periodic background tick (60 s focused / 5 min unfocused).
    Scheduled,
    /// User-triggered (`r`), focus gain, or non-hold SQLite change (coalesced with 5 s cooldown).
    Immediate,
    /// Targeted hold-verification refresh bypassing general cooldown and 500-point soft cap.
    HoldVerification {
        /// Opaque hold ID being verified.
        hold_id: String,
        /// Exact hold revision being verified.
        revision: u64,
        /// Pull request pinned by the hold.
        pr_key: PrKey,
    },
}

/// Sanitized snapshots and refresh metadata loaded immediately from SQLite on startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedStartupSnapshot {
    /// Cached pull request snapshots (no network call performed).
    pub snapshots: Vec<StoredSnapshot>,
    /// Last recorded refresh timestamp, rate-limit status, and offline status.
    pub metadata: RefreshMetadata,
}

/// Result of a [`RefreshEngine::refresh`] invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshOutcome {
    /// Refresh cycle completed with fresh details for every changed pull request.
    Completed {
        /// Current persisted sanitized snapshots after this cycle.
        snapshots: Vec<StoredSnapshot>,
        /// Number of PRs observed in the overview stage (`1` for targeted hold verification).
        overview_count: usize,
        /// Number of PRs refreshed with full detail queries during this cycle.
        detailed_count: usize,
        /// Subset of `detailed_count` that were stale (`>= 5 min`) re-reads.
        stale_detailed_count: usize,
        /// Number of GraphQL detail batch requests issued.
        detail_batches: usize,
        /// Latest rate-limit telemetry observed during this cycle.
        rate_limit: Option<RateLimitInfo>,
        /// `true` when remaining GitHub quota fell below `1,000` points.
        backfill_deferred: bool,
        /// `true` when stale re-reads were paused due to the `400`-point rolling threshold.
        budget_paused_stale: bool,
        /// `true` when non-essential reads deferred due to the `500`-point rolling cap.
        budget_deferred: bool,
        /// Recommended delay until the next scheduled refresh.
        next_delay: Duration,
    },
    /// Overview succeeded, but one or more changed pull requests had their detail fetches
    /// deferred; outdated readiness evidence for those PRs was invalidated and
    /// `last_complete_refresh_at` was NOT advanced.
    Partial {
        /// Current persisted sanitized snapshots after this cycle.
        snapshots: Vec<StoredSnapshot>,
        /// Number of PRs observed in the overview stage.
        overview_count: usize,
        /// Number of PRs refreshed with full detail queries during this cycle.
        detailed_count: usize,
        /// Number of changed PRs whose detail fetches were deferred and invalidated.
        deferred_changed_count: usize,
        /// Subset of `detailed_count` that were stale (`>= 5 min`) re-reads.
        stale_detailed_count: usize,
        /// Number of GraphQL detail batch requests issued.
        detail_batches: usize,
        /// Latest rate-limit telemetry observed during this cycle.
        rate_limit: Option<RateLimitInfo>,
        /// `true` when remaining GitHub quota fell below `1,000` points.
        backfill_deferred: bool,
        /// `true` when stale re-reads were paused due to the `400`-point rolling threshold.
        budget_paused_stale: bool,
        /// `true` when non-essential reads deferred due to the `500`-point rolling cap.
        budget_deferred: bool,
        /// Recommended delay until the next scheduled refresh.
        next_delay: Duration,
    },
    /// Immediate refresh coalesced within the 5-second minimum window.
    Coalesced {
        /// Remaining time until the cooldown elapses.
        retry_after: Duration,
    },
    /// Overview refresh deferred because the rolling 60-minute budget hit the 500-point cap.
    DeferredByBudget {
        /// Current rolling 60-minute points reserved + spent.
        rolling_used: u32,
        /// Recommended delay until next attempt.
        next_delay: Duration,
    },
}

const fn estimate_detail_batch_cost(batch_len: usize) -> u32 {
    if batch_len <= 1 {
        ESTIMATED_SINGLE_DETAIL_COST
    } else {
        ESTIMATED_BATCH_DETAIL_COST
    }
}

/// Orchestrates two-step read-only GitHub refreshes with atomic SQLite budget reservations,
/// coalescing, stale-4 rotation, rate-limit backoff, and cached startup loads.
#[derive(Debug)]
pub struct RefreshEngine<R: GitHubReader, C: Clock> {
    reader: R,
    store: SqliteStore,
    clock: C,
    cadence: RefreshCadence,
    last_immediate_at: Option<Instant>,
    last_hold_refresh_at: HashMap<(String, u64), Instant>,
    last_rate_limit: Option<RateLimitInfo>,
}

impl<R: GitHubReader, C: Clock> RefreshEngine<R, C> {
    /// Constructs a new [`RefreshEngine`] around `reader`, `store`, and `clock`.
    pub fn new(reader: R, store: SqliteStore, clock: C) -> Self {
        Self {
            reader,
            store,
            clock,
            cadence: RefreshCadence::default(),
            last_immediate_at: None,
            last_hold_refresh_at: HashMap::new(),
            last_rate_limit: None,
        }
    }

    /// Updates the configured focused and unfocused steady-state refresh intervals.
    pub const fn set_cadence(&mut self, cadence: RefreshCadence) {
        self.cadence = cadence;
    }

    /// Returns the currently active steady-state refresh intervals.
    pub const fn cadence(&self) -> RefreshCadence {
        self.cadence
    }

    /// Accessor for the underlying [`GitHubReader`].
    pub const fn reader(&self) -> &R {
        &self.reader
    }

    /// Accessor for the underlying [`SqliteStore`].
    pub const fn store(&self) -> &SqliteStore {
        &self.store
    }

    /// Accessor for the injected [`Clock`].
    pub const fn clock(&self) -> &C {
        &self.clock
    }

    /// Returns `true` when remaining GitHub quota is below `1,000` points so historical backfill
    /// defers to protect the live dashboard.
    pub const fn should_defer_backfill(remaining_quota: Option<u32>) -> bool {
        matches!(remaining_quota, Some(rem) if rem < BACKFILL_DEFER_THRESHOLD)
    }

    /// Computes the next scheduled refresh cadence from the active [`RefreshCadence`]
    /// (`30 s` focused / `2 min` unfocused by default), applying backoff when remaining GitHub
    /// quota drops below `500` points.
    pub const fn next_refresh_delay(
        &self,
        focused: bool,
        remaining_quota: Option<u32>,
    ) -> Duration {
        let base = if focused {
            self.cadence.focused
        } else {
            self.cadence.unfocused
        };
        match remaining_quota {
            Some(rem) if rem < 100 => base.saturating_mul(4),
            Some(rem) if rem < LOW_QUOTA_BACKOFF_THRESHOLD => base.saturating_mul(2),
            _ => base,
        }
    }

    fn active_detail_stale_secs(&self) -> i64 {
        let secs = self
            .cadence
            .focused
            .max(ACTIVE_DETAIL_STALE_AFTER)
            .as_secs();
        i64::try_from(secs).unwrap_or(30)
    }

    fn quiet_detail_stale_secs(&self) -> i64 {
        let secs = self
            .cadence
            .focused
            .saturating_mul(4)
            .clamp(DETAIL_STALE_AFTER, Duration::from_secs(300))
            .as_secs();
        i64::try_from(secs).unwrap_or(120)
    }

    /// Loads sanitized cached snapshots and last refresh timestamp immediately from SQLite without
    /// making any network calls.
    ///
    /// # Errors
    /// Returns [`GitHubError::Store`] if SQLite reading fails.
    pub async fn load_cached_snapshot(&self) -> Result<CachedStartupSnapshot, GitHubError> {
        let snapshots = self.store.load_snapshots().await?;
        let metadata = self.store.load_refresh_metadata().await?;
        Ok(CachedStartupSnapshot {
            snapshots,
            metadata,
        })
    }

    /// Probes whether an optional event-stream extension is installed, defaulting cleanly to
    /// 90-second read-only polling.
    pub async fn detect_event_stream_support(&self) -> EventStreamSupport {
        self.reader.detect_event_stream_support().await
    }

    /// Executes one budgeted refresh cycle (overview + batched incremental detail, or targeted
    /// hold verification).
    ///
    /// # Errors
    /// Returns [`GitHubError`] on authentication failure, offline error, rate limit, decode error,
    /// or SQLite error.
    #[allow(clippy::too_many_lines)]
    pub async fn refresh(
        &mut self,
        owners: &[String],
        update_bots: &[String],
        configured_repos: &[String],
        trigger: RefreshTrigger,
        focused: bool,
    ) -> Result<RefreshOutcome, GitHubError> {
        self.refresh_with_maintainers(owners, update_bots, configured_repos, &[], trigger, focused)
            .await
    }

    /// Executes one budgeted two-step refresh pass including optional opt-in `maintainer_repos`.
    ///
    /// # Errors
    /// Returns [`GitHubError::AuthRequired`], [`GitHubError::RateLimited`],
    /// [`GitHubError::Offline`], [`GitHubError::InvalidInput`], or [`GitHubError::Store`].
    #[allow(clippy::too_many_lines)]
    pub async fn refresh_with_maintainers(
        &mut self,
        owners: &[String],
        update_bots: &[String],
        configured_repos: &[String],
        maintainer_repos: &[String],
        trigger: RefreshTrigger,
        focused: bool,
    ) -> Result<RefreshOutcome, GitHubError> {
        let now_mono = self.clock.monotonic_now();
        let now_wall = self.clock.now();

        match trigger {
            RefreshTrigger::HoldVerification {
                hold_id,
                revision,
                pr_key,
            } => {
                return self
                    .refresh_hold_verification(
                        hold_id, revision, pr_key, focused, now_mono, now_wall,
                    )
                    .await;
            }
            RefreshTrigger::Immediate => {
                if let Some(prev) = self.last_immediate_at {
                    let elapsed = now_mono.saturating_duration_since(prev);
                    if elapsed < IMMEDIATE_COALESCE_WINDOW {
                        return Ok(RefreshOutcome::Coalesced {
                            retry_after: IMMEDIATE_COALESCE_WINDOW.saturating_sub(elapsed),
                        });
                    }
                }
            }
            RefreshTrigger::Scheduled => {}
        }

        // Validate owners, update_bots, configured_repos, and maintainer_repos before reserving budget.
        validate_refresh_inputs(owners, update_bots, configured_repos, maintainer_repos)?;

        // Step 1: Reserve worst-case cost for overview query before calling GitHub (3 points when
        // both update-bot and maintainer buckets are active, 2 points otherwise).
        let has_maintainers = !eligible_maintainer_repos(owners, maintainer_repos)?.is_empty();
        let has_bots =
            !eligible_bot_repos_excluding_maintainers(owners, configured_repos, maintainer_repos)?
                .is_empty();
        let overview_cost = if has_maintainers && has_bots {
            ESTIMATED_FIVE_BUCKET_OVERVIEW_COST
        } else {
            ESTIMATED_OVERVIEW_COST
        };
        let overview_res = match self
            .store
            .reserve_graphql_points(now_wall, overview_cost, false, false)
            .await?
        {
            BudgetDecision::Reserved(res) => res,
            BudgetDecision::DeferredCap { rolling_used, .. }
            | BudgetDecision::PausedStale { rolling_used, .. } => {
                let next_delay =
                    self.next_refresh_delay(focused, self.last_rate_limit.map(|r| r.remaining));
                return Ok(RefreshOutcome::DeferredByBudget {
                    rolling_used,
                    next_delay,
                });
            }
        };

        let overview = match self
            .reader
            .fetch_overview(owners, update_bots, configured_repos, maintainer_repos)
            .await
        {
            Ok(resp) => {
                let _ = self
                    .store
                    .reconcile_graphql_points(overview_res.reservation_id, resp.rate_limit.cost)
                    .await?;
                resp
            }
            Err(err) => {
                settle_backfill_error(
                    &self.store,
                    overview_res.reservation_id,
                    overview_res.estimated_cost,
                    &err,
                )
                .await;
                if matches!(err, GitHubError::Offline(_)) {
                    self.record_offline(now_wall).await;
                }
                return Err(err);
            }
        };

        self.last_immediate_at = Some(now_mono);
        let mut latest_rl = overview.rate_limit;
        self.last_rate_limit = Some(latest_rl);

        let mut merged_overview_items: BTreeMap<PrKey, OverviewItem> = BTreeMap::new();
        for item in overview.items {
            merged_overview_items
                .entry(item.key.clone())
                .and_modify(|existing| {
                    existing.viewer_involved |= item.viewer_involved;
                })
                .or_insert(item);
        }

        // Paginate any remaining `maintainerPrs` pages within rolling budget and per-refresh cap.
        let mut budget_deferred = false;
        let mut discovery_incomplete = overview.maintainer_discovery_incomplete;
        let mut next_cursor = overview.maintainer_next_cursor;
        let mut maintainer_pages_fetched = 0usize;
        while discovery_incomplete {
            if maintainer_pages_fetched >= MAX_MAINTAINER_EXTRA_PAGES_PER_REFRESH {
                break;
            }
            let Some(cursor) = next_cursor.take() else {
                break;
            };
            let page_res = match self
                .store
                .reserve_graphql_points(now_wall, ESTIMATED_SINGLE_DETAIL_COST, false, false)
                .await?
            {
                BudgetDecision::Reserved(res) => res,
                BudgetDecision::DeferredCap { .. } | BudgetDecision::PausedStale { .. } => {
                    budget_deferred = true;
                    break;
                }
            };
            match self
                .reader
                .fetch_maintainer_overview_page(owners, maintainer_repos, &cursor)
                .await
            {
                Ok(page) => {
                    let _ = self
                        .store
                        .reconcile_graphql_points(page_res.reservation_id, page.rate_limit.cost)
                        .await?;
                    maintainer_pages_fetched += 1;
                    latest_rl = page.rate_limit;
                    self.last_rate_limit = Some(latest_rl);
                    for item in page.items {
                        merged_overview_items
                            .entry(item.key.clone())
                            .and_modify(|existing| {
                                existing.viewer_involved |= item.viewer_involved;
                            })
                            .or_insert(item);
                    }
                    discovery_incomplete = page.has_next_page;
                    next_cursor = page.next_cursor;
                }
                Err(err) => {
                    settle_backfill_error(
                        &self.store,
                        page_res.reservation_id,
                        page_res.estimated_cost,
                        &err,
                    )
                    .await;
                    if matches!(err, GitHubError::Offline(_)) {
                        self.record_offline(now_wall).await;
                    }
                    return Err(err);
                }
            }
        }

        // Load existing snapshots to compute fingerprint diffs and stale candidates.
        let existing_list = self.store.load_snapshots().await?;
        let existing_map: BTreeMap<PrKey, StoredSnapshot> = existing_list
            .into_iter()
            .map(|s| (s.pr.key.clone(), s))
            .collect();

        let mut overview_by_key: BTreeMap<PrKey, (OverviewItem, String)> = BTreeMap::new();
        let mut changed_keys: Vec<PrKey> = Vec::new();
        let mut stale_candidates: Vec<(PrKey, Timestamp)> = Vec::new();

        let active_stale_secs = self.active_detail_stale_secs();
        let quiet_stale_secs = self.quiet_detail_stale_secs();

        for item in merged_overview_items.into_values() {
            let fp = item.fingerprint();
            match existing_map.get(&item.key) {
                None => changed_keys.push(item.key.clone()),
                Some(prev) => {
                    if prev.overview_fingerprint != fp || prev.detail_refreshed_at.is_none() {
                        changed_keys.push(item.key.clone());
                    } else if let Some(detailed_at) = prev.detail_refreshed_at {
                        let age_secs = now_wall.as_second().saturating_sub(detailed_at.as_second());
                        let has_active_pending = prev.pr.state == PrLifecycleState::Open
                            && (prev.pr.mergeability == Mergeability::Unknown
                                || prev.pr.checks.as_ref().is_some_and(|checks| {
                                    checks
                                        .iter()
                                        .any(|c| c.conclusion == CheckConclusion::Pending)
                                }));
                        let stale_secs = if has_active_pending {
                            active_stale_secs
                        } else {
                            quiet_stale_secs
                        };
                        if age_secs >= stale_secs {
                            stale_candidates.push((item.key.clone(), detailed_at));
                        }
                    }
                }
            }
            overview_by_key.insert(item.key.clone(), (item, fp));
        }

        // Oldest detailed PRs rotate first, capped at 4 per refresh.
        stale_candidates.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        stale_candidates.truncate(MAX_STALE_PRS_PER_REFRESH);

        let mut budget_paused_stale = false;
        let mut detailed_keys = BTreeMap::new();
        let mut detail_batches = 0usize;
        let mut stale_detailed_count = 0usize;

        // Check rolling budget before combining stale candidates with changed PRs.
        let stale_keys: Vec<PrKey> = if stale_candidates.is_empty() {
            Vec::new()
        } else {
            let used_now = self.store.graphql_budget_used(now_wall).await?;
            if used_now >= crate::store::GRAPHQL_STALE_PAUSE_THRESHOLD {
                budget_paused_stale = true;
                Vec::new()
            } else {
                stale_candidates.into_iter().map(|(k, _)| k).collect()
            }
        };

        let changed_set: BTreeSet<PrKey> = changed_keys.iter().cloned().collect();
        let stale_set: BTreeSet<PrKey> = stale_keys.iter().cloned().collect();
        let mut queue = changed_keys;
        queue.extend(stale_keys);

        for chunk in queue.chunks(DETAIL_BATCH_SIZE) {
            let mut effective_chunk: Vec<PrKey> = chunk.to_vec();
            if budget_paused_stale {
                effective_chunk.retain(|k| !stale_set.contains(k));
                if effective_chunk.is_empty() {
                    continue;
                }
            }
            let has_stale = effective_chunk.iter().any(|k| stale_set.contains(k));
            let estimated = estimate_detail_batch_cost(effective_chunk.len());

            let batch_res = match self
                .store
                .reserve_graphql_points(now_wall, estimated, false, has_stale)
                .await?
            {
                BudgetDecision::Reserved(res) => res,
                BudgetDecision::PausedStale { .. } => {
                    budget_paused_stale = true;
                    // Mixed batch crossed 400 pts: drop stale PRs and retry with changed PRs only.
                    effective_chunk.retain(|k| !stale_set.contains(k));
                    if effective_chunk.is_empty() {
                        continue;
                    }
                    let changed_cost = estimate_detail_batch_cost(effective_chunk.len());
                    match self
                        .store
                        .reserve_graphql_points(now_wall, changed_cost, false, false)
                        .await?
                    {
                        BudgetDecision::Reserved(res) => res,
                        BudgetDecision::DeferredCap { .. } | BudgetDecision::PausedStale { .. } => {
                            budget_deferred = true;
                            break;
                        }
                    }
                }
                BudgetDecision::DeferredCap { .. } => {
                    budget_deferred = true;
                    break;
                }
            };

            match self.reader.fetch_details_batch(&effective_chunk).await {
                Ok(detail_resp) => {
                    let _ = self
                        .store
                        .reconcile_graphql_points(
                            batch_res.reservation_id,
                            detail_resp.rate_limit.cost,
                        )
                        .await?;
                    detail_batches += 1;
                    latest_rl = detail_resp.rate_limit;
                    self.last_rate_limit = Some(latest_rl);

                    for pr in detail_resp.pull_requests {
                        let clean_pr = sanitize_pull_request(pr);
                        if stale_set.contains(&clean_pr.key) {
                            stale_detailed_count += 1;
                        }
                        detailed_keys.insert(clean_pr.key.clone(), clean_pr);
                    }
                }
                Err(err) => {
                    settle_backfill_error(
                        &self.store,
                        batch_res.reservation_id,
                        batch_res.estimated_cost,
                        &err,
                    )
                    .await;
                    if matches!(err, GitHubError::Offline(_)) {
                        self.record_offline(now_wall).await;
                    }
                    return Err(err);
                }
            }
        }

        // Persist detailed snapshots and update overview metadata while invalidating outdated
        // readiness evidence for any new or changed PR whose detail fetch was deferred.
        let mut active_key_set: BTreeSet<PrKey> = overview_by_key.keys().cloned().collect();
        let mut archive_prs: Vec<(PullRequest, Timestamp)> = Vec::new();
        let mut archive_stories: Vec<StoredStoryEvent> = Vec::new();
        for (key, (overview_item, fp)) in &overview_by_key {
            if let Some(detailed_pr) = detailed_keys.get(key) {
                let mut pr = detailed_pr.clone();
                pr.overview_viewer_involved = overview_item.viewer_involved;
                self.store
                    .upsert_snapshot(StoredSnapshot {
                        pr: pr.clone(),
                        overview_fingerprint: fp.clone(),
                        updated_at: now_wall,
                        detail_refreshed_at: Some(now_wall),
                    })
                    .await?;
                archive_prs.push((pr.clone(), now_wall));
                for ev in &pr.timeline {
                    archive_stories.push(StoredStoryEvent {
                        pr_key: pr.key.clone(),
                        event: ev.clone(),
                    });
                }
            } else if changed_set.contains(key) {
                self.store
                    .upsert_snapshot(StoredSnapshot {
                        pr: overview_item.to_overview_pull_request(),
                        overview_fingerprint: fp.clone(),
                        updated_at: now_wall,
                        detail_refreshed_at: None,
                    })
                    .await?;
            }
        }
        if !archive_prs.is_empty() {
            let _ = self.store.upsert_past_prs_batch(archive_prs).await?;
        }
        if !archive_stories.is_empty() {
            let _ = self
                .store
                .insert_story_events_batch(archive_stories)
                .await?;
        }

        // Preserve cached snapshots for pull requests that still have an active (non-stopped)
        // linked agent session even if their repository was removed from configuration.
        for session in self.store.load_sessions().await? {
            if !session.stopped {
                active_key_set.insert(session.pr_key);
            }
        }
        // If `maintainerPrs` discovery could not exhaust every page (for example due to budget or
        // page limits), preserve previously cached open snapshots in maintained repositories until
        // their status can be verified.
        if discovery_incomplete {
            let eligible_maint = eligible_maintainer_repos(owners, maintainer_repos)?;
            for (key, snap) in &existing_map {
                let slug = key.repo_slug();
                if snap.pr.state.is_active()
                    && eligible_maint
                        .iter()
                        .any(|repo| repo.eq_ignore_ascii_case(&slug))
                {
                    active_key_set.insert(key.clone());
                }
            }
        }
        let active_keys: Vec<PrKey> = active_key_set.into_iter().collect();
        let _ = self.store.delete_snapshots_except(active_keys).await?;

        let deferred_changed_count = changed_set
            .iter()
            .filter(|key| !detailed_keys.contains_key(*key))
            .count();
        let prev_meta = self.store.load_refresh_metadata().await?;
        let last_complete_refresh_at = if deferred_changed_count == 0 && !discovery_incomplete {
            Some(now_wall)
        } else {
            prev_meta.last_complete_refresh_at
        };
        let overview_login = clean_single_line(&overview.viewer.login);
        let (viewer_login, viewer_teams) = if overview_login.is_empty() {
            (prev_meta.viewer_login, prev_meta.viewer_teams)
        } else {
            let same_viewer = prev_meta
                .viewer_login
                .as_deref()
                .is_some_and(|prev| prev.eq_ignore_ascii_case(&overview_login));
            let teams = if !overview.viewer.teams.is_empty() {
                overview
                    .viewer
                    .teams
                    .iter()
                    .map(|t| clean_single_line(t))
                    .filter(|t| !t.is_empty())
                    .collect()
            } else if same_viewer {
                prev_meta.viewer_teams
            } else {
                Vec::new()
            };
            (Some(overview_login), teams)
        };

        self.store
            .save_refresh_metadata(RefreshMetadata {
                last_complete_refresh_at,
                rate_limit_remaining: Some(latest_rl.remaining),
                rate_limit_reset_at: latest_rl.reset_at,
                offline_since: None,
                viewer_login,
                viewer_teams,
            })
            .await?;

        let snapshots = self.store.load_snapshots().await?;
        let next_delay = self.next_refresh_delay(focused, Some(latest_rl.remaining));

        debug!(
            overview_count = overview_by_key.len(),
            detailed_count = detailed_keys.len(),
            deferred_changed_count,
            stale_detailed_count,
            detail_batches,
            remaining = latest_rl.remaining,
            "finished two-step read-only GitHub refresh"
        );

        if deferred_changed_count > 0 || discovery_incomplete {
            return Ok(RefreshOutcome::Partial {
                snapshots,
                overview_count: overview_by_key.len(),
                detailed_count: detailed_keys.len(),
                deferred_changed_count,
                stale_detailed_count,
                detail_batches,
                rate_limit: Some(latest_rl),
                backfill_deferred: Self::should_defer_backfill(Some(latest_rl.remaining)),
                budget_paused_stale,
                budget_deferred,
                next_delay,
            });
        }

        Ok(RefreshOutcome::Completed {
            snapshots,
            overview_count: overview_by_key.len(),
            detailed_count: detailed_keys.len(),
            stale_detailed_count,
            detail_batches,
            rate_limit: Some(latest_rl),
            backfill_deferred: Self::should_defer_backfill(Some(latest_rl.remaining)),
            budget_paused_stale,
            budget_deferred,
            next_delay,
        })
    }

    async fn refresh_hold_verification(
        &mut self,
        hold_id: String,
        revision: u64,
        pr_key: PrKey,
        focused: bool,
        now_mono: Instant,
        now_wall: Timestamp,
    ) -> Result<RefreshOutcome, GitHubError> {
        let dedup_key = (hold_id, revision);
        if let Some(prev) = self.last_hold_refresh_at.get(&dedup_key) {
            let elapsed = now_mono.saturating_duration_since(*prev);
            if elapsed < IMMEDIATE_COALESCE_WINDOW {
                return Ok(RefreshOutcome::Coalesced {
                    retry_after: IMMEDIATE_COALESCE_WINDOW.saturating_sub(elapsed),
                });
            }
        }

        // Hold verification is always permitted by the budget ledger (recorded for visibility).
        let reservation = match self
            .store
            .reserve_graphql_points(now_wall, ESTIMATED_SINGLE_DETAIL_COST, true, false)
            .await?
        {
            BudgetDecision::Reserved(res) => res,
            BudgetDecision::PausedStale { rolling_used, .. }
            | BudgetDecision::DeferredCap { rolling_used, .. } => {
                let next_delay =
                    self.next_refresh_delay(focused, self.last_rate_limit.map(|r| r.remaining));
                return Ok(RefreshOutcome::DeferredByBudget {
                    rolling_used,
                    next_delay,
                });
            }
        };

        let detail_resp = match self
            .reader
            .fetch_details_batch(std::slice::from_ref(&pr_key))
            .await
        {
            Ok(resp) => {
                let _ = self
                    .store
                    .reconcile_graphql_points(reservation.reservation_id, resp.rate_limit.cost)
                    .await?;
                resp
            }
            Err(err) => {
                settle_backfill_error(
                    &self.store,
                    reservation.reservation_id,
                    reservation.estimated_cost,
                    &err,
                )
                .await;
                if matches!(err, GitHubError::Offline(_)) {
                    self.record_offline(now_wall).await;
                }
                return Err(err);
            }
        };

        self.last_hold_refresh_at.insert(dedup_key, now_mono);
        let latest_rl = detail_resp.rate_limit;
        self.last_rate_limit = Some(latest_rl);

        let existing_list = self.store.load_snapshots().await?;
        let existing_snap = existing_list.iter().find(|s| s.pr.key == pr_key);
        let existing_fp = existing_snap.map_or_default(|s| s.overview_fingerprint.clone());
        let existing_overview_involved =
            existing_snap.is_some_and(|s| s.pr.overview_viewer_involved);

        let detailed_count = detail_resp.pull_requests.len();
        for pr in detail_resp.pull_requests {
            let mut clean_pr = sanitize_pull_request(pr);
            clean_pr.overview_viewer_involved = existing_overview_involved;
            self.store
                .upsert_snapshot(StoredSnapshot {
                    pr: clean_pr,
                    overview_fingerprint: existing_fp.clone(),
                    updated_at: now_wall,
                    detail_refreshed_at: Some(now_wall),
                })
                .await?;
        }

        let snapshots = self.store.load_snapshots().await?;
        let next_delay = self.next_refresh_delay(focused, Some(latest_rl.remaining));

        Ok(RefreshOutcome::Completed {
            snapshots,
            overview_count: 1,
            detailed_count,
            stale_detailed_count: 0,
            detail_batches: 1,
            rate_limit: Some(latest_rl),
            backfill_deferred: Self::should_defer_backfill(Some(latest_rl.remaining)),
            budget_paused_stale: false,
            budget_deferred: false,
            next_delay,
        })
    }

    async fn record_offline(&self, now: Timestamp) {
        if let Ok(mut meta) = self.store.load_refresh_metadata().await {
            if meta.offline_since.is_none() {
                meta.offline_since = Some(now);
            }
            let _ = self.store.save_refresh_metadata(meta).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use crate::program::{FakeClock, ProgramOutput, ProgramStream};
    use tokio_util::sync::CancellationToken;

    use super::*;

    fn ts(seconds: i64) -> Timestamp {
        Timestamp::from_second(seconds).expect("valid timestamp")
    }

    fn sha(digit: char) -> String {
        std::iter::repeat_n(digit, 40).collect()
    }

    fn make_overview_item(
        slug: &str,
        title: &str,
        author: &str,
        updated_at: Timestamp,
    ) -> OverviewItem {
        OverviewItem {
            key: PrKey::parse(slug).expect("valid PrKey"),
            title: title.to_owned(),
            author: author.to_owned(),
            author_is_bot: author.contains("renovate"),
            viewer_involved: !author.contains("renovate"),
            state: PrLifecycleState::Open,
            created_at: ts(updated_at.as_second() - 3_600),
            updated_at,
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: sha('a'),
            check_rollup_state: Some("SUCCESS".to_owned()),
            merge_state_status: Some("CLEAN".to_owned()),
            review_decision: Some("APPROVED".to_owned()),
            review_count: 1,
            thread_count: 2,
            comment_count: 0,
            author_association: None,
            is_cross_repository: false,
        }
    }

    fn make_detail_pr(item: &OverviewItem) -> PullRequest {
        PullRequest {
            key: item.key.clone(),
            title: item.title.clone(),
            author: item.author.clone(),
            author_is_bot: item.author_is_bot,
            overview_viewer_involved: item.viewer_involved,
            detail_loaded: true,
            state: item.state,
            created_at: item.created_at,
            updated_at: item.updated_at,
            ready_at: Some(item.created_at),
            merged_at: item.merged_at,
            base_branch: item.base_branch.clone(),
            default_branch: item.default_branch.clone(),
            head_sha: item.head_sha.clone(),
            head_pushed_at: Some(item.updated_at),
            checks: Some(vec![CheckStatus::required(
                "ci\x1b[31m-build\x1b[0m",
                CheckConclusion::Passing,
            )]),
            mergeability: Mergeability::Mergeable,
            review_decision: None,
            required_approvals: 1,
            reviews: vec![Review {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::Approved,
                submitted_at: item.updated_at,
                is_bot: false,
                commit_sha: Some(item.head_sha.clone()),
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
            author_association: item.author_association,
            is_cross_repository: item.is_cross_repository,
            timeline: Vec::new(),
        }
    }

    #[test]
    fn read_only_query_guard_blocks_mutations_and_subscriptions_and_allows_comments_and_strings() {
        // Built-in production queries MUST pass ReadOnlyQuery.
        assert!(build_overview_query().is_ok());
        assert!(build_overview_query_with_bots(false).is_ok());
        assert!(
            build_batched_detail_query(&[
                PrKey::parse("acme/web-app#95").expect("key"),
                PrKey::parse("acme/api#121").expect("key"),
            ])
            .is_ok()
        );

        // Allowed queries including "mutation"/"subscription" inside comments, strings, block strings.
        let allowed = [
            "{ viewer { login } }",
            "query { viewer { login } }",
            "# mutation { mergePullRequest }\nquery Safe { viewer { login } }",
            r#"query Search($q: String = "mutation { evil }") { search(query: $q, type: ISSUE, first: 5) { issueCount } }"#,
            "query BlockStr { search(query: \"\"\"mutation { delete } \\\"\"\" subscription { x }\"\"\", type: ISSUE, first: 1) { issueCount } }",
            "fragment F on PullRequest { number } query UseFrag { viewer { login } }",
        ];
        for doc in allowed {
            assert!(
                ReadOnlyQuery::parse(doc).is_ok(),
                "expected read-only query to be accepted: {doc}"
            );
        }

        // Rejected mutations, subscriptions, mixed documents, and invalid syntax.
        let rejected_mutations = [
            "mutation { mergePullRequest(input: {}) { clientMutationId } }",
            "mutation{mergePullRequest(input:{}){clientMutationId}}",
            "mutation ApprovePr { addPullRequestReview(input: {}) { clientMutationId } }",
            "# comment\nmutation { closePullRequest(input: {}) { clientMutationId } }",
            "query A { viewer { login } } mutation B { merge { id } }",
            "query A{viewer{login}}mutation{merge{id}}",
            r#"query A { search(query: "escaped backslash \\") { issueCount } } mutation B { merge { id } }"#,
            "fragment F on PullRequest { id } mutation B { merge { id } }",
        ];
        for doc in rejected_mutations {
            assert_eq!(
                ReadOnlyQuery::parse(doc),
                Err(ReadOnlyQueryError::MutationForbidden),
                "expected mutation to be rejected: {doc}"
            );
        }

        let rejected_subscriptions = [
            "subscription { pullRequestUpdated { id } }",
            "query A { viewer { login } } subscription S { updated { id } }",
        ];
        for doc in rejected_subscriptions {
            assert_eq!(
                ReadOnlyQuery::parse(doc),
                Err(ReadOnlyQueryError::SubscriptionForbidden),
                "expected subscription to be rejected: {doc}"
            );
        }

        assert_eq!(
            ReadOnlyQuery::parse("   # only a comment\n"),
            Err(ReadOnlyQueryError::EmptyDocument)
        );
        assert!(matches!(
            ReadOnlyQuery::parse("query { search(query: \"unterminated) { id } }"),
            Err(ReadOnlyQueryError::InvalidSyntax(_))
        ));
        assert!(matches!(
            ReadOnlyQuery::parse("query { search(query: \"\"\"unterminated) { id } }"),
            Err(ReadOnlyQueryError::InvalidSyntax(_))
        ));
    }

    #[test]
    fn recorded_graphql_json_payloads_decode_and_sanitize_cleanly() {
        let overview_json = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 2, "remaining": 4910, "resetAt": "2026-12-21T13:00:00Z" },
                "authored": {
                    "nodes": [
                        {
                            "number": 95,
                            "title": "\x1b[31mWEB-311\x1b[0m Mark months \u{202E}held",
                            "state": "OPEN",
                            "isDraft": false,
                            "createdAt": "2026-12-20T09:00:00Z",
                            "updatedAt": "2026-12-21T10:00:00Z",
                            "mergedAt": null,
                            "baseRefName": "main",
                            "headRefOid": sha('3'),
                            "reviewDecision": "APPROVED",
                            "author": { "__typename": "User", "login": "jonas" },
                            "repository": {
                                "name": "web-app",
                                "owner": { "login": "acme" },
                                "defaultBranchRef": { "name": "main" }
                            },
                            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] },
                            "reviews": { "totalCount": 1 },
                            "reviewThreads": { "totalCount": 3 },
                            "comments": { "totalCount": 2 }
                        },
                        {
                            "number": 999,
                            "title": "Outside org PR",
                            "state": "OPEN",
                            "isDraft": false,
                            "createdAt": "2026-12-20T09:00:00Z",
                            "updatedAt": "2026-12-21T10:00:00Z",
                            "mergedAt": null,
                            "baseRefName": "main",
                            "headRefOid": sha('9'),
                            "author": { "__typename": "User", "login": "jonas" },
                            "repository": {
                                "name": "other-repo",
                                "owner": { "login": "other-org" },
                                "defaultBranchRef": { "name": "main" }
                            }
                        }
                    ]
                },
                "reviewRequested": { "nodes": [] },
                "reviewed": { "nodes": [] },
                "botPrs": {
                    "nodes": [
                        {
                            "number": 64,
                            "title": "Update tokens to 4.2.1",
                            "state": "OPEN",
                            "isDraft": false,
                            "createdAt": "2026-12-21T09:00:00Z",
                            "updatedAt": "2026-12-21T09:42:00Z",
                            "mergedAt": null,
                            "baseRefName": "main",
                            "headRefOid": sha('4'),
                            "author": { "__typename": "Bot", "login": "acme-renovate" },
                            "repository": {
                                "name": "design-kit",
                                "owner": { "login": "acme" },
                                "defaultBranchRef": { "name": "main" }
                            },
                            "reviews": { "totalCount": 0 },
                            "reviewThreads": { "totalCount": 0 },
                            "comments": { "totalCount": 1 }
                        }
                    ]
                }
            }
        });

        let overview = parse_overview_payload(
            &overview_json,
            &["acme".to_owned()],
            &["acme-renovate".to_owned()],
            &["acme/design-kit".to_owned()],
        )
        .expect("decode overview");
        assert_eq!(overview.viewer.login, "jonas");
        assert_eq!(overview.rate_limit.cost, 2);
        assert_eq!(overview.rate_limit.remaining, 4_910);
        // Outside org PR filtered out; 2 acme PRs remain with sanitized titles.
        assert_eq!(overview.items.len(), 2);
        let web_pr = overview
            .items
            .iter()
            .find(|i| i.key.slug() == "acme/web-app#95")
            .expect("web-app#95 present");
        assert_eq!(web_pr.title, "WEB-311 Mark months held");
        assert!(!web_pr.title.contains('\x1b'));
        assert!(!web_pr.title.contains('\u{202E}'));
    }

    #[test]
    fn recorded_detail_graphql_json_decodes_sanitizes_and_guards_spoofed_branch() {
        let keys = vec![
            PrKey::parse("acme/web-app#95").expect("key"),
            PrKey::parse("acme/api#121").expect("key"),
        ];
        let detail_query = build_batched_detail_query(&keys).expect("valid detail query");
        assert!(
            detail_query
                .as_str()
                .contains("isRequired(pullRequestNumber: 95)")
        );
        assert!(
            detail_query
                .as_str()
                .contains("isRequired(pullRequestNumber: 121)")
        );
        assert!(!detail_query.as_str().contains("body"));

        let detail_json = serde_json::json!({
            "data": {
                "rateLimit": { "cost": 2, "remaining": 4908, "resetAt": "2026-12-21T13:00:00Z" },
                "pr0": {
                    "defaultBranchRef": { "name": "main" },
                    "pullRequest": {
                        "number": 95,
                        "title": "\x1b[31mWEB-311\x1b[0m Mark months held",
                        "state": "OPEN",
                        "isDraft": false,
                        "createdAt": "2026-12-20T09:00:00Z",
                        "updatedAt": "2026-12-21T10:00:00Z",
                        "mergedAt": null,
                        "baseRefName": "ma\u{200B}in",
                        "headRefOid": sha('3'),
                        "mergeable": "MERGEABLE",
                        "mergeStateStatus": "CLEAN",
                        "author": { "__typename": "User", "login": "jonas" },
                        "commits": {
                            "nodes": [{
                                "commit": {
                                    "committedDate": "2026-12-21T09:30:00Z",
                                    "statusCheckRollup": {
                                        "contexts": {
                                            "nodes": [
                                                { "__typename": "CheckRun", "name": "lint\x1b[0m", "status": "COMPLETED", "conclusion": "SUCCESS", "isRequired": true },
                                                { "__typename": "StatusContext", "context": "deploy-preview", "state": "PENDING", "isRequired": false }
                                            ]
                                        }
                                    }
                                }
                            }]
                        },
                        "reviews": {
                            "pageInfo": { "hasPreviousPage": false },
                            "nodes": [{ "state": "APPROVED", "submittedAt": "2026-12-21T09:45:00Z", "author": { "__typename": "User", "login": "Mina" }, "commit": { "oid": sha('3') } }]
                        },
                        "reviewRequests": {
                            "nodes": [{ "requestedReviewer": { "__typename": "User", "login": "Aiko" } }]
                        },
                        "reviewThreads": { "totalCount": 2, "pageInfo": { "hasNextPage": false }, "nodes": [{ "id": "PRRT_1", "isResolved": true }, { "id": "PRRT_2", "isResolved": false }] },
                        "timelineItems": {
                            "nodes": [
                                { "__typename": "PullRequestCommit", "id": "ev-c1", "commit": { "oid": sha('3'), "committedDate": "2026-12-21T09:30:00Z", "author": { "user": { "login": "jonas" } } } },
                                { "__typename": "PullRequestReview", "id": "ev-r1", "state": "APPROVED", "submittedAt": "2026-12-21T09:45:00Z", "author": { "__typename": "User", "login": "Mina" }, "comments": { "totalCount": 0 } }
                            ]
                        }
                    }
                }
            }
        });
        let detail = parse_details_payload(&detail_json, &keys).expect("decode detail");
        assert_eq!(detail.pull_requests.len(), 1);
        let pr0 = &detail.pull_requests[0];
        assert_eq!(pr0.title, "WEB-311 Mark months held");
        assert_eq!(pr0.resolved_threads, 1);
        assert_eq!(pr0.total_threads, 2);
        assert_eq!(pr0.checks.as_ref().expect("checks").len(), 2);
        assert_eq!(pr0.checks.as_ref().expect("checks")[0].name, "lint");
        assert!(riposte_core::pull::is_stacked_base(pr0));
        assert!(!pr0.base_branch.contains('\u{200B}'));
    }

    #[derive(Debug)]
    struct MockRunner {
        response: Mutex<Result<ProgramOutput, String>>,
    }

    impl ProgramRunner for MockRunner {
        fn run<'a>(
            &'a self,
            _spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            Box::pin(async move {
                let guard = self.response.lock().expect("lock");
                match &*guard {
                    Ok(out) => Ok(out.clone()),
                    Err(msg) => Err(ProgramError::BinaryNotFound {
                        program: msg.clone(),
                    }),
                }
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
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<i32, ProgramError>> {
            Box::pin(async move {
                Err(ProgramError::BinaryNotFound {
                    program: spec.program.clone(),
                })
            })
        }
    }

    #[tokio::test]
    async fn gh_cli_reader_classifies_auth_error_and_falls_back_from_missing_event_listen() {
        let auth_runner = Arc::new(MockRunner {
            response: Mutex::new(Ok(ProgramOutput {
                status_code: 4,
                stdout: Vec::new(),
                stderr: b"To get started with GitHub CLI, please run:  gh auth login".to_vec(),
            })),
        });
        let reader = GhCliReader::new(auth_runner);
        let q = ReadOnlyQuery::parse("{ viewer { login } }").expect("valid query");
        let err = reader
            .execute_read_only_graphql(&q, &[])
            .await
            .expect_err("must classify auth required");
        assert!(err.is_auth_required());

        // Absent `gh event listen` cleanly defaults to 90-second polling (spike #1).
        let no_event_runner = Arc::new(MockRunner {
            response: Mutex::new(Ok(ProgramOutput {
                status_code: 1,
                stdout: Vec::new(),
                stderr: b"unknown command \"event\" for \"gh\"".to_vec(),
            })),
        });
        let reader2 = GhCliReader::new(no_event_runner);
        assert_eq!(
            reader2.detect_event_stream_support().await,
            EventStreamSupport::PollingFallback {
                interval: Duration::from_secs(60),
            }
        );
    }

    fn build_six_pr_fixture(t0: Timestamp) -> FixtureReader {
        let reader = FixtureReader::new(Viewer::new("jonas"));
        let slugs = [
            (
                "acme/web-app#95",
                "\x1b[31mWEB-311\x1b[0m Mark months held",
                "jonas",
            ),
            ("acme/web-app#98", "WEB-319 Date picker", "jonas"),
            ("acme/api#118", "API-402 Retry webhook", "Mina"),
            ("acme/api#121", "API-408 Export history", "Mina"),
            (
                "acme/design-kit#64",
                "Update tokens to 4.2.1",
                "acme-renovate",
            ),
            ("acme/design-kit#72", "KIT-90 Form labels", "Aiko"),
        ];
        let mut overview_items = Vec::new();
        for (slug, title, author) in slugs {
            let item = make_overview_item(slug, title, author, t0);
            reader.set_detail(make_detail_pr(&item));
            overview_items.push(item);
        }
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: overview_items,
            rate_limit: RateLimitInfo {
                cost: 2,
                remaining: 4_800,
                reset_at: Some(ts(t0.as_second() + 3_600)),
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });
        reader
    }

    fn hold_trigger(hold_id: &str, revision: u64, slug: &str) -> RefreshTrigger {
        RefreshTrigger::HoldVerification {
            hold_id: hold_id.to_owned(),
            revision,
            pr_key: PrKey::parse(slug).expect("valid PrKey"),
        }
    }

    #[tokio::test]
    async fn refresh_engine_batches_4_prs_rotates_4_stale_sanitizes_and_serves_cached_startup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let t0 = ts(1_766_300_000);
        let reader = build_six_pr_fixture(t0);
        let mut engine = RefreshEngine::new(reader.clone(), store, FakeClock::new(t0));
        let owners = vec!["acme".to_owned()];
        let bots = vec!["acme-renovate".to_owned()];

        let out1 = engine
            .refresh(&owners, &bots, &[], RefreshTrigger::Scheduled, true)
            .await
            .expect("first refresh");
        let RefreshOutcome::Completed {
            snapshots,
            detailed_count,
            detail_batches,
            next_delay,
            backfill_deferred,
            ..
        } = out1
        else {
            assert!(matches!(out1, RefreshOutcome::Completed { .. }));
            return;
        };
        assert_eq!((snapshots.len(), detailed_count, detail_batches), (6, 6, 2));
        assert_eq!(next_delay, FOCUSED_CADENCE);
        assert!(!backfill_deferred);
        assert_eq!(
            reader
                .recorded_detail_batches()
                .iter()
                .map(Vec::len)
                .collect::<Vec<_>>(),
            vec![4, 2]
        );
        let web_snap = snapshots
            .iter()
            .find(|s| s.pr.key.slug() == "acme/web-app#95")
            .expect("cached");
        assert_eq!(web_snap.pr.title, "WEB-311 Mark months held");
        assert_eq!(
            web_snap.pr.checks.as_ref().expect("checks")[0].name,
            "ci-build"
        );

        // Immediate refresh within 5 s coalesces; hold verification bypasses per revision.
        reader.reset_call_log();
        assert!(matches!(
            engine
                .refresh(&owners, &bots, &[], RefreshTrigger::Immediate, true)
                .await
                .expect("coalesced"),
            RefreshOutcome::Coalesced { .. }
        ));
        assert_eq!(reader.overview_calls(), 0);
        assert!(matches!(
            engine
                .refresh(
                    &owners,
                    &bots,
                    &[],
                    hold_trigger("hold-1", 1, "acme/web-app#95"),
                    true
                )
                .await
                .expect("hold refresh"),
            RefreshOutcome::Completed {
                detailed_count: 1,
                ..
            }
        ));

        // 1 min later (< 2 min quiet stale window): zero detail calls; unfocused cadence = 2 min.
        engine.clock().advance(Duration::from_secs(60));
        reader.reset_call_log();
        assert!(matches!(
            engine.refresh(&owners, &bots, &[], RefreshTrigger::Scheduled, false).await.expect("fresh"),
            RefreshOutcome::Completed { detailed_count: 0, detail_batches: 0, next_delay, .. }
                if next_delay == UNFOCUSED_CADENCE
        ));

        // +1 min later (2 min >= 2 min): rotates max 4 stale PRs in 1 batch.
        engine.clock().advance(Duration::from_secs(60));
        reader.reset_call_log();
        assert!(matches!(
            engine
                .refresh(&owners, &bots, &[], RefreshTrigger::Scheduled, true)
                .await
                .expect("stale"),
            RefreshOutcome::Completed {
                detailed_count: 4,
                stale_detailed_count: 4,
                detail_batches: 1,
                ..
            }
        ));

        // Startup cache loads immediately from SQLite without hitting GitHub.
        reader.reset_call_log();
        let cached = engine.load_cached_snapshot().await.expect("cached startup");
        assert_eq!(cached.snapshots.len(), 6);
        assert!(cached.metadata.last_complete_refresh_at.is_some());
        assert_eq!(reader.overview_calls(), 0);
    }

    #[tokio::test]
    async fn overview_merge_state_status_and_pending_checks_refresh_faster_than_quiet_prs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let t0 = ts(1_766_300_000);
        let reader = FixtureReader::new(Viewer::new("jonas"));

        let quiet_item = make_overview_item("acme/web-app#95", "WEB-311 Quiet PR", "Mina", t0);
        let pending_item =
            make_overview_item("acme/api#121", "API-408 Pending checks PR", "Aiko", t0);

        let quiet_pr = make_detail_pr(&quiet_item);
        let mut pending_pr = make_detail_pr(&pending_item);
        pending_pr.checks = Some(vec![CheckStatus::required(
            "ci-build",
            CheckConclusion::Pending,
        )]);
        reader.set_detail(quiet_pr);
        reader.set_detail(pending_pr);
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: vec![quiet_item.clone(), pending_item.clone()],
            rate_limit: RateLimitInfo {
                cost: 2,
                remaining: 4_800,
                reset_at: Some(ts(t0.as_second() + 3_600)),
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });

        let mut engine = RefreshEngine::new(reader.clone(), store, FakeClock::new(t0));
        engine.set_cadence(RefreshCadence {
            focused: Duration::from_secs(30),
            unfocused: Duration::from_secs(90),
        });
        let owners = vec!["acme".to_owned()];
        let bots: Vec<String> = Vec::new();

        // Initial populate fetches both PRs.
        let out1 = engine
            .refresh(&owners, &bots, &[], RefreshTrigger::Scheduled, true)
            .await
            .expect("initial");
        assert!(matches!(
            out1,
            RefreshOutcome::Completed {
                detailed_count: 2,
                next_delay,
                ..
            } if next_delay == Duration::from_secs(30)
        ));

        // 30s later: pending-check PR refreshes via active stale window, quiet PR does not!
        engine.clock().advance(Duration::from_secs(30));
        reader.reset_call_log();
        let out2 = engine
            .refresh(&owners, &bots, &[], RefreshTrigger::Scheduled, false)
            .await
            .expect("30s refresh");
        assert!(matches!(
            out2,
            RefreshOutcome::Completed {
                detailed_count: 1,
                stale_detailed_count: 1,
                next_delay,
                ..
            } if next_delay == Duration::from_secs(90)
        ));
        assert_eq!(
            reader.recorded_detail_batches(),
            vec![vec![PrKey::parse("acme/api#121").expect("key")]]
        );

        // 10s later (only 40s after initial): quiet PR's mergeStateStatus changes from CLEAN to
        // BEHIND with identical updatedAt/counts -> overview fingerprint immediately triggers detail!
        engine.clock().advance(Duration::from_secs(10));
        let mut quiet_behind = quiet_item;
        quiet_behind.merge_state_status = Some("BEHIND".to_owned());
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: vec![quiet_behind, pending_item],
            rate_limit: RateLimitInfo {
                cost: 2,
                remaining: 4_798,
                reset_at: Some(ts(t0.as_second() + 3_600)),
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });
        reader.reset_call_log();
        let out3 = engine
            .refresh(&owners, &bots, &[], RefreshTrigger::Scheduled, true)
            .await
            .expect("mergeStateStatus change");
        assert!(matches!(
            out3,
            RefreshOutcome::Completed {
                detailed_count: 1,
                stale_detailed_count: 0,
                ..
            }
        ));
        assert_eq!(
            reader.recorded_detail_batches(),
            vec![vec![PrKey::parse("acme/web-app#95").expect("key")]]
        );
    }

    #[tokio::test]
    async fn refresh_engine_applies_low_quota_backoff_backfill_deferral_and_budget_cap() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let t0 = ts(1_766_300_000);
        let reader = FixtureReader::new(Viewer::new("jonas"));

        let item = make_overview_item("acme/api#121", "API-408 Export history", "Mina", t0);
        reader.set_detail(make_detail_pr(&item));
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: vec![item],
            rate_limit: RateLimitInfo {
                cost: 2,
                remaining: 420,
                reset_at: Some(ts(t0.as_second() + 1_800)),
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });
        reader.set_detail_rate_limit(RateLimitInfo {
            cost: 1,
            remaining: 419,
            reset_at: Some(ts(t0.as_second() + 1_800)),
        });

        let mut engine = RefreshEngine::new(reader.clone(), store.clone(), FakeClock::new(t0));
        let owners = vec!["acme".to_owned()];
        let bots: Vec<String> = Vec::new();

        assert!(matches!(
            engine.refresh(&owners, &bots, &[], RefreshTrigger::Scheduled, true).await.expect("low quota"),
            RefreshOutcome::Completed { backfill_deferred: true, next_delay, .. }
                if next_delay > FOCUSED_CADENCE
        ));

        // Saturate rolling 60-minute ledger to 500 points -> scheduled defers, hold still runs.
        let _ = store
            .reserve_graphql_points(t0, 497, false, false)
            .await
            .expect("fill budget to 500");
        reader.reset_call_log();
        assert!(matches!(
            engine
                .refresh(&owners, &bots, &[], RefreshTrigger::Scheduled, true)
                .await
                .expect("deferred refresh"),
            RefreshOutcome::DeferredByBudget { .. }
        ));
        assert_eq!(reader.overview_calls(), 0);

        assert!(matches!(
            engine
                .refresh(
                    &owners,
                    &bots,
                    &[],
                    hold_trigger("hold-99", 1, "acme/api#121"),
                    true
                )
                .await
                .expect("hold rev 1"),
            RefreshOutcome::Completed {
                detailed_count: 1,
                ..
            }
        ));
        assert!(matches!(
            engine
                .refresh(
                    &owners,
                    &bots,
                    &[],
                    hold_trigger("hold-99", 1, "acme/api#121"),
                    true
                )
                .await
                .expect("same hold rev coalesces"),
            RefreshOutcome::Coalesced { .. }
        ));
        assert!(matches!(
            engine
                .refresh(
                    &owners,
                    &bots,
                    &[],
                    hold_trigger("hold-99", 2, "acme/api#121"),
                    true
                )
                .await
                .expect("new hold rev runs"),
            RefreshOutcome::Completed {
                detailed_count: 1,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn refresh_engine_pauses_stale_at_400_and_preserves_cache_when_offline() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let t0 = ts(1_766_300_000);
        let reader = build_six_pr_fixture(t0);
        let mut engine = RefreshEngine::new(reader.clone(), store.clone(), FakeClock::new(t0));
        let owners = vec!["acme".to_owned()];
        let bots = vec!["acme-renovate".to_owned()];

        let _ = engine
            .refresh(&owners, &bots, &[], RefreshTrigger::Scheduled, true)
            .await
            .expect("initial populate");

        // Advance 6 minutes (all 6 PRs stale) and push rolling budget to 400.
        engine.clock().advance(Duration::from_secs(360));
        let t1 = engine.clock().now();
        let _ = store
            .reserve_graphql_points(t1, 396, false, false)
            .await
            .expect("push rolling budget to >= 400");
        reader.reset_call_log();

        let paused_out = engine
            .refresh(&owners, &bots, &[], RefreshTrigger::Scheduled, true)
            .await
            .expect("stale paused at 400");
        assert!(matches!(
            paused_out,
            RefreshOutcome::Completed {
                detailed_count: 0,
                stale_detailed_count: 0,
                budget_paused_stale: true,
                ..
            }
        ));

        // Offline error records offline_since while preserving cached snapshots.
        reader.set_offline_error(true);
        let err = engine
            .refresh(&owners, &bots, &[], RefreshTrigger::Scheduled, true)
            .await
            .expect_err("offline error");
        assert!(matches!(err, GitHubError::Offline(_)));
        let cached = engine
            .load_cached_snapshot()
            .await
            .expect("cached survives offline");
        assert_eq!(cached.snapshots.len(), 6);
        assert!(cached.metadata.offline_since.is_some());
    }

    struct DetailFixtureOpts<'a> {
        base_ref: &'a str,
        default_branch: &'a str,
        merge_state_status: Option<&'a str>,
        review_decision: Option<&'a str>,
        protection_rule: Value,
        contexts_has_next_page: bool,
        threads_has_next_page: bool,
        reviews_has_previous_page: bool,
    }

    impl Default for DetailFixtureOpts<'_> {
        fn default() -> Self {
            Self {
                base_ref: "main",
                default_branch: "main",
                merge_state_status: Some("CLEAN"),
                review_decision: Some("APPROVED"),
                protection_rule: Value::Null,
                contexts_has_next_page: false,
                threads_has_next_page: false,
                reviews_has_previous_page: false,
            }
        }
    }

    fn decode_single_detail(opts: &DetailFixtureOpts<'_>) -> PullRequest {
        let keys = vec![PrKey::parse("acme/web-app#95").expect("valid key")];
        let payload = serde_json::json!({
            "data": {
                "rateLimit": { "cost": 1, "remaining": 4950, "resetAt": "2026-12-21T13:00:00Z" },
                "pr0": {
                    "defaultBranchRef": { "name": opts.default_branch },
                    "pullRequest": {
                        "number": 95,
                        "title": "WEB-311 Mark months held",
                        "state": "OPEN",
                        "isDraft": false,
                        "createdAt": "2026-12-20T09:00:00Z",
                        "updatedAt": "2026-12-21T10:00:00Z",
                        "mergedAt": null,
                        "baseRefName": opts.base_ref,
                        "baseRef": {
                            "branchProtectionRule": opts.protection_rule
                        },
                        "headRefOid": sha('3'),
                        "mergeable": "MERGEABLE",
                        "mergeStateStatus": opts.merge_state_status,
                        "reviewDecision": opts.review_decision,
                        "author": { "__typename": "User", "login": "jonas" },
                        "commits": {
                            "nodes": [{
                                "commit": {
                                    "committedDate": "2026-12-21T09:30:00Z",
                                    "statusCheckRollup": {
                                        "state": "SUCCESS",
                                        "contexts": {
                                            "totalCount": if opts.contexts_has_next_page { 55 } else { 1 },
                                            "pageInfo": { "hasNextPage": opts.contexts_has_next_page },
                                            "nodes": [
                                                { "__typename": "CheckRun", "name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS", "isRequired": true }
                                            ]
                                        }
                                    }
                                }
                            }]
                        },
                        "reviews": {
                            "pageInfo": { "hasPreviousPage": opts.reviews_has_previous_page },
                            "nodes": [
                                { "state": "APPROVED", "submittedAt": "2026-12-21T09:45:00Z", "author": { "__typename": "User", "login": "Mina" }, "commit": { "oid": sha('3') } }
                            ]
                        },
                        "reviewRequests": { "nodes": [] },
                        "reviewThreads": {
                            "totalCount": 1,
                            "pageInfo": { "hasNextPage": opts.threads_has_next_page },
                            "nodes": [{ "id": "PRRT_1", "isResolved": true }]
                        },
                        "timelineItems": { "nodes": [] }
                    }
                }
            }
        });
        parse_details_payload(&payload, &keys)
            .expect("decode detail")
            .pull_requests
            .into_iter()
            .next()
            .expect("single decoded PR")
    }

    #[test]
    fn detail_decoding_fails_closed_on_approvals_truncation_and_merge_state_status() {
        let keys = vec![PrKey::parse("acme/web-app#95").expect("valid key")];
        let query = build_batched_detail_query(&keys).expect("valid read-only detail query");
        let q = query.as_str();
        for required_field in [
            "reviewDecision",
            "mergeStateStatus",
            "branchProtectionRule",
            "requiredApprovingReviewCount",
            "hasNextPage",
            "hasPreviousPage",
        ] {
            assert!(q.contains(required_field), "missing {required_field}");
        }
        assert!(!q.contains("body"));

        // Baseline CLEAN and HAS_HOOKS with complete passing evidence are merge-ready.
        let ready_pr = decode_single_detail(&DetailFixtureOpts {
            protection_rule: serde_json::json!({
                "requiredApprovingReviewCount": 1,
                "requiresApprovingReviews": true,
                "requiresStatusChecks": true
            }),
            ..DetailFixtureOpts::default()
        });
        assert!(riposte_core::pull::is_merge_ready(&ready_pr));
        let hooks_pr = decode_single_detail(&DetailFixtureOpts {
            merge_state_status: Some("HAS_HOOKS"),
            ..DetailFixtureOpts::default()
        });
        assert!(riposte_core::pull::is_merge_ready(&hooks_pr));

        // 2 required approvals (branchProtectionRule or reviewDecision=REVIEW_REQUIRED) -> not ready.
        let pr_bp = decode_single_detail(&DetailFixtureOpts {
            review_decision: Some("REVIEW_REQUIRED"),
            protection_rule: serde_json::json!({
                "requiredApprovingReviewCount": 2,
                "requiresApprovingReviews": true,
                "requiresStatusChecks": true
            }),
            ..DetailFixtureOpts::default()
        });
        assert_eq!(pr_bp.required_approvals, 2);
        assert!(!riposte_core::pull::is_merge_ready(&pr_bp));

        let pr_rr = decode_single_detail(&DetailFixtureOpts {
            review_decision: Some("REVIEW_REQUIRED"),
            ..DetailFixtureOpts::default()
        });
        assert!(pr_rr.required_approvals >= 2);
        assert!(!riposte_core::pull::is_merge_ready(&pr_rr));

        // Truncated checks, reviewThreads, or reviews MUST fail closed.
        let pr_trunc_checks = decode_single_detail(&DetailFixtureOpts {
            contexts_has_next_page: true,
            ..DetailFixtureOpts::default()
        });
        assert!(pr_trunc_checks.checks.is_none());
        assert!(!riposte_core::pull::is_merge_ready(&pr_trunc_checks));

        let pr_trunc_threads = decode_single_detail(&DetailFixtureOpts {
            threads_has_next_page: true,
            ..DetailFixtureOpts::default()
        });
        assert!(pr_trunc_threads.threads_truncated);
        assert!(!riposte_core::pull::is_merge_ready(&pr_trunc_threads));

        let pr_trunc_reviews = decode_single_detail(&DetailFixtureOpts {
            reviews_has_previous_page: true,
            ..DetailFixtureOpts::default()
        });
        assert!(pr_trunc_reviews.reviews_truncated);
        assert!(!riposte_core::pull::is_merge_ready(&pr_trunc_reviews));

        // Faithful mergeStateStatus mapping preserves distinct states while failing closed.
        let pr_blocked = decode_single_detail(&DetailFixtureOpts {
            merge_state_status: Some("BLOCKED"),
            ..DetailFixtureOpts::default()
        });
        assert_eq!(pr_blocked.mergeability, Mergeability::Blocked);
        assert!(!riposte_core::pull::is_merge_ready(&pr_blocked));

        let pr_behind = decode_single_detail(&DetailFixtureOpts {
            merge_state_status: Some("BEHIND"),
            ..DetailFixtureOpts::default()
        });
        assert_eq!(pr_behind.mergeability, Mergeability::Behind);
        assert!(!riposte_core::pull::is_merge_ready(&pr_behind));

        let pr_unstable = decode_single_detail(&DetailFixtureOpts {
            merge_state_status: Some("UNSTABLE"),
            ..DetailFixtureOpts::default()
        });
        assert_eq!(pr_unstable.mergeability, Mergeability::Unstable);
        assert!(!riposte_core::pull::is_merge_ready(&pr_unstable));

        // Non-CLEAN/non-HAS_HOOKS mergeStateStatus values MUST fail closed.
        for status in [
            Some("BLOCKED"),
            Some("BEHIND"),
            Some("UNKNOWN"),
            Some("UNSTABLE"),
            Some("DIRTY"),
            Some("DRAFT"),
            None,
        ] {
            let pr = decode_single_detail(&DetailFixtureOpts {
                merge_state_status: status,
                ..DetailFixtureOpts::default()
            });
            assert!(
                !riposte_core::pull::is_merge_ready(&pr),
                "mergeStateStatus {status:?} must never be reported merge-ready"
            );
        }
    }

    #[test]
    fn null_check_context_fails_closed_and_fingerprint_tracks_default_branch() {
        let keys = vec![PrKey::parse("acme/web-app#95").expect("valid key")];

        // Null or undecodable check context node with totalCount=1 and SUCCESS rollup MUST fail closed.
        let mut null_ctx_node = serde_json::json!({
            "number": 95,
            "title": "WEB-311 Mark months held",
            "state": "OPEN",
            "isDraft": false,
            "createdAt": "2026-12-21T09:00:00Z",
            "updatedAt": "2026-12-21T12:00:00Z",
            "mergedAt": null,
            "baseRefName": "main",
            "headRefOid": "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10",
            "mergeable": "MERGEABLE",
            "mergeStateStatus": "CLEAN",
            "reviewDecision": "APPROVED",
            "author": { "__typename": "User", "login": "jonas" },
            "baseRef": {
                "branchProtectionRule": {
                    "requiredApprovingReviewCount": 1,
                    "requiresApprovingReviews": true,
                    "requiresStatusChecks": true
                }
            },
            "commits": {
                "nodes": [{
                    "commit": {
                        "statusCheckRollup": {
                            "state": "SUCCESS",
                            "contexts": {
                                "totalCount": 1,
                                "pageInfo": { "hasNextPage": false },
                                "nodes": [null]
                            }
                        }
                    }
                }]
            },
            "reviews": {
                "pageInfo": { "hasPreviousPage": false },
                "nodes": [{
                    "author": { "__typename": "User", "login": "mina" },
                    "state": "APPROVED",
                    "submittedAt": "2026-12-21T11:30:00Z",
                    "commit": { "oid": "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10" }
                }]
            },
            "reviewRequests": { "nodes": [] },
            "reviewThreads": {
                "totalCount": 0,
                "pageInfo": { "hasNextPage": false },
                "nodes": []
            },
            "timelineItems": { "nodes": [] }
        });
        let null_ctx_payload = serde_json::json!({
            "data": {
                "rateLimit": { "cost": 1, "remaining": 4950, "resetAt": "2026-12-21T13:00:00Z" },
                "pr0": {
                    "defaultBranchRef": { "name": "main" },
                    "pullRequest": null_ctx_node
                }
            }
        });
        let pr_null_ctx = parse_details_payload(&null_ctx_payload, &keys)
            .expect("decode null context payload")
            .pull_requests
            .into_iter()
            .next()
            .expect("single PR");
        assert!(pr_null_ctx.checks.is_none());
        assert!(!riposte_core::pull::is_merge_ready(&pr_null_ctx));

        // Unknown context typename must also fail closed.
        null_ctx_node["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"] =
            serde_json::json!([{ "__typename": "FutureContext", "isRequired": true }]);
        let unknown_ctx_payload = serde_json::json!({
            "data": {
                "rateLimit": { "cost": 1, "remaining": 4950, "resetAt": "2026-12-21T13:00:00Z" },
                "pr0": {
                    "defaultBranchRef": { "name": "main" },
                    "pullRequest": null_ctx_node
                }
            }
        });
        let pr_unknown_ctx = parse_details_payload(&unknown_ctx_payload, &keys)
            .expect("decode unknown context payload")
            .pull_requests
            .into_iter()
            .next()
            .expect("single PR");
        assert!(pr_unknown_ctx.checks.is_none());
        assert!(!riposte_core::pull::is_merge_ready(&pr_unknown_ctx));
    }

    fn decode_null_rollup_test_pr(
        protection_rule: &Value,
        merge_state_status: &str,
        commit: &Value,
    ) -> PullRequest {
        let keys = vec![PrKey::parse("acme/api#118").expect("valid key")];
        let payload = serde_json::json!({
            "data": {
                "rateLimit": { "cost": 1, "remaining": 4950, "resetAt": "2026-12-23T13:00:00Z" },
                "pr0": {
                    "defaultBranchRef": { "name": "main" },
                    "pullRequest": {
                        "number": 118,
                        "title": "API-402 Update summary test",
                        "state": "OPEN",
                        "isDraft": false,
                        "createdAt": "2026-12-23T09:00:00Z",
                        "updatedAt": "2026-12-23T10:00:00Z",
                        "mergedAt": null,
                        "baseRefName": "main",
                        "baseRef": {
                            "branchProtectionRule": protection_rule
                        },
                        "headRefOid": sha('a'),
                        "mergeable": "MERGEABLE",
                        "mergeStateStatus": merge_state_status,
                        "reviewDecision": "REVIEW_REQUIRED",
                        "author": { "__typename": "User", "login": "Mina" },
                        "commits": {
                            "nodes": [{ "commit": commit }]
                        },
                        "reviews": {
                            "pageInfo": { "hasPreviousPage": false },
                            "nodes": []
                        },
                        "reviewRequests": {
                            "totalCount": 1,
                            "pageInfo": { "hasNextPage": false },
                            "nodes": [{
                                "requestedReviewer": { "__typename": "Team", "slug": "api-qa" }
                            }]
                        },
                        "reviewThreads": {
                            "totalCount": 0,
                            "pageInfo": { "hasNextPage": false },
                            "nodes": []
                        },
                        "timelineItems": { "nodes": [] }
                    }
                }
            }
        });
        parse_details_payload(&payload, &keys)
            .expect("decode detail")
            .pull_requests
            .into_iter()
            .next()
            .expect("single PR")
    }

    #[test]
    fn detail_decoding_handles_null_status_check_rollup_without_required_checks() {
        let keys = vec![PrKey::parse("acme/api#118").expect("valid key")];
        let query = build_batched_detail_query(&keys).expect("valid read-only detail query");
        let q = query.as_str();
        assert!(q.contains("requiredStatusCheckContexts"));
        assert!(q.contains("requiredStatusChecks"));
        assert!(!q.contains("body"));

        let null_rollup_commit = serde_json::json!({
            "committedDate": "2026-12-23T09:30:00Z",
            "statusCheckRollup": null
        });

        // Explicit `statusCheckRollup: null` with no branch protection rule -> `Some([])`
        // (`No required checks`), while `Blocked` mergeability keeps `is_merge_ready` false.
        let pr_no_rule = decode_null_rollup_test_pr(&Value::Null, "BLOCKED", &null_rollup_commit);
        assert_eq!(pr_no_rule.checks, Some(Vec::new()));
        assert_eq!(pr_no_rule.mergeability, Mergeability::Blocked);
        assert!(!riposte_core::pull::is_merge_ready(&pr_no_rule));
        let readiness_labels: Vec<String> = riposte_core::pull::readiness_items(&pr_no_rule)
            .into_iter()
            .map(|r| r.label)
            .collect();
        assert!(readiness_labels.iter().any(|l| l == "No required checks"));
        assert!(!readiness_labels.iter().any(|l| l == "Checks unknown"));

        // `requiresStatusChecks: false` and `requiresStatusChecks: true` with explicit empty
        // required lists (up-to-date branch only) both decode `statusCheckRollup: null` cleanly.
        for rule in [
            serde_json::json!({
                "requiredApprovingReviewCount": 1,
                "requiresApprovingReviews": true,
                "requiresStatusChecks": false,
                "requiredStatusCheckContexts": [],
                "requiredStatusChecks": []
            }),
            serde_json::json!({
                "requiredApprovingReviewCount": 1,
                "requiresApprovingReviews": true,
                "requiresStatusChecks": true,
                "requiredStatusCheckContexts": [],
                "requiredStatusChecks": []
            }),
        ] {
            let pr = decode_null_rollup_test_pr(&rule, "BLOCKED", &null_rollup_commit);
            assert_eq!(pr.checks, Some(Vec::new()));
        }

        // Pending non-required check under up-to-date-only protection (`requiredStatusChecks: []`,
        // legacy `requiredStatusCheckContexts: null`) also decodes cleanly.
        let pr_optional = decode_null_rollup_test_pr(
            &serde_json::json!({
                "requiredApprovingReviewCount": 1,
                "requiresApprovingReviews": true,
                "requiresStatusChecks": true,
                "requiredStatusCheckContexts": null,
                "requiredStatusChecks": []
            }),
            "BLOCKED",
            &serde_json::json!({
                "committedDate": "2026-12-23T09:30:00Z",
                "statusCheckRollup": {
                    "state": "PENDING",
                    "contexts": {
                        "totalCount": 1,
                        "pageInfo": { "hasNextPage": false },
                        "nodes": [{
                            "__typename": "CheckRun",
                            "name": "optional-bot",
                            "status": "IN_PROGRESS",
                            "conclusion": null,
                            "isRequired": false
                        }]
                    }
                }
            }),
        );
        assert_eq!(
            pr_optional.checks,
            Some(vec![CheckStatus {
                name: "optional-bot".to_owned(),
                required: false,
                conclusion: CheckConclusion::Pending,
            }])
        );
    }

    #[test]
    fn detail_decoding_fails_closed_when_required_checks_or_rollup_key_missing() {
        let null_rollup_commit = serde_json::json!({
            "committedDate": "2026-12-23T09:30:00Z",
            "statusCheckRollup": null
        });

        for rule in [
            serde_json::json!({
                "requiredApprovingReviewCount": 1,
                "requiresApprovingReviews": true,
                "requiresStatusChecks": true,
                "requiredStatusCheckContexts": ["ci/test"],
                "requiredStatusChecks": []
            }),
            serde_json::json!({
                "requiredApprovingReviewCount": 1,
                "requiresApprovingReviews": true,
                "requiresStatusChecks": true,
                "requiredStatusCheckContexts": [],
                "requiredStatusChecks": [{ "context": "ci/test" }]
            }),
            serde_json::json!({
                "requiredApprovingReviewCount": 1,
                "requiresApprovingReviews": true,
                "requiresStatusChecks": true,
                "requiredStatusCheckContexts": null,
                "requiredStatusChecks": null
            }),
            serde_json::json!({
                "requiredApprovingReviewCount": 1,
                "requiresApprovingReviews": true,
                "requiresStatusChecks": true
            }),
        ] {
            let pr = decode_null_rollup_test_pr(&rule, "BLOCKED", &null_rollup_commit);
            assert!(
                pr.checks.is_none(),
                "expected fail-closed None for rule {rule}"
            );
        }

        let pr_omitted_key = decode_null_rollup_test_pr(
            &Value::Null,
            "CLEAN",
            &serde_json::json!({ "committedDate": "2026-12-23T09:30:00Z" }),
        );
        assert!(pr_omitted_key.checks.is_none());
        let pr_null_commit = decode_null_rollup_test_pr(&Value::Null, "CLEAN", &Value::Null);
        assert!(pr_null_commit.checks.is_none());
    }

    #[test]
    fn overview_fingerprint_tracks_default_branch() {
        // Overview fingerprint MUST change when repository default_branch changes.
        let mut ov_main = make_overview_item(
            "acme/web-app#95",
            "WEB-311 Mark months held",
            "jonas",
            ts(1_766_300_000),
        );
        ov_main.base_branch = "main".to_owned();
        ov_main.default_branch = "main".to_owned();
        let mut ov_release = ov_main.clone();
        ov_release.default_branch = "release".to_owned();
        assert_ne!(
            ov_main.fingerprint(),
            ov_release.fingerprint(),
            "changing default_branch must change the overview fingerprint"
        );
    }

    #[test]
    fn stacked_base_protection_preserves_raw_branch_identity_in_overview_and_detail() {
        // 1. Overview decoding: spoofed "ma\u{200B}in" vs default "main" -> stacked & not ready.
        let overview_json = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 1, "remaining": 4950, "resetAt": "2026-12-21T13:00:00Z" },
                "authored": {
                    "nodes": [{
                        "number": 95,
                        "title": "WEB-311 Stacked check",
                        "state": "OPEN",
                        "isDraft": false,
                        "createdAt": "2026-12-20T09:00:00Z",
                        "updatedAt": "2026-12-21T10:00:00Z",
                        "mergedAt": null,
                        "baseRefName": "ma\u{200B}in",
                        "headRefOid": sha('3'),
                        "reviewDecision": "APPROVED",
                        "author": { "__typename": "User", "login": "jonas" },
                        "repository": {
                            "name": "web-app",
                            "owner": { "login": "acme" },
                            "defaultBranchRef": { "name": "main" }
                        },
                        "reviews": { "totalCount": 1 },
                        "reviewThreads": { "totalCount": 0 },
                        "comments": { "totalCount": 0 }
                    }]
                },
                "reviewRequested": { "nodes": [] },
                "reviewed": { "nodes": [] },
                "botPrs": { "nodes": [] }
            }
        });
        let overview = parse_overview_payload(&overview_json, &["acme".to_owned()], &[], &[])
            .expect("overview");
        let overview_pr = overview.items[0].to_overview_pull_request();
        assert!(riposte_core::pull::is_stacked_base(&overview_pr));
        assert!(!riposte_core::pull::is_merge_ready(&overview_pr));
        assert!(!overview_pr.base_branch.contains('\u{200B}'));

        // 2. Detail decoding: spoofed "ma\u{200B}in" vs default "main" -> stacked & not ready.
        let detail_spoof_pr = decode_single_detail(&DetailFixtureOpts {
            base_ref: "ma\u{200B}in",
            default_branch: "main",
            ..DetailFixtureOpts::default()
        });
        assert!(riposte_core::pull::is_stacked_base(&detail_spoof_pr));
        assert!(!riposte_core::pull::is_merge_ready(&detail_spoof_pr));
        assert!(!detail_spoof_pr.base_branch.contains('\u{200B}'));

        // 3. Detail decoding: identical raw names (zero-width or non-ASCII) -> NOT stacked.
        for identical_name in ["ma\u{200B}in", "release/日本語"] {
            let same_pr = decode_single_detail(&DetailFixtureOpts {
                base_ref: identical_name,
                default_branch: identical_name,
                ..DetailFixtureOpts::default()
            });
            assert!(
                !riposte_core::pull::is_stacked_base(&same_pr),
                "identical raw branch names {identical_name:?} must not trigger stacked-base guard"
            );
            assert!(riposte_core::pull::is_merge_ready(&same_pr));
        }
    }

    #[tokio::test]
    async fn mixed_detail_batch_strips_stale_prs_when_rolling_spend_crosses_400() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let t0 = ts(1_766_300_000);
        let reader = build_six_pr_fixture(t0);
        let mut engine = RefreshEngine::new(reader.clone(), store.clone(), FakeClock::new(t0));
        let owners = vec!["acme".to_owned()];
        let bots = vec!["acme-renovate".to_owned()];

        let _ = engine
            .refresh(&owners, &bots, &[], RefreshTrigger::Scheduled, true)
            .await
            .expect("initial populate");

        // Advance 6 minutes so all 6 PRs are stale, then mutate 5 of them so queue is:
        // [5 changed PRs, 1 stale PR] -> batch 1 = 4 changed, batch 2 = mixed [1 changed, 1 stale].
        engine.clock().advance(Duration::from_secs(360));
        let t1 = engine.clock().now();
        let stale_key = PrKey::parse("acme/design-kit#72").expect("stale key");
        let updated_slugs = [
            ("acme/web-app#95", "WEB-311 v2", "jonas", true),
            ("acme/web-app#98", "WEB-319 v2", "jonas", true),
            ("acme/api#118", "API-402 v2", "Mina", true),
            ("acme/api#121", "API-408 v2", "Mina", true),
            (
                "acme/design-kit#64",
                "Update tokens 4.2.2",
                "acme-renovate",
                true,
            ),
            ("acme/design-kit#72", "KIT-90 Form labels", "Aiko", false),
        ];
        let mut next_items = Vec::new();
        for (slug, title, author, changed) in updated_slugs {
            let item = make_overview_item(slug, title, author, if changed { t1 } else { t0 });
            reader.set_detail(make_detail_pr(&item));
            next_items.push(item);
        }
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: next_items,
            rate_limit: RateLimitInfo {
                cost: 2,
                remaining: 4_750,
                reset_at: Some(ts(t1.as_second() + 3_600)),
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });

        // Initial spend = 6 (overview 2 + batch1 2 + batch2 2). Add 390 -> 396.
        // Next refresh: overview (+2 = 398 < 400 so stale candidate enters queue),
        // batch 1 of 4 changed (+2 = 400!), batch 2 mixed [changed, stale] hits PausedStale ->
        // strips stale PR and fetches ONLY the 1 remaining changed PR (+1 = 401)!
        let _ = store
            .reserve_graphql_points(t1, 390, false, false)
            .await
            .expect("push spend to 396");
        reader.reset_call_log();

        let out = engine
            .refresh(&owners, &bots, &[], RefreshTrigger::Scheduled, true)
            .await
            .expect("refresh with mixed batch");
        assert!(matches!(
            out,
            RefreshOutcome::Completed {
                detailed_count: 5,
                stale_detailed_count: 0,
                detail_batches: 2,
                budget_paused_stale: true,
                budget_deferred: false,
                ..
            }
        ));
        let batches = reader.recorded_detail_batches();
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].len(), 4);
        assert_eq!(batches[1].len(), 1);
        assert!(
            batches.iter().flatten().all(|k| k != &stale_key),
            "stale PR must be stripped when rolling spend reaches 400"
        );
    }

    #[tokio::test]
    async fn github_reader_rejects_malicious_bot_and_owner_search_qualifiers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let t0 = ts(1_766_300_000);

        // Valid logins and configured repos succeed cleanly.
        let owners = vec!["acme".to_owned()];
        let repos = vec!["acme/web-app".to_owned(), "acme/api".to_owned()];
        let bot_q = build_bot_search_query(
            &owners,
            &repos,
            &["acme-renovate".to_owned(), "custom[bot]".to_owned()],
        )
        .expect("valid bots")
        .expect("non-empty bot query");
        assert!(bot_q.contains("repo:acme/web-app repo:acme/api"));
        assert!(!bot_q.contains("user:acme"));
        assert!(bot_q.contains("author:acme-renovate"));
        assert!(bot_q.contains("author:app/custom"));

        // Minimal `owners`-only configuration omits the bot search query.
        assert_eq!(
            build_bot_search_query(&owners, &[], &[]).expect("minimal query"),
            None
        );

        // Malicious search qualifier payloads are rejected BEFORE invoking gh or consuming budget.
        let runner = Arc::new(MockRunner {
            response: Mutex::new(Err("gh must never be invoked for invalid input".to_owned())),
        });
        let cli_reader = GhCliReader::new(runner);
        for bad_bot in ["bot is:private org:other", "bot\nauthor:evil"] {
            assert!(matches!(
                build_bot_search_query(&owners, &repos, &[bad_bot.to_owned()]),
                Err(GitHubError::InvalidInput(_))
            ));
            let err = cli_reader
                .fetch_overview(&owners, &[bad_bot.to_owned()], &repos, &[])
                .await
                .expect_err("malicious bot must fail before spawning gh");
            assert!(matches!(err, GitHubError::InvalidInput(_)));
        }

        // Malicious repository slugs are also rejected BEFORE invoking gh or consuming budget.
        for bad_repo in ["acme/web is:private", "no-slash", "acme/a/b", "acme/.."] {
            assert!(matches!(
                build_bot_search_query(&owners, &[bad_repo.to_owned()], &[]),
                Err(GitHubError::InvalidInput(_))
            ));
            let err = cli_reader
                .fetch_overview(&owners, &[], &[bad_repo.to_owned()], &[])
                .await
                .expect_err("malicious repo must fail before spawning gh");
            assert!(matches!(err, GitHubError::InvalidInput(_)));
            let maint_err = cli_reader
                .fetch_overview(&owners, &[], &[], &[bad_repo.to_owned()])
                .await
                .expect_err("malicious maintainer repo must fail before spawning gh");
            assert!(matches!(maint_err, GitHubError::InvalidInput(_)));
        }

        let mut engine = RefreshEngine::new(cli_reader, store.clone(), FakeClock::new(t0));
        let err = engine
            .refresh(
                &["acme".to_owned()],
                &["bot is:private org:other".to_owned()],
                &repos,
                RefreshTrigger::Scheduled,
                true,
            )
            .await
            .expect_err("engine must reject malicious update_bots");
        assert!(matches!(err, GitHubError::InvalidInput(_)));
        assert_eq!(
            store.graphql_budget_used(t0).await.expect("budget used"),
            0,
            "invalid inputs must fail before reserving GraphQL budget"
        );
    }

    fn set_two_pr_overview(reader: &FixtureReader, items: Vec<OverviewItem>, at: Timestamp) {
        for item in &items {
            reader.set_detail(make_detail_pr(item));
        }
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items,
            rate_limit: RateLimitInfo {
                cost: 2,
                remaining: 4_800,
                reset_at: Some(ts(at.as_second() + 3_600)),
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });
    }

    fn assert_invalidated_snapshot(
        snap: &StoredSnapshot,
        expected_title: &str,
        expected_sha: &str,
    ) {
        assert_eq!(snap.pr.title, expected_title);
        assert_eq!(snap.pr.head_sha, expected_sha);
        assert_eq!(snap.detail_refreshed_at, None);
        assert!(snap.pr.checks.is_none());
        assert_eq!(snap.pr.mergeability, Mergeability::Unknown);
        assert_eq!(snap.pr.reviews.len(), 0);
        assert!(!riposte_core::pull::is_merge_ready(&snap.pr));
    }

    async fn assert_last_complete(store: &SqliteStore, expected: Option<Timestamp>) {
        let meta = store.load_refresh_metadata().await.expect("meta");
        assert_eq!(meta.last_complete_refresh_at, expected);
    }

    fn find_snap<'a>(snaps: &'a [StoredSnapshot], slug: &str) -> &'a StoredSnapshot {
        snaps
            .iter()
            .find(|s| s.pr.key.slug() == slug)
            .expect("expected snapshot")
    }

    #[tokio::test]
    async fn deferred_changed_pr_updates_overview_invalidates_readiness_and_preserves_complete_time()
     {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let t0 = ts(1_766_300_000);
        let reader = FixtureReader::new(Viewer::new("jonas"));
        let owners = vec!["acme".to_owned()];
        let bots: Vec<String> = Vec::new();

        set_two_pr_overview(
            &reader,
            vec![
                make_overview_item("acme/web-app#95", "WEB-311 Ready v1", "jonas", t0),
                make_overview_item("acme/api#121", "API-408 Ready v1", "Aiko", t0),
            ],
            t0,
        );

        let mut engine = RefreshEngine::new(reader.clone(), store.clone(), FakeClock::new(t0));
        let first = engine
            .refresh(&owners, &bots, &[], RefreshTrigger::Scheduled, true)
            .await
            .expect("initial complete refresh");
        assert!(matches!(
            first,
            RefreshOutcome::Completed {
                detailed_count: 2,
                ..
            }
        ));
        assert_last_complete(&store, Some(t0)).await;
        assert!(
            store
                .load_snapshots()
                .await
                .expect("snaps 1")
                .iter()
                .all(|s| riposte_core::pull::is_merge_ready(&s.pr)
                    && s.detail_refreshed_at == Some(t0))
        );

        // Advance 1 min, update both PRs, and push rolling budget to 499/500 after overview
        // (4 initial + 493 reserved + 2 overview = 499) so the 2-PR detail batch defers.
        engine.clock().advance(Duration::from_mins(1));
        let t1 = engine.clock().now();
        let mut item1_v2 = make_overview_item("acme/web-app#95", "WEB-311 WIP v2", "jonas", t1);
        item1_v2.head_sha = sha('b');
        item1_v2.state = PrLifecycleState::Draft;
        let mut item2_v2 = make_overview_item("acme/api#121", "API-408 Updated v2", "Aiko", t1);
        item2_v2.head_sha = sha('c');

        set_two_pr_overview(&reader, vec![item1_v2.clone(), item2_v2], t1);
        let _ = store
            .reserve_graphql_points(t1, 493, false, false)
            .await
            .expect("reserve 493");
        reader.reset_call_log();

        let partial = engine
            .refresh(&owners, &bots, &[], RefreshTrigger::Scheduled, true)
            .await
            .expect("partial refresh at 499/500");
        assert!(matches!(
            partial,
            RefreshOutcome::Partial {
                detailed_count: 0,
                deferred_changed_count: 2,
                budget_deferred: true,
                ..
            }
        ));
        assert_eq!(store.graphql_budget_used(t1).await.expect("budget"), 499);

        let stored = store.load_snapshots().await.expect("stored partial snaps");
        let snap95 = find_snap(&stored, "acme/web-app#95");
        assert_invalidated_snapshot(snap95, "WEB-311 WIP v2", &sha('b'));
        assert_eq!(snap95.pr.state, PrLifecycleState::Draft);
        assert_eq!(snap95.overview_fingerprint, item1_v2.fingerprint());
        assert_invalidated_snapshot(
            find_snap(&stored, "acme/api#121"),
            "API-408 Updated v2",
            &sha('c'),
        );
        assert_last_complete(&store, Some(t0)).await;

        // Once the rolling budget window clears, both deferred PRs re-fetch and complete refresh.
        engine.clock().advance(Duration::from_mins(61));
        let t2 = engine.clock().now();
        let recovered = engine
            .refresh(&owners, &bots, &[], RefreshTrigger::Scheduled, true)
            .await
            .expect("recovered complete refresh");
        assert!(matches!(
            recovered,
            RefreshOutcome::Completed {
                detailed_count: 2,
                budget_deferred: false,
                ..
            }
        ));
        assert_last_complete(&store, Some(t2)).await;
    }

    #[test]
    fn detail_query_decodes_review_dismissed_event_and_sanitizes_actors() {
        let keys = vec![PrKey::parse("acme/web-app#95").expect("key")];
        let query = build_batched_detail_query(&keys).expect("read-only detail query");
        assert!(query.as_str().contains("ReviewDismissedEvent"));
        assert!(query.as_str().contains("previousReviewState"));
        assert!(!query.as_str().contains("dismissalMessage"));
        assert!(!query.as_str().contains("body"));

        let detail_json = serde_json::json!({
            "data": {
                "rateLimit": { "cost": 1, "remaining": 4990, "resetAt": "2026-12-21T13:00:00Z" },
                "pr0": {
                    "defaultBranchRef": { "name": "main" },
                    "pullRequest": {
                        "number": 95,
                        "title": "WEB-311 Dismissed review test",
                        "state": "OPEN",
                        "isDraft": false,
                        "createdAt": "2026-12-20T09:00:00Z",
                        "updatedAt": "2026-12-21T10:00:00Z",
                        "mergedAt": null,
                        "baseRefName": "main",
                        "headRefOid": sha('3'),
                        "mergeable": "MERGEABLE",
                        "mergeStateStatus": "CLEAN",
                        "author": { "__typename": "User", "login": "jonas" },
                        "commits": { "nodes": [{ "commit": { "committedDate": "2026-12-21T09:30:00Z", "statusCheckRollup": { "contexts": { "nodes": [] } } } }] },
                        "reviews": { "pageInfo": { "hasPreviousPage": false }, "nodes": [] },
                        "reviewRequests": { "nodes": [] },
                        "reviewThreads": { "totalCount": 0, "pageInfo": { "hasNextPage": false }, "nodes": [] },
                        "timelineItems": {
                            "nodes": [
                                {
                                    "__typename": "ReviewDismissedEvent",
                                    "id": "ev-dis-1",
                                    "createdAt": "2026-12-21T09:50:00Z",
                                    "previousReviewState": "APPROVED",
                                    "actor": { "login": "jonas\x1b[31m" },
                                    "review": { "author": { "__typename": "User", "login": "Mina\u{202E}" } }
                                },
                                {
                                    "__typename": "ReviewDismissedEvent",
                                    "id": "ev-dis-2",
                                    "createdAt": "2026-12-21T09:55:00Z",
                                    "previousReviewState": "CHANGES_REQUESTED",
                                    "actor": { "login": "jonas" },
                                    "review": { "author": { "__typename": "User", "login": "Aiko" } }
                                }
                            ]
                        }
                    }
                }
            }
        });

        let detail = parse_details_payload(&detail_json, &keys).expect("decode");
        assert_eq!(detail.pull_requests.len(), 1);
        let timeline = &detail.pull_requests[0].timeline;
        assert_eq!(timeline.len(), 2);
        assert_eq!(
            timeline[0].kind,
            PrEventKind::ReviewDismissed {
                reviewer: Some("Mina".to_owned()),
                dismissed_by: Some("jonas".to_owned()),
                previous_verdict: Some(ReviewVerdict::Approved),
            }
        );
        assert_eq!(
            timeline[1].kind,
            PrEventKind::ReviewDismissed {
                reviewer: Some("Aiko".to_owned()),
                dismissed_by: Some("jonas".to_owned()),
                previous_verdict: Some(ReviewVerdict::ChangesRequested),
            }
        );
    }

    #[derive(Debug)]
    struct ScriptedRunner {
        responses: Mutex<std::collections::VecDeque<Result<ProgramOutput, ProgramError>>>,
    }

    impl ScriptedRunner {
        fn new(responses: Vec<Result<ProgramOutput, ProgramError>>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
            }
        }
    }

    impl ProgramRunner for ScriptedRunner {
        fn run<'a>(
            &'a self,
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            Box::pin(async move {
                let mut guard = self.responses.lock().expect("lock");
                guard.pop_front().unwrap_or_else(|| {
                    Err(ProgramError::BinaryNotFound {
                        program: spec.program.clone(),
                    })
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
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<i32, ProgramError>> {
            Box::pin(async move {
                Err(ProgramError::BinaryNotFound {
                    program: spec.program.clone(),
                })
            })
        }
    }

    #[tokio::test]
    async fn gh_cli_reader_fetch_viewer_resolves_login_teams_and_preserves_auth_required() {
        assert!(build_viewer_query().is_ok());
        assert!(build_viewer_teams_query().is_ok());

        let ok_runner = Arc::new(ScriptedRunner::new(vec![
            Ok(ProgramOutput {
                status_code: 0,
                stdout: br#"{"data":{"viewer":{"login":"aiko\u001b[31m"}}}"#.to_vec(),
                stderr: Vec::new(),
            }),
            Ok(ProgramOutput {
                status_code: 0,
                stdout: br#"{"data":{"viewer":{"organizations":{"nodes":[{"teams":{"nodes":[{"slug":"platform"},{"slug":"web"}]}}]}}}}"#.to_vec(),
                stderr: Vec::new(),
            }),
        ]));
        let reader = GhCliReader::new(ok_runner);
        let resp = reader.fetch_viewer().await.expect("fetch viewer");
        assert_eq!(resp.viewer.login, "aiko");
        assert_eq!(
            resp.viewer.teams,
            vec!["platform".to_owned(), "web".to_owned()]
        );
        assert_eq!(resp.cost, 2);

        // Missing read:org scope on teams query falls back gracefully to login-only viewer.
        let fallback_runner = Arc::new(ScriptedRunner::new(vec![
            Ok(ProgramOutput {
                status_code: 0,
                stdout: br#"{"data":{"viewer":{"login":"mina"}}}"#.to_vec(),
                stderr: Vec::new(),
            }),
            Ok(ProgramOutput {
                status_code: 0,
                stdout: br#"{"errors":[{"type":"FORBIDDEN","message":"Resource not accessible by integration"}]}"#.to_vec(),
                stderr: Vec::new(),
            }),
        ]));
        let reader_fallback = GhCliReader::new(fallback_runner);
        let fallback_resp = reader_fallback
            .fetch_viewer()
            .await
            .expect("fallback viewer");
        assert_eq!(fallback_resp.viewer.login, "mina");
        assert_eq!(fallback_resp.viewer.teams, Vec::<String>::new());

        // Unauthenticated gh preserves AuthRequired (exit code 3).
        let auth_runner = Arc::new(ScriptedRunner::new(vec![Ok(ProgramOutput {
            status_code: 1,
            stdout: Vec::new(),
            stderr: b"To get started with GitHub CLI, please run: gh auth login".to_vec(),
        })]));
        let reader_auth = GhCliReader::new(auth_runner);
        let err = reader_auth.fetch_viewer().await.expect_err("auth required");
        assert!(err.is_auth_required());
    }

    #[test]
    fn recent_prs_discovery_query_is_strictly_read_only_and_sanitizes_payload() {
        let query = build_recent_prs_query().expect("read-only recent PRs query");
        assert!(!query.as_str().contains("mutation"));
        assert!(!query.as_str().contains("body"));

        let payload: Value = serde_json::json!({
            "data": {
                "viewer": { "login": "Mina" },
                "rateLimit": { "cost": 1, "remaining": 4990, "resetAt": "2026-12-21T16:00:00Z" },
                "authored": {
                    "nodes": [{
                        "number": 95,
                        "title": "WEB-311 Mark \u{001b}[31mmonths\u{001b}[0m",
                        "author": { "__typename": "User", "login": "Mina" },
                        "repository": { "name": "web-app", "owner": { "login": "acme" } }
                    }]
                },
                "reviewed": {
                    "nodes": [
                        {
                            "number": 95,
                            "title": "WEB-311 Duplicate",
                            "author": { "__typename": "User", "login": "Mina" },
                            "repository": { "name": "web-app", "owner": { "login": "acme" } }
                        },
                        {
                            "number": 118,
                            "title": "API-402 \u{202e}Retry webhook",
                            "author": { "__typename": "User", "login": "Jonas" },
                            "repository": { "name": "api", "owner": { "login": "acme" } }
                        }
                    ]
                },
                "reviewRequested": { "nodes": [] }
            }
        });
        let resp = parse_recent_prs_payload(&payload).expect("parse recent PRs");
        assert_eq!(resp.viewer.login, "Mina");
        assert_eq!(resp.items.len(), 2);
        assert_eq!(resp.items[0].key.slug(), "acme/api#118");
        assert_eq!(resp.items[0].title, "API-402 Retry webhook");
        assert_eq!(resp.items[1].key.slug(), "acme/web-app#95");
        assert_eq!(resp.items[1].title, "WEB-311 Mark months");
    }

    #[test]
    fn backfill_query_is_strictly_read_only_with_zero_comment_bodies_and_parses_direct_requests() {
        let query = build_backfill_query().expect("read-only backfill query");
        assert!(!query.as_str().contains("mutation"));
        assert!(!query.as_str().contains("subscription"));
        assert!(!query.as_str().contains("body"));
        assert!(query.as_str().contains("ReviewRequestedEvent"));

        let payload: Value = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 2, "remaining": 4500, "resetAt": "2026-12-21T16:00:00Z" },
                "authored": {
                    "nodes": [{
                        "number": 95,
                        "title": "WEB-311 \u{001b}[31mBackfilled\u{001b}[0m",
                        "state": "MERGED",
                        "isDraft": false,
                        "createdAt": "2026-12-14T09:00:00Z",
                        "updatedAt": "2026-12-14T15:00:00Z",
                        "mergedAt": "2026-12-14T15:00:00Z",
                        "baseRefName": "main",
                        "headRefOid": "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10",
                        "mergeable": "MERGEABLE",
                        "author": { "__typename": "User", "login": "jonas" },
                        "repository": {
                            "name": "web-app",
                            "owner": { "login": "acme" },
                            "defaultBranchRef": { "name": "main" }
                        },
                        "reviews": { "nodes": [] },
                        "reviewRequests": { "nodes": [] },
                        "timelineItems": {
                            "nodes": [
                                {
                                    "__typename": "ReviewRequestedEvent",
                                    "id": "rr-1",
                                    "createdAt": "2026-12-14T10:00:00Z",
                                    "requestedReviewer": { "__typename": "User", "login": "mina" }
                                },
                                {
                                    "__typename": "MergedEvent",
                                    "id": "m-1",
                                    "createdAt": "2026-12-14T15:00:00Z",
                                    "actor": { "login": "jonas" }
                                }
                            ]
                        }
                    }]
                },
                "reviewed": { "nodes": [] }
            }
        });
        let resp = parse_backfill_payload(&payload, "acme").expect("parse backfill");
        assert_eq!(resp.pull_requests.len(), 1);
        let pr = &resp.pull_requests[0];
        assert_eq!(pr.title, "WEB-311 Backfilled");
        assert!(pr.timeline.iter().any(|ev| matches!(
            &ev.kind,
            PrEventKind::ReviewRequested { target: ReviewTarget::User { login } } if login == "mina"
        )));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn historical_backfill_defers_below_1000_quota_and_respects_budget_and_stores_raw_events()
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("backfill.db"))
            .await
            .expect("open store");
        let now = "2026-12-18T15:00:00Z".parse::<Timestamp>().expect("ts");
        let window_start = "2026-10-26T00:00:00Z".parse::<Timestamp>().expect("ts");
        let clock = FakeClock::new(now);
        let reader = FixtureReader::new(Viewer::new("jonas"));
        let mut hist_pr = sample_pr_for_backfill("acme/web-app#95", now);
        hist_pr.state = PrLifecycleState::Merged;
        hist_pr.merged_at = Some(now);
        hist_pr.timeline.push(PrEvent {
            id: "bf-merge-1".to_owned(),
            at: now,
            kind: PrEventKind::Merged {
                by: Some("jonas".to_owned()),
            },
        });
        reader.set_backfill_prs("acme", vec![hist_pr]);

        // 1. Remaining quota < 1,000 -> defers immediately with ZERO GitHub calls.
        store
            .save_refresh_metadata(RefreshMetadata {
                rate_limit_remaining: Some(999),
                ..RefreshMetadata::default()
            })
            .await
            .expect("save low quota");
        let low = run_historical_backfill(
            &reader,
            &store,
            &clock,
            &["acme".to_owned()],
            window_start,
            &TimeZone::UTC,
        )
        .await
        .expect("low quota defer");
        assert_eq!(low, BackfillOutcome::DeferredLowQuota { remaining: 999 });
        assert_eq!(reader.backfill_calls(), 0);

        // 2. Sufficient quota -> executes budgeted backfill, stores raw past_prs + stories + past.
        store
            .save_refresh_metadata(RefreshMetadata {
                rate_limit_remaining: Some(4_500),
                ..RefreshMetadata::default()
            })
            .await
            .expect("save healthy quota");
        let ok = run_historical_backfill(
            &reader,
            &store,
            &clock,
            &["acme".to_owned()],
            window_start,
            &TimeZone::UTC,
        )
        .await
        .expect("backfill succeeds");
        assert!(matches!(
            ok,
            BackfillOutcome::Completed {
                prs_stored: 1,
                events_stored: 1,
                ..
            }
        ));
        assert_eq!(reader.backfill_calls(), 1);
        assert_eq!(store.load_past_prs().await.expect("past_prs").len(), 1);
        assert_eq!(
            store
                .load_all_story_events()
                .await
                .expect("stories")
                .values()
                .map(Vec::len)
                .sum::<usize>(),
            1
        );
        assert!(
            store
                .load_backfill_watermark("acme".to_owned())
                .await
                .expect("wm")
                .is_some()
        );

        // 3. Re-running for the same window is AlreadyCurrent with zero extra GitHub calls.
        let again = run_historical_backfill(
            &reader,
            &store,
            &clock,
            &["acme".to_owned()],
            window_start,
            &TimeZone::UTC,
        )
        .await
        .expect("already current");
        assert_eq!(again, BackfillOutcome::AlreadyCurrent);
        assert_eq!(reader.backfill_calls(), 1);

        // 4. When rolling GraphQL budget >= 400 pts/hr, backfill yields cleanly without calling GitHub.
        let earlier_window = "2026-09-01T00:00:00Z".parse::<Timestamp>().expect("ts");
        let _ = store
            .reserve_graphql_points(now, 400, false, false)
            .await
            .expect("saturate budget");
        let deferred = run_historical_backfill(
            &reader,
            &store,
            &clock,
            &["acme".to_owned()],
            earlier_window,
            &TimeZone::UTC,
        )
        .await
        .expect("budget defer");
        assert!(matches!(deferred, BackfillOutcome::DeferredByBudget { .. }));
        assert_eq!(reader.backfill_calls(), 1);
    }

    fn sample_pr_for_backfill(slug: &str, now: Timestamp) -> PullRequest {
        PullRequest {
            key: PrKey::parse(slug).expect("key"),
            title: "WEB-311 Backfill sample".to_owned(),
            author: "jonas".to_owned(),
            author_is_bot: false,
            overview_viewer_involved: false,
            detail_loaded: true,
            state: PrLifecycleState::Open,
            created_at: now,
            updated_at: now,
            ready_at: Some(now),
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
            head_pushed_at: Some(now),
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
        }
    }

    #[derive(Debug)]
    struct RecordingScriptedRunner {
        specs: Mutex<Vec<ProgramSpec>>,
        responses: Mutex<VecDeque<Result<ProgramOutput, ProgramError>>>,
    }

    impl RecordingScriptedRunner {
        fn new(responses: Vec<Result<ProgramOutput, ProgramError>>) -> Self {
            Self {
                specs: Mutex::new(Vec::new()),
                responses: Mutex::new(responses.into()),
            }
        }

        fn specs(&self) -> Vec<ProgramSpec> {
            self.specs.lock().expect("specs lock").clone()
        }
    }

    impl ProgramRunner for RecordingScriptedRunner {
        fn run<'a>(
            &'a self,
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            Box::pin(async move {
                self.specs.lock().expect("specs lock").push(spec.clone());
                let mut guard = self.responses.lock().expect("responses lock");
                guard.pop_front().unwrap_or_else(|| {
                    Err(ProgramError::BinaryNotFound {
                        program: spec.program.clone(),
                    })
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
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<i32, ProgramError>> {
            Box::pin(async move {
                Err(ProgramError::BinaryNotFound {
                    program: spec.program.clone(),
                })
            })
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn backfill_paginates_all_search_pages_and_per_pr_reviews_and_timeline_via_gh_cli_reader()
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("backfill-paginated.db"))
            .await
            .expect("open store");
        let now = "2026-12-18T15:00:00Z".parse::<Timestamp>().expect("ts");
        let window_start = "2026-10-26T00:00:00Z".parse::<Timestamp>().expect("ts");
        let clock = FakeClock::new(now);

        // Search page 1: authored hasNextPage=true (`cur-a1`), reviewed hasNextPage=false;
        // PR #95 has truncated reviews (`cur-r1`) AND truncated timeline (`cur-t1`).
        let search_page_1 = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 2, "remaining": 4800, "resetAt": "2026-12-18T16:00:00Z" },
                "authored": {
                    "pageInfo": { "hasNextPage": true, "endCursor": "cur-a1" },
                    "nodes": [{
                        "number": 95,
                        "title": "WEB-311 Page 1 PR",
                        "state": "MERGED",
                        "isDraft": false,
                        "createdAt": "2026-12-14T08:00:00Z",
                        "updatedAt": "2026-12-14T16:00:00Z",
                        "mergedAt": "2026-12-14T16:00:00Z",
                        "baseRefName": "main",
                        "headRefOid": sha('1'),
                        "mergeable": "MERGEABLE",
                        "author": { "__typename": "User", "login": "jonas" },
                        "repository": {
                            "name": "web-app",
                            "owner": { "login": "acme" },
                            "defaultBranchRef": { "name": "main" }
                        },
                        "reviews": {
                            "pageInfo": { "hasNextPage": true, "endCursor": "cur-r1" },
                            "nodes": [{
                                "state": "CHANGES_REQUESTED",
                                "submittedAt": "2026-12-14T10:00:00Z",
                                "author": { "__typename": "User", "login": "mina" },
                                "commit": { "oid": sha('1') }
                            }]
                        },
                        "reviewRequests": { "nodes": [] },
                        "timelineItems": {
                            "pageInfo": { "hasNextPage": true, "endCursor": "cur-t1" },
                            "nodes": [{
                                "__typename": "PullRequestCommit",
                                "id": "ev-c1",
                                "commit": {
                                    "oid": sha('1'),
                                    "committedDate": "2026-12-14T08:30:00Z",
                                    "author": { "user": { "login": "jonas" }, "name": "Jonas" }
                                }
                            }]
                        }
                    }]
                },
                "reviewed": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": []
                }
            }
        });

        // Search page 2 (authored only, after `cur-a1`): returns PR #96 with complete connections.
        let search_page_2 = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 1, "remaining": 4799, "resetAt": "2026-12-18T16:00:00Z" },
                "authored": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "number": 96,
                        "title": "WEB-312 Page 2 PR",
                        "state": "MERGED",
                        "isDraft": false,
                        "createdAt": "2026-12-15T09:00:00Z",
                        "updatedAt": "2026-12-15T12:00:00Z",
                        "mergedAt": "2026-12-15T12:00:00Z",
                        "baseRefName": "main",
                        "headRefOid": sha('2'),
                        "mergeable": "MERGEABLE",
                        "author": { "__typename": "User", "login": "jonas" },
                        "repository": {
                            "name": "web-app",
                            "owner": { "login": "acme" },
                            "defaultBranchRef": { "name": "main" }
                        },
                        "reviews": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": []
                        },
                        "reviewRequests": { "nodes": [] },
                        "timelineItems": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": [{
                                "__typename": "MergedEvent",
                                "id": "ev-96-m",
                                "createdAt": "2026-12-15T12:00:00Z",
                                "actor": { "login": "jonas" }
                            }]
                        }
                    }]
                }
            }
        });

        // PR #95 history page 2: reviews completes (`hasNextPage: false`), timeline continues (`cur-t2`).
        let pr95_hist_1 = serde_json::json!({
            "data": {
                "rateLimit": { "cost": 1, "remaining": 4798, "resetAt": "2026-12-18T16:00:00Z" },
                "repository": {
                    "pullRequest": {
                        "reviews": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": [{
                                "state": "APPROVED",
                                "submittedAt": "2026-12-14T15:00:00Z",
                                "author": { "__typename": "User", "login": "aiko" },
                                "commit": { "oid": sha('1') }
                            }]
                        },
                        "timelineItems": {
                            "pageInfo": { "hasNextPage": true, "endCursor": "cur-t2" },
                            "nodes": [{
                                "__typename": "ReadyForReviewEvent",
                                "id": "ev-ready",
                                "createdAt": "2026-12-14T09:15:00Z"
                            }]
                        }
                    }
                }
            }
        });

        // PR #95 history page 3: timeline completes (`hasNextPage: false`).
        let pr95_hist_2 = serde_json::json!({
            "data": {
                "rateLimit": { "cost": 1, "remaining": 4797, "resetAt": "2026-12-18T16:00:00Z" },
                "repository": {
                    "pullRequest": {
                        "timelineItems": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": [{
                                "__typename": "MergedEvent",
                                "id": "ev-95-m",
                                "createdAt": "2026-12-14T16:00:00Z",
                                "actor": { "login": "jonas" }
                            }]
                        }
                    }
                }
            }
        });

        let ok_json = |v: Value| {
            Ok(ProgramOutput {
                status_code: 0,
                stdout: serde_json::to_vec(&v).expect("json"),
                stderr: Vec::new(),
            })
        };
        let runner = Arc::new(RecordingScriptedRunner::new(vec![
            ok_json(search_page_1),
            ok_json(search_page_2),
            ok_json(pr95_hist_1),
            ok_json(pr95_hist_2),
        ]));
        let reader = GhCliReader::new(runner.clone());

        let outcome = run_historical_backfill(
            &reader,
            &store,
            &clock,
            &["acme".to_owned()],
            window_start,
            &TimeZone::UTC,
        )
        .await
        .expect("paginated backfill succeeds");

        assert!(matches!(
            outcome,
            BackfillOutcome::Completed {
                prs_stored: 2,
                events_stored: 4,
                ..
            }
        ));

        // Verify all 4 GraphQL calls passed expected cursors and zero comment bodies / mutations.
        let specs = runner.specs();
        assert_eq!(specs.len(), 4);
        for spec in &specs {
            let q = spec
                .args
                .iter()
                .find(|a| a.starts_with("query="))
                .expect("query arg");
            assert!(!q.contains("mutation"));
            assert!(!q.contains("body"));
        }
        assert!(specs[1].args.iter().any(|a| a == "authoredAfter=cur-a1"));
        assert!(
            !specs[1]
                .args
                .iter()
                .any(|a| a.starts_with("reviewedQuery="))
        );
        assert!(specs[2].args.iter().any(|a| a == "reviewsAfter=cur-r1"));
        assert!(specs[2].args.iter().any(|a| a == "timelineAfter=cur-t1"));
        assert!(!specs[3].args.iter().any(|a| a.starts_with("reviewsAfter=")));
        assert!(specs[3].args.iter().any(|a| a == "timelineAfter=cur-t2"));

        // Verify complete merged reviews, timeline, recomputed ready_at, and watermark!
        let past_prs = store.load_past_prs().await.expect("past prs");
        assert_eq!(past_prs.len(), 2);
        let pr95 = past_prs
            .iter()
            .find(|p| p.key.slug() == "acme/web-app#95")
            .expect("pr95");
        assert_eq!(pr95.reviews.len(), 2);
        assert_eq!(pr95.timeline.len(), 3);
        assert_eq!(
            pr95.ready_at,
            Some("2026-12-14T09:15:00Z".parse::<Timestamp>().expect("ready"))
        );
        assert!(
            store
                .load_backfill_watermark("acme".to_owned())
                .await
                .expect("wm")
                .is_some()
        );
        // Rolling budget reconciled to actual costs: 2 + 1 + 1 + 1 = 5.
        assert_eq!(store.graphql_budget_used(now).await.expect("budget"), 5);
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn backfill_mid_pagination_interruption_never_advances_watermark() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("backfill-interrupt.db"))
            .await
            .expect("open store");
        let now = "2026-12-18T15:00:00Z".parse::<Timestamp>().expect("ts");
        let window_start = "2026-10-26T00:00:00Z".parse::<Timestamp>().expect("ts");
        let clock = FakeClock::new(now);

        // Case A: Search page 1 returns `hasNextPage: true` AND remaining quota drops to 950 ->
        // must stop with DeferredLowQuota and NEVER advance watermark!
        let reader_low = FixtureReader::new(Viewer::new("jonas"));
        let pr95 = sample_pr_for_backfill("acme/web-app#95", now);
        reader_low.set_backfill_pages(
            "acme",
            vec![BackfillResponse {
                viewer: Viewer::new("jonas"),
                pull_requests: vec![pr95.clone()],
                authored_page: PageCursor {
                    has_next_page: true,
                    end_cursor: Some("cur-p2".to_owned()),
                },
                reviewed_page: PageCursor::default(),
                pr_cursors: BTreeMap::new(),
                rate_limit: RateLimitInfo {
                    cost: 2,
                    remaining: 950,
                    reset_at: None,
                },
            }],
        );

        let low_out = run_historical_backfill(
            &reader_low,
            &store,
            &clock,
            &["acme".to_owned()],
            window_start,
            &TimeZone::UTC,
        )
        .await
        .expect("low quota mid-pagination");
        assert_eq!(
            low_out,
            BackfillOutcome::DeferredLowQuota { remaining: 950 }
        );
        assert_eq!(reader_low.backfill_calls(), 1);
        assert!(
            store
                .load_backfill_watermark("acme".to_owned())
                .await
                .expect("wm check")
                .is_none(),
            "watermark must NOT advance when search pagination stopped early on low quota"
        );

        // Case B: Search finishes, PR #95 has truncated timeline, and rolling budget hits 400
        // before PR history page 2 -> DeferredByBudget and watermark still NOT advanced!
        store
            .save_refresh_metadata(RefreshMetadata {
                rate_limit_remaining: Some(4_500),
                ..RefreshMetadata::default()
            })
            .await
            .expect("restore healthy quota");
        // Bring rolling spend to 398 so search page (cost 2) fits (398+2=400), then PR history
        // page hits the 400-point stale/background pause threshold!
        let already = store.graphql_budget_used(now).await.expect("used");
        let _ = store
            .reserve_graphql_points(now, 398u32.saturating_sub(already), false, false)
            .await
            .expect("fill rolling budget");

        let reader_budget = FixtureReader::new(Viewer::new("jonas"));
        let mut pr_cursors = BTreeMap::new();
        pr_cursors.insert(
            pr95.key.clone(),
            PrHistoryCursors {
                reviews: PageCursor::default(),
                timeline: PageCursor {
                    has_next_page: true,
                    end_cursor: Some("tl-cur-1".to_owned()),
                },
                ..PrHistoryCursors::default()
            },
        );
        reader_budget.set_backfill_pages(
            "acme",
            vec![BackfillResponse {
                viewer: Viewer::new("jonas"),
                pull_requests: vec![pr95.clone()],
                authored_page: PageCursor::default(),
                reviewed_page: PageCursor::default(),
                pr_cursors,
                rate_limit: RateLimitInfo {
                    cost: 2,
                    remaining: 4_498,
                    reset_at: None,
                },
            }],
        );

        let budget_out = run_historical_backfill(
            &reader_budget,
            &store,
            &clock,
            &["acme".to_owned()],
            window_start,
            &TimeZone::UTC,
        )
        .await
        .expect("budget defer mid-pr-history");
        assert!(matches!(
            budget_out,
            BackfillOutcome::DeferredByBudget { .. }
        ));
        assert_eq!(reader_budget.backfill_pr_history_calls(), 0);
        assert!(
            store
                .load_backfill_watermark("acme".to_owned())
                .await
                .expect("wm check after budget")
                .is_none(),
            "watermark must NOT advance when PR timeline pagination was deferred by budget"
        );
    }

    #[derive(Debug)]
    struct FailingBackfillReader {
        mode: Mutex<u8>,
    }

    impl GitHubReader for FailingBackfillReader {
        fn fetch_viewer(&self) -> BoxFuture<'_, Result<ViewerResponse, GitHubError>> {
            Box::pin(async { Err(GitHubError::Offline("unused".to_owned())) })
        }
        fn fetch_overview<'a>(
            &'a self,
            _owners: &'a [String],
            _update_bots: &'a [String],
            _configured_repos: &'a [String],
            _maintainer_repos: &'a [String],
        ) -> BoxFuture<'a, Result<OverviewResponse, GitHubError>> {
            Box::pin(async { Err(GitHubError::Offline("unused".to_owned())) })
        }
        fn fetch_details_batch<'a>(
            &'a self,
            _keys: &'a [PrKey],
        ) -> BoxFuture<'a, Result<DetailResponse, GitHubError>> {
            Box::pin(async { Err(GitHubError::Offline("unused".to_owned())) })
        }
        fn fetch_backfill_prs_page<'a>(
            &'a self,
            _owner: &'a str,
            _since_date: &'a str,
            _page: &'a BackfillSearchPageRequest,
        ) -> BoxFuture<'a, Result<BackfillResponse, GitHubError>> {
            let mode = *self.mode.lock().expect("mode lock");
            Box::pin(async move {
                match mode {
                    0 => Err(GitHubError::Program(ProgramError::TimedOut {
                        program: "gh".to_owned(),
                        timeout: Duration::from_secs(30),
                    })),
                    1 => Err(GitHubError::AuthRequired(
                        "gh auth login required".to_owned(),
                    )),
                    2 => Err(GitHubError::Offline("connection reset by peer".to_owned())),
                    3 => Err(GitHubError::Program(ProgramError::Cancelled {
                        program: "gh".to_owned(),
                    })),
                    4 => Err(GitHubError::Program(ProgramError::BinaryNotFound {
                        program: "gh".to_owned(),
                    })),
                    _ => Err(GitHubError::QueryRejected(
                        ReadOnlyQueryError::MutationForbidden,
                    )),
                }
            })
        }
        fn detect_event_stream_support(&self) -> BoxFuture<'_, EventStreamSupport> {
            Box::pin(async {
                EventStreamSupport::PollingFallback {
                    interval: WATCH_POLL_FALLBACK_CADENCE,
                }
            })
        }
    }

    #[tokio::test]
    async fn backfill_budget_retains_points_on_ambiguous_errors_and_refunds_pre_transmission() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("backfill-ledger.db"))
            .await
            .expect("open store");
        let now = "2026-12-18T15:00:00Z".parse::<Timestamp>().expect("ts");
        let window_start = "2026-10-26T00:00:00Z".parse::<Timestamp>().expect("ts");
        let clock = FakeClock::new(now);
        let reader = FailingBackfillReader {
            mode: Mutex::new(0),
        };

        // 0: Timeout, 1: AuthRequired, 2: Offline reset, 3: Cancelled -> ALL MUST RETAIN reserved points!
        let mut expected_used = 0u32;
        for (mode, label) in [
            (0u8, "timeout"),
            (1, "auth required"),
            (2, "offline connection reset"),
            (3, "cancelled"),
        ] {
            *reader.mode.lock().expect("mode lock") = mode;
            let err = run_historical_backfill(
                &reader,
                &store,
                &clock,
                &["acme".to_owned()],
                window_start,
                &TimeZone::UTC,
            )
            .await
            .expect_err("expected failure");
            assert!(
                !err.is_pre_network_failure(),
                "{label} must not be classified as pre-transmission"
            );
            expected_used += ESTIMATED_BACKFILL_COST;
            assert_eq!(
                store.graphql_budget_used(now).await.expect("budget"),
                expected_used,
                "{label} must retain reserved GraphQL points in the shared SQLite ledger"
            );
        }

        // 4: BinaryNotFound, 5: ReadOnlyQueryError -> provably pre-transmission -> REFUND to 0!
        for (mode, label) in [(4u8, "binary not found"), (5, "read-only rejection")] {
            *reader.mode.lock().expect("mode lock") = mode;
            let err = run_historical_backfill(
                &reader,
                &store,
                &clock,
                &["acme".to_owned()],
                window_start,
                &TimeZone::UTC,
            )
            .await
            .expect_err("expected pre-transmission failure");
            assert!(
                err.is_pre_network_failure(),
                "{label} must be classified as pre-transmission"
            );
            assert_eq!(
                store.graphql_budget_used(now).await.expect("budget"),
                expected_used,
                "{label} must refund its reserved points cleanly to 0"
            );
        }

        // Watermark MUST remain unset after every error!
        assert!(
            store
                .load_backfill_watermark("acme".to_owned())
                .await
                .expect("wm")
                .is_none()
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn backfill_fails_closed_without_advancing_watermark_on_null_pr_missing_connection_or_stalled_cursor()
     {
        let now = "2026-12-18T15:00:00Z".parse::<Timestamp>().expect("ts");
        let window_start = "2026-10-26T00:00:00Z".parse::<Timestamp>().expect("ts");
        let clock = FakeClock::new(now);

        let truncated_search_page = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 2, "remaining": 4800, "resetAt": "2026-12-18T16:00:00Z" },
                "authored": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "number": 95,
                        "title": "WEB-311 Truncated PR",
                        "state": "MERGED",
                        "isDraft": false,
                        "createdAt": "2026-12-14T08:00:00Z",
                        "updatedAt": "2026-12-14T16:00:00Z",
                        "mergedAt": "2026-12-14T16:00:00Z",
                        "baseRefName": "main",
                        "headRefOid": sha('1'),
                        "mergeable": "MERGEABLE",
                        "author": { "__typename": "User", "login": "jonas" },
                        "repository": {
                            "name": "web-app",
                            "owner": { "login": "acme" },
                            "defaultBranchRef": { "name": "main" }
                        },
                        "reviews": {
                            "pageInfo": { "hasNextPage": true, "endCursor": "cur-r1" },
                            "nodes": []
                        },
                        "reviewRequests": { "nodes": [] },
                        "timelineItems": {
                            "pageInfo": { "hasNextPage": true, "endCursor": "cur-t1" },
                            "nodes": []
                        }
                    }]
                },
                "reviewed": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": []
                }
            }
        });

        let ok_json = |v: &Value| {
            Ok(ProgramOutput {
                status_code: 0,
                stdout: serde_json::to_vec(v).expect("json"),
                stderr: Vec::new(),
            })
        };

        // Probe 1: Truncated PR followed by `pullRequest: null`.
        // Probe 2: Truncated PR followed by omitted `timelineItems` connection when requested.
        // Probe 3: Truncated PR followed by `hasNextPage: true` with null `endCursor`.
        // Probe 4: Truncated PR followed by `hasNextPage: true` with non-advancing `endCursor`.
        let failure_cases: [(&str, Value); 4] = [
            (
                "pullRequest null",
                serde_json::json!({
                    "data": {
                        "rateLimit": { "cost": 1, "remaining": 4799, "resetAt": "2026-12-18T16:00:00Z" },
                        "repository": { "pullRequest": null }
                    }
                }),
            ),
            (
                "omitted requested timelineItems connection",
                serde_json::json!({
                    "data": {
                        "rateLimit": { "cost": 1, "remaining": 4799, "resetAt": "2026-12-18T16:00:00Z" },
                        "repository": {
                            "pullRequest": {
                                "reviews": {
                                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                                    "nodes": []
                                }
                            }
                        }
                    }
                }),
            ),
            (
                "hasNextPage true with null endCursor",
                serde_json::json!({
                    "data": {
                        "rateLimit": { "cost": 1, "remaining": 4799, "resetAt": "2026-12-18T16:00:00Z" },
                        "repository": {
                            "pullRequest": {
                                "reviews": {
                                    "pageInfo": { "hasNextPage": true, "endCursor": null },
                                    "nodes": []
                                },
                                "timelineItems": {
                                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                                    "nodes": []
                                }
                            }
                        }
                    }
                }),
            ),
            (
                "hasNextPage true with non-advancing cursor",
                serde_json::json!({
                    "data": {
                        "rateLimit": { "cost": 1, "remaining": 4799, "resetAt": "2026-12-18T16:00:00Z" },
                        "repository": {
                            "pullRequest": {
                                "reviews": {
                                    "pageInfo": { "hasNextPage": true, "endCursor": "cur-r1" },
                                    "nodes": []
                                },
                                "timelineItems": {
                                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                                    "nodes": []
                                }
                            }
                        }
                    }
                }),
            ),
        ];

        for (label, bad_hist_page) in failure_cases {
            let dir = tempfile::tempdir().expect("tempdir");
            let store = SqliteStore::open(dir.path().join("fail-closed.db"))
                .await
                .expect("open store");
            let runner = Arc::new(RecordingScriptedRunner::new(vec![
                ok_json(&truncated_search_page),
                ok_json(&bad_hist_page),
            ]));
            let reader = GhCliReader::new(runner);

            let err = run_historical_backfill(
                &reader,
                &store,
                &clock,
                &["acme".to_owned()],
                window_start,
                &TimeZone::UTC,
            )
            .await
            .expect_err("incomplete history response must fail closed");
            assert!(
                matches!(err, GitHubError::Decode(_)),
                "{label}: expected Decode error, got {err:?}"
            );
            assert!(
                store
                    .load_backfill_watermark("acme".to_owned())
                    .await
                    .expect("wm check")
                    .is_none(),
                "{label}: watermark MUST NOT advance on incomplete backfill"
            );
            assert!(
                store.load_past_prs().await.expect("past_prs").is_empty(),
                "{label}: truncated PR must not be persisted as complete"
            );
        }

        // Probe 5: Search connection returns `hasNextPage: true` with non-advancing cursor.
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("stalled-search.db"))
            .await
            .expect("open store");
        let stalled_p1 = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 1, "remaining": 4800, "resetAt": "2026-12-18T16:00:00Z" },
                "authored": {
                    "pageInfo": { "hasNextPage": true, "endCursor": "cur-a1" },
                    "nodes": []
                },
                "reviewed": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": []
                }
            }
        });
        let stalled_p2 = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 1, "remaining": 4799, "resetAt": "2026-12-18T16:00:00Z" },
                "authored": {
                    "pageInfo": { "hasNextPage": true, "endCursor": "cur-a1" },
                    "nodes": []
                }
            }
        });
        let runner = Arc::new(RecordingScriptedRunner::new(vec![
            ok_json(&stalled_p1),
            ok_json(&stalled_p2),
        ]));
        let reader = GhCliReader::new(runner);
        let err = run_historical_backfill(
            &reader,
            &store,
            &clock,
            &["acme".to_owned()],
            window_start,
            &TimeZone::UTC,
        )
        .await
        .expect_err("stalled search cursor must fail closed");
        assert!(matches!(err, GitHubError::Decode(_)));
        assert!(
            store
                .load_backfill_watermark("acme".to_owned())
                .await
                .expect("wm check")
                .is_none()
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn backfill_duplicate_pr_merge_preserves_later_and_diverging_pagination_cursors() {
        let now = "2026-12-18T15:00:00Z".parse::<Timestamp>().expect("ts");
        let window_start = "2026-10-26T00:00:00Z".parse::<Timestamp>().expect("ts");
        let clock = FakeClock::new(now);

        let ok_json = |v: &Value| {
            Ok(ProgramOutput {
                status_code: 0,
                stdout: serde_json::to_vec(v).expect("json"),
                stderr: Vec::new(),
            })
        };

        // Case A: Same PR #95 appears in BOTH `authored` (no cursors) AND `reviewed` (advertises
        // truncated `reviews` + `timelineItems`) on the same search page -> MUST execute follow-up
        // history pagination requests and persist all 4 events cleanly!
        let dir_a = tempfile::tempdir().expect("tempdir");
        let store_a = SqliteStore::open(dir_a.path().join("dup-same-page.db"))
            .await
            .expect("open store");
        let page_same = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 2, "remaining": 4800, "resetAt": "2026-12-18T16:00:00Z" },
                "authored": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "number": 95,
                        "title": "WEB-311 Duplicate PR",
                        "state": "MERGED",
                        "isDraft": false,
                        "createdAt": "2026-12-14T08:00:00Z",
                        "updatedAt": "2026-12-14T16:00:00Z",
                        "mergedAt": "2026-12-14T16:00:00Z",
                        "baseRefName": "main",
                        "headRefOid": sha('1'),
                        "mergeable": "MERGEABLE",
                        "author": { "__typename": "User", "login": "jonas" },
                        "repository": {
                            "name": "web-app",
                            "owner": { "login": "acme" },
                            "defaultBranchRef": { "name": "main" }
                        },
                        "reviews": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": [{
                                "state": "COMMENTED",
                                "submittedAt": "2026-12-14T09:00:00Z",
                                "author": { "__typename": "User", "login": "mina" },
                                "commit": { "oid": sha('1') }
                            }]
                        },
                        "reviewRequests": { "nodes": [] },
                        "timelineItems": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": [{
                                "__typename": "PullRequestCommit",
                                "id": "ev-1",
                                "commit": {
                                    "oid": sha('1'),
                                    "committedDate": "2026-12-14T08:30:00Z",
                                    "author": { "user": { "login": "jonas" }, "name": "Jonas" }
                                }
                            }]
                        }
                    }]
                },
                "reviewed": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "number": 95,
                        "title": "WEB-311 Duplicate PR",
                        "state": "MERGED",
                        "isDraft": false,
                        "createdAt": "2026-12-14T08:00:00Z",
                        "updatedAt": "2026-12-14T16:00:00Z",
                        "mergedAt": "2026-12-14T16:00:00Z",
                        "baseRefName": "main",
                        "headRefOid": sha('1'),
                        "mergeable": "MERGEABLE",
                        "author": { "__typename": "User", "login": "jonas" },
                        "repository": {
                            "name": "web-app",
                            "owner": { "login": "acme" },
                            "defaultBranchRef": { "name": "main" }
                        },
                        "reviews": {
                            "pageInfo": { "hasNextPage": true, "endCursor": "cur-r1" },
                            "nodes": [{
                                "state": "COMMENTED",
                                "submittedAt": "2026-12-14T09:00:00Z",
                                "author": { "__typename": "User", "login": "mina" },
                                "commit": { "oid": sha('1') }
                            }]
                        },
                        "reviewRequests": { "nodes": [] },
                        "timelineItems": {
                            "pageInfo": { "hasNextPage": true, "endCursor": "cur-t1" },
                            "nodes": [{
                                "__typename": "ReadyForReviewEvent",
                                "id": "ev-2",
                                "createdAt": "2026-12-14T09:15:00Z"
                            }]
                        }
                    }]
                }
            }
        });
        let hist_1 = serde_json::json!({
            "data": {
                "rateLimit": { "cost": 1, "remaining": 4798, "resetAt": "2026-12-18T16:00:00Z" },
                "repository": {
                    "pullRequest": {
                        "reviews": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": [{
                                "state": "APPROVED",
                                "submittedAt": "2026-12-14T14:00:00Z",
                                "author": { "__typename": "User", "login": "aiko" },
                                "commit": { "oid": sha('1') }
                            }]
                        },
                        "timelineItems": {
                            "pageInfo": { "hasNextPage": true, "endCursor": "cur-t2" },
                            "nodes": [{
                                "__typename": "ReviewRequestedEvent",
                                "id": "ev-3",
                                "createdAt": "2026-12-14T10:00:00Z",
                                "requestedReviewer": { "__typename": "User", "login": "aiko" }
                            }]
                        }
                    }
                }
            }
        });
        let hist_2 = serde_json::json!({
            "data": {
                "rateLimit": { "cost": 1, "remaining": 4797, "resetAt": "2026-12-18T16:00:00Z" },
                "repository": {
                    "pullRequest": {
                        "timelineItems": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": [{
                                "__typename": "MergedEvent",
                                "id": "ev-4",
                                "createdAt": "2026-12-14T16:00:00Z",
                                "actor": { "login": "jonas" }
                            }]
                        }
                    }
                }
            }
        });
        let runner_a = Arc::new(RecordingScriptedRunner::new(vec![
            ok_json(&page_same),
            ok_json(&hist_1),
            ok_json(&hist_2),
        ]));
        let reader_a = GhCliReader::new(runner_a.clone());
        let out_a = run_historical_backfill(
            &reader_a,
            &store_a,
            &clock,
            &["acme".to_owned()],
            window_start,
            &TimeZone::UTC,
        )
        .await
        .expect("duplicate same-page backfill succeeds");
        assert!(matches!(
            out_a,
            BackfillOutcome::Completed {
                prs_stored: 1,
                events_stored: 4,
                ..
            }
        ));
        assert_eq!(runner_a.specs().len(), 3);
        let prs_a = store_a.load_past_prs().await.expect("past_prs");
        assert_eq!(prs_a[0].reviews.len(), 2);
        assert_eq!(prs_a[0].timeline.len(), 4);

        // Case B: Same PR #95 appears on Search Page 1 (with `hasNextPage: false`) AND AGAIN on
        // Search Page 2 (advertising `reviews: cur-r2` + `timelineItems: cur-t1`) -> MUST execute
        // all 4 requests (2 search pages + 2 history pages) and persist all 4 expected events!
        let dir_b = tempfile::tempdir().expect("tempdir");
        let store_b = SqliteStore::open(dir_b.path().join("dup-cross-page.db"))
            .await
            .expect("open store");
        let search_p1 = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 1, "remaining": 4800, "resetAt": "2026-12-18T16:00:00Z" },
                "authored": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "number": 95,
                        "title": "WEB-311 Cross-Page PR",
                        "state": "MERGED",
                        "isDraft": false,
                        "createdAt": "2026-12-14T08:00:00Z",
                        "updatedAt": "2026-12-14T16:00:00Z",
                        "mergedAt": "2026-12-14T16:00:00Z",
                        "baseRefName": "main",
                        "headRefOid": sha('1'),
                        "mergeable": "MERGEABLE",
                        "author": { "__typename": "User", "login": "jonas" },
                        "repository": {
                            "name": "web-app",
                            "owner": { "login": "acme" },
                            "defaultBranchRef": { "name": "main" }
                        },
                        "reviews": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": []
                        },
                        "reviewRequests": { "nodes": [] },
                        "timelineItems": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": [{
                                "__typename": "PullRequestCommit",
                                "id": "ev-b1",
                                "commit": {
                                    "oid": sha('1'),
                                    "committedDate": "2026-12-14T08:30:00Z",
                                    "author": { "user": { "login": "jonas" }, "name": "Jonas" }
                                }
                            }]
                        }
                    }]
                },
                "reviewed": {
                    "pageInfo": { "hasNextPage": true, "endCursor": "cur-rev-p2" },
                    "nodes": []
                }
            }
        });
        let search_p2 = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 1, "remaining": 4799, "resetAt": "2026-12-18T16:00:00Z" },
                "reviewed": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "number": 95,
                        "title": "WEB-311 Cross-Page PR",
                        "state": "MERGED",
                        "isDraft": false,
                        "createdAt": "2026-12-14T08:00:00Z",
                        "updatedAt": "2026-12-14T16:00:00Z",
                        "mergedAt": "2026-12-14T16:00:00Z",
                        "baseRefName": "main",
                        "headRefOid": sha('1'),
                        "mergeable": "MERGEABLE",
                        "author": { "__typename": "User", "login": "jonas" },
                        "repository": {
                            "name": "web-app",
                            "owner": { "login": "acme" },
                            "defaultBranchRef": { "name": "main" }
                        },
                        "reviews": {
                            "pageInfo": { "hasNextPage": true, "endCursor": "cur-r2" },
                            "nodes": []
                        },
                        "reviewRequests": { "nodes": [] },
                        "timelineItems": {
                            "pageInfo": { "hasNextPage": true, "endCursor": "cur-t1" },
                            "nodes": [{
                                "__typename": "ReadyForReviewEvent",
                                "id": "ev-b2",
                                "createdAt": "2026-12-14T09:15:00Z"
                            }]
                        }
                    }]
                }
            }
        });
        let runner_b = Arc::new(RecordingScriptedRunner::new(vec![
            ok_json(&search_p1),
            ok_json(&search_p2),
            ok_json(&hist_1),
            ok_json(&hist_2),
        ]));
        let reader_b = GhCliReader::new(runner_b.clone());
        let out_b = run_historical_backfill(
            &reader_b,
            &store_b,
            &clock,
            &["acme".to_owned()],
            window_start,
            &TimeZone::UTC,
        )
        .await
        .expect("duplicate cross-page backfill succeeds");
        assert!(matches!(
            out_b,
            BackfillOutcome::Completed {
                prs_stored: 1,
                events_stored: 4,
                ..
            }
        ));
        assert_eq!(
            runner_b.specs().len(),
            4,
            "all 4 requests (2 search + 2 history) must execute"
        );
        let prs_b = store_b.load_past_prs().await.expect("past_prs");
        assert_eq!(prs_b[0].reviews.len(), 1);
        assert_eq!(prs_b[0].timeline.len(), 4);
        assert!(
            store_b
                .load_backfill_watermark("acme".to_owned())
                .await
                .expect("wm")
                .is_some()
        );

        // Case C: Duplicate PR in `authored` + `reviewed` advertises TWO DIFFERENT non-empty
        // cursors (`cur-r-a` vs `cur-r-b`) -> BOTH chains are drained without dropping either!
        let dir_c = tempfile::tempdir().expect("tempdir");
        let store_c = SqliteStore::open(dir_c.path().join("dup-diverging.db"))
            .await
            .expect("open store");
        let page_div = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 2, "remaining": 4800, "resetAt": "2026-12-18T16:00:00Z" },
                "authored": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "number": 95,
                        "title": "WEB-311 Diverging Cursors PR",
                        "state": "MERGED",
                        "isDraft": false,
                        "createdAt": "2026-12-14T08:00:00Z",
                        "updatedAt": "2026-12-14T16:00:00Z",
                        "mergedAt": "2026-12-14T16:00:00Z",
                        "baseRefName": "main",
                        "headRefOid": sha('1'),
                        "mergeable": "MERGEABLE",
                        "author": { "__typename": "User", "login": "jonas" },
                        "repository": {
                            "name": "web-app",
                            "owner": { "login": "acme" },
                            "defaultBranchRef": { "name": "main" }
                        },
                        "reviews": {
                            "pageInfo": { "hasNextPage": true, "endCursor": "cur-r-a" },
                            "nodes": []
                        },
                        "reviewRequests": { "nodes": [] },
                        "timelineItems": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": []
                        }
                    }]
                },
                "reviewed": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "number": 95,
                        "title": "WEB-311 Diverging Cursors PR",
                        "state": "MERGED",
                        "isDraft": false,
                        "createdAt": "2026-12-14T08:00:00Z",
                        "updatedAt": "2026-12-14T16:00:00Z",
                        "mergedAt": "2026-12-14T16:00:00Z",
                        "baseRefName": "main",
                        "headRefOid": sha('1'),
                        "mergeable": "MERGEABLE",
                        "author": { "__typename": "User", "login": "jonas" },
                        "repository": {
                            "name": "web-app",
                            "owner": { "login": "acme" },
                            "defaultBranchRef": { "name": "main" }
                        },
                        "reviews": {
                            "pageInfo": { "hasNextPage": true, "endCursor": "cur-r-b" },
                            "nodes": []
                        },
                        "reviewRequests": { "nodes": [] },
                        "timelineItems": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": []
                        }
                    }]
                }
            }
        });
        let div_hist_a = serde_json::json!({
            "data": {
                "rateLimit": { "cost": 1, "remaining": 4798, "resetAt": "2026-12-18T16:00:00Z" },
                "repository": {
                    "pullRequest": {
                        "reviews": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": [{
                                "state": "COMMENTED",
                                "submittedAt": "2026-12-14T11:00:00Z",
                                "author": { "__typename": "User", "login": "mina" },
                                "commit": { "oid": sha('1') }
                            }]
                        }
                    }
                }
            }
        });
        let div_hist_b = serde_json::json!({
            "data": {
                "rateLimit": { "cost": 1, "remaining": 4797, "resetAt": "2026-12-18T16:00:00Z" },
                "repository": {
                    "pullRequest": {
                        "reviews": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": [{
                                "state": "APPROVED",
                                "submittedAt": "2026-12-14T15:00:00Z",
                                "author": { "__typename": "User", "login": "aiko" },
                                "commit": { "oid": sha('1') }
                            }]
                        }
                    }
                }
            }
        });
        let runner_c = Arc::new(RecordingScriptedRunner::new(vec![
            ok_json(&page_div),
            ok_json(&div_hist_a),
            ok_json(&div_hist_b),
        ]));
        let reader_c = GhCliReader::new(runner_c.clone());
        let out_c = run_historical_backfill(
            &reader_c,
            &store_c,
            &clock,
            &["acme".to_owned()],
            window_start,
            &TimeZone::UTC,
        )
        .await
        .expect("diverging duplicate cursors succeed");
        assert!(matches!(
            out_c,
            BackfillOutcome::Completed { prs_stored: 1, .. }
        ));
        let specs_c = runner_c.specs();
        assert_eq!(specs_c.len(), 3);
        assert!(specs_c[1].args.iter().any(|a| a == "reviewsAfter=cur-r-a"));
        assert!(specs_c[2].args.iter().any(|a| a == "reviewsAfter=cur-r-b"));
        let prs_c = store_c.load_past_prs().await.expect("past_prs c");
        assert_eq!(prs_c[0].reviews.len(), 2);

        // Case D: Valid first occurrence followed by a malformed duplicate (`updatedAt: null`)
        // carrying an outstanding reviews cursor MUST fail closed and NEVER advance the watermark!
        let dir_d = tempfile::tempdir().expect("tempdir d");
        let store_d = SqliteStore::open(dir_d.path().join("dup-malformed.db"))
            .await
            .expect("open d");
        let page_malformed_dup = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 1, "remaining": 4796, "resetAt": "2026-12-18T16:00:00Z" },
                "authored": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "number": 95,
                        "title": "WEB-311 Valid first",
                        "state": "MERGED",
                        "isDraft": false,
                        "baseRefName": "main",
                        "headRefOid": sha('1'),
                        "createdAt": "2026-12-14T09:00:00Z",
                        "updatedAt": "2026-12-15T16:00:00Z",
                        "mergedAt": "2026-12-15T16:00:00Z",
                        "closedAt": "2026-12-15T16:00:00Z",
                        "author": { "__typename": "User", "login": "jonas" },
                        "repository": {
                            "owner": { "login": "acme" },
                            "name": "web-app",
                            "defaultBranchRef": { "name": "main" }
                        },
                        "reviews": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": []
                        },
                        "reviewRequests": { "nodes": [] },
                        "timelineItems": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": []
                        }
                    }]
                },
                "reviewed": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "number": 95,
                        "title": "WEB-311 Malformed duplicate with extra cursor",
                        "state": "MERGED",
                        "isDraft": false,
                        "baseRefName": "main",
                        "headRefOid": sha('1'),
                        "createdAt": "2026-12-14T09:00:00Z",
                        "updatedAt": null,
                        "mergedAt": "2026-12-15T16:00:00Z",
                        "closedAt": "2026-12-15T16:00:00Z",
                        "author": { "__typename": "User", "login": "jonas" },
                        "repository": {
                            "owner": { "login": "acme" },
                            "name": "web-app",
                            "defaultBranchRef": { "name": "main" }
                        },
                        "reviews": {
                            "pageInfo": { "hasNextPage": true, "endCursor": "cur-lost" },
                            "nodes": []
                        },
                        "reviewRequests": { "nodes": [] },
                        "timelineItems": {
                            "pageInfo": { "hasNextPage": false, "endCursor": null },
                            "nodes": []
                        }
                    }]
                }
            }
        });
        let runner_d = Arc::new(RecordingScriptedRunner::new(vec![ok_json(
            &page_malformed_dup,
        )]));
        let reader_d = GhCliReader::new(runner_d);
        let err_d = run_historical_backfill(
            &reader_d,
            &store_d,
            &clock,
            &["acme".to_owned()],
            window_start,
            &TimeZone::UTC,
        )
        .await
        .expect_err("malformed duplicate PR node with extra cursor must fail closed");
        assert!(matches!(err_d, GitHubError::Decode(_)));
        assert!(
            store_d
                .load_backfill_watermark("acme".to_owned())
                .await
                .expect("wm d")
                .is_none(),
            "watermark MUST NOT advance when a duplicate PR node fails parsing"
        );
    }

    fn sample_overview_bot_node(repo: &str, number: u64, title: &str) -> Value {
        serde_json::json!({
            "number": number,
            "title": title,
            "state": "OPEN",
            "isDraft": false,
            "createdAt": "2026-12-20T09:00:00Z",
            "updatedAt": "2026-12-21T10:00:00Z",
            "mergedAt": null,
            "baseRefName": "main",
            "headRefOid": sha('a'),
            "author": { "__typename": "Bot", "login": "dependabot[bot]" },
            "repository": {
                "name": repo,
                "owner": { "login": "acme" },
                "defaultBranchRef": { "name": "main" }
            },
            "reviews": { "totalCount": 0 },
            "reviewThreads": { "totalCount": 0 },
            "comments": { "totalCount": 0 }
        })
    }

    #[tokio::test]
    async fn overview_bot_bucket_scopes_to_configured_repos_and_omits_when_empty() {
        let ok_json = |v: &Value| {
            Ok(ProgramOutput {
                status_code: 0,
                stdout: serde_json::to_vec(v).expect("json"),
                stderr: Vec::new(),
            })
        };

        let payload_configured = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 1, "remaining": 4950, "resetAt": "2026-12-21T13:00:00Z" },
                "authored": { "nodes": [] },
                "reviewRequested": {
                    "nodes": [sample_overview_bot_node("other-tool", 7, "ci: requested bump")]
                },
                "reviewed": { "nodes": [] },
                "botPrs": {
                    "nodes": [
                        sample_overview_bot_node("web-app", 10, "ci: configured bump"),
                        sample_overview_bot_node("other-tool", 2, "ci: unconfigured unrequested bump")
                    ]
                }
            }
        });
        let runner1 = Arc::new(RecordingScriptedRunner::new(vec![ok_json(
            &payload_configured,
        )]));
        let reader1 = GhCliReader::new(runner1.clone());
        let resp1 = reader1
            .fetch_overview(
                &["acme".to_owned()],
                &[],
                &["acme/web-app".to_owned(), "acme/api".to_owned()],
                &[],
            )
            .await
            .expect("configured overview");
        let slugs1: Vec<String> = resp1.items.iter().map(|i| i.key.slug()).collect();
        assert_eq!(slugs1, vec!["acme/other-tool#7", "acme/web-app#10"]);
        let args1 = runner1.specs()[0].args.join(" ");
        assert!(args1.contains("botPrs:"));
        assert!(args1.contains("botQuery=is:pr is:open repo:acme/web-app repo:acme/api "));

        let payload_minimal = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 1, "remaining": 4949, "resetAt": "2026-12-21T13:00:00Z" },
                "authored": { "nodes": [] },
                "reviewRequested": {
                    "nodes": [sample_overview_bot_node("other-tool", 7, "ci: requested bump")]
                },
                "reviewed": { "nodes": [] }
            }
        });
        let runner2 = Arc::new(RecordingScriptedRunner::new(vec![ok_json(
            &payload_minimal,
        )]));
        let reader2 = GhCliReader::new(runner2.clone());
        let resp2 = reader2
            .fetch_overview(&["acme".to_owned()], &[], &[], &[])
            .await
            .expect("minimal overview");
        let slugs2: Vec<String> = resp2.items.iter().map(|i| i.key.slug()).collect();
        assert_eq!(slugs2, vec!["acme/other-tool#7"]);
        let args2 = runner2.specs()[0].args.join(" ");
        assert!(
            !args2.contains("botPrs:"),
            "minimal config must omit botPrs: {args2}"
        );
        assert!(
            !args2.contains("botQuery="),
            "minimal config must omit botQuery: {args2}"
        );
    }

    #[test]
    fn overview_bot_query_falls_back_past_256_chars_and_post_filters() {
        let many_repos: Vec<String> = (1..=15)
            .map(|i| format!("acme/configured-service-repository-{i:02}"))
            .collect();
        let fallback_q = build_bot_search_query(&["acme".to_owned()], &many_repos, &[])
            .expect("fallback query")
            .expect("non-empty fallback");
        assert!(
            fallback_q.contains("user:acme") && !fallback_q.contains("repo:acme/"),
            "expected owner fallback past 256 chars, got: {fallback_q}"
        );
        let payload_fallback = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 1, "remaining": 4948, "resetAt": "2026-12-21T13:00:00Z" },
                "authored": { "nodes": [] },
                "reviewRequested": { "nodes": [] },
                "reviewed": { "nodes": [] },
                "botPrs": {
                    "nodes": [
                        sample_overview_bot_node("configured-service-repository-01", 3, "ci: allowed"),
                        sample_overview_bot_node("other-tool", 99, "ci: must be post-filtered out")
                    ]
                }
            }
        });
        let resp3 =
            parse_overview_payload(&payload_fallback, &["acme".to_owned()], &[], &many_repos)
                .expect("fallback parse");
        let slugs3: Vec<String> = resp3.items.iter().map(|i| i.key.slug()).collect();
        assert_eq!(slugs3, vec!["acme/configured-service-repository-01#3"]);
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn refresh_preserves_active_session_bot_pr_when_repo_removed_and_prunes_after_stop() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let t0 = ts(1_766_300_000);
        let reader = FixtureReader::new(Viewer::new("jonas"));

        let mut bot_item =
            make_overview_item("acme/other-tool#16", "ci: bump dep", "dependabot[bot]", t0);
        bot_item.author_is_bot = true;
        bot_item.viewer_involved = false;
        let mut bot_detail = make_detail_pr(&bot_item);
        bot_detail.reviews.clear();
        bot_detail.review_requests.clear();
        reader.set_detail(bot_detail);
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: vec![bot_item],
            rate_limit: RateLimitInfo {
                cost: 1,
                remaining: 4_900,
                reset_at: Some(ts(t0.as_second() + 3_600)),
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });

        let mut engine = RefreshEngine::new(reader.clone(), store.clone(), FakeClock::new(t0));
        let owners = vec!["acme".to_owned()];
        let _ = engine
            .refresh(
                &owners,
                &[],
                &["acme/other-tool".to_owned()],
                RefreshTrigger::Scheduled,
                true,
            )
            .await
            .expect("initial refresh");

        // Link an active session to acme/other-tool#16.
        let pr_key = PrKey::parse("acme/other-tool#16").expect("key");
        let mut session = crate::store::StoredSession {
            session_id: "sess-16".to_owned(),
            pr_key: pr_key.clone(),
            provider: riposte_core::agent::AgentProvider::Claude,
            role: riposte_core::agent::Role::Lander,
            finish_mode: riposte_core::agent::FinishMode::Hold,
            external_session_id: None,
            rex_block_id: None,
            activity: None,
            watching: false,
            terminal_prompt: None,
            stopped: false,
            launch_state: crate::store::SessionLaunchState::Active,
            unexpected_exit_at: None,
            heartbeat_at: Some(t0),
            state_changed_at: t0,
            created_at: t0,
            updated_at: t0,
        };
        store.upsert_session(session.clone()).await.expect("upsert");

        // Remove acme/other-tool from config; overview no longer returns #16.
        reader.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: Vec::new(),
            rate_limit: RateLimitInfo {
                cost: 1,
                remaining: 4_899,
                reset_at: Some(ts(t0.as_second() + 3_600)),
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });
        let _ = engine
            .refresh(&owners, &[], &[], RefreshTrigger::Scheduled, true)
            .await
            .expect("refresh after removing repo");

        // Active session keeps snapshot alive in SQLite and visible on board.
        let snaps = store.load_snapshots().await.expect("load snaps");
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].pr.key, pr_key);
        let viewer = Viewer::new("jonas");
        let cal = riposte_core::week::WorkingCalendar::default_in(TimeZone::UTC);
        let ctx = riposte_core::board::BoardContext {
            viewer: &viewer,
            teams: &[],
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: riposte_core::board::DEFAULT_RESPOND_WITHIN_SECS,
            now: t0,
        };
        let prs: Vec<PullRequest> = snaps.into_iter().map(|s| s.pr).collect();
        let board = riposte_core::board::classify_board(
            &prs,
            &[session.clone().into_agent_state(None, None)],
            &ctx,
        );
        assert_eq!(board.items.len(), 1);
        assert_eq!(board.items[0].key, pr_key);

        // Once the session is stopped, the next refresh prunes the unconfigured bot snapshot.
        session.stopped = true;
        store.upsert_session(session).await.expect("stop session");
        let _ = engine
            .refresh(&owners, &[], &[], RefreshTrigger::Scheduled, true)
            .await
            .expect("refresh after stopping session");
        assert_eq!(store.load_snapshots().await.expect("pruned").len(), 0);
    }

    #[tokio::test]
    async fn budget_deferred_overview_preserves_viewer_involvement_for_unconfigured_bot_prs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let t0 = ts(1_766_300_000);

        let payload = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 1, "remaining": 4950, "resetAt": "2026-12-21T13:00:00Z" },
                "authored": { "nodes": [] },
                "reviewRequested": {
                    "nodes": [sample_overview_bot_node("other-tool", 7, "ci: requested bump")]
                },
                "reviewed": {
                    "nodes": [sample_overview_bot_node("other-tool", 8, "ci: reviewed bump")]
                }
            }
        });
        let runner = Arc::new(RecordingScriptedRunner::new(vec![Ok(ProgramOutput {
            status_code: 0,
            stdout: serde_json::to_vec(&payload).expect("json"),
            stderr: Vec::new(),
        })]));
        let reader = GhCliReader::new(runner);

        // Push rolling budget to 498 so overview (+1 -> 499) succeeds while the 2-PR detail batch
        // (+2 -> 501 > 500) defers by budget, leaving overview-only snapshots in SQLite.
        let _ = store
            .reserve_graphql_points(t0, 498, false, false)
            .await
            .expect("reserve 498");

        let mut engine = RefreshEngine::new(reader, store.clone(), FakeClock::new(t0));
        let out = engine
            .refresh(
                &["acme".to_owned()],
                &[],
                &[],
                RefreshTrigger::Scheduled,
                true,
            )
            .await
            .expect("partial refresh");
        assert!(matches!(
            out,
            RefreshOutcome::Partial {
                detailed_count: 0,
                deferred_changed_count: 2,
                budget_deferred: true,
                ..
            }
        ));

        let snaps = store.load_snapshots().await.expect("snaps");
        assert_eq!(snaps.len(), 2);
        assert!(snaps.iter().all(|s| s.detail_refreshed_at.is_none()));
        assert!(snaps.iter().all(|s| s.pr.overview_viewer_involved));

        let viewer = Viewer::new("jonas");
        let cal = riposte_core::week::WorkingCalendar::default_in(TimeZone::UTC);
        let ctx = riposte_core::board::BoardContext {
            viewer: &viewer,
            teams: &[],
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: riposte_core::board::DEFAULT_RESPOND_WITHIN_SECS,
            now: t0,
        };
        assert!(snaps.iter().all(|s| !s.pr.detail_loaded));
        let prs: Vec<PullRequest> = snaps.into_iter().map(|s| s.pr).collect();
        let board = riposte_core::board::classify_board(&prs, &[], &ctx);
        let slugs: Vec<String> = board.items.into_iter().map(|i| i.key.slug()).collect();
        assert_eq!(slugs, vec!["acme/other-tool#7", "acme/other-tool#8"]);
    }

    #[test]
    fn detail_parser_captures_review_request_completeness_metadata() {
        let payload = serde_json::json!({
            "number": 72,
            "title": "KIT-90 Form labels",
            "state": "OPEN",
            "isDraft": false,
            "createdAt": "2026-12-21T10:00:00Z",
            "updatedAt": "2026-12-21T14:56:00Z",
            "mergedAt": null,
            "baseRefName": "main",
            "headRefOid": "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10",
            "mergeable": "MERGEABLE",
            "author": { "__typename": "User", "login": "jonas" },
            "commits": { "nodes": [] },
            "reviews": { "pageInfo": { "hasPreviousPage": false }, "nodes": [] },
            "reviewRequests": {
                "totalCount": 24,
                "pageInfo": { "hasNextPage": true },
                "nodes": [
                    { "requestedReviewer": { "__typename": "User", "login": "Aiko" } },
                    { "requestedReviewer": { "__typename": "Team", "slug": "WEB" } }
                ]
            },
            "reviewThreads": { "totalCount": 0, "pageInfo": { "hasNextPage": false }, "nodes": [] },
            "timelineItems": { "nodes": [] }
        });
        let key = PrKey::parse("acme/design-kit#72").expect("valid key");
        let pr = parse_detail_pr_node(key, "main", &payload).expect("parsed detail");
        assert!(pr.detail_loaded);
        assert_eq!(pr.review_requests_total, Some(24));
        assert!(pr.review_requests_truncated);
        assert_eq!(pr.review_requests.len(), 2);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn detail_parser_maps_merge_state_status_and_thread_authors_without_comment_bodies() {
        // Detail query fragment MUST select opening-comment authors only, NEVER comment bodies.
        let compact_fragment = DETAIL_PR_FIELDS_FRAGMENT
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(compact_fragment.contains(
            "nodes { id isResolved comments(first: 1) { nodes { author { __typename login } } } }"
        ));
        assert!(
            !compact_fragment.contains("bodyText")
                && !compact_fragment.contains("bodyHTML")
                && !compact_fragment.contains(" body ")
        );

        let base_node = |mergeable: &str, merge_state: &str, decision: Option<&str>| {
            serde_json::json!({
                "number": 98,
                "title": "WEB-315 Export history",
                "state": "OPEN",
                "isDraft": false,
                "createdAt": "2026-12-21T10:00:00Z",
                "updatedAt": "2026-12-21T14:56:00Z",
                "mergedAt": null,
                "baseRefName": "main",
                "headRefOid": "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10",
                "mergeable": mergeable,
                "mergeStateStatus": merge_state,
                "reviewDecision": decision,
                "author": { "__typename": "User", "login": "Mina" },
                "commits": { "nodes": [] },
                "reviews": { "pageInfo": { "hasPreviousPage": false }, "nodes": [] },
                "reviewRequests": { "totalCount": 0, "pageInfo": { "hasNextPage": false }, "nodes": [] },
                "reviewThreads": {
                    "totalCount": 3,
                    "pageInfo": { "hasNextPage": true },
                    "nodes": [
                        {
                            "id": "PRRT_1",
                            "isResolved": true,
                            "comments": { "nodes": [{ "author": { "__typename": "User", "login": "jonas" } }] }
                        },
                        {
                            "id": "PRRT_2",
                            "isResolved": false,
                            "comments": { "nodes": [{ "author": null }] }
                        }
                    ]
                },
                "timelineItems": { "nodes": [] }
            })
        };

        let key = PrKey::parse("acme/api#98").expect("key");
        let cases = [
            ("CONFLICTING", "BLOCKED", None, Mergeability::Conflicting),
            ("MERGEABLE", "DIRTY", None, Mergeability::Conflicting),
            ("MERGEABLE", "CLEAN", None, Mergeability::Mergeable),
            ("MERGEABLE", "HAS_HOOKS", None, Mergeability::Mergeable),
            ("MERGEABLE", "BEHIND", None, Mergeability::Behind),
            ("MERGEABLE", "BLOCKED", None, Mergeability::Blocked),
            ("MERGEABLE", "UNSTABLE", None, Mergeability::Unstable),
            ("UNKNOWN", "UNKNOWN", None, Mergeability::Unknown),
            (
                "MERGEABLE",
                "CLEAN",
                Some("CHANGES_REQUESTED"),
                Mergeability::Mergeable,
            ),
        ];
        for (m, s, dec, expected) in cases {
            let pr =
                parse_detail_pr_node(key.clone(), "main", &base_node(m, s, dec)).expect("parsed");
            assert_eq!(
                pr.mergeability, expected,
                "mergeable={m} mergeStateStatus={s} decision={dec:?}"
            );
        }

        // Verify truncated threads preserve exact observed nodes without fabricating fake open counts.
        let pr = parse_detail_pr_node(
            key.clone(),
            "main",
            &base_node("MERGEABLE", "BLOCKED", None),
        )
        .expect("parsed");
        assert!(pr.threads_truncated);
        assert_eq!(pr.resolved_threads, 1);
        assert_eq!(pr.total_threads, 3);
        assert_eq!(pr.review_threads.len(), 2);
        assert_eq!(pr.review_threads[0].id.as_deref(), Some("PRRT_1"));
        assert_eq!(pr.review_threads[0].author.as_deref(), Some("jonas"));
        assert!(pr.review_threads[0].is_resolved);
        assert_eq!(pr.review_threads[1].id.as_deref(), Some("PRRT_2"));
        assert_eq!(pr.review_threads[1].author, None);
        assert!(!pr.review_threads[1].is_resolved);

        // Aggregate CHANGES_REQUESTED is preserved independently WITHOUT overwriting faithful
        // `Mergeability::Mergeable` (so real CLEAN -> BLOCKED transitions remain observable while
        // review guards still fail closed on `is_merge_ready`).
        let mut clean_cr_node = base_node("MERGEABLE", "CLEAN", Some("CHANGES_REQUESTED"));
        clean_cr_node["reviewThreads"] = serde_json::json!({
            "totalCount": 0,
            "pageInfo": { "hasNextPage": false },
            "nodes": []
        });
        let pr_cr = parse_detail_pr_node(key.clone(), "main", &clean_cr_node).expect("parsed");
        assert_eq!(
            pr_cr.review_decision,
            Some(ReviewDecision::ChangesRequested)
        );
        assert_eq!(pr_cr.mergeability, Mergeability::Mergeable);
        assert!(!riposte_core::pull::is_merge_ready(&pr_cr));

        // Incomplete live reviewThreads payloads MUST fail closed as `threads_truncated = true`:
        // 1. totalCount > 0 with empty nodes and hasNextPage = false
        let mut empty_nodes_mismatch = base_node("MERGEABLE", "CLEAN", Some("APPROVED"));
        empty_nodes_mismatch["reviewThreads"] = serde_json::json!({
            "totalCount": 3,
            "pageInfo": { "hasNextPage": false },
            "nodes": []
        });
        let pr_mismatch =
            parse_detail_pr_node(key.clone(), "main", &empty_nodes_mismatch).expect("parsed");
        assert!(pr_mismatch.threads_truncated);
        assert!(!riposte_core::pull::summarize_threads(&pr_mismatch, None).complete);

        // 2. Excess nodes (loaded > totalCount)
        let mut excess_nodes = base_node("MERGEABLE", "CLEAN", Some("APPROVED"));
        excess_nodes["reviewThreads"] = serde_json::json!({
            "totalCount": 1,
            "pageInfo": { "hasNextPage": false },
            "nodes": [
                { "id": "PRRT_1", "isResolved": true },
                { "id": "PRRT_2", "isResolved": true }
            ]
        });
        assert!(
            parse_detail_pr_node(key.clone(), "main", &excess_nodes)
                .expect("parsed")
                .threads_truncated
        );

        // 3. Duplicate thread IDs with matching count
        let mut dup_ids = base_node("MERGEABLE", "CLEAN", Some("APPROVED"));
        dup_ids["reviewThreads"] = serde_json::json!({
            "totalCount": 2,
            "pageInfo": { "hasNextPage": false },
            "nodes": [
                { "id": "PRRT_DUP", "isResolved": true },
                { "id": "PRRT_DUP", "isResolved": false }
            ]
        });
        assert!(
            parse_detail_pr_node(key.clone(), "main", &dup_ids)
                .expect("parsed")
                .threads_truncated
        );

        // 4. Missing reviewThreads connection, missing pageInfo, missing nodes, null entry, missing id
        let mut missing_conn = base_node("MERGEABLE", "CLEAN", Some("APPROVED"));
        missing_conn
            .as_object_mut()
            .expect("obj")
            .remove("reviewThreads");
        let pr_missing_conn =
            parse_detail_pr_node(key.clone(), "main", &missing_conn).expect("parsed");
        assert!(pr_missing_conn.threads_truncated);
        assert!(!riposte_core::pull::summarize_threads(&pr_missing_conn, None).complete);

        let mut missing_page_info = base_node("MERGEABLE", "CLEAN", Some("APPROVED"));
        missing_page_info["reviewThreads"] = serde_json::json!({
            "totalCount": 0,
            "nodes": []
        });
        assert!(
            parse_detail_pr_node(key.clone(), "main", &missing_page_info)
                .expect("parsed")
                .threads_truncated
        );

        let mut missing_nodes = base_node("MERGEABLE", "CLEAN", Some("APPROVED"));
        missing_nodes["reviewThreads"] = serde_json::json!({ "totalCount": 0 });
        assert!(
            parse_detail_pr_node(key.clone(), "main", &missing_nodes)
                .expect("parsed")
                .threads_truncated
        );

        let mut null_entry = base_node("MERGEABLE", "CLEAN", Some("APPROVED"));
        null_entry["reviewThreads"] = serde_json::json!({
            "totalCount": 1,
            "pageInfo": { "hasNextPage": false },
            "nodes": [null]
        });
        assert!(
            parse_detail_pr_node(key.clone(), "main", &null_entry)
                .expect("parsed")
                .threads_truncated
        );

        let mut missing_id = base_node("MERGEABLE", "CLEAN", Some("APPROVED"));
        missing_id["reviewThreads"] = serde_json::json!({
            "totalCount": 1,
            "pageInfo": { "hasNextPage": false },
            "nodes": [{ "isResolved": true }]
        });
        assert!(
            parse_detail_pr_node(key.clone(), "main", &missing_id)
                .expect("parsed")
                .threads_truncated
        );

        // Incomplete live `reviews` payloads MUST fail closed as `reviews_truncated = true`:
        let mut missing_reviews = clean_cr_node.clone();
        missing_reviews
            .as_object_mut()
            .expect("obj")
            .remove("reviews");
        assert!(
            parse_detail_pr_node(key.clone(), "main", &missing_reviews)
                .expect("parsed")
                .reviews_truncated
        );

        let mut missing_rev_page = clean_cr_node.clone();
        missing_rev_page["reviews"] = serde_json::json!({ "nodes": [] });
        assert!(
            parse_detail_pr_node(key.clone(), "main", &missing_rev_page)
                .expect("parsed")
                .reviews_truncated
        );

        let mut missing_rev_nodes = clean_cr_node.clone();
        missing_rev_nodes["reviews"] =
            serde_json::json!({ "pageInfo": { "hasPreviousPage": false } });
        assert!(
            parse_detail_pr_node(key.clone(), "main", &missing_rev_nodes)
                .expect("parsed")
                .reviews_truncated
        );

        let mut null_rev_entry = clean_cr_node.clone();
        null_rev_entry["reviews"] = serde_json::json!({
            "pageInfo": { "hasPreviousPage": false },
            "nodes": [null]
        });
        assert!(
            parse_detail_pr_node(key.clone(), "main", &null_rev_entry)
                .expect("parsed")
                .reviews_truncated
        );

        // Unsubmitted GitHub PENDING draft reviews legitimately omit `submittedAt` without
        // falsely marking complete review history as truncated.
        let mut pending_draft_rev = clean_cr_node.clone();
        pending_draft_rev["reviews"] = serde_json::json!({
            "pageInfo": { "hasPreviousPage": false },
            "nodes": [{ "state": "PENDING", "submittedAt": null, "author": { "__typename": "User", "login": "jonas" } }]
        });
        let pr_pending_rev =
            parse_detail_pr_node(key.clone(), "main", &pending_draft_rev).expect("parsed");
        assert!(!pr_pending_rev.reviews_truncated);
        assert_eq!(pr_pending_rev.reviews.len(), 0);

        // Incomplete or unparsed live `reviewRequests` payloads MUST fail closed as truncated.
        let mut missing_rr = clean_cr_node.clone();
        missing_rr
            .as_object_mut()
            .expect("obj")
            .remove("reviewRequests");
        assert!(
            parse_detail_pr_node(key.clone(), "main", &missing_rr)
                .expect("parsed")
                .review_requests_truncated
        );

        let mut missing_rr_nodes = clean_cr_node.clone();
        missing_rr_nodes["reviewRequests"] = serde_json::json!({
            "totalCount": 0,
            "pageInfo": { "hasNextPage": false }
        });
        assert!(
            parse_detail_pr_node(key.clone(), "main", &missing_rr_nodes)
                .expect("parsed")
                .review_requests_truncated
        );

        let mut missing_rr_page = clean_cr_node.clone();
        missing_rr_page["reviewRequests"] = serde_json::json!({
            "totalCount": 0,
            "nodes": []
        });
        assert!(
            parse_detail_pr_node(key.clone(), "main", &missing_rr_page)
                .expect("parsed")
                .review_requests_truncated
        );

        let mut missing_rr_total = clean_cr_node.clone();
        missing_rr_total["reviewRequests"] = serde_json::json!({
            "pageInfo": { "hasNextPage": false },
            "nodes": []
        });
        assert!(
            parse_detail_pr_node(key.clone(), "main", &missing_rr_total)
                .expect("parsed")
                .review_requests_truncated
        );

        let mut mismatched_rr_total = clean_cr_node.clone();
        mismatched_rr_total["reviewRequests"] = serde_json::json!({
            "totalCount": 1,
            "pageInfo": { "hasNextPage": false },
            "nodes": [
                { "requestedReviewer": { "__typename": "User", "login": "Aiko" } },
                { "requestedReviewer": { "__typename": "User", "login": "Mina" } }
            ]
        });
        assert!(
            parse_detail_pr_node(key.clone(), "main", &mismatched_rr_total)
                .expect("parsed")
                .review_requests_truncated
        );

        let mut bot_rr = clean_cr_node.clone();
        bot_rr["reviewRequests"] = serde_json::json!({
            "totalCount": 1,
            "pageInfo": { "hasNextPage": false },
            "nodes": [{ "requestedReviewer": { "__typename": "Bot", "login": "copilot" } }]
        });
        let pr_bot_rr = parse_detail_pr_node(key.clone(), "main", &bot_rr).expect("parsed");
        assert!(pr_bot_rr.review_requests_truncated);
        assert_eq!(pr_bot_rr.review_requests_total, Some(1));
        assert_eq!(pr_bot_rr.review_requests.len(), 0);

        let pr_empty_rr = parse_detail_pr_node(key, "main", &clean_cr_node).expect("parsed");
        assert!(!pr_empty_rr.review_requests_truncated);
        assert_eq!(pr_empty_rr.review_requests_total, Some(0));
        assert_eq!(pr_empty_rr.review_requests.len(), 0);
    }

    #[test]
    fn batched_detail_query_and_parser_capture_merge_methods_and_queue_flags() {
        let key = PrKey::parse("acme/web-app#95").expect("valid key");
        let query = build_batched_detail_query(std::slice::from_ref(&key)).expect("read-only");
        let doc = query.as_str();
        for field in [
            "mergeCommitAllowed",
            "squashMergeAllowed",
            "rebaseMergeAllowed",
            "viewerDefaultMergeMethod",
            "viewerPermission",
            "isMergeQueueEnabled",
            "isInMergeQueue",
            "isCrossRepository",
            "authorAssociation",
        ] {
            assert!(doc.contains(field), "detail query missing {field}");
        }

        let payload = serde_json::json!({
            "data": {
                "rateLimit": { "cost": 1, "remaining": 4999, "resetAt": "2026-03-18T15:00:00Z" },
                "pr0": {
                    "defaultBranchRef": { "name": "main" },
                    "viewerPermission": "ADMIN",
                    "mergeCommitAllowed": false,
                    "squashMergeAllowed": true,
                    "rebaseMergeAllowed": false,
                    "viewerDefaultMergeMethod": "SQUASH",
                    "pullRequest": {
                        "number": 95,
                        "title": "WEB-311 Ready PR",
                        "state": "OPEN",
                        "isDraft": false,
                        "createdAt": "2026-03-18T10:00:00Z",
                        "updatedAt": "2026-03-18T14:00:00Z",
                        "mergedAt": null,
                        "baseRefName": "main",
                        "headRefOid": "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10",
                        "mergeable": "MERGEABLE",
                        "mergeStateStatus": "CLEAN",
                        "reviewDecision": "APPROVED",
                        "isMergeQueueEnabled": true,
                        "isInMergeQueue": false,
                        "isCrossRepository": true,
                        "authorAssociation": "FIRST_TIME_CONTRIBUTOR",
                        "author": { "__typename": "User", "login": "jonas" },
                        "reviews": { "pageInfo": { "hasPreviousPage": false }, "nodes": [] },
                        "reviewRequests": { "totalCount": 0, "pageInfo": { "hasNextPage": false }, "nodes": [] },
                        "reviewThreads": { "totalCount": 0, "pageInfo": { "hasNextPage": false }, "nodes": [] },
                        "timelineItems": { "nodes": [] },
                        "commits": { "nodes": [{ "commit": { "committedDate": "2026-03-18T13:00:00Z", "statusCheckRollup": null } }] }
                    }
                }
            }
        });
        let resp = parse_details_payload(&payload, std::slice::from_ref(&key)).expect("parsed");
        assert_eq!(resp.pull_requests.len(), 1);
        let pr = &resp.pull_requests[0];
        assert_eq!(
            pr.repo_merge_methods,
            Some(RepoMergeMethods {
                merge_commit_allowed: false,
                squash_merge_allowed: true,
                rebase_merge_allowed: false,
                default_method: Some(MergeMethod::Squash),
            })
        );
        assert!(pr.merge_queue_enabled);
        assert!(!pr.in_merge_queue);
        assert_eq!(pr.viewer_permission, Some(ViewerPermission::Admin));
        assert_eq!(
            pr.author_association,
            Some(AuthorAssociation::FirstTimeContributor)
        );
        assert!(pr.is_cross_repository);
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn overview_maintainer_bucket_discovers_external_prs_dedupes_bots_and_post_filters() {
        let ok_json = |v: &serde_json::Value| {
            Ok(ProgramOutput {
                status_code: 0,
                stdout: serde_json::to_vec(v).expect("json"),
                stderr: Vec::new(),
            })
        };

        let sample_ext_node = |repo: &str, number: u64, title: &str| {
            serde_json::json!({
                "number": number,
                "title": title,
                "state": "OPEN",
                "isDraft": false,
                "createdAt": "2026-12-21T10:00:00Z",
                "updatedAt": "2026-12-21T11:00:00Z",
                "mergedAt": null,
                "baseRefName": "main",
                "headRefOid": "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10",
                "mergeStateStatus": "CLEAN",
                "reviewDecision": null,
                "author": { "__typename": "User", "login": "aiko" },
                "repository": {
                    "name": repo,
                    "owner": { "login": "acme" },
                    "defaultBranchRef": { "name": "main" }
                },
                "commits": { "nodes": [] },
                "reviews": { "totalCount": 0 },
                "reviewThreads": { "totalCount": 0 },
                "comments": { "totalCount": 0 }
            })
        };

        // 1. Mixed repos: design-kit is maintainer=true, web-app is not -> 5 buckets, botPrs excludes design-kit.
        let payload_mixed = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 3, "remaining": 4940, "resetAt": "2026-12-21T13:00:00Z" },
                "authored": { "nodes": [] },
                "reviewRequested": { "nodes": [] },
                "reviewed": { "nodes": [] },
                "botPrs": { "nodes": [] },
                "maintainerPrs": {
                    "nodes": [
                        sample_ext_node("design-kit", 42, "External PR"),
                        sample_ext_node("web-app", 99, "Unmaintained PR must be post-filtered")
                    ]
                }
            }
        });
        let runner1 = Arc::new(RecordingScriptedRunner::new(vec![ok_json(&payload_mixed)]));
        let reader1 = GhCliReader::new(runner1.clone());
        let resp1 = reader1
            .fetch_overview(
                &["acme".to_owned()],
                &[],
                &["acme/web-app".to_owned(), "acme/design-kit".to_owned()],
                &["acme/design-kit".to_owned()],
            )
            .await
            .expect("mixed overview");
        let slugs1: Vec<String> = resp1.items.iter().map(|i| i.key.slug()).collect();
        assert_eq!(slugs1, vec!["acme/design-kit#42"]);
        assert!(!resp1.items[0].viewer_involved);
        let args1 = runner1.specs()[0].args.join(" ");
        assert!(args1.contains("maintainerPrs:"));
        assert!(args1.contains("maintainerQuery=is:pr is:open repo:acme/design-kit "));
        assert!(args1.contains("botPrs:"));
        assert!(args1.contains("botQuery=is:pr is:open repo:acme/web-app "));
        assert!(
            !args1.contains("botQuery=is:pr is:open repo:acme/web-app repo:acme/design-kit"),
            "botPrs must exclude repos already covered by maintainerPrs: {args1}"
        );

        // 2. All configured repos are maintainer=true -> omits botPrs, keeping 4 buckets.
        let payload_maint_only = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 2, "remaining": 4938, "resetAt": "2026-12-21T13:00:00Z" },
                "authored": { "nodes": [] },
                "reviewRequested": { "nodes": [] },
                "reviewed": { "nodes": [] },
                "maintainerPrs": {
                    "nodes": [sample_ext_node("design-kit", 42, "External PR")]
                }
            }
        });
        let runner2 = Arc::new(RecordingScriptedRunner::new(vec![ok_json(
            &payload_maint_only,
        )]));
        let reader2 = GhCliReader::new(runner2.clone());
        let resp2 = reader2
            .fetch_overview(
                &["acme".to_owned()],
                &[],
                &["acme/design-kit".to_owned()],
                &["acme/design-kit".to_owned()],
            )
            .await
            .expect("maintainer-only overview");
        assert_eq!(resp2.items.len(), 1);
        let args2 = runner2.specs()[0].args.join(" ");
        assert!(args2.contains("maintainerPrs:"));
        assert!(
            !args2.contains("botPrs:"),
            "maintainer-only setup must omit redundant botPrs bucket: {args2}"
        );

        // 3. Past 256 chars, maintainer query falls back to owner qualifier and post-filters.
        let many_maint: Vec<String> = (1..=15)
            .map(|i| format!("acme/maintained-open-source-repository-{i:02}"))
            .collect();
        let fallback_q = build_maintainer_search_query(&["acme".to_owned()], &many_maint)
            .expect("fallback maint query")
            .expect("non-empty maint fallback");
        assert!(
            fallback_q.contains("user:acme") && !fallback_q.contains("repo:acme/"),
            "expected owner fallback past 256 chars, got: {fallback_q}"
        );

        // 4. Overview decoding preserves isCrossRepository and authorAssociation onto
        //    to_overview_pull_request so external-fork finish clamping works before detail loads.
        let payload_with_fork = serde_json::json!({
            "data": {
                "viewer": { "login": "jonas" },
                "rateLimit": { "cost": 2, "remaining": 4930, "resetAt": "2026-12-21T13:00:00Z" },
                "authored": { "nodes": [] },
                "reviewRequested": { "nodes": [] },
                "reviewed": { "nodes": [] },
                "maintainerPrs": {
                    "nodes": [{
                        "number": 99,
                        "title": "External fork overview PR",
                        "state": "OPEN",
                        "isDraft": false,
                        "createdAt": "2026-12-21T10:00:00Z",
                        "updatedAt": "2026-12-21T10:05:00Z",
                        "mergedAt": null,
                        "baseRefName": "main",
                        "headRefOid": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                        "mergeStateStatus": "CLEAN",
                        "reviewDecision": null,
                        "isCrossRepository": true,
                        "authorAssociation": "FIRST_TIME_CONTRIBUTOR",
                        "author": { "__typename": "User", "login": "aiko" },
                        "repository": {
                            "name": "design-kit",
                            "owner": { "login": "acme" },
                            "defaultBranchRef": { "name": "main" }
                        },
                        "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "SUCCESS" } } }] },
                        "reviews": { "totalCount": 0 },
                        "reviewThreads": { "totalCount": 0 },
                        "comments": { "totalCount": 0 }
                    }]
                }
            }
        });
        let parsed = parse_overview_payload_with_maintainers(
            &payload_with_fork,
            &["acme".to_owned()],
            &[],
            &["acme/design-kit".to_owned()],
            &["acme/design-kit".to_owned()],
        )
        .expect("parse overview fork metadata");
        assert_eq!(parsed.items.len(), 1);
        assert!(parsed.items[0].is_cross_repository);
        assert_eq!(
            parsed.items[0].author_association,
            Some(AuthorAssociation::FirstTimeContributor)
        );
        let overview_pr = parsed.items[0].to_overview_pull_request();
        assert!(!overview_pr.detail_loaded);
        assert!(overview_pr.is_cross_repository);
        assert_eq!(
            overview_pr.author_association,
            Some(AuthorAssociation::FirstTimeContributor)
        );
        assert!(riposte_core::pull::is_external_contributor_pr(&overview_pr));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn maintainer_overview_pagination_loads_beyond_50_and_preserves_cached_prs_when_incomplete()
     {
        // 1. Read-only paginated query validation & page payload parsing + post-filtering.
        let page_query = build_maintainer_overview_page_query().expect("read-only page query");
        assert!(page_query.as_str().contains("pageInfo"));
        assert!(page_query.as_str().contains("after: $after"));

        let page_payload = serde_json::json!({
            "data": {
                "rateLimit": { "cost": 1, "remaining": 4920, "resetAt": "2026-12-21T13:00:00Z" },
                "maintainerPrs": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [
                        {
                            "number": 43,
                            "title": "Page 2 external PR",
                            "state": "OPEN",
                            "isDraft": false,
                            "createdAt": "2026-12-20T10:00:00Z",
                            "updatedAt": "2026-12-20T11:00:00Z",
                            "mergedAt": null,
                            "baseRefName": "main",
                            "headRefOid": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                            "mergeStateStatus": "CLEAN",
                            "reviewDecision": null,
                            "isCrossRepository": true,
                            "authorAssociation": "CONTRIBUTOR",
                            "author": { "__typename": "User", "login": "aiko" },
                            "repository": {
                                "name": "design-kit",
                                "owner": { "login": "acme" },
                                "defaultBranchRef": { "name": "main" }
                            },
                            "commits": { "nodes": [] },
                            "reviews": { "totalCount": 0 },
                            "reviewThreads": { "totalCount": 0 },
                            "comments": { "totalCount": 0 }
                        },
                        {
                            "number": 77,
                            "title": "Unmaintained repo PR filtered out",
                            "state": "OPEN",
                            "isDraft": false,
                            "createdAt": "2026-12-20T10:00:00Z",
                            "updatedAt": "2026-12-20T11:00:00Z",
                            "mergedAt": null,
                            "baseRefName": "main",
                            "headRefOid": "cccccccccccccccccccccccccccccccccccccccc",
                            "mergeStateStatus": "CLEAN",
                            "reviewDecision": null,
                            "author": { "__typename": "User", "login": "aiko" },
                            "repository": {
                                "name": "web-app",
                                "owner": { "login": "acme" },
                                "defaultBranchRef": { "name": "main" }
                            },
                            "commits": { "nodes": [] },
                            "reviews": { "totalCount": 0 },
                            "reviewThreads": { "totalCount": 0 },
                            "comments": { "totalCount": 0 }
                        }
                    ]
                }
            }
        });
        let parsed_page = parse_maintainer_overview_page_payload(
            &page_payload,
            &["acme".to_owned()],
            &["acme/design-kit".to_owned()],
        )
        .expect("parse maintainer page");
        assert!(!parsed_page.has_next_page);
        assert!(parsed_page.next_cursor.is_none());
        let page_slugs: Vec<String> = parsed_page.items.iter().map(|i| i.key.slug()).collect();
        assert_eq!(page_slugs, vec!["acme/design-kit#43"]);

        // 2. Multi-page pagination in RefreshEngine merges page 2 PRs and completes cleanly.
        let t0 = ts(1_766_500_000);
        let dir1 = tempfile::tempdir().expect("tempdir");
        let store1 = SqliteStore::open(dir1.path().join("riposte.db"))
            .await
            .expect("store1");
        let reader1 = FixtureReader::new(Viewer::new("jonas"));
        let item_p1 = make_overview_item("acme/design-kit#42", "Page 1 PR", "aiko", t0);
        let item_p2 = make_overview_item("acme/design-kit#43", "Page 2 PR", "aiko", t0);
        reader1.set_detail(make_detail_pr(&item_p1));
        reader1.set_detail(make_detail_pr(&item_p2));
        reader1.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: vec![item_p1.clone()],
            rate_limit: RateLimitInfo {
                cost: 2,
                remaining: 4_900,
                reset_at: Some(ts(t0.as_second() + 3_600)),
            },
            maintainer_next_cursor: Some("cursor-page-2".to_owned()),
            maintainer_discovery_incomplete: true,
        });
        reader1.set_maintainer_overview_pages(vec![MaintainerOverviewPageResponse {
            items: vec![item_p2.clone()],
            next_cursor: None,
            has_next_page: false,
            rate_limit: RateLimitInfo {
                cost: 1,
                remaining: 4_899,
                reset_at: Some(ts(t0.as_second() + 3_600)),
            },
        }]);

        let mut engine1 = RefreshEngine::new(reader1.clone(), store1.clone(), FakeClock::new(t0));
        let out1 = engine1
            .refresh_with_maintainers(
                &["acme".to_owned()],
                &["renovate".to_owned()],
                &["acme/design-kit".to_owned()],
                &["acme/design-kit".to_owned()],
                RefreshTrigger::Scheduled,
                true,
            )
            .await
            .expect("paginated refresh");
        assert!(matches!(out1, RefreshOutcome::Completed { .. }));
        assert_eq!(reader1.maintainer_page_calls(), 1);
        let slugs1: Vec<String> = store1
            .load_snapshots()
            .await
            .expect("snaps")
            .into_iter()
            .map(|s| s.pr.key.slug())
            .collect();
        assert_eq!(slugs1, vec!["acme/design-kit#42", "acme/design-kit#43"]);
        assert_eq!(
            store1
                .load_refresh_metadata()
                .await
                .expect("meta")
                .last_complete_refresh_at,
            Some(t0)
        );

        // 3. Incomplete discovery (page cap / missing cursor) preserves unseen cached open PRs
        //    (including bot PRs) in maintained repos, prunes non-maintained repos, returns
        //    RefreshOutcome::Partial, and does NOT advance last_complete_refresh_at.
        let t1 = ts(1_766_500_300);
        let dir2 = tempfile::tempdir().expect("tempdir");
        let store2 = SqliteStore::open(dir2.path().join("riposte.db"))
            .await
            .expect("store2");
        let older_bot_item = make_overview_item(
            "acme/design-kit#10",
            "Update lodash to 5.0",
            "renovate[bot]",
            t0,
        );
        let stale_unmaintained = make_overview_item("acme/web-app#88", "Old closed PR", "mina", t0);
        store2
            .upsert_snapshot(StoredSnapshot {
                pr: make_detail_pr(&older_bot_item),
                overview_fingerprint: older_bot_item.fingerprint(),
                updated_at: t0,
                detail_refreshed_at: Some(t0),
            })
            .await
            .expect("seed bot pr");
        store2
            .upsert_snapshot(StoredSnapshot {
                pr: make_detail_pr(&stale_unmaintained),
                overview_fingerprint: stale_unmaintained.fingerprint(),
                updated_at: t0,
                detail_refreshed_at: Some(t0),
            })
            .await
            .expect("seed unmaintained pr");
        store2
            .save_refresh_metadata(RefreshMetadata {
                last_complete_refresh_at: Some(t0),
                rate_limit_remaining: Some(4_900),
                rate_limit_reset_at: None,
                offline_since: None,
                viewer_login: Some("jonas".to_owned()),
                viewer_teams: Vec::new(),
            })
            .await
            .expect("seed meta");

        let reader2 = FixtureReader::new(Viewer::new("jonas"));
        reader2.set_detail(make_detail_pr(&item_p1));
        reader2.set_overview(OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: vec![item_p1],
            rate_limit: RateLimitInfo {
                cost: 2,
                remaining: 4_890,
                reset_at: Some(ts(t1.as_second() + 3_600)),
            },
            // Truncated page with missing cursor forces incomplete discovery.
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: true,
        });

        let mut engine2 = RefreshEngine::new(reader2, store2.clone(), FakeClock::new(t1));
        let out2 = engine2
            .refresh_with_maintainers(
                &["acme".to_owned()],
                &["renovate".to_owned()],
                &["acme/web-app".to_owned(), "acme/design-kit".to_owned()],
                &["Acme/Design-Kit".to_owned()],
                RefreshTrigger::Scheduled,
                true,
            )
            .await
            .expect("partial refresh");
        assert!(
            matches!(out2, RefreshOutcome::Partial { .. }),
            "incomplete maintainer discovery must return Partial, got {out2:?}"
        );
        let slugs2: Vec<String> = store2
            .load_snapshots()
            .await
            .expect("snaps2")
            .into_iter()
            .map(|s| s.pr.key.slug())
            .collect();
        assert!(
            slugs2.contains(&"acme/design-kit#10".to_owned()),
            "unseen open bot PR in maintained repo must be preserved: {slugs2:?}"
        );
        assert!(
            slugs2.contains(&"acme/design-kit#42".to_owned()),
            "discovered PR must be persisted: {slugs2:?}"
        );
        assert!(
            !slugs2.contains(&"acme/web-app#88".to_owned()),
            "unseen PR in non-maintained repo must still be pruned: {slugs2:?}"
        );
        assert_eq!(
            store2
                .load_refresh_metadata()
                .await
                .expect("meta2")
                .last_complete_refresh_at,
            Some(t0),
            "incomplete maintainer discovery must not advance last_complete_refresh_at"
        );
    }
}
