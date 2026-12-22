# Design: Repository-First PR Rows, Consistent PR Number Emphasis, and Blocker-First Status

## Context

This change implements the repository-first board design specified with Astra 6.3 xhigh and verified against Riposte's WCAG 2.2 contrast matrix, terminal-cell width rules (`unicode-width`), and read-only GitHub GraphQL budget.

## Key Decisions

### 1. Faithful Mergeability and Zero-Cost Thread Authorship (`riposte-core` + `riposte-app::github`)

- **`Mergeability` enum:** Extend `Mergeability` from `{Mergeable, Conflicting, Unknown}` to `{Mergeable, Conflicting, Behind, Blocked, Unstable, Unknown}` (keeping `#[serde(rename_all = "snake_case")]`).
  - `CONFLICTING` or `DIRTY` -> `Conflicting` (conflicts always take precedence).
  - `MERGEABLE` + (`CLEAN` | `HAS_HOOKS`) -> `Mergeable`.
  - `BEHIND` -> `Behind`.
  - `BLOCKED` -> `Blocked`.
  - `UNSTABLE` -> `Unstable`.
  - Otherwise (missing/computing/draft/inconsistent) -> `Unknown`.
  - Preserve strict fail-closed `is_merge_ready`: ONLY `Mergeability::Mergeable` with `detail_loaded`, `reviews_complete`, `threads_complete`, passing/no required checks, zero open threads, zero change requests, and met approvals passes.
  - Action-aware, fail-closed hold verification in `flows.rs` and `riposte-core::agent`: `Unknown` or truncated review/thread evidence yields `HoldVerification::MissingEvidence`; `Conflicting` and `Unstable` yield `Superseded` for every hold kind. Because `Approve` (`/attack`) posts an approval review without merging, `Approve` allows `Blocked`/`Behind` branches and pre-existing open review threads or prior change requests (such as the reviewer's own threads being resolved upon approval, displayed transparently in the confirmation modal) while latching the full `HoldReadinessFingerprint` so any subsequent review, thread, check, conflict, or commit change permanently supersedes the hold. `Merge` and `ApproveAndMerge` continue requiring zero open threads, zero change requests, and clean mergeability (`ApproveAndMerge` permits `Blocked` only when `approval_count < required_approvals`).
- **Thread authorship & completeness:**
  - Extend `DETAIL_PR_FIELDS_FRAGMENT` `reviewThreads(first: 50)` with `comments(first: 1) { nodes { author { __typename login } } }` (verified via live read-only GraphQL probe at unchanged `cost = 2`, `nodeCount = 1004` for a 4-PR batch, zero comment bodies).
  - Store `review_threads: Vec<ReviewThreadSummary>` (`{ is_resolved: bool, author: Option<String> }`, `#[serde(default)]`), `threads_truncated: bool` (`#[serde(default)]`), and `reviews_truncated: bool` (`#[serde(default)]`) on `PullRequest`.
  - Compute `ThreadSummary` in pure `riposte-core` from `pr` and `viewer` at classification time (so cached snapshots never reuse viewer-specific counts if the authenticated viewer changes!).
  - When `review_threads` is empty on legacy cached snapshots with `total_threads > 0`, preserve aggregate `resolved_threads`/`total_threads` while marking `viewer_attribution_complete = false` so personal thread counts are never invented.
  - When `threads_truncated == true`, stop manufacturing fake unresolved counts; report explicit incomplete completeness (`At least N open thread(s)` if open threads were observed, or `Threads incomplete` otherwise) while keeping `is_merge_ready == false`.

### 2. Typed Readiness Items and Structured `RowStatus` (`riposte-core`)

- **Typed `ReadinessKind`:** Tag each `ReadinessItem` with `kind: ReadinessKind` (`Draft`, `StackedBase`, `Checks`, `Approvals`, `ChangesRequested`, `Mergeability`, `Threads`, `Completeness`) so Details inserts `Pending reviews (N)` right after review verdicts without fragile English string matching.
- **`RowStatus` on `BoardItem`:** Add structured `row_status: RowStatus` alongside `status_sentence`, `overview_facts`, `mergeability`, and `thread_summary`:
  - `primary: RowClause` (`kind`, `tone`, `text`, `compact_text: Option<String>`)
  - `secondary: Option<RowClause>`
  - `activity: Option<RowActivity>` (`provider: AgentProvider`, `verb: Option<String>` where `None` = watching, `Some("fixing" | "reviewing" | "rechecking" | "working")` = active work)
  - Deterministic precedence:
    1. Agent interruptions (`NeedsYou`): confirmed unexpected exit (`{Agent} stopped`), permission (`{Agent} asks for permission`), sign-in (`{Agent} needs sign-in`), open question (`{Agent} asks — {prompt}`), open fresh hold (`{Agent} holds for ...`). Interruption owns the entire status line with no trailing readiness filler or separate activity badge.
    2. Underlying role-specific blocker/next-step explanation for `Author`, `Reviewer`, and `Lander` (handling `Draft`, overview-only `Details pending`, `Conflicting`, `ChecksFailed`/`Unstable`, open threads, change requests, `Behind`, `ChecksRunning`, incomplete evidence, approval shortfall, `Stacked`, unexplained `Blocked` -> `Blocked by repo rules`, `Unknown`, and `Ready to merge` / `Review package update` / `Package update ready`).
    3. Reviewer-specific lifecycle: distinguish last submitted review (recheck timestamp + head SHA guard) from effective substantive verdict (so comment-only reviews never erase an approval or change request), surface `Review changes` with viewer thread context (`Your N threads resolved` / `You have N open threads`), `Needs your review` (rendered as `Review requested` when an active agent is already handling it), `Team review requested`, `You approved · <remaining>`, `You have N open threads`, `Review again` (when viewer requested changes and all viewer threads are known resolved), `Waiting for <author> to make changes`, and `Your N threads resolved`.
    4. At most ONE secondary clause in priority order: second urgent failure -> viewer-specific thread context -> remaining state after effective viewer approval -> resolved-thread context while waiting for approval.
    5. Fresh `WithAgent` watching/working places the PR in `WithAgent`, keeps the underlying explanation as `primary`/`secondary`, and populates `activity` (`provider` only for watching; `provider + verb` for working).
    6. `Unconfirmed` activity falls back to ordinary PR classification with mandatory `{Agent} activity unknown` secondary clause (taking precedence over optional secondary context).
  - Keep `overview_facts` updated with truthful mergeability wording (`Branch behind`, `Blocked by repo rules`, `Checks failing`, `Checking merge status`) for backwards-compatible JSON consumers without auto-dumping every fact onto board rows.

### 3. Repository-First Layout, Bold Role-Colored PR Numbers, and Details Fixes (`riposte-tui`)

- **Desktop geometry (`C >= 59`, including Wide, Medium, and Desktop Find `C = 62`):**
  - `P = C - 4` (3-cell cursor prefix + 1-cell trailing pad).
  - Surface-derived fixed repository width `R`: `10` (`59..=69`), `12` (`70..=85`), `16` (`86..=99`), `20` (`100+`).
  - Line 1: `[cursor 3][repo R] [#num 5]  [title ... age] [1]`. If `#number` exceeds 5 cells, borrow from `R` preserving at least 4 repo cells; only if still impossible, emit an identity continuation line.
  - Line 2: `[blank 3][byline R+6]  [status ... activity] [1]`. Both title and status anchor at inner column `R + 11`.
  - Long repo names use middle-ellipsis preserving `ceil((B - 1) * 0.6)` leading cells + `…` + trailing cells. Cross-owner identical repo names switch display source to `owner/repo`.
  - Status shedding on desktop: drop optional resolved-thread context -> compact primary/secondary wording -> borrow unused space right of byline (keeping 2-cell gap) -> drop non-urgent secondary -> wrap mandatory remainder onto a continuation line aligned at `R + 11` (never ellipsizing status meaning or splitting graphemes/provider names).
  - `Done today`: same `[repo R] [#num 5]  [title]  [byline clamp(D-38, 9, 14)]  [Merged HH:MM]` anchors.
- **Phone/Narrow (`38 <= W <= 69`):**
  - Place `{repo}#{number} by {author}` and `{age}` (or `Merged HH:MM`) inside the card's top border (`╭─ web-app#253 by you ───── Overdue · 9h ╮`), giving title and status full inner card width (`P = C - 4`) with 4-row open cards and 3-row merged cards.
  - Shedding order: full heading -> shorten `@login` keeping `by @` + 1 grapheme -> middle-ellipsize repo keeping >= 4 cells -> move byline right of title if title keeps 12 cells -> move age to metadata line. If status + agent label cannot share line 2, place the agent label on the right end of the bottom border (`╰──────────────────────── Codex fixing ──╯`).
- **Color & `NO_COLOR` emphasis (zero new theme roles):**
  - Repository: `ThemeRole::Text` + `BOLD`.
  - Author `#number`: `ThemeRole::Yours` + `BOLD` (`NO_COLOR`: bold + underline); `you` in `by you`: `ThemeRole::Yours`.
  - Reviewer & Lander `#number`: `ThemeRole::Others` + `BOLD` (`NO_COLOR`: bold); `@Mina` / `bot`: `ThemeRole::Others`.
  - Split Details identity into styled runs (`owner/` Quiet, `repo` Text+Bold, `#num` role+Bold, ` · sha · by ` Quiet, owner token styled).
  - Support multi-run styled `Osc8Link` emission so verified-host hyperlinks preserve the exact rendered colors and modifiers of `owner/repo#number`.
- **Details wrapping fixes:** Wrap full titles in Medium Details (moving identity to its own line when needed), wrap/move overflowing Phone Details identity cleanly into the body, and wrap overflowing Medium Details actions onto additional scrollable lines instead of silently dropping eligible actions.

### 4. Find Matching and `riposte list` Parity

- `FindFilter::matches_item` matches across complete cleaned source fields: title, team, repo name, repo slug, PR slug, `#number`, author login, displayed byline (`by you`, `by @Mina`, `by bot`), linked/unconfirmed provider, standalone status, primary/secondary compact clauses, activity labels (including `"watching"` so `Claude watching` still matches), and relevant overview facts.
- Plain `riposte list` aligns full canonical slugs and bylines to a shared identity width and renders the same blocker-first `row_status` + concise provider/activity. JSON output retains every existing field unchanged and adds `row_status`, `mergeability`, and `thread_summary`.
