# Proposal

## Why

Issue #14 builds Riposte's baseline Ratatui terminal dashboard on top of the frontend-agnostic `UiBackend` boundary (`#13`) and the finalized terminal design reference (`docs/design.md`). Before interactive decision modals and mobile touch gestures land in `#15`, the dashboard must guarantee crash-safe terminal lifecycle management, verified WCAG-compliant themes across all terminal color depths, exact responsive cell geometry across desktop and phone viewports, zero-CPU idle rendering, and comprehensive golden snapshot coverage.

## What Changes

- Implement RAII terminal lifecycle management (`crates/riposte-tui/src/terminal.rs`) with raw mode, alternate screen, mouse capture, bracketed paste, idempotent `Drop` teardown, a chained panic hook that restores cooked mode before printing panic output, and an explicit interactive child-attach suspend/resume handoff.
- Implement the accessible theme and contrast system (`crates/riposte-tui/src/theme.rs`) covering dark/light RGB, 256-color, ANSI 16, `NO_COLOR`, and `NativePlain` modes, WCAG 2.2 contrast enforcement (`>= 5.0` normal, `>= 4.5` selected), selected-row tint validation with cursor-only `REVERSED` fallback, ANSI bold-to-bright `UNDERLINED` replacement, the fixed 13-emoji vocabulary, and ambiguous-wide ASCII chrome substitutions.
- Implement responsive board and details views (`crates/riposte-tui/src/views.rs`) with exact breakpoints (`< 38x16` too-small, `>= 110` wide, `70..=109` medium, `38..=69` narrow), notice bands, team tabs, attention groups, row-budget shedding, grapheme-safe truncation/wrapping, and a unified half-open cell hit map.
- Implement the zero-CPU idle event loop and local UI state (`crates/riposte-tui/src/app.rs`) driven solely by `tokio::select!` over terminal input, backend snapshot updates, and cancellation signals, with stable selection survival and dynamic tab-title syncing, wired into `riposte [--demo]`.
- Add `ratatui`, `crossterm` (`event-stream`), `futures-core`, and `insta` (dev-only) strictly inside `crates/riposte-tui` (and workspace dependencies), update `docs/architecture.md`, and add unit tests plus `insta` golden snapshots.

## Capabilities

### New Capabilities

- `dashboard-baseline`: Baseline Ratatui terminal dashboard, RAII terminal lifecycle and interactive attach handoff, WCAG-verified accessible themes and chrome glyphs, responsive desktop/phone board and details layout with unified hit mapping, zero-CPU idle event loop, and golden snapshot verification.

### Modified Capabilities

None.

## Impact

- Implements `crates/riposte-tui` (`terminal.rs`, `theme.rs`, `views.rs`, `app.rs`, `lib.rs`) and wires `riposte [--demo]` in `crates/riposte/src/main.rs`.
- Keeps `crates/riposte-core` and `crates/riposte-app` strictly free of UI and terminal crates.
- Adds `ratatui`, `crossterm`, `futures-core`, and dev-only `insta` to `Cargo.toml` and `crates/riposte-tui/Cargo.toml`, documented in `docs/architecture.md`.
