# Design

Shared workspace architecture, purity rules, SQLite WAL boundaries, and hold verification flow live in [`docs/architecture.md`](../../../../docs/architecture.md). This document covers only the targeted decisions for this change.

## 1. Pure `Mergeability::Unstable` refinement in `riposte-core`

GitHub GraphQL returns `mergeStateStatus: "UNSTABLE"` ("mergeable with non-passing commit status") for both failing and `IN_PROGRESS`/`PENDING` non-required checks. `riposte-app::github` already decodes every `CheckRun` and `StatusContext` (both `required: true` and `required: false`) into `PullRequest.checks`.

Add a pure helper `classify_unstable_checks(pr: &PullRequest) -> Option<UnstableChecksState>` in `riposte-core::pull`:

- Returns `None` unless `pr.mergeability == Mergeability::Unstable`.
- Returns `Some(UnstableChecksState::Pending(pending_names))` **only** when `pr.checks` is `Some(checks)`, zero checks have `CheckConclusion::Failing`, and at least one check has `CheckConclusion::Pending`.
- Otherwise returns `Some(UnstableChecksState::Failing)` (any failing check present, `pr.checks` is `None`/truncated, or zero pending checks explain `UNSTABLE`), keeping ambiguous states strictly fail-closed.

Downstream consumers in `riposte-core` and `riposte-app`:

- `blockers(pr)`: emit `Blocker::ChecksRunning { pending_checks }` for `Pending` (deduplicated against required `CheckRollup::Running` / `Failed`) and `Blocker::ChecksUnstable` for `Failing`.
- `readiness_items_for_viewer`: emit `ReadinessState::Pending` `"Checks running"` for `Pending` (deduplicated against required `CheckRollup::Running` / `Failed`) and `ReadinessState::Fail` `"Check failures reported"` for `Failing`.
- `board::overview_facts` and `board::classify_pr`: treat `Pending` as quiet `Checks running` (`Waiting` for Author/Lander rather than urgent `Needs you` `Checks failing`), while keeping `is_merge_ready(pr)` strictly gated on `Mergeability::Mergeable`.
- `flows::verify_hold_revision`: when `Mergeability::Unstable` classifies as `Pending`, return `HoldVerification::MissingEvidence` if `!was_ever_verified` (matching pending required checks in `evaluate_hold_checks`) and `HoldVerification::Superseded { reason: StaleReason::ChecksChanged }` if `was_ever_verified`. When `Failing`, always supersede as `ChecksChanged`. `HoldRecord::validate_for_go` remains strictly fail-closed against `Mergeability::Unstable`.

## 2. Hold liveness, routine re-verification, and abandoned-hold cleanup

- **Session transition cleanup (`store.rs` + `flows.rs`):** Add a short `BEGIN IMMEDIATE` transaction `close_open_holds_for_session` that marks matching `state_kind = 'open'` holds as `HoldState::Gone`. `run_watch` closes any open hold for `(session_id, pr_key)` because the session has moved on to watching; `run_state` closes only expired open holds (`heartbeat_at` absent or `<= now - 90s`).
- **Zero-extra-cost refresh re-verification (`backend.rs`):** In `spawn_refresh`, allocate a monotonic `refresh_seq` and capture `refresh_started_at` **before** calling `engine.refresh(...)`. After a `Completed` or `Partial` refresh, load open holds and run `verify_hold_revision` for any hold whose persisted snapshot has `detail_loaded && detail_refreshed_at >= refresh_started_at`. Because `refresh_seq` predates any hold registered during the refresh, `handle_apply_hold_verification` automatically ignores pre-registration reads (`PreRegistration`), while holds registered earlier immediately observe new commits, manual approvals, or finished checks.
- **Live-hold projection (`backend.rs` + `riposte-gui` + `riposte-tui`):**
  - Filter `PrDetailSnapshot.open_hold` (and `schedule_pending_hold_verifications`) in `LiveBackend` to holds that are open, have a fresh heartbeat (< 90 seconds), are not superseded, belong to an `Open` PR, whose owning session is neither stopped nor watching, and (when already `Verified`) match `pr.head_sha`. Leave the underlying SQLite row intact for expired holds so any in-flight `DecideHold` dispatch still fails closed with `Hold expired. Nothing sent.`.
  - In `riposte-tui`, if an already-open hold modal sees `detail.open_hold` clear after its heartbeat expired, freeze with `Hold expired. Nothing sent.`.
  - In `riposte-gui`, gate the Details go-ahead callout, keyboard shortcuts, command palette, and workflow launcher through a shared `decisions::active_hold(detail, captured_at)` helper, and check `is_heartbeat_fresh(captured_at)` inside `same_plan`, `blocked`, and `hold_form`.

## 3. Desktop Readiness icon alignment (`riposte-gui`)

Export `style::line_height(size: f32) -> Pixels` (`px(size + 6.)`) and use it both in `label` and in the `Readiness` checklist row builder in `board.rs`. Each readiness item (both `item.readiness` and `item.pending_reviews`) uses a unified `row().gap(px(8.)).items_start().flex_1()` with the `15px` glyph centered inside `row().h(line_height(13.)).flex_shrink_0()` and `.min_w_0().flex_1()` on the label so single-line and wrapped labels stay aligned on line 1 without overflowing.
