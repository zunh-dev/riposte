# Design

## Context

See [proposal.md](proposal.md) for motivation and scope, and [`docs/architecture.md`](../../../../docs/architecture.md) for crate boundaries (`riposte-core` pure, `riposte-app` UI-free, `riposte-tui` owns Ratatui rendering) and the shared SQLite WAL event store.

## Goals / Non-Goals

**Goals:**

- Reconstruct active ready-and-open PR intervals purely from lifecycle events (`Opened`, `ConvertedToDraft`, `MarkedReadyForReview`, `Closed`, `Reopened`, `Merged`) so draft and closed periods never enter `ready -> merged`, `first human review`, or `stuck` working-hour calculations.
- Compute all eight-week series, medians, trends, agent shares, and stuck PR lists purely on demand from raw stored snapshots, `stories` events, `sessions`, and `questions` — never persisting derived aggregates.
- Enforce the shared SQLite GraphQL budget (pausing/deferring before 400/500 pts/hr) and the `< 1,000` remaining-quota deferral guard during eight-week historical backfill so live refreshes and `riposte watch` are never starved.
- Render the exact wide, medium, and phone Week wireframes from `docs/design.md#week` in a dedicated `crates/riposte-tui/src/week_view.rs` module while preserving pinned `finish = "auto"` banners above Week.

**Non-Goals:**

- Persisting derived weekly aggregates in SQLite.
- Ranking or comparing teammates.
- Introducing new workspace dependencies.

## Decisions

### Active-interval working-hours calculation in `riposte-core::week`

All lifecycle transitions are ordered chronologically and folded into disjoint `(start, end)` intervals during which the pull request is both open and non-draft. `WorkingCalendar` sums working seconds across those intervals within `[me].work_days` and `[me].work_hours`, excluding `[me].days_off`, and resolving DST spring-forward/fall-back boundaries via `jiff`.

### Read-only budgeted historical backfill in `riposte-app`

`GitHubReader` gains a strictly read-only `fetch_backfill_prs` query validated through `ReadOnlyQuery` (metadata, reviews, review requests, and timeline events only — zero comment bodies). Backfill reserves worst-case points through `SqliteStore::reserve_graphql_points` with `is_stale_reread = true` so it automatically yields once rolling spend approaches the 400 pts/hr threshold, defers cleanly when remaining quota is below 1,000 points, writes raw PR metadata and `stories` events, and records per-owner `past` watermarks.

### Dedicated Week renderer (`crates/riposte-tui/src/week_view.rs`)

Separating Week rendering from `dialogs.rs` keeps layout splits (`[L(2), M(6), L(4), L(2)]` on desktop; `[L(3), M(7), L(3)]` on phone with fixed `← Back | Older | Newer | ▲ more | ▼ more` zones), sparklines, and hit targets (`WeekOlder`, `WeekNewer`, `WeekWriteReport`, `WeekOpenReport`, `ModalBack`, paging) maintainable and independently testable.

### Rust-specific concerns

- **Async vs blocking SQLite:** All bulk reads for Week computation (`load_snapshots`, `load_all_story_events`, `load_sessions`, `load_all_questions`, `load_all_backfill_watermarks`) execute on the dedicated SQLite actor thread; heavy network backfill runs on a cancellable background Tokio task so the `LiveBackend` actor loop never stalls.
- **Unicode width & sanitization:** External PR titles and waiting summaries pass `riposte_core::clean::clean_single_line`, display fitting uses `Theme::display_width`, and ambiguous-wide hosts swap sparklines `▁▂▃▄▅▆▇█` to `12345678` and `·` to `.`.
- **Zero `unsafe` & strict lints:** Production code contains zero `unsafe`, `unwrap`, `expect`, `panic`, or stdout/stderr macros.

## Risks / Trade-offs

- **Backfill pagination vs hourly quota:** Bounding backfill per owner to the eight-week search window and stopping immediately if rolling spend approaches 400 pts/hr or remaining quota falls below 1,000 keeps live dashboard responsiveness intact, while surfacing cached numbers and a clear low-quota deferred state.
