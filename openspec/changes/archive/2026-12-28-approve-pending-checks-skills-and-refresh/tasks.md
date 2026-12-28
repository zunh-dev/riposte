# Tasks

## 1. Approval Holds During In-Progress CI Checks

- [x] Add `checks_pending: bool` (`#[serde(default)]`) to `HoldReadinessEvidence` in `riposte-core` and update `HoldRecord::validate_for_go` so `Approve` permits pending checks (including pending `Mergeability::Unstable`) while keeping failing checks, conflicts, unknown mergeability, and `Merge`/`ApproveAndMerge` strictly fail-closed.
- [x] Update `riposte-app::flows` hold verification (`evaluate_hold_checks`, `evaluate_pr_against_hold`, `evaluate_hold_reviews`) and `riposte-app::store` (`HoldReadinessFingerprint::diff_stale_reason_for_action`) so `Approve` holds verify cleanly with running checks, survive benign pending-to-passing check completion through final pre-`GO` re-checks, and still supersede on check failure, regression, newly appearing checks, review/thread changes, or new commits.
- [x] Update `riposte-gui` (`decisions.rs`) and `riposte-tui` (`app.rs`, `dialogs.rs`) to display running-check evidence clearly without blocking confirmation on verified `Approve` holds or freezing on benign pending-check completion.
- [x] Add unit and integration tests across `riposte-core`, `riposte-app`, `riposte-tui`, and `riposte-gui` covering pending required/optional checks on `Approve`, benign check completion through `run_hold` `GO`, check failure superseding, and fail-closed `Merge`/`ApproveAndMerge` holds.

## 2. Live Provider Skill Readiness Synchronization

- [x] Add quiet `UserAction::RefreshProviderReadiness` across `riposte-app` (`backend.rs`, `demo.rs`) and `riposte-gui` (`intents.rs`, `terminal.rs`).
- [x] Dispatch `UserAction::RefreshProviderReadiness` after Desktop Settings **Install / update skills** and **Refresh health** in `riposte-gui::settings`.
- [x] Update `LiveActor` in `riposte-app::backend` to re-probe provider readiness on focus regain (when any installed provider has a skill or auth issue), on scheduled refresh (when any provider has a skill issue), and after successful workflow launch if the provider was previously marked unready.
- [x] Add tests in `riposte-app` and `riposte-gui` verifying stale skill warnings clear immediately after skill updates and focus/refresh re-probes.

## 3. Faster Configurable PR Status Refresh

- [x] Add `[refresh]` (`focused` default `30s` in `15s..=10m`, `unfocused` default `2m` in `30s..=30m`, `unfocused >= focused`) to `riposte-app::config` and expose it in `ConfigSnapshot` and Desktop Settings → **General**.
- [x] Add scalar `mergeStateStatus` to `OverviewPrFields` and `OverviewItem::fingerprint()`, add configurable `RefreshCadence` to `RefreshEngine`, and refresh active pending-check / unknown-mergeability PR details faster than quiet PRs within the 400/500 rolling budget.
- [x] Fix `LiveActor` refresh scheduling on `SetFocused`, `RefreshOutcome::Coalesced`, and live config reload so active cadences apply immediately without keeping stale unfocused timers.
- [x] Add tests in `riposte-app` (`config.rs`, `github.rs`, `backend.rs`) and `riposte-gui` (`tests.rs`) covering `[refresh]` parsing/validation, `mergeStateStatus` fingerprinting, pending-check detail rotation, focus/coalesce rescheduling, and Settings editing.

## 4. Documentation, Verification, and Archive

- [x] Update `docs/configuration.md`, `docs/architecture.md`, and `site/src/docs.html` to reflect `[refresh]` and updated cadences.
- [x] Sync delta specs into `openspec/specs/` and archive the completed OpenSpec change.
- [x] Run `mise run check` and `mise run gui-check` and confirm all checks pass.
