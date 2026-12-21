# Proposal

## Why

Issue #4 requires a reliable local SQLite WAL store shared across the interactive dashboard and concurrent coding agent CLI processes without blocking the async runtime, losing concurrent writes, exposing local files to other workstation users, or accepting stale hold or question decisions.

## What Changes

- Add bundled `rusqlite` isolated inside a single dedicated OS thread communicating asynchronously with callers through Tokio `mpsc` and `oneshot` channels.
- Configure WAL mode, `busy_timeout = 5000`, `synchronous = NORMAL`, `foreign_keys = ON`, short `BEGIN IMMEDIATE` write transactions, and Unix `0700`/`0600` permissions on the data directory, database file, and `-wal`/`-shm` sidecars.
- Add embedded forward-only versioned SQL migrations creating tables for sanitized PR snapshots, refresh metadata, seen markers, agent sessions, commit-pinned holds, agent questions, historical stories, backfill watermarks, weekly reports, active alerts, and the rolling 60-minute GraphQL budget ledger.
- Add atomic conditional acceptance for hold go-ahead/deferral decisions and question answers, including revision superseding at the same commit SHA and concurrent-window conflict refusal.
- Add atomic rolling 60-minute GraphQL budget reservation and cost reconciliation supporting the 400-point stale-reread threshold, 500-point non-essential cap, and prioritized hold-verification reads.
- Expose cross-process `PRAGMA data_version` polling and verify concurrent multi-process WAL writes against real temporary database files.

## Capabilities

### New Capabilities

- `local-store`: Provides non-blocking local SQLite WAL persistence, strict permissions, versioned migrations, atomic decision acceptance, rolling GraphQL budget reservations, and cross-process change detection.

### Modified Capabilities

None.

## Impact

- Adds `tokio`, `tokio-util`, `rusqlite` (`bundled`), `serde_json`, `tracing`, and dev-only `tempfile` dependencies; updates `deny.toml` and `docs/architecture.md`.
- Implements `crates/riposte-app/src/store.rs`.
- Provides the durable state boundary shared by the GitHub refresh engine (#5), skill workflows (#7), multi-agent sessions (#9), and UI backend (#13).
