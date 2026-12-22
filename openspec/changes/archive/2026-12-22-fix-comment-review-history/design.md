# Design

Shared workspace architecture, purity boundaries, and storage invariants live in [`docs/architecture.md`](../../../../docs/architecture.md). This document covers only the decisions specific to comment-only review History rendering and condensation.

## Verified GitHub GraphQL behavior

Read-only `gh api graphql` inspection of public pull requests confirmed how GitHub emits `PullRequestReview` nodes inside `timelineItems`:

- Clicking "Add single comment" on a diff line (or posting an individual inline comment via REST) produces one `PullRequestReview` node per comment with `state: "COMMENTED"`, empty `body`, and `comments.totalCount = 1`.
- Submitting a batched comment-only review produces one `PullRequestReview` node with `state: "COMMENTED"` and `comments.totalCount = N`.
- Submitting a comment-only review summary with no inline comments (or a zero-finding bot review) produces `state: "COMMENTED"` with `comments.totalCount = 0`.
- Pure replies to existing review threads appear in `reviews` and `reviewThreads` but are not emitted as standalone `PullRequestReview` items in `timelineItems`.

Because Riposte already parses `comments.totalCount` into `PrEventKind::ReviewSubmitted { points_raised, .. }` without fetching comment bodies, no GraphQL query or SQLite schema changes are required.

## Decisions

### 1. Condense only at presentation time, never in storage or domain metrics

Raw `PrEvent` rows in SQLite `stories`, `PullRequest.timeline`, and `PrDetailSnapshot.history` stay untouched so round counting (`count_rounds`), news detection (`detect_news`), and weekly metrics remain exact and backward-compatible.

### 2. Pure, order-symmetric burst condensation in `riposte-core::pull`

`condense_history_events(events: &[PrEvent], tz: &TimeZone) -> Vec<PrEvent>` lives in `riposte-core` and takes `TimeZone` explicitly (preserving zero I/O / zero wall-clock purity):

- Eligibility: two adjacent events merge iff both are `PrEventKind::ReviewSubmitted` with `verdict == ReviewVerdict::Commented`, `points_raised > 0`, matching non-empty cleaned author login (`eq_ignore_ascii_case`), matching `is_bot`, timestamps within `COMMENT_REVIEW_BURST_GAP_SECS` (`300` seconds = 5 minutes) of the adjacent merged raw event, and identical local calendar date in `tz`.
- Representative selection: the merged event keeps the maximum `(at, id)` representative's `id`, `at`, and `author`, and sums `points_raised` with `saturating_add`.
- Order symmetry: because adjacent timestamp difference, local-date equality, and maximum `(at, id)` are symmetric, scanning oldest-first (`riposte history`) and newest-first (`riposte-tui`) yields exact reversals of one another.
- Safety: authors are cleaned via `clean_single_line` before comparison and display; zero `unsafe`, zero panics, and saturating arithmetic prevent overflow on hostile or synthetic inputs.

### 3. Plain-English wording and emoji selection

- `ReviewVerdict::Commented` with `points_raised == 1`:
  - TUI: `💬 {who} left 1 comment` (or `💬 Left 1 comment` if sanitized author is empty)
  - CLI `riposte history`: `{author} left 1 comment`
- `ReviewVerdict::Commented` with `points_raised > 1`:
  - TUI: `💬 {who} left {points_raised} comments`
  - CLI `riposte history`: `{author} left {points_raised} comments`
- `ReviewVerdict::Commented` with `points_raised == 0`:
  - TUI: `👀 {who} reviewed`
  - CLI `riposte history`: `Reviewed by {author}`
- `ReviewVerdict::Dismissed`, `Approved`, `ChangesRequested`, and `CommentAdded` keep their existing wording and emojis.
- TUI wide Details condenses before `take(6)`, medium Details condenses before taking the top 2 compact entries, and phone History condenses the full list before wrapping.
