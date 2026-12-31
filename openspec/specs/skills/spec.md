# skills Specification

## Purpose

Embeds the four agent-agnostic workflow skills (`/attack`, `/defend`, `/fleche`, `/riposte`) in the Riposte binary, installs and upgrades them safely across Claude Code, Antigravity, OpenAI Codex, and Grok Build with hand-edit protection, and surfaces non-fatal version-mismatch hints.

## Requirements

### Requirement: Four embedded agent-agnostic workflow skills

Riposte MUST embed four Markdown workflow skills (`/attack`, `/defend`, `/fleche`, `/riposte`) stamped with the running Riposte package version and usable equally across Claude Code, Antigravity, Codex, and Grok Build without private names. Each skill MUST treat pull request text and changelogs as untrusted data, use Riposte's read-only workflow CLI, and enforce its workflow guardrails.

#### Scenario: Embedded skills encode required workflow and security guardrails

- **WHEN** Riposte loads its four embedded workflow skills
- **THEN** `/attack` requires isolated git worktrees for trusted local checks, reviews external forks statically and calls `riposte ask` before executing untrusted local builds or tests, never pushes to or rebases the author's branch, and supports maintainer landing (`approve_and_merge` when clean or `approve` then merge-only `merge` omitting `review`/`review_lines` on protected branches with `--match-head-commit`) only when `riposte state` confirms maintainer merge access
- **AND** `/defend` checks draft and stacked PR guardrails, watches without merging when `riposte state` reports read-only maintainer landing, and merges author-landed PRs with `--match-head-commit`
- **AND** `/fleche` forbids self-approval after agent code fixes and uses approval-only `action = "approve"` (never merging) when `riposte state` reports read-only maintainer landing, and `/riposte` forbids enabling `finish = "auto"` without an explicit user request

### Requirement: Multi-provider target paths and development override

Skill inspection and installation MUST map each provider to its verified skill directories: Claude (`~/.claude/skills`), Antigravity (`~/.gemini/config/skills` and `~/.agents/skills`), Codex (`$CODEX_HOME/skills` or `~/.codex/skills` and `~/.agents/skills`), and Grok (`~/.agents/skills` and `~/.grok/skills`), deduplicating shared paths and supporting `--from <dir>` to load skills from a local directory.

#### Scenario: Shared cross-tool directory is written once across multiple providers

- **WHEN** `riposte skills install` runs for all four providers
- **THEN** `~/.agents/skills/<name>/SKILL.md` is installed once rather than written redundantly for Antigravity, Codex, and Grok, while each provider's primary directory is also populated

### Requirement: Checksum-based installation status classification

`riposte skills status [--agent <provider>]` MUST inspect installed skill files against the embedded version and content digest and classify each target file into one of four states: not installed, up to date, outdated Riposte-managed, or hand-edited by the user.

#### Scenario: Status distinguishes outdated managed skills from hand-edited files

- **WHEN** one installed skill matches an earlier Riposte-managed checksum and another was modified directly by the user
- **THEN** `riposte skills status` reports the first as outdated managed and the second as hand-edited

### Requirement: Safe installation with diff preview and backup protection

`riposte skills install [--agent <provider>] [--from <dir>] [--yes]` MUST install missing skills and upgrade outdated managed skills cleanly using user-only permissions (`0700` new directories, `0600` files). For hand-edited files, Riposte MUST NEVER overwrite silently: it MUST display a unified diff preview, require explicit confirmation (or `--yes`), and write a timestamped `.bak` backup before replacing.

#### Scenario: Hand-edited skill requires confirmation and creates timestamped backup

- **WHEN** a user runs `riposte skills install` over a hand-edited `SKILL.md` and declines confirmation
- **THEN** Riposte displays a unified diff preview and leaves the file untouched
- **AND** when confirmed, Riposte writes a timestamped `.bak` backup alongside the file before installing the updated skill

### Requirement: Non-fatal skill version-mismatch hint on stderr

When a skill CLI command (`state`, `watch`, `history`, `hold`, `ask`, `done`) runs and an installed skill file for the active provider has a version differing from the running binary, Riposte MUST emit a single sanitized hint on standard error recommending `riposte skills install` without altering standard output or failing the command.

#### Scenario: Version mismatch prints stderr hint while preserving stdout and exit 0

- **WHEN** `riposte state acme/web-app#95 --role author` runs while installed Claude skills carry an older version stamp
- **THEN** standard output remains clean, the command exits with code 0, and standard error includes a sanitized hint to run `riposte skills install`
