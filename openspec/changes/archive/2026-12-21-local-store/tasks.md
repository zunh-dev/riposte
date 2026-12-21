# Tasks

## 1. Dependencies and SQLite actor foundation

- [x] 1.1 Add `tokio`, `tokio-util`, `rusqlite` (`bundled`), `serde_json`, `tracing`, and dev-only `tempfile` to workspace dependencies, update `deny.toml` and `docs/architecture.md`, and verify `cargo deny check` passes.
- [x] 1.2 Implement `SqliteStore` dedicated OS-thread actor (`mpsc` + `oneshot`), XDG data path resolution, WAL/busy_timeout/synchronous/foreign_keys PRAGMAs, and Unix `0700`/`0600` permissions (including `-wal`/`-shm` sidecars) in `crates/riposte-app/src/store.rs`.

## 2. Embedded migrations and core CRUD operations

- [x] 2.1 Implement embedded forward-only `schema_migrations` creating `snapshots`, `refreshed`, `seen`, `sessions`, `holds`, `questions`, `stories`, `past`, `reports`, `alerted`, and `graphql_budget`.
- [x] 2.2 Implement typed store operations for snapshots, refresh metadata, seen markers, sessions, stories/backfill watermarks, weekly reports, and alerts.

## 3. Atomic decisions, budget ledger, and concurrency verification

- [x] 3.1 Implement atomic `BEGIN IMMEDIATE` hold/question replacement and conditional acceptance (`decide_hold`, `answer_question`) enforcing full SHA, open state, verified status, and revision matching.
- [x] 3.2 Implement atomic rolling 60-minute `reserve_graphql_points` and `reconcile_graphql_points` with 400-point stale pause, 500-point cap, and hold-verification exception.
- [x] 3.3 Implement `data_version()` polling and add integration tests verifying permissions, migrations, same-SHA revision rejection, concurrent question answers, budget limits, cross-process `data_version` increments, and multi-process concurrent WAL writes.
- [x] 3.4 Run `mise run check` and `mise run audit` and verify all workspace checks pass.
