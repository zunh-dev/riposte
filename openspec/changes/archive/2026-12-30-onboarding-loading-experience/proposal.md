## Why

First-run users opening Riposte on a clean machine can stare at an empty window, a blank black embedded setup terminal, or a misleading empty queue for several seconds before any feedback appears:

1. `riposte-gui` blocks synchronously in `runtime.block_on(live(...))` before opening the native window.
2. When `config.toml` is missing on first launch, the startup card frames normal setup inside a red error panel instead of a calm onboarding card.
3. Clicking **Run setup** launches `riposte setup` inside an embedded terminal while `discover_setup` runs 90-day GitHub GraphQL queries, walks up to ten local developer directories running `git`, and probes agent binaries and Rex for 5–15+ seconds without printing a single byte.
4. Immediately after setup succeeds, `LiveBackend::start` publishes generation 1 with `refreshing: false` even when automatic startup refresh is enabled, causing a brief `"Refresh to load pull requests"` flash before generation 2 starts, followed by an empty PR list column and plain unstyled text in Details while the initial GitHub sync runs.
5. When a cold-start Inbox finishes its first refresh and the user has PRs only in `Waiting` or `Delegated` (zero in `Needs you`), the Inbox remains stranded on an empty `Needs you 0` queue instead of opening the first populated queue in attention order.
6. The terminal dashboard (`riposte-tui`) renders `"No open pull requests."` during an uncached initial refresh on both desktop and phone layouts.

## What Changes

- **Async desktop startup loader:** Open the `riposte-gui` window immediately in `ShellState::Loading` with the Riposte brand mark and a reduced-motion-aware `gpui_cn::Spinner` while `live(...)` initializes asynchronously on Tokio.
- **Calm first-run setup card:** Render a welcoming missing-config onboarding card (`Welcome to Riposte`) without a red error box while keeping the red `Details` box strictly for malformed configuration or genuine startup failures, and show a spinner when checking/retrying.
- **Live setup discovery progress & blank-PTY overlay:** Add `discover_setup_with_progress` in `riposte-app::setup_doctor`, flush immediate step-by-step progress lines to `stderr` in `riposte setup` before each discovery stage, and display a centered `gpui_cn::Spinner` overlay over the embedded setup terminal until its first visible output renders (plus a header spinner while transitioning into Inbox).
- **Accurate generation-1 refresh flag:** Initialize `LiveActor.refreshing` from `cfg.auto_start_network_refresh` so generation 1 reflects the immediate startup refresh without flashing an idle prompt.
- **Cold-start Inbox skeletons, spinner, and initial queue landing:** Render pulsing `gpui_cn::Skeleton` PR card placeholders in the board column and a centered `gpui_cn::Spinner` state in Details during uncached initial loads (automatically static under reduced motion), auto-open the first populated queue in attention order once the first cold-start board arrives (unless the user already interacted with filters), add **Open Settings** alongside **Refresh** on a genuinely empty post-load Inbox, keep search-empty copy scoped to active search queries, and add inline compact spinners to secondary loading indicators (PR details, Week earlier-weeks backfill, Settings Health diagnostics).
- **TUI first-run loading status:** Render `Loading pull requests...` in `riposte-tui` desktop and phone empty states whenever `refreshing && !has_cache` (and neither signed out nor offline).

## Capabilities

### New Capabilities

- None (refines existing desktop, CLI setup, backend snapshot, and TUI baseline capabilities).

### Modified Capabilities

- `desktop-inbox`: Immediate startup loader, welcoming first-run onboarding card, embedded setup blank-terminal loader overlay, cold-start PR list skeletons and Details spinner, cold-start auto-landing on first populated queue, genuine empty-board actions, and inline secondary loaders.
- `setup-and-doctor`: Immediate flushed step-by-step discovery progress on stderr during `riposte setup` while keeping stdout clean for previews and prompts.
- `ui-backend-and-list`: Generation 1 snapshot reports `refresh.refreshing = true` when automatic startup network refresh is enabled.
- `dashboard-baseline`: Desktop and phone TUI views render `Loading pull requests...` during an uncached initial refresh instead of `No open pull requests.`.

## Impact

- `crates/riposte-app/src/setup_doctor.rs`: Adds `discover_setup_with_progress` (keeping `discover_setup` as a thin wrapper).
- `crates/riposte/src/main.rs`: Flushes step-by-step setup discovery progress to `stderr` before each discovery stage.
- `crates/riposte-app/src/backend.rs`: Initializes `LiveActor.refreshing` from `cfg.auto_start_network_refresh`.
- `crates/riposte-gui/src/main.rs`, `sidebar.rs`, `board.rs`, `week.rs`, `settings.rs`, `tests.rs`: Adds `ShellState::Loading`, calm first-run onboarding card, embedded setup blank-PTY overlay, cold-start skeletons/spinner/auto-queue landing, post-load empty-state polish, secondary inline spinners, and headless GPUI tests.
- `crates/riposte-tui/src/views.rs`: Shows `Loading pull requests...` when uncached and refreshing across desktop and phone views.
- `docs/gui-design.md`: Documents the desktop startup, setup, and cold-start loading experience.
- Zero new dependencies: uses `gpui_cn::Spinner` and `gpui_cn::Skeleton` already provided by `gpui-cn 0.9` with built-in 30 fps shared `LoopClock` and reduced-motion stillness.
