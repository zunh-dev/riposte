# Tasks

- [x] 1. Refine `Mergeability::Unstable` check classification in `riposte-core` (`pull.rs`, `board.rs`) to distinguish pending non-required checks from failures while keeping `is_merge_ready` fail-closed, and add unit tests.
- [x] 2. Update `riposte-app` (`store.rs`, `flows.rs`, `backend.rs`) to treat pending-only `Unstable` checks as `MissingEvidence` prior to verification, close abandoned session holds on `watch`/`state`, re-verify open holds on fresh routine PR detail refreshes, filter non-live holds out of `PrDetailSnapshot.open_hold` and background verification scheduling, and add unit/integration tests.
- [x] 3. Update `riposte-tui` (`app.rs`) so an already-open hold dialog freezes with `Hold expired. Nothing sent.` when its hold expires and leaves `detail.open_hold`.
- [x] 4. Fix `riposte-gui` Readiness icon first-line alignment and uniform `8px` spacing (`style.rs`, `board.rs`), gate hold callout/actions/launcher on active holds and check expiry in confirmation dialogs (`decisions.rs`, `launcher.rs`, `keys.rs`), and add GUI tests (`tests.rs`).
- [x] 5. Record the live-verified GitHub GraphQL `mergeStateStatus: UNSTABLE` + `PENDING` non-required check finding in `docs/architecture.md`, sync and archive the OpenSpec change, and verify `mise run gui-check` and `mise run check`.
