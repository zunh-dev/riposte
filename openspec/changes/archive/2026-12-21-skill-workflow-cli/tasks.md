# Tasks

## 1. Local store extensions for skill workflows

- [x] 1.1 Extend `crates/riposte-app/src/store.rs` with single-PR snapshot lookup, hold and session heartbeat updates, atomic hold stale/gone transitions (including post-approval TOCTOU invalidation), PR/session question queries, question settlement with PR ownership validation, and atomic workflow completion cleanup.
- [x] 1.2 Add unit tests in `crates/riposte-app/src/store.rs` covering hold heartbeats, post-approval stale invalidation, question settlement ownership checks, and workflow completion cleanup.

## 2. Frontend-agnostic workflow engine (`crates/riposte-app/src/flows.rs`)

- [x] 2.1 Implement PR argument parsing, Tier 1 session auto-linking across Claude, Antigravity, Codex, and Grok, budgeted single-PR detail fetching, and sanitized plain-English formatters.
- [x] 2.2 Implement `run_state`, `run_history`, `run_ask` (including TOML/Markdown parser with 2–4 option enforcement and `--settled`), and `run_done`.
- [x] 2.3 Implement `run_watch` with 30-second heartbeats, 90-second polling / 5-minute safety poll fallback, 2-second SQLite answer polling, 60-second author/lander and 150-second reviewer burst-settling windows, `--checks`, `--max-hours`, and clean cancellation.
- [x] 2.4 Implement `verify_hold_revision`, `HoldVerificationTracker`, preview-equality hold plan parsing, and `run_hold` with 30-second hold heartbeats, 2-second decision polling, final read-only GitHub re-verification before emitting `GO <sha>`, and clean cancellation.

## 3. CLI wiring and end-to-end verification

- [x] 3.1 Enable `tokio` `signal` feature in `Cargo.toml`, add workspace runtime deps to `crates/riposte/Cargo.toml`, update `docs/architecture.md`, and wire `state`, `watch`, `history`, `hold`, `ask`, and `done` into `crates/riposte/src/main.rs` with deterministic exit codes (`0`, `1`, `2`, `3`, `130`).
- [x] 3.2 Add virtual-time (`tokio::time::pause()`) and CLI integration tests covering every subcommand, settling burst resets, 2-second answer wakeups, hold verification state machine transitions, TOCTOU final `GO` -> `STALE` rejection, same-SHA revision bumping, hostile preview rejection, `SIGINT` exit `130`, and auth error exit `3`.
- [x] 3.3 Sync and archive the `skill-workflow-cli` OpenSpec change and verify `mise run fmt`, `mise run check`, and `mise run audit` pass cleanly.
