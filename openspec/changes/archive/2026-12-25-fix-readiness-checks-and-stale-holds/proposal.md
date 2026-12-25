# Proposal

## Why

Three connected bugs affect pull request readiness and hold presentation on live repositories:

1. **Misaligned desktop Readiness icons:** In the desktop Details pane, readiness entries used `.items_start()` directly on `15px` SVG glyphs next to `13px` text labels (`19px` line height), pinning icons `2px` above the first text line. Pending review rows omitted `.items_start()` and used a `7px` gap instead of `8px`, causing vertical and horizontal drift across the checklist and mid-paragraph floating when labels wrap.
2. **False check failure reports while optional checks are running:** Live read-only GitHub GraphQL queries confirm that `mergeStateStatus: "UNSTABLE"` is returned whenever a mergeable PR has non-passing optional (`isRequired: false`) checks — including when `statusCheckRollup.state` is `"PENDING"`, zero checks have failed, and one or more optional check runs are `IN_PROGRESS`. Riposte currently treats `Mergeability::Unstable` unconditionally as a check failure, displaying `No required checks` alongside a red `Check failures reported`, marking board rows as urgent `Checks failing`, and immediately superseding holds as `ChecksChanged`.
3. **Abandoned holds lingering as waiting for go-ahead:** When `riposte hold` exits abnormally without closing its open row, or when the session moves on to `riposte watch`, or when a PR later receives a new commit or manual approval on GitHub:
   - `riposte watch` leaves earlier open holds on that session open in SQLite.
   - Routine GitHub refreshes never re-verify already-verified open holds against freshly fetched PR details.
   - The backend surfaces expired, superseded, or abandoned open holds in `PrDetailSnapshot.open_hold`, and the desktop Details pane displays `"<Agent> is waiting for your go-ahead"` with active `Go ahead…` and `Not yet` controls even after the hold heartbeat expired (>= 90 seconds), the commit changed, and the user already approved the PR.

## What Changes

- **Desktop Readiness layout:** Align every Readiness icon vertically to the first line's height (`19px` for `13px` text) with a uniform `8px` gap and `.min_w_0()` wrapping across both readiness entries and pending reviews.
- **Unstable pending vs failing check classification:** Refine `Mergeability::Unstable` using the already-loaded commit checks: when loaded checks have zero failing entries and at least one pending entry, surface quiet `Checks running` across readiness, blockers, board rows, weekly stuck summaries, and hold verification (`MissingEvidence` until checks finish when not yet verified), while keeping `is_merge_ready` strictly fail-closed on `Mergeable` and preserving failure reporting whenever any check fails or `UNSTABLE` cannot be explained as pending.
- **Abandoned and stale hold cleanup and gating:**
  - Close open holds for the same `(session_id, pr_key)` when `riposte watch` starts, and close expired open holds when `riposte state` runs.
  - Re-verify open holds against freshly detailed PR snapshots during routine GitHub refreshes using a monotonic refresh sequence allocated before each refresh starts, so new commits, manual approvals, or changed checks supersede verified holds and newly green checks verify pending holds at zero extra API cost.
  - Expose a hold in `PrDetailSnapshot.open_hold` (and desktop go-ahead callout/shortcuts/launcher) only while the hold is open, has a fresh heartbeat (< 90 seconds), is not superseded, belongs to an open PR, and its session is neither stopped nor watching; ensure open desktop and terminal confirmation dialogs fail closed with `Hold expired. Nothing sent.` if a hold expires while open.
- **Prove-First documentation:** Record the live-verified GitHub GraphQL `mergeStateStatus: UNSTABLE` + `statusCheckRollup.state: PENDING` finding in `docs/architecture.md`.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `pull-request-state-and-attention`: Distinguish pending vs failing non-required checks under `Mergeability::Unstable` so running optional checks report `Checks running` rather than `Check failures reported` / `Checks failing` while remaining fail-closed for merge readiness.
- `skill-workflow-cli`: Treat `Mergeability::Unstable` with only pending loaded checks as incomplete check evidence before verification (and `ChecksChanged` after verification), re-verify open holds on fresh routine PR detail refreshes, and close abandoned session holds when `watch` starts or expired holds when `state` runs.
- `desktop-inbox`: Align Readiness checklist icons vertically with the first line of text across single-line and wrapped entries, hide expired, superseded, or abandoned holds from the Details go-ahead callout, and fail closed with `Hold expired. Nothing sent.` when a hold expires while a confirmation dialog is open.

## Impact

- `crates/riposte-core/src/pull.rs`, `crates/riposte-core/src/board.rs`: add pure unstable-check classification (`Pending` vs `Failing`) and tests across blockers, readiness, overview facts, and board classification.
- `crates/riposte-app/src/store.rs`, `crates/riposte-app/src/flows.rs`, `crates/riposte-app/src/backend.rs`: add session hold cleanup on `watch`/`state`, pending-unstable hold verification handling, routine-refresh hold re-verification, live-hold filtering for `PrDetailSnapshot.open_hold` and background verification scheduling, and unit/integration tests.
- `crates/riposte-tui/src/app.rs`: preserve `Hold expired. Nothing sent.` when an already-open hold dialog's hold expires and leaves `detail.open_hold`.
- `crates/riposte-gui/src/style.rs`, `crates/riposte-gui/src/board.rs`, `crates/riposte-gui/src/decisions.rs`, `crates/riposte-gui/src/launcher.rs`, `crates/riposte-gui/src/keys.rs`, `crates/riposte-gui/src/tests.rs`: align Readiness icons to first-line height with uniform `8px` gap, gate hold UI on active holds, check hold expiry in `blocked`/`same_plan`/`hold_form`, and add geometry and stale-hold UI tests.
- `docs/architecture.md`: record the verified `mergeStateStatus: UNSTABLE` + `PENDING` non-required check behavior in the Prove-First table.
