# Tasks

## 1. Embedded workflow skills

- [x] 1.1 Author `skills/attack/SKILL.md`, `skills/defend/SKILL.md`, `skills/fleche/SKILL.md`, and `skills/riposte/SKILL.md` with version-stamped frontmatter, agent-agnostic guidance, and all product and security guardrails.

## 2. Skill inspection, diffing, and safe installer

- [x] 2.1 Implement pure-Rust FIPS 180-4 SHA-256, frontmatter version parsing, embedded `include_str!` loading, and `--from <dir>` loading in `crates/riposte-app/src/skills.rs`.
- [x] 2.2 Implement deduplicated multi-provider directory resolution, four-state manifest classification (`NotInstalled`, `UpToDate`, `OutdatedManaged`, `HandEdited`), unified diff preview, timestamped `.bak` backups, and `skill_version_mismatch_hint`.

## 3. CLI commands and verification

- [x] 3.1 Wire `riposte skills status`, `riposte skills install`, and non-fatal stderr version-mismatch hints on skill CLI commands in `crates/riposte/src/main.rs`.
- [x] 3.2 Add unit and CLI tests covering NIST SHA-256 vectors, embedded skill version alignment, multi-provider deduplication, managed upgrades, hand-edit diff/refusal/backup flows, and stderr mismatch hints.
- [x] 3.3 Sync and archive the `skills` OpenSpec change and verify `mise run check` and `mise run audit`.
