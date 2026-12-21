# Design

## Context

Issue #13 implements the frontend-agnostic `UiBackend` boundary in `crates/riposte-app/src/backend.rs`, the deterministic `DemoBackend` in `crates/riposte-app/src/demo.rs`, and `riposte list` in `crates/riposte/src/main.rs`. The complete field checklist and actor boundaries are defined in `docs/design.md` (`## Backend handoff`) and `docs/architecture.md` (`## Core trait boundaries`).

## Goals / Non-Goals

**Goals:**

- Expose `UiBackend` via `tokio::sync::watch::Receiver<Arc<DashboardSnapshot>>`, `dispatch(UserAction)`, `attach_handoff(&SessionTarget)`, and `shutdown()` with zero Ratatui, Crossterm, or GUI types crossing the boundary.
- Publish an initial snapshot immediately from cached SQLite state before hitting GitHub, then publish strictly monotonic `generation` increments on every state change.
- Automatically verify newly observed or `CacheLag` open hold revisions via prioritized single-PR read-only GitHub refresh (`flows::fetch_and_verify_hold_revision` + `HoldVerificationTracker`), keeping `Go` disabled until `Verified`.
- Make `DemoBackend` 100% deterministic and offline (frozen local clock, zero filesystem/network/subprocess access) while supporting every interactive `UserAction` in memory for `--demo` and `#14`–`#15` golden snapshot tests.
- Provide `riposte list [--json] [--team <KEY>] [--known] [--demo]` using the exact board ordering and plain-English status sentences.

**Non-Goals:**

- Ratatui terminal rendering, layout, key/mouse hitboxes, or `TerminalGuard` (`#14`–`#15`).
- Eight-week GitHub historical backfill and weekly report prose generation (`#17`–`#18`; extensible `WeekSnapshot` and `ReportSnapshot` placeholders are carried in `DashboardSnapshot` so `#17`–`#18` plug in cleanly without breaking `UiBackend`).

## Decisions

### Coherent actor-owned snapshot publication (`LiveBackend`)

`LiveBackend` runs one background Tokio actor task owning the `RefreshEngine`, `ConfigReloader`, `HoldVerificationTracker`, alert pending-quiet state, `watch::Sender<Arc<DashboardSnapshot>>`, and a bounded `mpsc` command channel. Every mutation (SQLite `PRAGMA data_version` change, config reload, scheduled or immediate refresh, hold verification completion, or dispatched `UserAction`) rebuilds one consistent `DashboardSnapshot`, increments `generation`, evaluates alerts, updates the terminal tab title when the count or emoji flag changes, and broadcasts via `watch::Sender`.

### Extensible Week and Report snapshot fields

`DashboardSnapshot` includes structured `WeekSnapshot` and `ReportSnapshot` fields mirroring the `#17`/`#18` rows in `docs/design.md#backend-handoff`. In `#13`, `LiveBackend` populates available cached report records from SQLite and returns explicit, honest refusal messages for not-yet-implemented `WriteReport` / `OpenReport` flows, while `DemoBackend` supplies realistic invented Week and Report data so `#14`/`#15`/`#17` screens can develop against one stable `UiBackend` signature.

### Rust-specific concerns

- **Async vs blocking SQLite:** All SQLite reads and writes go through `SqliteStore`'s dedicated OS thread; `LiveBackend` polls `PRAGMA data_version` asynchronously (default `500 ms`, injectable for fast deterministic tests with `tokio::time::pause()`).
- **Graceful shutdown:** `shutdown()` sends a drain command over the actor channel and awaits completion of in-flight `AnswerQuestion` and `DecideHold` commands up to a 2-second deadline before cancelling background loops.
- **No-panics & sanitization:** All snapshot fields, error messages, action outcomes, and `riposte list` plain/JSON outputs pass `riposte_core::clean`, with zero `unsafe`, `unwrap`, `expect`, or `panic` in production code.
- **Zero GitHub writes:** `LiveBackend` only invokes `RefreshEngine` and `flows::fetch_and_verify_hold_revision` (strictly read-only `ReadOnlyQuery`), never writing to GitHub.

## Risks / Trade-offs

- **Provider readiness probing cost:** Probing all four agent CLIs spawns short auth checks; `LiveBackend` performs readiness probing asynchronously and caches the latest four-provider array inside the actor, refreshing it on startup, config reload, and explicit refresh rather than every 500 ms `data_version` tick.
