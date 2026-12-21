# Proposal

## Why

Issue #13 establishes Riposte's frontend-agnostic `UiBackend` boundary, its live async actor (`LiveBackend`), its deterministic zero-I/O `DemoBackend`, and the `riposte list` CLI command. Every presentation client — the Ratatui TUI (`#14`–`#15`), Week screen (`#17`–`#18`), and any future native desktop GUI — subscribes to one coherent `DashboardSnapshot` stream and dispatches typed `UserAction` intents targeting stable identities without any UI crate leaking into `riposte-app`.

## What Changes

- Implement `crates/riposte-app/src/backend.rs` defining `UiBackend`, `DashboardSnapshot` (covering the complete `docs/design.md#backend-handoff` inventory), `UserAction`, `ActionOutcome`, `BackendError`, and `LiveBackend` backed by a dedicated async actor loop.
- Wire `LiveBackend` to publish cached SQLite snapshots immediately on startup, poll `PRAGMA data_version` at `<= 500 ms` intervals, trigger automatic prioritized read-only hold verification for new or `CacheLag` open holds, watch live configuration reloads with monotonic `AutoExposure` acknowledgement, evaluate and route alerts via `TerminalHost`, and flush in-flight decisions on graceful `shutdown()` (up to 2 s).
- Implement `crates/riposte-app/src/demo.rs` providing an offline deterministic `DemoBackend` with frozen clock, zero I/O, invented `acme/*` fixtures across all 4 attention groups, all 4 coding agents, 6+ Done today entries, overdue verified hold, open multi-option question, distinct provider resolution sources, and full in-memory `UiBackend::dispatch` interactivity.
- Wire `riposte list [--json] [--team <KEY>] [--known] [--demo]` into `crates/riposte/src/main.rs` (adding planned `serde_json` to `crates/riposte/Cargo.toml`).

## Capabilities

### New Capabilities

- `ui-backend-and-list`: Frontend-agnostic `UiBackend` snapshot/action actor contract, `LiveBackend`, offline deterministic `DemoBackend`, and `riposte list` CLI command.

### Modified Capabilities

None.

## Impact

- Implements `crates/riposte-app/src/backend.rs` and `crates/riposte-app/src/demo.rs` with zero UI/terminal crate dependencies.
- Extends `crates/riposte-app/src/store.rs` with batch open-question loading for coherent snapshot assembly.
- Updates `crates/riposte/Cargo.toml`, `crates/riposte/src/main.rs`, and `docs/architecture.md`.
