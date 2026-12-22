# local-store Specification

## Purpose

Persists sanitized pull request state, agent sessions, versioned holds and questions, historical events, weekly reports, and GraphQL budget reservations in a cross-process local database without blocking asynchronous callers.

## Requirements

### Requirement: WAL persistence and strict local file permissions

The system MUST open its local database under `$XDG_DATA_HOME/riposte/riposte.db` (defaulting to `~/.local/share/riposte/riposte.db` or an explicit path) in WAL mode with a 5,000-millisecond busy timeout, normal synchronization, foreign keys enabled, and short immediate write transactions, enforcing `0700` directory permissions and `0600` permissions on the database file and its WAL and shared-memory sidecars on Unix.

#### Scenario: Data directory, database, and WAL sidecars enforce restricted permissions

- **WHEN** the local store opens and commits a write on a Unix workstation
- **THEN** the parent data directory mode is `0700` and the database file plus any `-wal` and `-shm` sidecar files have mode `0600`

### Requirement: Non-blocking storage execution and versioned migrations

The system MUST execute all database access on a dedicated background thread communicating with asynchronous callers via message channels so async runtime worker threads never block on synchronous database I/O, and MUST apply embedded forward-only versioned migrations idempotently on open.

#### Scenario: Reopening an existing database preserves schema version and data

- **WHEN** an already migrated database is closed and reopened
- **THEN** migrations succeed idempotently without duplicating schema changes or losing persisted records

### Requirement: Sanitized metadata storage without comment bodies

The system MUST persist sanitized pull request metadata snapshots (including review-request completeness and detail-loaded flags), refresh and rate-limit state, per-role seen markers, linked sessions (including `unexpected_exit_at` lifecycle evidence for confirmed unexpected exits while releasing active PR reservations), holds, questions, timeline events, report checksums, alert deduplication keys, and GraphQL budget entries while never persisting comment bodies.

#### Scenario: Pull request snapshot and seen marker round-trip cleanly

- **WHEN** a sanitized pull request snapshot and per-role seen marker are stored and read back
- **THEN** all structured metadata, readiness fields, and `was_merge_ready` markers match exactly with no comment body fields persisted

#### Scenario: Confirmed unexpected exit persists across reloads without blocking a replacement launch

- **WHEN** a linked session is marked unexpectedly exited in local storage
- **THEN** the unexpected exit timestamp survives database reopen for recovery display while reserving a replacement active session for the same pull request succeeds cleanly and supersedes the prior exit record

### Requirement: Atomic conditional hold and question decision acceptance

The system MUST accept a go-ahead decision inside an immediate write transaction only when the targeted open hold matches its opaque identifier, revision, session, pull request, valid 40-character hexadecimal head SHA, verified state, and complete plan and readiness evidence, and MUST accept a question answer only once for the matching open identifier, revision, and session.

#### Scenario: Replaced hold revision at the same commit SHA is rejected

- **WHEN** an open hold is replaced by a newer revision for the same session and commit SHA and a caller submits go-ahead targeting the earlier revision
- **THEN** the store rejects the stale revision without modifying the newer hold

#### Scenario: Concurrent question answers from two windows accept strictly one

- **WHEN** two concurrent callers submit answers for the same open question identifier and revision
- **THEN** strictly one answer succeeds and the second receives a clean stale or already-answered refusal

### Requirement: Atomic rolling 60-minute GraphQL budget ledger

The system MUST prune budget entries older than 60 minutes inside an immediate transaction, pause stale re-reads once reserved and spent points reach 400, defer non-essential requests whose worst-case reservation would exceed 500 points, always permit explicit hold-verification reads while recording their cost, and reconcile each reservation to actual reported points on completion.

#### Scenario: Rolling budget enforces 400-point stale pause, 500-point cap, and hold exception

- **WHEN** the rolling 60-minute ledger holds 400 points
- **THEN** stale re-reads are paused while changed-PR reads up to 500 points remain permitted
- **AND** at 500 points non-essential requests are deferred while an explicit hold-verification read still receives a reservation that later reconciles to its actual cost

### Requirement: Cross-process change detection and multi-process concurrency

The system MUST expose a local database change counter that advances when another connection or process commits a write, and MUST sustain concurrent multi-process writes against the same database file without lost updates or busy-lock failures.

#### Scenario: External process commit advances change counter without losing concurrent writes

- **WHEN** multiple independent connections or processes write concurrently to the same temporary database file
- **THEN** another open handle observes a strictly newer change counter after commits and every concurrent write is durably present with zero busy errors
