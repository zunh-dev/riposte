# Tasks

## 1. Sanctioned subprocess boundary and clock abstraction

- [x] 1.1 Implement `Clock` (`SystemClock`, `FakeClock`), `ProgramSpec`, `ProgramOutput`, `ProgramError`, `ProgramStream`, `ProgramRunner`, `SystemProgramRunner` (sole `#[expect(clippy::disallowed_types)]`), and `run_interactive_handoff` in `crates/riposte-app/src/program.rs`.
- [x] 1.2 Add unit tests verifying argv-only execution, timeout killing, missing binary classification, stdin piping, and `kill_on_drop(true)` stream behavior.

## 2. Read-only GraphQL guard and GitHub reader

- [x] 2.1 Implement `ReadOnlyQuery` lexer in `crates/riposte-app/src/github.rs` rejecting `mutation` and `subscription` while skipping comments, quoted strings, and block strings, with comprehensive unit tests.
- [x] 2.2 Implement `GitHubReader`, `GhCliReader` (rate-limit parsing, auth/offline/rate-limit error classification), `FixtureReader`, and `detect_event_stream_support` (defaulting cleanly to 90 s polling).

## 3. Two-step refresh engine and fixture tests

- [x] 3.1 Implement `RefreshEngine` with 4-bucket overview query, overview fingerprinting, incremental 4-PR batched detail query, stale-4 rotation (`>= 5 min`), `riposte_core::clean` sanitization without comment bodies, atomic SQLite budget integration, 5 s coalescing (with per-revision hold bypass), 60 s / 5 min cadence, `< 500` backoff, `< 1,000` backfill deferral, and `load_cached_snapshot`.
- [x] 3.2 Add recorded sanitized fixture tests (`acme/web-app`, `acme/api`, `acme/design-kit`, Mina, Jonas, Aiko) exercising the full two-step refresh lifecycle, batching, stale rotation, budget limits, rate-limit backoff, auth error handling, and cached startup round-trip.
- [x] 3.3 Run `mise run check` and `mise run audit` and verify all workspace checks pass.
