## MODIFIED Requirements

### Requirement: Read-only first-run discovery

`riposte setup` MUST discover configuration inputs strictly read-only without mutating GitHub: recent pull requests over the last 90 days to infer GitHub owners, title issue-key team prefixes, and active repositories; local Git clones under sibling roots of already-configured repositories and safe default developer directories (`code`, `dev`, `Developer`, `src`, `projects`, `repos`, `work`, `workspace`, `git`, `github`) up to depth 4; installed coding agent CLIs; and available Rex sessions.

#### Scenario: Fresh setup proposes valid TOML from discovered PRs, clones, agents, and Rex

- **WHEN** `riposte setup` runs with no existing `config.toml` against recent PRs in `acme/web-app` and `acme/api`, matching local Git clones, installed Codex CLI, and a Rex session
- **THEN** Riposte previews valid TOML containing inferred `owners`, `[[team]]` entries with `finish = "hold"`, `[[repo]]` mappings, and `[agent]` defaults and never auto-enables `finish = "auto"`

#### Scenario: Discovery finds clones in expanded developer roots and siblings of configured repositories

- **WHEN** local Git clones exist under `~/Developer/org/team/group/web-app` (depth 4) or in a sibling directory beside an already-configured `[[repo]]` folder outside default roots
- **THEN** discovery locates those clones without scanning macOS privacy-protected directories (`Desktop`, `Documents`, `Downloads`, `Library`, `Movies`, `Music`, `Pictures`) and prefers primary clones over worktrees
