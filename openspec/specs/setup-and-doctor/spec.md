# setup-and-doctor Specification

## Purpose

Provides first-run discovery and comment-preserving configuration setup (`riposte setup`) alongside comprehensive workstation, agent, configuration, repository, and skill diagnostics (`riposte doctor`).

## Requirements

### Requirement: Read-only first-run discovery

`riposte setup` MUST discover configuration inputs strictly read-only without mutating GitHub: recent pull requests over the last 90 days to infer GitHub owners, title issue-key team prefixes, and active repositories; local Git clones under sibling roots of already-configured repositories and safe default developer directories (`code`, `dev`, `Developer`, `src`, `projects`, `repos`, `work`, `workspace`, `git`, `github`) up to depth 4; installed coding agent CLIs; and available Rex sessions.

#### Scenario: Fresh setup proposes valid TOML from discovered PRs, clones, agents, and Rex

- **WHEN** `riposte setup` runs with no existing `config.toml` against recent PRs in `acme/web-app` and `acme/api`, matching local Git clones, installed Codex CLI, and a Rex session
- **THEN** Riposte previews valid TOML containing inferred `owners`, `[[team]]` entries with `finish = "hold"`, `[[repo]]` mappings, and `[agent]` defaults and never auto-enables `finish = "auto"`

#### Scenario: Discovery finds clones in expanded developer roots and siblings of configured repositories

- **WHEN** local Git clones exist under `~/Developer/org/team/group/web-app` (depth 4) or in a sibling directory beside an already-configured `[[repo]]` folder outside default roots
- **THEN** discovery locates those clones without scanning macOS privacy-protected directories (`Desktop`, `Documents`, `Downloads`, `Library`, `Movies`, `Music`, `Pictures`) and prefers primary clones over worktrees

### Requirement: Preview, confirmation, permissions, and symlink-safe append

`riposte setup` MUST validate proposed TOML before writing, preview changes, and save only after explicit confirmation (or `--yes`). Creating a new file MUST use `0700` parent directories and `0600` file permissions. Re-running setup on an existing file MUST preserve all existing lines and comments, append only missing entries, follow dotfile symlinks without replacing them, and offer to install embedded skills.

#### Scenario: Re-running setup appends missing entries through a symlink while preserving comments

- **WHEN** `config.toml` is a symlink to a commented dotfile already defining `acme/web-app` and `riposte setup --yes` discovers `acme/api`
- **THEN** the symlink remains intact, existing comments and entries remain unchanged, only `acme/api` is appended, and the resulting file passes configuration validation

#### Scenario: Declining confirmation writes nothing

- **WHEN** a user declines the preview confirmation prompt in `riposte setup`
- **THEN** Riposte exits cleanly without creating or modifying `config.toml`

### Requirement: Comprehensive environment and configuration diagnostics

`riposte doctor` MUST inspect `gh` and its sign-in status, `git`, `rex` (probing `PATH` and the bundled macOS application path) plus active `REX_BLOCK` detection, all four coding agent CLIs (binary presence, sign-in status, `tmux` gating for Grok persistence, and print-report capability), TOML validity with exact line diagnostics, local `[[repo]]` folder and Git verification, `finish = "auto"` teams, and embedded skill alignment.

#### Scenario: Doctor reports healthy environment and highlights auto-finish teams

- **WHEN** `riposte doctor` runs with signed-in `gh`, `git`, valid configuration containing team `API` with `finish = "auto"`, valid local Git clones, ready configured agents, and aligned skills
- **THEN** Riposte prints a sanitized checklist highlighting `finish = "auto"` for `API` and exits with code 0

### Requirement: Actionable doctor exit codes and sanitization

`riposte doctor` MUST sanitize every external string before printing, pair every failing check with an exact remediation command, and return deterministic exit codes: `0` when healthy, `3` when GitHub sign-in (`gh auth login`) is required, and `1` when any other blocking check fails.

#### Scenario: Signed-out gh returns exit code 3 and missing folder or invalid config returns 1

- **WHEN** `riposte doctor` detects that `gh` is not signed in
- **THEN** it prints remediation `gh auth login` and exits with code 3
- **AND** when `gh` is signed in but a configured `[[repo]]` folder is missing, config has a typo, or skills mismatch, `riposte doctor` prints the exact remediation and exits with code 1

### Requirement: Live progress output during setup discovery

`riposte setup` MUST write and flush step-by-step discovery progress messages to `stderr` before each slow discovery stage (recent 90-day GitHub pull requests, local Git repository scan, installed coding agents, and Rex sessions) so CLI and embedded desktop users receive immediate feedback instead of silence while discovery runs, while keeping `stdout` clean for previews and confirmation prompts.

#### Scenario: Setup flushes progress stages to stderr while keeping stdout preview clean

- **WHEN** `riposte setup` runs discovery across GitHub pull requests, local clones, coding agents, and Rex
- **THEN** `stderr` immediately receives flushed progress lines naming each discovery stage before its work executes
- **AND** `stdout` retains only the proposed configuration preview, prompts, and save summary
