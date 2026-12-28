# Design: Watch reactivity and bounded settling

Shared workspace architecture, pure domain isolation, SQLite WAL persistence, and read-only GitHub budget constraints are defined in [`docs/architecture.md`](../../../../docs/architecture.md). This document covers only the design decisions specific to `riposte watch` reactivity.

## Immediate review decision wakeups

- `PrNews::is_immediate_watch_decision(&self) -> bool` in `riposte-core::pull` returns `true` for `PrNews::Merged`, `PrNews::Closed`, and `PrNews::ReviewSubmitted` when `verdict` is `Approved`, `ChangesRequested`, or `Dismissed`.
- `ReviewVerdict::Commented`, `PrNews::NewComments`, `PrNews::NewCommits`, `PrNews::ChecksFailed` (without `--checks`), `PrNews::MergeConflicts`, `PrNews::ReviewRequested`, and `PrNews::ReadyToMerge` return `false` so standalone comment bursts and multi-commit pushes continue coalescing.
- Because `detect_news` always evaluates against `baseline_seen`, a formal review decision arriving mid-burst immediately returns every news item accumulated since `baseline_seen` (both earlier comments and the decision) and updates the seen marker before exiting.
- When `--checks` is active alongside a formal review decision on an open PR, `evaluate_watch_checks` is also attached if checks have already completed; for terminal `Merged` and `Closed` states, `checks` remains `None`.

## Bounded burst settling

- `WatchSettlingState` records both `deadline` (next quiet deadline) and `max_deadline` (`first_burst_at + max_settle_window`, clamped so `max_settle_window >= settle_window`).
- When `settle_window` is `0s`, burst news skips settling and returns immediately after updating seen markers.
- When new burst activity arrives with a changed fingerprint, `deadline` resets to `(now + settle_window).min(max_deadline)`.
- When `SettleVerify` completes, if the fingerprint is unchanged **or** `now >= state.max_deadline`, `run_watch_inner` emits the latest PR and coalesced news immediately without re-entering settling, preventing infinite retry loops under continuous comment streams.

## Zero-cost local snapshot piggybacking

- On its existing 2-second SQLite tick (`next_sqlite`), `run_watch_inner` checks `store.load_snapshot(pr_key)` in addition to `find_answered_question`.
- Only complete, freshly refreshed detailed snapshots (`snap.pr.detail_loaded == true` and `detail_refreshed_at > last_observed_detail_at`) are evaluated. Overview-only snapshots (`detail_refreshed_at == None` or `!detail_loaded`) and pre-existing stale cache entries are ignored.
- `last_observed_detail_at` starts at `baseline_seen.seen_at` when a prior seen marker exists, or `max(existing_snap.detail_refreshed_at, start_wall)` when no seen marker exists, and advances whenever `run_watch` completes its own GitHub detail fetch (`fetch_pr_detail_budgeted` writes `detail_refreshed_at: Some(now)`). This guarantees `run_watch` never double-evaluates its own fetch or wakes on stale historical cache.
- When a fresher detailed snapshot arrives from another process (such as the focused desktop or terminal dashboard):
  - `sanitize_pull_request` is applied defensively before evaluation.
  - If `resolved_viewer` is not yet populated (for example, `RIPOSTE_VIEWER` was unset and the initial GitHub read is still in flight), `store.load_refresh_metadata().cached_viewer()` supplies the viewer identity when available.
  - Immediate decisions and `--checks` completions cancel any in-flight poll, update `seen`, and wake within 2 seconds at 0 extra GitHub GraphQL points.
  - Burst activity enters or updates `WatchSettlingState` (clamped by `max_deadline`), while `SettleVerify` still performs one final read-only GitHub check when the settling window expires unless an immediate decision already arrived.
  - If the snapshot age (`clock.now() - detail_refreshed_at`) is smaller than `github_cadence`, `next_github` advances to at least `now + (github_cadence - snapshot_age)` so `riposte watch` avoids issuing a redundant GitHub fetch seconds after the dashboard already refreshed the same PR.

## `[watch]` configuration and budget accounting

- `[watch]` exposes three duration keys using the shared `m`/`s` duration syntax:
  - `poll`: fallback GitHub poll interval (`15s`–`5m`, default `1m` / `60s`).
  - `settle`: quiet wait after comment or push bursts (`0s`–`5m`, default `1m` / `60s`).
  - `max_settle`: cumulative cap on burst settling (`30s`–`15m`, default `max("3m", settle)`).
- GraphQL budget impact at defaults:
  - Single standalone `riposte watch`: 1 pt/min = 60 pts/hr.
  - Focused dashboard (`30s` overview = 240 pts/hr) + 2 watchers (`60s` = 120 pts/hr) = 360 pts/hr, staying below both the 400 pts/hr stale-reread pause threshold and the 500 pts/hr hard cap; whenever the dashboard fetches detail for a changed or rotating watched PR, piggybacking advances `next_github` and saves watcher points.
  - Unfocused dashboard (`2m` overview = 60 pts/hr) + 4 watchers (`60s` = 240 pts/hr) = 300 pts/hr.
- `riposte watch` loads `[watch]` best-effort from `config.toml` (falling back to defaults if config is absent or temporarily invalid so a broken config edit never blocks an active coding agent).
- Desktop Settings exposes guided text inputs for `[watch].settle`, `[watch].max_settle`, and `[watch].poll` on the **Agents** page using comment-preserving `toml_edit` updates.

## Rust-specific concerns

- Zero `unsafe`, zero `unwrap`/`expect`/`panic` in production code; all arithmetic on `Timestamp` / `Duration` uses saturating or checked helpers so clock jumps never panic.
- All SQLite calls run through the async `StoreHandle` actor thread (never blocking the Tokio runtime).
- Sanitized `PullRequest` data is re-sanitized when loaded from SQLite before evaluation or formatting.
- Virtual time tests use `tokio::time::pause()` and `TokioSyncedClock` so multi-minute settling and cap scenarios run deterministically in milliseconds.
