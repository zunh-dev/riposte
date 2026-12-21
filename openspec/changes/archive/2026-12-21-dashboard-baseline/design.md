# Design

## Context

Issue #14 implements Riposte's baseline Ratatui dashboard in `crates/riposte-tui` strictly against the visual specification in `docs/design.md` and the crate/runtime boundaries in `docs/architecture.md`. It consumes `UiBackend` (`DashboardSnapshot`, `UserAction`, `AttachOutcome`), `TerminalHost`, `TerminalProbe`, and `ProgramRunner` from `riposte-app` while keeping `ratatui`, `crossterm`, and `insta` completely confined to `crates/riposte-tui`.

## Goals / Non-Goals

**Goals:**

- Guarantee crash-safe terminal setup/teardown (`TerminalGuard`), chained panic restoration, and clean suspend/resume interactive child-attach handoff tested deterministically via an injectable `TerminalOps` trait.
- Implement exact WCAG 2.2 luminance/contrast verification, truecolor/256/ANSI16/`NO_COLOR`/`NativePlain` theme resolution, selected-row tint validation, ANSI bold-to-bright `UNDERLINED` replacement, fixed 13-emoji vocabulary, and ambiguous-wide ASCII chrome substitutions.
- Render responsive Wide (`>= 110`), Medium (`70..=109`), Narrow/Phone (`38..=69`), and Too-Small (`< 38x16`) board and details layouts with exact `docs/design.md` geometry, row-budget shedding, grapheme-safe wrapping/truncation, and a unified half-open cell `HitMap`.
- Drive the TUI strictly via a zero-CPU idle `tokio::select!` event loop (0 redraws while idle) with stable `PrKey` selection survival, keyboard navigation, dynamic tab-title deduplication, and `riposte [--demo]` CLI wiring.
- Lock layout, styles, cursor, and hit-rectangle geometry with structured `insta` golden snapshots across the baseline matrix.

**Non-Goals:**

- Interactive decision modals (Question, Go ahead, Not yet, Stop, Agent picker, Find, Help, Notice sheet) and 500 ms mobile pointer tap-stability guard (scoped to `#15`; the unified `HitMap` and `HitLayer` types are designed now so `#15` builds directly on top without refactoring).
- Week metrics and report view rendering (scoped to `#17`–`#18`).

## Decisions

### Injectable `TerminalOps` for deterministic lifecycle and panic testing

`TerminalGuard` wraps a trait `TerminalOps` (`enter_raw_mode`, `leave_raw_mode`, `enter_alt_screen`, `leave_alt_screen`, `enable_mouse_capture`, `disable_mouse_capture`, `enable_bracketed_paste`, `disable_bracketed_paste`, `show_cursor`, `hide_cursor`, `flush`). Production uses `CrosstermOps` writing to stdout; tests inject a recording spy verifying exact enter/leave call ordering, idempotent double-restore, panic-hook ordering, and suspend/resume handoff around `ProgramRunner::run_interactive_handoff` without touching `/dev/tty`.

### Pure theme resolution decoupled from live probes

`Theme::resolve` accepts `ThemeInput` (`HostCapabilities`, optional `bold_brightens_ansi: Option<bool>`, optional custom palette overrides, and `ambiguous_wide: bool`). Contrast math (`wcag_contrast_ratio`, 256-color RGB decoding, tint blending) is pure and deterministic, validating every semantic role against the actual background and falling back role -> `Text` -> black/white -> `NativePlain`. `NO_COLOR` short-circuits first.

### Explicit cell-width measurement and unified `HitMap`

All text measurement, ellipsization, and word/grapheme wrapping in `views.rs` use `unicode-segmentation` and `unicode-width` (selecting `width_cjk` when `ambiguous_wide` is enabled, `width` otherwise). Every `render_dashboard` pass clears and populates a `HitMap` of half-open rectangles `[x, x+w) x [y, y+h)` tagged with `HitLayer` and `HitTarget` (tabs, PR rows, details actions, phone buttons, notices, footer hints), enabling both `#14` golden snapshot verification and `#15` pointer/tap dispatch.

### Rust-specific concerns

- **Terminal & panic safety:** `TerminalGuard` tracks active state with an `AtomicBool` so `Drop`, `restore()`, and the chained `std::panic::set_hook` (installed once via `std::sync::Once`) are idempotent and swallow I/O errors during teardown. `[profile.release]` retains `panic = "unwind"` (per `docs/architecture.md`).
- **Interactive attach handoff:** `suspend_for_handoff` drops the active `crossterm::event::EventStream` before restoring cooked mode and awaiting `ProgramRunner::run_interactive_handoff`, then unconditionally restores TUI mode (even on child error), calls `terminal.clear()`, dispatches `UserAction::Refresh { force_pr: None }`, and recreates `EventStream`.
- **Zero-CPU idle loop:** `TuiApp::run` uses `tokio::select!` over terminal events, `watch::Receiver::changed()`, and `CancellationToken::cancelled()` without polling timers; drawing occurs strictly when `dirty == true`.
- **Minimal dependencies:** `ratatui` uses `default-features = false, features = ["crossterm", "layout-cache"]` alongside `crossterm = "0.29"` (`event-stream`) and `futures-core` (already transitive via `crossterm`) polled via `std::future::poll_fn`, avoiding extra crate bloat and keeping `riposte-core` / `riposte-app` completely free of UI crates.
- **Safety & sanitization:** Zero `unsafe`, zero `unwrap`/`expect`/`panic` in production code, and defensive `riposte_core::clean` + grapheme-boundary truncation on every displayed string.

## Risks / Trade-offs

- **Cross-crate `crossterm` version alignment:** `ratatui 0.30` defaults to `crossterm 0.29`; pinning `crossterm = "0.29"` keeps a single version in `Cargo.lock` so `cargo-deny` reports zero duplicate-version warnings.
- **Snapshot volume vs reviewability:** Storing compact per-row style runs alongside rendered text and hit rectangles keeps `.snap` files concise, human-reviewable in code review, and sensitive to both visual and style/hitbox regressions.
