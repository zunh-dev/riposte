# Design

## Architectural Boundary

Riposte keeps GraphQL 100% read-only (`ReadOnlyQuery` rejects every `mutation` and `subscription`) and keeps reviews, approvals, comments, thread resolution, and code edits strictly inside coding agents.

For the narrow case where an open, non-draft, non-stacked, author-owned pull request is already merge-ready and idle (no active session, no open hold, no open question), Riposte adds one isolated, auditable write boundary:

- `crates/riposte-app/src/merge.rs` owns `GitHubMerger` and `GhCliMerger`.
- `GhCliMerger` constructs an argv-only `ProgramSpec` via `riposte-app::program` (never a shell, never `--admin`, never `--auto`, never `--delete-branch`, no local repository directory required):
  - Standard branches: `gh pr merge <number> --repo <owner>/<repo> --<squash|merge|rebase> --match-head-commit <40-char-sha>`
  - Merge-queue branches (`merge_queue_enabled == true`): `gh pr merge <number> --repo <owner>/<repo> --match-head-commit <40-char-sha>`
- Inputs are strictly typed: validated `PrKey`, validated 40-character lowercase hexadecimal `head_sha` (`is_valid_full_sha`), and typed `Option<MergeMethod>`. No untrusted GitHub string reaches argv.

## Read-Only GraphQL Metadata (0 Extra Cost)

Verified live against GitHub GraphQL (`gh api graphql`):

- On `repository(owner, name)`: `mergeCommitAllowed`, `squashMergeAllowed`, `rebaseMergeAllowed`, `viewerDefaultMergeMethod`.
- On `DetailPrFields` (`PullRequest`): `isMergeQueueEnabled`, `isInMergeQueue`.

All six fields are scalars (`nodeCount = 0`), adding 0 GraphQL points to the 1-point single-PR / 2-point 4-PR batched detail query.

In `riposte-core::pull`:

- `RepoMergeMethods` stores the three booleans and optional `default_method: Option<MergeMethod>`, with `allowed_methods()`, `allows(method)`, and `preferred_method()` (favoring `default_method` when allowed, else `Squash` -> `Merge` -> `Rebase`).
- `PullRequest` stores `#[serde(default)] repo_merge_methods: Option<RepoMergeMethods>`, `#[serde(default)] merge_queue_enabled: bool`, and `#[serde(default)] in_merge_queue: bool`, preserving backward compatibility with existing cached SQLite JSON snapshots.
- `is_merge_ready(pr)` returns `false` when `pr.in_merge_queue` is `true` (already queued).
- `is_direct_merge_eligible(pr, role, has_active_session, has_open_question, has_open_hold)` returns `true` iff `role == Role::Author`, `!has_active_session`, `!has_open_question`, `!has_open_hold`, `is_merge_ready(pr)`, `is_valid_full_sha(&pr.head_sha)`, and either `pr.merge_queue_enabled` or `pr.repo_merge_methods.is_none_or(|m| m.preferred_method().is_some())`.

## Fresh Pre-Flight Verification (`LiveBackend`)

When `UserAction::MergePullRequest { request: DirectMergeRequest { pr_key, head_sha, base_branch, method } }` is dispatched:

1. Validate `is_valid_full_sha(&head_sha)` locally and reject if an active (non-stopped) session, open question, or open hold currently exists for `pr_key` in SQLite.
2. Perform a prioritized fresh read-only GitHub detail fetch (`fetch_pr_detail_for_workflow`, matching hold verification so commit-pinned safety never stalls on cache lag) and persist + publish the fresh snapshot.
3. Re-verify against the fresh `PullRequest`:
   - Viewer is still the author.
   - `state == PrLifecycleState::Open` (merged/closed/draft return `ActionOutcome::Stale`).
   - `head_sha` and `base_branch` match the user-confirmed request exactly (mismatch returns `ActionOutcome::Stale`).
   - `!in_merge_queue` and `is_merge_ready(&fresh)` still hold.
   - If `merge_queue_enabled`: `method` must be `None`. Otherwise: `method` must be `Some(m)` and `repo_merge_methods` must be `Some(allowed)` with `allowed.allows(m)`.
4. Execute `self.merger.merge_pr(&pr_key, &head_sha, method).await`.
5. Immediately refresh `pr_key` from GitHub so the snapshot moves cleanly into `Done today` (or `Waiting` for merge queue) and return `ActionOutcome::Accepted`. If `gh pr merge` fails, trigger a targeted refresh to expose the latest state (e.g. `Behind` / `Conflicting` / `Blocked`) and return `ActionOutcome::Refused` with a sanitized plain-English error so the UI can offer **Start Defend**.

In `DemoBackend`:

- Performs the same pure checks in memory with zero external I/O, marks the PR `Merged` (or `in_merge_queue = true` if `merge_queue_enabled`), appends a `Merged` timeline event, increments generation, and returns `ActionOutcome::Accepted`.

## UI & Interaction Flow (Desktop Inbox + TUI)

- **Keybinding:** `KeyAction::Merge` (`[keys].merge`, default `"M"`, `FocusContext::Board`, never allowed to bind `Enter`).
- **Main (`Enter`) safety:** On an idle direct-merge-eligible PR, `Enter` focuses Details (read-only) rather than auto-launching Defend or opening/confirming a merge — matching the active-hold safety rule.
- **Desktop Inbox (`riposte-gui`):**
  - On an idle direct-merge-eligible PR, Details renders a primary **Ready to merge** callout (`Merge…` primary button, or `Add to merge queue…` when `merge_queue_enabled`) above the Defend launcher whose **Start Defend** button shifts to secondary styling so only one primary CTA appears.
  - Opening `Dialog::Merge` triggers a non-blocking `Refresh { force_pr: Some(pr_key) }` in live mode, displays `pr_key`, full `Target · <base_branch>`, full 40-char `head_sha`, allowed merge-method selector (or single method label when only one method is allowed, or merge-queue note), checks, approvals, and threads.
  - Any snapshot change altering `head_sha`, `base_branch`, `merge_queue_enabled`, readiness, or introducing a session/hold/question freezes `Dialog::Merge` without auto-closing and disables confirmation.
  - Confirm (`y` or **Confirm merge** button, `Enter` inert) dispatches `UserAction::MergePullRequest`. If the backend returns `Refused` (e.g., branch fell behind `main`), the dialog stays open showing the sanitized error and a one-click **Start Defend** fallback button.
  - Command palette (`⌘K`) includes `Merge pull request…` (`M`) when eligible.
- **TUI (`riposte-tui`):**
  - Secondary actions in Details list `M Merge` alongside `d Defend` / `D Defend · auto` on eligible PRs; Phone Details adds a `Merge…` button with the standard 500 ms stability guard.
  - `ModalKind::DirectMerge` mirrors `GoAhead`: displays PR, target branch, full 40-char SHA, merge method (`1`/`2`/`3` switches among allowed methods when multiple exist), checks, reviews, underlined `Esc Cancel`, `Enter` inert, `y Confirm merge`, scroll-to-bottom check when overflowing, stale freeze without auto-closing, and `d Start Defend` fallback when a merge attempt is refused.
