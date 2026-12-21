# Proposal

## Why

Issue #5 requires the single sanctioned subprocess execution boundary (`riposte-app::program`) and a strictly read-only GitHub GraphQL client and two-step refresh engine (`riposte-app::github`) so Riposte keeps pull request state fresh within GitHub's rate limits while making GitHub mutations structurally impossible.

## What Changes

- Implement `crates/riposte-app/src/program.rs` as the sole workspace module permitted to instantiate `tokio::process::Command`, enforcing argv-only invocation (never a shell), `kill_on_drop(true)` for spawned streams, explicit timeouts, interactive child handoff support, and injectable `Clock` (`SystemClock` and `FakeClock`).
- Implement `ReadOnlyQuery` in `crates/riposte-app/src/github.rs`, lexing GraphQL documents outside `#` comments, quoted strings, and triple-quoted block strings to reject any `mutation` or `subscription` operation before calling `gh`.
- Implement `GitHubReader` trait, `GhCliReader` (parsing `rateLimit` metadata and classifying authentication, offline, and rate-limit errors), and `FixtureReader` for deterministic tests.
- Implement `RefreshEngine` executing the verified two-step refresh: 4-bucket aliased overview query (without comment bodies), incremental batched detail queries (up to 4 PRs per query) for fingerprint-changed PRs plus up to 4 stale PRs (`>= 5` minutes old), external text sanitization via `riposte-core::clean`, rolling GraphQL budget reservations via `SqliteStore`, 5-second immediate-refresh coalescing, 60 s focused / 5 min unfocused cadence, `< 500` remaining quota backoff, `< 1,000` backfill deferral, cached startup loads, and runtime event-stream probing falling back cleanly to 90 s polling.

## Capabilities

### New Capabilities

- `github-read-only-refresh`: Executes external programs safely without shells, enforces strictly read-only GraphQL queries, and refreshes sanitized pull request snapshots in two budgeted stages with cached startup and event-stream fallback.

### Modified Capabilities

None.

## Impact

- Implements `crates/riposte-app/src/program.rs` and `crates/riposte-app/src/github.rs` with recorded sanitized fixture tests using invented names (`acme/web-app`, `acme/api`, `acme/design-kit`, Mina, Jonas, Aiko).
- Preserves Clippy `disallowed-types` enforcement across all other workspace modules.
- Completes the Milestone 0.1 storage and GitHub data plane required by skill workflows (#7) and the UI backend (#13).
