## 1. Setup discovery progress

- [x] 1.1 Add `discover_setup_with_progress` in `crates/riposte-app/src/setup_doctor.rs` emitting ordered progress messages before each discovery phase (keeping `discover_setup` as a thin wrapper) and add unit test coverage.
- [x] 1.2 Flush immediate setup progress lines to `stderr` in `run_setup_command` (`crates/riposte/src/main.rs`) and add a CLI test verifying progress appears on `stderr` while `stdout` stays clean.

## 2. Backend generation-1 refreshing state

- [x] 2.1 Initialize `LiveActor.refreshing` from `cfg.auto_start_network_refresh` in `crates/riposte-app/src/backend.rs` and add unit test coverage.

## 3. Desktop onboarding and loading states

- [x] 3.1 Add `ShellState::Loading` and `AppShell::loading` in `crates/riposte-gui/src/main.rs` so live launches open the native window immediately with a centered startup loader while `live(...)` runs asynchronously.
- [x] 3.2 Update the startup screen in `crates/riposte-gui/src/main.rs` to show a calm missing-config welcome card (reserving the red `Details` error box for real failures), a compact spinner when retrying, and a non-focus-stealing `setup-pty-loader` overlay over the blank embedded setup terminal until first output renders.
- [x] 3.3 Add `Inbox::is_initial_loading()` and cold-start `awaiting_initial_board` queue auto-landing in `crates/riposte-gui/src/main.rs`, card skeletons and accurate empty-list copy in `sidebar.rs`, centered Details loader and **Open Settings** empty-state action in `board.rs`, and inline spinners for secondary loaders (`board.rs`, `week.rs`, `settings.rs`).

## 4. TUI first-run loading state

- [x] 4.1 Show `Loading pull requests...` in `crates/riposte-tui/src/views.rs` for desktop and phone empty lists when `refreshing && !has_cache` and add unit tests.

## 5. Tests, docs, and verification

- [x] 5.1 Add headless GPUI tests in `crates/riposte-gui/src/tests.rs` covering `ShellState::Loading`, calm missing-config vs error startup card, blank embedded setup PTY overlay, cold-start Inbox skeletons/spinner + first-populated-queue landing, and post-load empty state.
- [x] 5.2 Update `docs/gui-design.md` to document startup, setup, and cold-start loading states.
- [x] 5.3 Run `mise run check`, `mise run gui-check`, `mise run audit`, adversarial code review, and archive the OpenSpec change.
