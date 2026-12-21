# Proposal

## Why

Issue #18 delivers Riposte's local, fact-checked weekly report generator (`docs/product.md#weekly-report-draft`, `docs/design.md#week`, and `docs/security.md`). Developers need a fast Friday-afternoon summary (`Shipped`, `Reviewed`, `Stuck`, `Next`) drafted locally without risking prompt-injected tool execution, hallucinated links or numbers, silent overwrites of hand edits, or unintended external sharing.

## What Changes

- Implement deterministic weekly report facts assembly and clean facts-only Markdown rendering (`Shipped`, `Reviewed`, `Stuck`, `Next`) in `crates/riposte-app/src/report.rs`.
- Invoke `[agent].report` (defaulting to `[agent].default`) strictly when `supports_print_report == true` (Claude Code only, per verified spike `#8`: `claude --print --safe-mode --tools "" --disable-slash-commands --strict-mcp-config --no-session-persistence --permission-prompts none --output-format text`, never `--bare`) inside a fresh empty `0700` temporary working directory with a 45-second timeout and scrubbed `OSC7577_TOKEN`. Deterministically fall back to clean facts-only Markdown (`Agent unavailable. Facts saved.`) for `Antigravity`, `Codex`, `Grok`, missing binaries, auth errors, timeouts, or non-zero exits.
- Implement an automated pure fact-checker verifying every PR reference (`owner/repo#N` and bare `#N`), URL (stripping any URL absent from source canonical GitHub PR URLs), numeric value, and spelled-out English number (cardinals, compounds, ordinals, multipliers), marking unverified claims for review and appending any omitted source facts.
- Persist reports strictly locally under `$XDG_DATA_HOME/riposte/reports` (`0700` dir, `0600` files, symlink rejection, sibling lock coordination) with SHA-256 hand-edit protection (`YYYY-WNN-2.md`, `YYYY-WNN-3.md`, ...) and safe path-validated local opening (`OpenReport`).
- Wire `LiveBackend`, `DemoBackend`, `riposte week --report`, and the Week TUI Report band (all five report states, Friday-afternoon reminder clearance, Write/Open controls, and golden snapshots).

## Capabilities

### New Capabilities

- `weekly-report`: Holiday-aware last-working-day reminder, sandboxed tool-free agent invocation with deterministic facts-only fallback, automated claim/link/number/omission fact-checking, local `0600` persistence with SHA-256 hand-edit versioning, safe report opening, and CLI/TUI integration.

### Modified Capabilities

None.

## Impact

- Adds `crates/riposte-app/src/report.rs` and wires `backend.rs`, `demo.rs`, `crates/riposte/src/main.rs`, and `crates/riposte-tui/src/week_view.rs` with zero new crate dependencies, zero GitHub writes, and zero external report delivery.
