# Design

## Context

Issue #7 implements the read-only skill workflow engine in `crates/riposte-app/src/flows.rs` and wires `state`, `watch`, `history`, `hold`, `ask`, and `done` into `crates/riposte/src/main.rs`. Shared architectural invariants (zero GitHub writes, single `riposte-app::program` subprocess boundary, WAL SQLite actor, and the `#19` backend verification contract) live in `docs/architecture.md` and `docs/design.md`.

## Goals / Non-Goals

**Goals:**

- Keep all workflow logic frontend-agnostic inside `riposte_app::flows` with injected `SqliteStore`, `GitHubReader`, `Clock`, `WorkingCalendar`, and `CancellationToken` dependencies so CLI commands and the future `UiBackend` (`#13`) share exact session-linking, question, and hold-verification semantics.
- Export `verify_hold_revision` and `HoldVerificationTracker` cleanly so both `riposte hold` and `UiBackend` enforce identical `CacheLag` / `Offline` / `MissingEvidence` / terminal `Superseded` / `Verified` transitions and discard out-of-order results.
- Support clean structured TOML and Markdown/key-value `--text-file` inputs for `riposte ask` and `riposte hold` with strict validation and preview-equality rejection of hostile escape, control, or bidirectional characters.
- Test all waiting flows (`watch` settling windows, 30 s heartbeats, 2 s decision/answer polling, `--max-hours`, final `GO` re-verification, and `SIGINT` cancellation) deterministically in milliseconds using `tokio::time::pause()` and injected clocks.

**Non-Goals:**

- Multi-agent provider launch/attach adapters and embedded skill files (Milestone 0.2, `#9`–`#11`).
- Interactive Ratatui dashboard and `UiBackend` actor implementation (`#13`–`#15`).

## Decisions

### Structured `--text-file` parsing for `ask` and `hold`

Both `riposte ask` and `riposte hold` accept UTF-8 `--text-file` inputs in either TOML (parsed via existing `toml_edit`, zero new dependencies) or a clean structured key-value/Markdown format. For `riposte hold`, raw plan fields are normalized solely for `\r\n`/`\r` line endings and compared byte-for-byte against `clean_multiline` / `clean_single_line`; any stripped escape, control, tab, or bidirectional character rejects the hold with exit code `2` so posted text can never silently diverge from the safe preview shown to the user.

### Generation-ordered hold revision verification

`HoldVerificationTracker` allocates strictly monotonic read generations and records the registration generation for each `(hold_id, revision)`. A read started before `hold.created_at`, marked cached, or carrying a generation earlier than hold registration always yields `HoldVerification::CacheLag`. Completed reads with a generation or start timestamp older than the last applied observation for that revision are discarded without writing to SQLite. Once a fresh post-hold observation transitions a revision to `HoldVerification::Superseded`, both `verify_hold_revision` and `SqliteStore::update_hold_verification` enforce permanence.

### Session linking across Tier 1 providers

Every skill command resolves the local session identity deterministically from explicit flags (`--session-id`, `--agent`) and environment variables (`RIPOSTE_SESSION_ID`, `RIPOSTE_AGENT`, `CLAUDE_SESSION_ID`, `AGY_CONVERSATION_ID`, `CODEX_THREAD_ID`, `GROK_SESSION_ID`, `REX_BLOCK`), scoped by `(provider, pr_key)` so a single agent session touching multiple PRs maintains separate session rows while consecutive skill invocations on one PR reuse the same session row and monotonic hold/question revisions.

### Rust-specific concerns

- **Async vs blocking SQLite:** All persistence routes through the dedicated `SqliteStore` OS-thread actor (`mpsc` + `oneshot`); no `rusqlite` calls touch Tokio workers.
- **2-second local polling across single-process tests and multi-process production:** `PRAGMA data_version` only advances for writes from other SQLite connections; `watch` and `hold` read `data_version` and execute indexed primary-key lookups every 2 seconds so both cross-process dashboards and single-handle async tests wake promptly.
- **Signal cancellation (`SIGINT` / `SIGTERM`):** `crates/riposte` enables `tokio`'s `signal` feature (using `signal-hook-registry`, already in `Cargo.lock`) and binds `SIGINT`/`SIGTERM` to a shared `CancellationToken` so waiting loops clear `watching` or mark open holds `Gone` before returning exit code `130`.
- **Virtual time tests:** Tests use `tokio::time::pause()` and a Tokio-synced `Clock` so 30 s heartbeats, 60 s / 150 s settling bursts, 90 s GitHub polls, and multi-hour `--max-hours` deadlines execute deterministically in milliseconds.

## Risks / Trade-offs

- **Budget deferral during `state` or `watch`:** Non-essential reads respect the 500-point rolling cap; `hold` verification reads always reserve prioritized hold-verification budget so TOCTOU commit verification never stalls.
- **Offline resilience during `watch`:** Transient offline or rate-limit errors during background `watch` ticks defer until the next poll while authentication failures always abort immediately with exit code `3`.
