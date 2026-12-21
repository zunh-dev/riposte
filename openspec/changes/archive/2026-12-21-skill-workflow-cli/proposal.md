# Proposal

## Why

Issue #7 completes Milestone 0.1's workflow engine by implementing the six read-only CLI commands (`state`, `watch`, `history`, `hold`, `ask`, `done`) that coding agent skills (`/attack`, `/defend`, `/fleche`) invoke across Claude Code, Antigravity, Codex, and Grok Build, alongside the shared backend hold-revision verification state machine required by the `#19` terminal design handoff and `#13` UI backend.

## What Changes

- Implement session auto-linking from explicit flags and provider environment variables plus 30-second SQLite heartbeats across all skill commands in `crates/riposte-app/src/flows.rs`.
- Implement `riposte state` (fresh budgeted read-only PR detail fetch, role-specific news/blockers/readiness/questions output, per-role seen marker updates).
- Implement `riposte watch` (90-second read-only polling fallback or 5-minute safety poll with verified event streams, 2-second SQLite answer polling, 60-second author/lander and 150-second reviewer burst-settling windows, `--checks`, `--max-hours`, and clean `SIGINT`/`SIGTERM` shutdown).
- Implement `riposte history` (condensed local-time timeline and strictly observed counts from stored and freshly fetched timeline events).
- Implement `riposte ask` (structured UTF-8 question parser enforcing 2 to 4 options, versioned non-blocking registration, and `--settled <id>` settlement).
- Implement `riposte hold` and exported backend `verify_hold_revision` (strict 40-character SHA validation, preview-equality rejection of hostile text, distinct review lines and merge plans, `CacheLag`/`Offline`/`MissingEvidence`/`Superseded`/`Verified` state machine with out-of-order discard, 30-second hold heartbeats, 2-second decision polling, final read-only GitHub re-verification before emitting `GO <sha>`, and `SIGINT`/`SIGTERM` cleanup).
- Implement `riposte done` (clearing seen markers, open holds, questions, and watching state cleanly).
- Wire all six subcommands and signal handling into `crates/riposte/src/main.rs` with deterministic exit codes (`0`, `1`, `2`, `3`, `130`).

## Capabilities

### New Capabilities

- `skill-workflow-cli`: Provides the multi-agent read-only workflow CLI (`state`, `watch`, `history`, `hold`, `ask`, `done`), session auto-linking with 30-second heartbeats, burst-settling watch loops, non-blocking questions, and verified commit-pinned go-ahead holds.

### Modified Capabilities

None.

## Impact

- Extends `crates/riposte-app/src/store.rs` with targeted snapshot lookup, hold/session heartbeat updates, atomic hold stale/gone transitions, question settlement, and atomic workflow completion cleanup.
- Implements `crates/riposte-app/src/flows.rs` with frontend-agnostic workflows shared by CLI commands and future `UiBackend` (`#13`).
- Updates `crates/riposte/src/main.rs`, `Cargo.toml` (enabling `tokio` `signal` feature using existing `signal-hook-registry`), `crates/riposte/Cargo.toml`, and `docs/architecture.md` dependency table.
