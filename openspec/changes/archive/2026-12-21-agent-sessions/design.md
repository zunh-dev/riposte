# Design

## Context

Issue #9 builds the multi-agent adapter and session management layer in `crates/riposte-app/src/agent.rs`. Shared CLI flags, security invariants, and Rex 1.0.1 discovery rules verified in spikes `#8` and `#12` are documented in `docs/architecture.md` and `docs/design.md`.

## Goals / Non-Goals

**Goals:**

- Expose `AgentCapabilities`, `AgentAdapter`, `resolve_next_launch`, `probe_all_providers`, `diagnose_repo_folder`, and session lifecycle actions cleanly from `riposte-app` with zero UI/terminal crate dependencies so both `riposte-tui` and a future desktop GUI share identical behavior.
- Gate `supports_print_report = true` strictly to `ClaudeAdapter` (using `--safe-mode --tools ""`, never `--bare`) and dynamically gate `GrokAdapter`'s `has_native_background` on `tmux` presence on `PATH`.
- Guarantee at most one active session per pull request and verify `(session_id, pr_key)` atomically before attach or stop so replacement sessions never inherit stale actions.

**Non-Goals:**

- Interactive Ratatui dashboard and `UiBackend` actor wiring (`#13`–`#15`).
- Weekly report prose generation flow (`#18`, which consumes `build_print_report_spec`).

## Decisions

### Injectable environment probing and shell-free subprocesses

All filesystem, `PATH`, `REX_BLOCK`, and Rex bundled macOS path checks pass through `AgentEnvProbe`, and every CLI invocation (`claude`, `agy`, `codex`, `grok`, `rex`) builds an argv-only `ProgramSpec` executed through `ProgramRunner`. No `Command` types appear outside `riposte-app::program`.

### Deterministic UUID v4 generation without extra dependencies

Providers with `supports_session_id_flag = true` (`ClaudeAdapter`, `GrokAdapter`) receive valid RFC 4122 UUID v4 strings derived from timestamp, process ID, and atomic sequence counters so zero new external crates enter `Cargo.lock`.

### Rust-specific concerns

- **Async vs blocking SQLite:** `stop_session_matching` executes inside a short `BEGIN IMMEDIATE` transaction on the dedicated `SqliteStore` OS thread, atomically verifying `(session_id, pr_key, stopped = 0)`, closing open holds as `Gone`, and settling open questions.
- **Interactive handoff separation:** Non-Rex launches and attaches return a `ProgramSpec` so callers (`riposte` CLI now, `riposte-tui` via terminal suspend/resume in `#14`) own TTY handoff cleanly without `riposte-app` touching raw terminal modes.
- **Sanitization:** All external text returned from `claude agents --json`, auth checks, Rex output, and session listings passes `riposte_core::clean`.

## Risks / Trade-offs

- **Rex Remote Control disabled by default:** `rex do session.select` can refuse when Remote Control is off; `focus_or_attach_session` catches refusal cleanly and returns a plain-English session-name hint.
