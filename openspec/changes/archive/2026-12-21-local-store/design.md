# Design

## Context

Issue #4 implements `crates/riposte-app/src/store.rs`, providing the shared SQLite WAL database used by the TUI dashboard, future GUI clients, and short-lived coding agent skill subcommands (`state`, `watch`, `hold`, `ask`, `history`, `done`). Architecture constraints and table inventory are settled in `docs/architecture.md`.

## Goals / Non-Goals

**Goals:**

- Isolate all synchronous `rusqlite` FFI calls inside a single dedicated OS thread (`riposte-sqlite`) owning the `rusqlite::Connection`, fronted by a cheaply cloneable async `SqliteStore` handle (`tokio::sync::mpsc` + `tokio::sync::oneshot`).
- Enforce `PRAGMA journal_mode = WAL`, `PRAGMA busy_timeout = 5000`, `PRAGMA synchronous = NORMAL`, and `PRAGMA foreign_keys = ON` on open, wrapping all mutations in short `BEGIN IMMEDIATE` transactions.
- Enforce Unix `0700` directory permissions and `0600` file permissions on the database file and `-wal`/`-shm` sidecars after open and after write transactions so newly created sidecars never stay broadly readable.
- Implement atomic conditional decision acceptance (`decide_hold`, `answer_question`, `upsert_hold_replacing_open`, `upsert_question_replacing_open`) reusing `riposte_core::agent::HoldRecord::validate_for_go` and `QuestionRecord::can_accept_answer`.
- Implement atomic rolling 60-minute GraphQL cost reservation (`reserve_graphql_points`) and reconciliation (`reconcile_graphql_points`) so concurrent dashboard and `riposte watch` processes share one soft 500-point budget ceiling safely.
- Expose `data_version()` (`PRAGMA data_version`) for sub-millisecond cross-process change detection.

**Non-Goals:**

- High-level CLI workflow loops for `hold`, `ask`, `watch`, or `state` (belongs to #7).
- Derived weekly metric aggregates (only raw events are persisted per `docs/architecture.md`).

## Decisions

### Dedicated single-thread actor for `rusqlite`

Running `rusqlite` inside `tokio::task::spawn_blocking` with a shared mutex risks pool starvation or accidentally holding locks across `.await` points. A single dedicated OS thread owning the `Connection` guarantees:

- Zero locks held across `.await`.
- Zero Tokio worker thread blocking (preserving the 16 ms TUI frame budget).
- Serialized local connection usage with deterministic shutdown when all `SqliteStore` handles drop.

### Embedded forward-only migrations

Schema DDL is stored as a static ordered list of `(version: i64, name: &str, sql: &str)` migrations applied inside `BEGIN IMMEDIATE` transactions and recorded in `schema_migrations`. This avoids external migration runners, works identically in tests and production, and preserves backward compatibility for future schema additions.

### Structured JSON columns for versioned domain types alongside indexed identity columns

Tables (`snapshots`, `sessions`, `holds`, `questions`, `seen`, `stories`) index their lookup/conditional columns (`pr_key`, `id`, `revision`, `session_id`, `head_sha`, `state_kind`, `role`, `updated_at`) as native SQL columns while storing nested domain structures (`review_lines_json`, `merge_plan_json`, `readiness_evidence_json`, `options_json`, `activity_json`, `snapshot_json`) as validated JSON. Keeping `review_lines_json` and `merge_plan_json` in separate columns enforces the `#19` handoff invariant that approval review lines and merge plans remain distinct.

### Rust-specific concerns

- **Bundled SQLite ABI:** Enables `rusqlite` with `features = ["bundled"]` for deterministic WAL behavior across macOS and Linux without depending on host `libsqlite3`.
- **Unix sidecar permissions:** SQLite creates `-wal` and `-shm` lazily on first write/WAL activation; tightening permissions both on open and after write commits guarantees sidecars match `0600`.
- **Multi-process concurrency verification:** Tests spawn multiple independent OS processes (or independent `SqliteStore` connections across OS threads) writing concurrently to a shared temporary file, verifying zero `SQLITE_BUSY` failures, zero lost rows, and cross-process `PRAGMA data_version` increments.

## Risks / Trade-offs

- **Dedicated OS thread adds one lightweight thread per process** → Minimal memory footprint (< 2 MB stack) and eliminates all async-runtime stalls.
- **Permission tightening after writes runs `chmod` on sidecars** → Cheap metadata operation on local disk; only runs on Unix via `#[cfg(unix)]`.
