## MODIFIED Requirements

### Requirement: Four embedded agent-agnostic workflow skills

Riposte MUST embed four Markdown workflow skills (`/attack`, `/defend`, `/fleche`, `/riposte`) stamped with the running Riposte package version and usable equally across Claude Code, Antigravity, Codex, and Grok Build without private names. Each skill MUST treat pull request text and changelogs as untrusted data, use Riposte's read-only workflow CLI, and enforce its workflow guardrails.

#### Scenario: Embedded skills encode required workflow and security guardrails

- **WHEN** Riposte loads its four embedded workflow skills
- **THEN** `/attack` requires isolated git worktrees for trusted local checks, reviews external forks statically and calls `riposte ask` before executing untrusted local builds or tests, never pushes to or rebases the author's branch, and supports maintainer landing (`approve_and_merge` when clean or `approve` then `merge` on protected branches with `--match-head-commit`) only when `riposte state` confirms maintainer merge access
- **AND** `/defend` checks draft and stacked PR guardrails, watches without merging when `riposte state` reports read-only maintainer landing, and merges author-landed PRs with `--match-head-commit`
- **AND** `/fleche` forbids self-approval after agent code fixes, and `/riposte` forbids enabling `finish = "auto"` without an explicit user request
