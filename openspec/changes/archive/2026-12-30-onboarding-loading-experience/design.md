## Context

New users launching Riposte for the first time cross four sequential phases before seeing their pull requests:

1. Desktop process launch and SQLite/config initialization (`riposte-gui::main` → `live()`).
2. First-run setup card and embedded `riposte setup` discovery (`AppShell` → `setup-pty` → `riposte setup` → `discover_setup`).
3. Transition from setup exit 0 into `LiveBackend::start` and `Inbox::new`.
4. Initial read-only GitHub GraphQL overview and batched detail refresh (`LiveActor` → `Inbox` or `riposte-tui`).

Previously, each of these four boundaries had multi-second silent gaps or misleading empty states.

## Goals / Non-Goals

**Goals:**

- Show visible, calm, reduced-motion-safe progress within one frame at every phase of first-run onboarding.
- Reuse existing `gpui_cn::Spinner` and `gpui_cn::Skeleton` components without adding any new dependencies.
- Keep all GitHub access strictly read-only, keep `riposte-core` pure, and preserve all existing CLI `stdout` formats and GUI test action IDs.

**Non-Goals:**

- Changing the interactive setup prompts, TOML generation format, or `riposte setup` CLI flags.
- Adding onboarding wizards or multi-step modal tutorials beyond clarifying the existing setup flow.

## Decisions

### 1. Non-blocking desktop launch via `ShellState::Loading`

`main()` creates the Tokio runtime and opens the GPUI window immediately with `AppShell::loading(...)` instead of calling `runtime.block_on(live(...))` synchronously. `AppShell::loading` spawns `live(...)` onto the Tokio runtime and transitions to `ShellState::Ready` or `ShellState::Startup` on completion. Existing `AppShell::new(initial, ...)` remains intact for deterministic demo mode and unit tests.

### 2. Calm missing-config welcome card vs genuine error Details

In `ShellState::Startup { setup: None, .. }`, missing configuration (`not found` / `no such file`) is the expected path for a brand-new user. Instead of framing it inside a red `Details` error panel, the card renders `Welcome to Riposte` with a calm note explaining what setup discovers and where `config.toml` will be saved. Real configuration syntax or startup failures retain `Riposte couldn't start` and the red `Details` box. All existing action buttons (`Run setup`, `Retry`, `Try demo mode`, `Quit`, `Copy command`) retain their exact IDs and layout.

### 3. Dual-layer setup progress: CLI `stderr` flushing + blank-PTY overlay

- **`riposte-app::setup_doctor`**: Introduce `discover_setup_with_progress(..., mut on_progress: impl FnMut(&str))` emitting ordered plain-English step labels before each phase (90-day GitHub PR query, local Git clone scan, agent binary check, Rex session check). `discover_setup` delegates to it with a no-op callback.
- **`riposte setup`**: Write and flush `"Preparing Riposte setup..."` and each step label to `stderr` immediately so both standalone terminal users and the embedded desktop PTY see live progress without polluting `stdout` previews.
- **Desktop embedded PTY**: Even before the companion CLI flushes its first byte (for example during first-launch macOS Gatekeeper / dyld verification), if `!term.ended && term.failed.is_none() && !retrying` and every terminal frame row is blank (`rows.iter().all(|r| r.text.trim().is_empty())`), render an absolute-positioned non-focus-stealing overlay (`setup-pty-loader`) with `gpui_cn::Spinner` over the terminal surface and hide it automatically once any text renders.

### 4. Accurate generation-1 `refreshing` state in `LiveBackend`

`LiveActor` initializes `refreshing: cfg.auto_start_network_refresh`. Because `LiveActor::run` schedules the first refresh at `Instant::now()` and `spawn_background_refresh` deduplicates via `self.refresh_engine.take()` rather than `self.refreshing`, generation 1 accurately reports `refresh.refreshing = true` without interfering with refresh execution, preventing the brief `"Refresh to load pull requests"` flash before generation 2.

### 5. Cold-start Inbox skeletons, Details spinner, and first-populated-queue landing

- Define `Inbox::is_initial_loading()`: `board.items.is_empty() && !has_cache && !signed_out && offline_since.is_none() && is_refreshing()`.
- While `is_initial_loading()` is true:
  - The board column (`sidebar.rs`) renders `inbox-loading-skeletons` with 4 card-shaped `gpui_cn::Skeleton` placeholders matching real PR card geometry (static at reduced opacity under reduced motion).
  - Details (`board.rs`) renders `inbox-loading-state` with `gpui_cn::Spinner` (`inbox-loading-spinner`), `Loading your pull requests…`, and a concise subtitle.
- Track `awaiting_initial_board: bool` initialized to `snapshot.board.items.is_empty() && !snapshot.refresh.has_cache`. Clear it on any explicit queue/team/search interaction or once the first populated/cached snapshot arrives. If the first snapshot after cold start contains items while `awaiting_initial_board` is still true, set `self.category = Some(items[0].group)` so new users land on the first populated queue in attention order rather than an empty `Needs you 0` queue.
- When `board.items` is genuinely empty after a completed refresh (`has_cache && !refreshing`), Details offers **Open Settings** alongside **Refresh**, and `sidebar.rs` only shows search-specific empty copy when `!self.query.is_empty()`.
- Add inline compact `gpui_cn::Spinner` indicators beside secondary loading messages (`Loading PR details…`, `Loading earlier weeks…`, and Settings → Health `Running diagnostics…`).

### 6. TUI uncached loading copy

In `crates/riposte-tui/src/views.rs`, both desktop and phone empty-list paths check `snapshot.refresh.refreshing && !snapshot.refresh.has_cache` before falling back to `"No open pull requests."` and render `"Loading pull requests..."`.

## Risks / Trade-offs

- **Risk: `LiveBackend` tests expecting generation 1 `refreshing == false`.** Mitigation: `auto_start_network_refresh` defaults to `false` in isolated cache-only backend tests; verify all existing `riposte-app` tests pass and add an explicit test covering `auto_start_network_refresh: true`.
- **Risk: Blank-PTY overlay swallowing keyboard input if setup prints whitespace or prompts early.** Mitigation: The overlay is visually layered without capturing focus, `term.state` retains keyboard focus from mount, and the overlay disappears as soon as any non-whitespace character appears in any terminal row.
- **Risk: Reduced-motion regressions or idle CPU usage.** Mitigation: `gpui_cn::Spinner` and `gpui_cn::Skeleton` are both gated by `Theme::holds_still(cx)` / `cx.reduce_motion()` and are only mounted while loading is actively in progress; once loaded, zero animated loader elements remain in the tree.
