# Tasks

## 1. Dependencies and architecture documentation

- [x] 1.1 Add `ratatui`, `crossterm` (`event-stream`), `futures-core`, and `insta` (dev-only) to workspace and `crates/riposte-tui/Cargo.toml` while keeping `riposte-core` and `riposte-app` strictly free of UI crates.
- [x] 1.2 Update `docs/architecture.md` active dependencies table (and `deny.toml` only if a transitive OSI permissive license is needed) and confirm `cargo deny check` passes cleanly.

## 2. Accessible themes, contrast math, and chrome glyphs (`riposte-tui::theme`)

- [x] 2.1 Implement `ThemeRole`, `ThemeMode`, `Theme`, `ThemeInput`, `ChromeGlyphs`, WCAG 2.2 relative luminance/contrast math, 256-color decoding, selected-row tint validation with `REVERSED` cursor fallback, ANSI bold-to-bright `UNDERLINED` replacement, 13-emoji vocabulary, and ambiguous-wide ASCII substitutions in `crates/riposte-tui/src/theme.rs`.
- [x] 2.2 Add automated numerical contrast tests across all 4 dark and 4 light reference backgrounds (RGB, 256, ANSI 16 with bold-brightening on/off, `NO_COLOR`, `NativePlain`), tint rejection, and both `unicode-width` modes for all 13 emojis.

## 3. RAII terminal lifecycle and interactive attach handoff (`riposte-tui::terminal`)

- [x] 3.1 Implement `TerminalOps`, `CrosstermOps`, `TerminalGuard`, chained `install_panic_hook`, and `suspend_for_handoff` in `crates/riposte-tui/src/terminal.rs`.
- [x] 3.2 Add deterministic unit tests covering enter/drop ordering, idempotent double restore, panic-hook restoration order, and suspend/resume handoff on both child success and failure.

## 4. Responsive layout geometry, views, and hit map (`riposte-tui::views`)

- [x] 4.1 Implement `HitLayer`, `HitTarget`, `HitRect`, `HitMap`, layout breakpoint solver (`< 38x16`, `>= 110`, `70..=109`, `38..=69`), top notice bands, header tabs with cramped fallbacks, attention groups, row-budget shedding tiers, grapheme-safe wrapping/ellipsizing, wide/medium/phone details views, and desktop footer in `crates/riposte-tui/src/views.rs`.
- [x] 4.2 Add unit tests verifying exact breakpoint coordinates, row shedding tiers, grapheme-safe Unicode handling, and hit-rectangle geometry.

## 5. Zero-CPU idle event loop, state management, and CLI wiring (`riposte-tui::app`, `riposte`)

- [x] 5.1 Implement `UiState`, stable `PrKey` selection survival, `Done today` 5-item cap with `m` expansion, `TuiApp`, `run_tui`, dynamic tab-title deduplication, and `attach_handoff` integration in `crates/riposte-tui/src/app.rs` and `crates/riposte-tui/src/lib.rs`.
- [x] 5.2 Wire `riposte [--demo]` in `crates/riposte/src/main.rs` to launch the baseline dashboard with graceful non-TTY handling.
- [x] 5.3 Add behavioral tests proving 0 idle redraws across virtual time, stable selection survival across reorder/merge/filter, `Done today` expansion, and keyboard navigation.

## 6. Golden snapshot matrix and final verification

- [x] 6.1 Implement the structured `insta` snapshot serializer (rows, compact style runs, cursor, hit rectangles) and complete baseline golden snapshot matrix in `crates/riposte-tui/tests/golden_baseline.rs`, reviewing and committing all `.snap` files.
- [x] 6.2 Sync and archive `dashboard-baseline` into `openspec/specs/dashboard-baseline/spec.md`, verify `cargo fmt --all`, `mise run check`, `mise run audit`, and confirm zero UI crates in `riposte-core` or `riposte-app`.
