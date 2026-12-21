# Tasks

## 1. Pure ISO week, working-hours intervals, metrics, trends, and sparklines (`riposte-core::week`)

- [x] 1.1 Implement validated `IsoWeek` parsing, formatting, 53-week shifting, wide/compact date-range labels, rolling 8-week windows, and exact active-interval working-hours calculation excluding draft and closed periods in `crates/riposte-core/src/week.rs`.
- [x] 1.2 Implement `compute_weekly_metrics`, `render_sparkline`, and `is_report_reminder_due` covering medians, bot-aware rounds vs human-only first review, direct-only review responses, distinct multi-agent PR totals, stuck PR detection, plain-word trends (`>= 3` samples and `>= 20%` delta), and unit + `proptest` suites.

## 2. Read-only budgeted historical backfill and SQLite queries (`riposte-app`)

- [x] 2.1 Add read-only bulk event/question/watermark loading helpers to `crates/riposte-app/src/store.rs` and the read-only eight-week GraphQL backfill query (zero comment bodies) with `< 1,000` remaining-quota deferral and atomic rolling budget reservations in `crates/riposte-app/src/github.rs`.
- [x] 2.2 Wire `LiveBackend` and `DemoBackend` in `crates/riposte-app/src/backend.rs` and `crates/riposte-app/src/demo.rs` for live metrics computation, non-blocking background backfill, interactive 8-week navigation, and Week-visit reminder clearance.

## 3. CLI and responsive Week TUI (`riposte`, `riposte-tui`)

- [x] 3.1 Add `riposte week [YYYY-WNN] [--json] [--demo]` in `crates/riposte/src/main.rs` with strict ISO week and future-week validation (exit code 2) and clean offline degradation.
- [x] 3.2 Implement the wide (`120x36`), medium (`80x28`), and phone (`42x24`, `38x16`) Week view in `crates/riposte-tui/src/week_view.rs`, wire Week entry/navigation/hit targets in `crates/riposte-tui/src/app.rs` and `dialogs.rs`, and add the full `insta` golden snapshot and behavioral suite in `crates/riposte-tui/tests/golden_week.rs`.

## 4. Verification

- [x] 4.1 Run `cargo fmt --all`, `mise run check`, and `mise run audit`, verifying zero UI crates in `riposte-core` and `riposte-app`, zero GitHub mutations, and zero private names.
