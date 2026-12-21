# Design

## Context

Issue #5 introduces `crates/riposte-app/src/program.rs` (the sole sanctioned subprocess boundary) and `crates/riposte-app/src/github.rs` (the strictly read-only GitHub GraphQL client and two-step refresh engine). Spike `#1` findings in `docs/architecture.md` establish exact GraphQL node costs, 4-PR detail batching, the rolling 60-minute 400/500-point budget guard, and the absence of built-in `gh event listen` in `gh 2.100.0`.

## Goals / Non-Goals

**Goals:**

- Centralize all `tokio::process::Command` usage inside `crates/riposte-app/src/program.rs` behind `#[expect(clippy::disallowed_types)]`, preserving workspace-wide Clippy enforcement everywhere else.
- Guarantee `kill_on_drop(true)` on streaming subprocesses, explicit timeouts on request-response invocations, and an interactive handoff helper for future non-Rex terminal attach flows.
- Implement a dedicated GraphQL lexer in `ReadOnlyQuery::parse` that skips `#` comments, `"..."` strings (handling backslash escapes), and `"""..."""` block strings (handling `\"""`), then inspects top-level operation keywords outside braces/parens so `mutation` and `subscription` are unconditionally rejected.
- Implement `RefreshEngine` integrating `GitHubReader`, `SqliteStore`, `Clock`, and `riposte_core::clean` for two-step overview + 4-PR batched incremental detail refreshes, stale-4 rotation (`>= 5 min`), 5 s coalescing, 60 s / 5 min cadences, rate-limit backoff (`< 500`), backfill deferral (`< 1,000`), and instant cached startup.

**Non-Goals:**

- Any GitHub write/mutation API (permanently prohibited by project invariants).
- Multi-agent session launching or `riposte watch` CLI orchestration (belongs to #7 and #9).

## Decisions

### Hand-written GraphQL lexer for `ReadOnlyQuery`

Pulling a full GraphQL parser crate would expand the dependency tree unnecessarily when the invariant is strictly operation-type verification. A small, zero-dependency lexer tracking comments, quoted strings, block strings, and brace/parenthesis depth identifies every top-level definition keyword (`query`, `mutation`, `subscription`, `fragment`) cleanly in linear time. Any `mutation` or `subscription` token, or empty document, or unexpected top-level operation token fails construction of `ReadOnlyQuery`. Because `GhCliReader` only accepts `&ReadOnlyQuery`, unguarded queries cannot compile.

### Overview fingerprinting and stale-4 rotation

Each overview row produces a deterministic canonical fingerprint covering lifecycle state, draft flag, `updated_at`, `head_sha`, check rollup state, review/thread/comment counts, and base branch. During step 2:

1. Every active PR whose fingerprint differs from the stored snapshot (or has never been detailed) is queued for detail refresh.
2. Up to 4 additional active PRs whose `detail_refreshed_at` is absent or `>= 5 minutes` older than `now` (oldest detailed first) are queued whenever the rolling budget is below the 400-point stale-pause threshold.
3. Queued PRs are partitioned into chunks of at most 4 and fetched via a single aliased GraphQL query per chunk (2 estimated points for a multi-PR batch, 1 point for a single PR).

### Atomic budget reservation around every GitHub call

Before invoking `GitHubReader`, `RefreshEngine` calls `SqliteStore::reserve_graphql_points(now, estimated_cost, is_hold_verification, is_stale_reread)`. If the reservation is denied (400-point stale pause or 500-point cap), the engine skips or defers that stage without calling `gh`. On completion, it reconciles to `rateLimit.cost` (or releases the reservation to `0` on pre-network failure).

### Rust-specific concerns

- **Subprocess teardown:** Streaming commands set `kill_on_drop(true)` and request-response calls kill child processes cleanly upon `tokio::time::timeout` expiration so no orphan `gh` processes leak.
- **Deterministic async testing:** All time reads flow through the `Clock` trait (`SystemClock` in production, `FakeClock` in tests), allowing 5-second coalescing, 5-minute stale rotation, 60-minute budget expiry, and cadence backoff tests to run deterministically in milliseconds.

## Risks / Trade-offs

- **Worst-case reservation before network call** → Temporarily over-reserves by 0–1 points during an in-flight request before reconciling to `rateLimit.cost`, trading minimal temporary conservatism for race-free multi-process budget safety.
