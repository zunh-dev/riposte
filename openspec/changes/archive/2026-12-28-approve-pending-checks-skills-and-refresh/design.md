# Design

Shared architecture, pure domain boundaries, SQLite WAL rules, and GraphQL budget mechanics live in [`docs/architecture.md`](../../../../docs/architecture.md). This document covers only the targeted design choices for this change.

## 1. Approval-only holds while CI checks are in progress

- **Truthful readiness evidence (`riposte-core::agent`):** Extend `HoldReadinessEvidence` with `#[serde(default)] pub checks_pending: bool`.
  - `HoldRecord::validate_for_go` permits `HoldActionKind::Approve` when `(ev.checks_passing || ev.checks_pending)` and permits `Mergeability::Unstable` for `Approve` **only** when `ev.checks_pending` is `true` (keeping failing `Unstable`, `Conflicting`, and `Unknown` strictly rejected).
  - `HoldActionKind::Merge` and `HoldActionKind::ApproveAndMerge` remain strictly gated on `ev.checks_passing && !ev.checks_pending` and `Mergeability::Mergeable`.
- **Verification evaluation (`riposte-app::flows`):**
  - `evaluate_hold_checks` accepts `HoldActionKind`: for `Approve`, pending required checks with zero failing required checks yield `checks_passing = false, checks_pending = true` and a concise summary (`Required checks running (N pending)`). For `Merge` and `ApproveAndMerge`, pending required checks remain `MissingEvidence` (or `Superseded { ChecksChanged }` after prior verification).
  - For `Mergeability::Unstable`, when `classify_unstable_checks(pr)` is `Some(UnstableChecksState::Pending(pending_names))`: `Approve` verifies cleanly with `checks_passing = false, checks_pending = true` and summary `Checks running (N pending)` (preserving required pending phrasing if required checks are also pending); `Merge` and `ApproveAndMerge` continue waiting as `MissingEvidence` (or superseding if previously verified). Any failing check or ambiguous `Unstable` (`UnstableChecksState::Failing`) continues superseding all hold kinds as `ChecksChanged`.
- **Benign pending-check completion across re-checks (`riposte-app::store` + `flows` + `riposte-tui`):**
  - Add `HoldReadinessFingerprint::diff_stale_reason_for_action(&self, fresh, action_kind)` and use it in `flows::evaluate_pr_against_hold`, `store::handle_apply_hold_verification`, and `store::handle_confirm_hold_dispatchable`.
  - For `HoldActionKind::Approve`, a check list difference is benign **only** when the set of check names is identical (no newly appearing or disappeared checks) and every changed entry moved strictly from `Pending` to `Passing`, `Skipped`, or `Neutral`. Any failure, regression (`Passing -> Pending`), or newly appearing check supersedes as `ChecksChanged`.
  - Similarly, a mergeability change is benign for `Approve` **only** when the latched fingerprint had at least one `Pending` check and mergeability moved from `Unstable` to `Mergeable | Blocked | Behind` or from `Blocked` to `Mergeable | Behind` (never regressing `Mergeable -> Blocked`, never entering `Conflicting | Unstable | Unknown`).
  - In `riposte-tui`, `GoAheadModalState` updates `readiness_evidence` in place instead of freezing when an open verified `Approve` hold only experiences benign pending-check completion; `riposte-gui` renders pending checks clearly in amber/warning style while enabling **Confirm go-ahead**.

## 2. Live provider readiness synchronization

- Add a quiet `UserAction::RefreshProviderReadiness` action handled by `LiveActor` (`spawn_readiness_probe_bg`) and `DemoBackend` (no-op accepted).
- In `riposte-gui::settings`, dispatch `UserAction::RefreshProviderReadiness` after `install_desktop_skills` finishes and when `load_health` runs (including **Refresh health**), marking it quiet in `intents.rs` and `terminal.rs` so it never dismisses Settings or displays a toast.
- In `riposte-app::backend::LiveActor`:
  - Re-probe provider readiness on `SetFocused { focused: true }` whenever any provider is in a recoverable installed-provider error state (`SkillsMismatch`, `SkillsMissing`, `SkillsCheckFailed`, `NotSignedIn`, or `AuthCheckFailed` — never triggering for `MissingBinary`).
  - Pass `probe_readiness: true` on scheduled refreshes whenever any provider has a skill error state (`SkillsMismatch`, `SkillsMissing`, or `SkillsCheckFailed`) so external `riposte skills install` calls clear stale warnings even if the window never lost focus.
  - After a successful `StartWorkflow`, if `self.provider_readiness` still marks that provider unready, schedule a background readiness re-probe so the snapshot catches up immediately.

## 3. Faster PR status refresh and `[refresh]` settings

- **Configuration (`riposte-app::config` + `riposte-app::backend` + `riposte-gui::settings`):**
  - Add `RefreshConfig` under `[refresh]` with `focused_secs: u64` (default `30`, valid `15..=600`) and `unfocused_secs: u64` (default `120`, valid `30..=1800`), rejecting `unfocused < focused`, unknown keys, or invalid duration strings (`s` and `m` units, e.g. `"30s"`, `"2m"`, `"1m30s"`) with exact file/line diagnostics and suggestions.
  - Expose `focused` and `unfocused` in Desktop Settings → **General** via comment-preserving `toml_edit` edits.
  - Add `RefreshCadence` (`focused`, `unfocused`) to `RefreshEngine` (defaulting to `30s` / `2m` with setter `set_cadence`), keeping the shared 400/500 rolling GraphQL budget and `< 500` / `< 1,000` remaining-quota backoff intact.
- **Overview fidelity and active-check detail rotation (`riposte-app::github`):**
  - Add scalar `mergeStateStatus` to `OverviewPrFields` (zero additional GraphQL nodes/points) and include it in `OverviewItem::fingerprint()`, so `UNKNOWN -> CLEAN`, `CLEAN -> BEHIND`, `CLEAN -> DIRTY`, `UNSTABLE -> CLEAN`, and `BLOCKED -> CLEAN` immediately trigger detail fetches on the next overview poll.
  - Compute stale detail age dynamically: PRs whose cached detail has any `CheckConclusion::Pending` check or `Mergeability::Unknown` become eligible for stale detail rotation after `focused.max(30s)`, while quiet PRs rotate after `(focused * 4).clamp(120s, 300s)` (default `2m`), still capped at 4 stale PRs per cycle and paused at 400 rolling GraphQL points.
- **Live rescheduling correctness (`riposte-app::backend`):**
  - When `ActorEvent::Refresh` finishes (including `RefreshOutcome::Coalesced`), always compute `next_scheduled_delay` from the actor's **current** `self.focused` and active `[refresh]` config rather than the stale `focused` flag captured before the async refresh started.
  - On `SetFocused { focused: true }` and on `ReloadOutcome::Reloaded` when `[refresh]` changes, immediately update the engine cadence and clamp any active `scheduled_deadline` to at most `now + active_cadence` so focusing or tightening refresh intervals takes effect without waiting out an earlier longer timer.
