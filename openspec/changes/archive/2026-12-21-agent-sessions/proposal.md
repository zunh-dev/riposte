# Proposal

## Why

Issue #9 delivers the unified multi-agent adapter and session-lifecycle layer for Milestone 0.2 across Claude Code (`claude`), Antigravity (`agy`), OpenAI Codex (`codex`), and Grok Build (`grok`), along with the `#19` terminal design handoff diagnostics (independent next-launch resolution with fallback chain, four-provider readiness probing, repo/folder diagnostics, and stable local session ID targeting).

## What Changes

- Implement `AgentCapabilities`, `AgentAdapter`, and the four verified provider implementations (`ClaudeAdapter`, `AntigravityAdapter`, `CodexAdapter`, `GrokAdapter`) in `crates/riposte-app/src/agent.rs` matching the prove-first `#8` matrix in `docs/architecture.md`.
- Implement frontend-agnostic `resolve_next_launch`, `probe_all_providers`, and `diagnose_repo_folder` for CLI, TUI, and future GUI callers.
- Enforce contextual workflow eligibility, one active session per pull request, Rex (`rex run`, `rex new`, `rex focus`, `rex do session.select`) and non-Rex (`claude --bg`, `grok persist`, interactive handoff `ProgramSpec`) lifecycle routing, and stable local `session_id` verification on attach and stop.
- Add atomic `stop_session_matching` in `crates/riposte-app/src/store.rs`.
- Wire `riposte start`, `riposte sessions`, `riposte go`, and `riposte stop [--yes]` into `crates/riposte/src/main.rs`.

## Capabilities

### New Capabilities

- `agent-sessions`: Multi-agent provider adapters, capability gating, next-launch resolution, readiness probing, and session lifecycle CLI (`start`, `sessions`, `go`, `stop`).

### Modified Capabilities

None.

## Impact

- Implements `crates/riposte-app/src/agent.rs` with zero UI/terminal crate dependencies and all subprocesses routed strictly through `riposte-app::program`.
- Extends `crates/riposte-app/src/store.rs` with atomic session stopping keyed by `(session_id, pr_key)`.
- Updates `crates/riposte/src/main.rs` with `start`, `sessions`, `go`, and `stop` subcommands.
