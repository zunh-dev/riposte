# Design: Dashboard Reviewers, Status Overview, Rex Tab Naming, and Truthful Agent Liveness

## Context

This design integrates verified Rex 1.0.1 CLI/API probe results with the terminal UX specification produced for dashboard density, reviewer visibility, deterministic tab naming, and truthful session liveness.

## Key Decisions

### 1. Rex Block Resolution, Focus, Stop, and Tab Naming

- **Dynamic location resolution:** `REX_BLOCK=<block_id> rex whoami --json` resolves any live block's owning `session_id`, `window_id`, and `block_id` across all sessions in one local RPC (rejecting any reply whose `block_id` does not match the requested block). When `whoami` omits location fields, Riposte falls back to `rex ls --json` + `rex block ls -s <session_id> --json` (checking any configured `rex_session` first).
- **Exact cross-session targeting:** Every cross-session `rex focus -s <session_id> <block_id>` and `rex block close -s <session_id> <block_id>` passes `-s` and removes Riposte's inherited `REX_BLOCK`. Client switching runs `rex [-C <client>] do session.select session_id=<session_id> window_id=<window_id>` only after `rex focus -s` succeeds (with a one-shot retry without `window_id` only if stderr explicitly rejects `window_id`).
- **Deterministic tab labels:** `format_agent_tab_label(workflow, pr_key, include_owner)` produces `/attack acme/api#118`, `/defend acme/web-app#249`, or `/fleche acme/design-kit#64` (or `/defend web-app#249` when `[look].agent_tab_owner = false`). All three 8-cell ASCII prefixes align PR references cleanly, never interpolate untrusted PR titles, and stay within Rex's 128-character label cap by middle-truncating only the repository segment with `~` if needed.
- **Label delivery:** Pass `--label <label>` on `rex run`, call `rex window rename -s <session_id> <window_id> <label>` best-effort after launch using `window_id` from `rex run --json`, and pass `--name <label>` to `claude` (never renaming hand-started windows or failing a launch if rename fails).

### 2. Assigned Reviewers in Details and Named Events in History

- **Completeness in GitHub detail queries:** Add scalar `totalCount` and `pageInfo { hasNextPage }` to `reviewRequests(first: 20)` in single and batched detail queries (0 extra GraphQL points). Track `detail_loaded: bool` on `PullRequest` (default `true` for serde backwards compatibility; `false` for overview-only snapshots).
- **Independent review facts in Readiness:** Render approval status (`No approvals yet`, `1 of 2 approvals · Mina`, `Approved by Mina, Jonas`, `No approvals required`), change requests (`Changes requested by Jonas`) independently when coexisting with approvals, and informational `Pending reviews (N)  Aiko, team WEB` (deduped case-insensitively per type, direct users alphabetically then teams alphabetically, `You` for viewer, `team <slug>` for teams, omitted when known empty, annotated `(20 shown)` or `(24) · 20 shown` if truncated, `Review requests unknown` when overview-only). Mark informational items so `Ready to merge` reflects actual `is_merge_ready(pr)`.
- **History copy:** Render `Asked Aiko to review`, `Asked team WEB to review`, `Asked you to review`, and `Mina's review dismissed by Jonas` (compact `Mina's review dismissed` / `Your review dismissed`). In medium Details, stack the two events at full width if either compact slot would lose its target.

### 3. PR List Layout and Shared Readiness Overview

- **Remove bar and bare fraction:** Delete the 4-cell `█`/`░` meter and bare `resolved/total` fraction from the board and Find results while keeping Week sparklines untouched.
- **Labeled review points:** List uses `1 open point`, `3 open points`, `1 point resolved`, `2 points resolved` (`Bad` when open, `Quiet` when resolved). Details uses `1 open point`, `2 of 3 points resolved · 1 open`, `2 points resolved` (`Good` check mark when resolved).
- **Line 1 and Line 2 layout:**
  - Line 1: Title (left) + right-aligned `[points]  [author]  [repo#number]  [age]` (2-space gaps) using adaptive shedding (`T = max(12, min(22, title_w))`: drop author -> move points to line 2 -> shorten `repo#number` to `#number` -> move metadata to continuation line).
  - Line 2: Full-width lead sentence + ` · ` (` . ` in ASCII chrome) + typed `OverviewFact` clauses in strict order (required checks, merge obstacle, changes requested, draft/stacked, approvals, displaced review points, pending reviews), deduplicated by `OverviewFactKind`, greedily packed across wrapped lines with zero trailing/leading separators and exact per-span semantic roles.
  - `Done today`: single-line title + `[author]  repo#number  Merged HH:MM`.

### 4. Truthful Agent Liveness and Stopped Detection

- **No false stopped on workflow transitions:**
  - `link_or_update_session(..., watching = false)` defaults `activity` to `Some(AgentActivity::Working)` when absent.
  - `run_watch` on normal exit atomically clears `watching = false`, sets `activity = Some(AgentActivity::Working)`, and refreshes `heartbeat_at` / `state_changed_at` guarded by `(session_id, pr_key)`.
  - `run_hold` on normal exit (`GO`, `NOT YET`, `STALE`) resumes `activity = Some(AgentActivity::Working)` and refreshes `heartbeat_at`.
- **Three distinct non-waiting states:**
  1. **Active (`With agent`):** Affirmative work evidence within `[0, 15 minutes)` (`ACTIVE_STALE_AFTER_SECS = 900`).
  2. **Unconfirmed (`SessionSignal::Unconfirmed`):** Expired wait (`>= 90 s`) or silent active work (`>= 15 m`) without confirmed exit. Falls back to ordinary PR classification with `· {Agent} activity unknown`, retains active reservation so duplicates cannot spawn, and emits NO stopped alert.
  3. **Confirmed unexpected exit (`SessionSignal::Stopped`, `Needs you`):** Persisted via `unexpected_exit_at` on `sessions` while `stopped = 1` releases the PR reservation for replacement launches. Confirmed ONLY by an explicit native terminal exit status matching `external_session_id` OR two consecutive complete Rex block inventories `>= 30 s` apart showing `rex_block_id` absent (with no intervening positive heartbeat/activity and no independently alive native process). Emits the `Person needed` alert once per session.
- **Expired hold safety:** `HoldRecord` checks `is_heartbeat_fresh(hold.heartbeat_at, now)` before accepting Go ahead in both UI and backend, failing closed with `Hold expired. Nothing sent.`.
