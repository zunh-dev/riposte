# Tasks

## 1. Store batch helpers for coherent backend snapshots (`riposte-app::store`)

- [x] 1.1 Add `load_open_questions` (and latest holds/questions lookup helpers) to `SqliteStore` in `crates/riposte-app/src/store.rs`.

## 2. Frontend-agnostic UI backend and live actor (`riposte-app::backend`)

- [x] 2.1 Define `DashboardSnapshot` (covering `docs/design.md#backend-handoff`), `UserAction`, `ActionOutcome`, `BackendError`, and the `UiBackend` trait in `crates/riposte-app/src/backend.rs` with zero UI/terminal crate dependencies.
- [x] 2.2 Implement `LiveBackend` with cached startup publication, `<= 500 ms` `PRAGMA data_version` polling, automatic prioritized hold verification, live `ConfigReloader` + `AutoExposure` tracking, alert evaluation/routing via `TerminalHost`, and 2-second graceful `shutdown()` flushing.
- [x] 2.3 Add deterministic async tests using `FakeClock`, `FixtureReader`, `StubProbe`, `RecordingHost`, and `tokio::time::pause()`.

## 3. Deterministic offline demo backend (`riposte-app::demo`)

- [x] 3.1 Implement `DemoBackend` in `crates/riposte-app/src/demo.rs` with frozen local clock, zero I/O, invented `acme/*` / `WEB`/`API`/`KIT` / Mina/Jonas/Aiko fixtures across all 4 groups (`>= 6` Done today), all 4 coding agents, verified hold, multi-option question, distinct launch sources, and full in-memory `UiBackend::dispatch` support.
- [x] 3.2 Add unit tests asserting zero external I/O, deterministic snapshots, all 4 groups and 4 providers, and interactive action transitions.

## 4. `riposte list` CLI and OpenSpec finalization

- [x] 4.1 Add planned `serde_json` to `crates/riposte/Cargo.toml`, update `docs/architecture.md`, and implement `riposte list [--json] [--team <KEY>] [--known] [--demo]` in `crates/riposte/src/main.rs` with CLI tests.
- [x] 4.2 Sync and archive `ui-backend-and-list` into `openspec/specs/ui-backend-and-list/spec.md` and verify `mise run check` and `mise run audit`.
