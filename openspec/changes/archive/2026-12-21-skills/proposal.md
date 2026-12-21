# Proposal

## Why

Issue #10 delivers the four agent-agnostic workflow skills (`/attack`, `/defend`, `/fleche`, `/riposte`) embedded directly inside Riposte, together with a safe multi-provider installer and version-mismatch detection so installed agent skills always align with the running binary across Claude Code, Antigravity, Codex, and Grok Build.

## What Changes

- Author `skills/attack/SKILL.md`, `skills/defend/SKILL.md`, `skills/fleche/SKILL.md`, and `skills/riposte/SKILL.md` with version-stamped YAML frontmatter and full prompt-injection, worktree, hold, and auto-finish guardrails.
- Embed all four skills via `include_str!` in `crates/riposte-app/src/skills.rs` with `--from <dir>` local development override.
- Implement pure-Rust SHA-256 content hashing, managed checksum manifest tracking (`NotInstalled`, `UpToDate`, `OutdatedManaged`, `HandEdited`), unified diff generation, confirmation-gated timestamped `.bak` backups, deduplicated multi-provider directory installation, and non-fatal stderr version-mismatch hints.
- Wire `riposte skills status` and `riposte skills install` plus skill CLI mismatch hints into `crates/riposte/src/main.rs`.

## Capabilities

### New Capabilities

- `skills`: Embedded multi-agent workflow skills, safe checksum-verified installation with diff preview and backups, and non-fatal version-mismatch hints.

### Modified Capabilities

None.

## Impact

- Adds `skills/{attack,defend,fleche,riposte}/SKILL.md`.
- Implements `crates/riposte-app/src/skills.rs` with zero new external crate dependencies.
- Updates `crates/riposte/src/main.rs` with `skills status|install` and stderr mismatch hints on skill CLI commands.
