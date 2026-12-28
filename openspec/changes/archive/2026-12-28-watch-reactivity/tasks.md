## 1. Pure Domain Rules (`riposte-core`)

- [x] 1.1 Add `PrNews::is_immediate_watch_decision` returning `true` for `Merged`, `Closed`, and `ReviewSubmitted` with `Approved`, `ChangesRequested`, or `Dismissed` verdicts (and `false` for `Commented` reviews, standalone comments, and pushes).
- [x] 1.2 Add unit tests in `riposte-core::pull` covering every `PrNews` and `ReviewVerdict` variant for `is_immediate_watch_decision`, superseded initial change requests, and `pr.reviews` fallback deduplication.

## 2. Configuration & Persistence (`riposte-app`)

- [x] 2.1 Add `WatchConfig` (`poll_secs`, `settle_secs`, `max_settle_secs`) and `[watch]` TOML parsing/validation (`poll` `15s`–`5m` default `1m`, `settle` `0s`–`5m` default `1m`, `max_settle` `30s`–`15m` default `max(3m, settle)`, `max_settle >= settle`, unknown-key suggestions) in `crates/riposte-app/src/config.rs`, reusing the shared `m`/`s` duration parser and formatter.
- [x] 2.2 Propagate `WatchConfig` into `Config`, `ConfigSnapshot`, and `DemoBackend`, and lower `WATCH_POLL_FALLBACK_CADENCE` from `90 s` to `60 s` in `crates/riposte-app/src/github.rs`.
- [x] 2.3 Add unit tests for `[watch]` defaults, custom durations, `0s` settle, omitted `max_settle` promotion, exact bounds, out-of-range/order rejections, and typo suggestions.

## 3. Watch Engine (`riposte-app::flows`)

- [x] 3.1 Add `WatchTimings` to `WatchRequest` (defaulting to `60 s` poll, `60 s` settle, `180 s` max settle) and unify default settling window to `60 s` across roles.
- [x] 3.2 Share read-only `evaluate_watch_pr` between GitHub polling and SQLite snapshot checks so `PrNews::is_immediate_watch_decision` wakes immediately (including mid-burst) while `Commented` reviews, comments, and pushes continue settling, committing `SeenMarker` only on final return.
- [x] 3.3 Add cumulative `max_deadline` clamping to `WatchSettlingState` and immediate burst emission when `settle_window == 0`, ensuring `SettleVerify` always terminates once `now >= max_deadline`.
- [x] 3.4 Piggyback on fresher detailed SQLite snapshots (`pr.detail_loaded && detail_refreshed_at > last_observed_detail_at`) on the 2-second `next_sqlite` tick, adjusting `next_github` by snapshot freshness, discarding stale in-flight polls, preserving SQLite bursts during `SettleVerify`, avoiding back-to-back double fetches, and ignoring overview-only or pre-watch stale snapshots.
- [x] 3.5 Update existing `riposte-app` watch tests for the 60-second default cadence/settling and add deterministic virtual-time tests covering immediate wakeups (`Approved`, `ChangesRequested`, `Dismissed`, mid-burst decision, `--checks`), `Commented` settling, `max_settle` cap, `0s` settle, custom `[watch]` timings, stale in-flight poll rejection, `SettleVerify` SQLite burst handoff, live viewer team lookup, nonzero latency double-fetch avoidance, and zero-cost 2-second SQLite snapshot wakeups.

## 4. CLI, Desktop Settings & Docs

- [x] 4.1 Wire `[watch]` configuration from optional `config.toml` into `Command::Watch` in `crates/riposte/src/main.rs` with CLI integration test verifying `[watch]` overrides take effect.
- [x] 4.2 Add guided `[watch]` inputs (`Watch comment wait`, `Watch max wait`, `Watch poll interval`) to the Agents page in `crates/riposte-gui/src/settings.rs` and add headless GUI tests verifying edit and save behavior.
- [x] 4.3 Update `docs/configuration.md`, `docs/architecture.md`, `docs/site-design.md`, and `site/src/docs.html`, then verify `openspec validate --all --strict --no-interactive`, `mise run check`, and `mise run gui-check`.
