# Tasks

## 1. Atomic store support for session lifecycle

- [x] 1.1 Add atomic `stop_session_matching` and `load_session` operations in `crates/riposte-app/src/store.rs` keyed by `(session_id, pr_key)`.

## 2. Multi-agent adapters, readiness probing, and session manager

- [x] 2.1 Implement `AgentCapabilities`, `AgentEnvProbe`, `AgentAdapter`, and the four verified adapters (`ClaudeAdapter`, `AntigravityAdapter`, `CodexAdapter`, `GrokAdapter`) in `crates/riposte-app/src/agent.rs`.
- [x] 2.2 Implement `resolve_next_launch`, `probe_all_providers`, and `diagnose_repo_folder` exposing winning source, ordered fallback chain, readiness states, reasons, and remedies.
- [x] 2.3 Implement workflow eligibility enforcement, one-active-session-per-PR guard, Rex (`rex run`, `rex new`, `rex focus`, `rex do session.select`) and non-Rex (`claude --bg`, `grok persist`, interactive handoff) routing, and stable `session_id`-verified attach/stop operations.

## 3. CLI commands and tests

- [x] 3.1 Wire `riposte start`, `riposte sessions`, `riposte go`, and `riposte stop [--yes]` into `crates/riposte/src/main.rs`.
- [x] 3.2 Add fixture-driven unit and CLI tests covering capability flags, precedence and fallbacks, readiness diagnostics, one-session-per-PR, workflow eligibility, Rex fallback hints, and stale session target rejection.
- [x] 3.3 Sync and archive the `agent-sessions` OpenSpec change and verify `mise run check` and `mise run audit`.
