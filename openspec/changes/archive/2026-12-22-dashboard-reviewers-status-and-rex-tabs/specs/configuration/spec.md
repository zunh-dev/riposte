## MODIFIED Requirements

### Requirement: Configuration schema and sensible defaults

The system MUST require a non-empty `owners` list of valid GitHub owners and apply documented defaults for `update_bots` (`[]`), `[agent]` (`default = "claude"`, `report` inheriting `default`, supporting `claude`, `antigravity`, `codex`, `grok`), `[me]` (Monday–Friday, `09:00-17:00`, `8h` response target, `days_off = []`), `[alerts]` (`notify = true`, `sound = true`, `phone = false`, optional quiet window), and `[look]` (`emoji = true`, `motion = true`, `agent_tab_owner = true`).

#### Scenario: Minimal configuration parses with documented defaults

- **WHEN** a configuration contains only `owners = ["acme"]`
- **THEN** validation succeeds with default agent `claude`, Monday–Friday `09:00-17:00` working hours, `8h` response target, notifications and sound enabled, phone alerts disabled, and emoji, motion, and `agent_tab_owner` enabled

#### Scenario: Complete documented example parses cleanly

- **WHEN** the complete TOML example in `docs/configuration.md` is parsed
- **THEN** validation succeeds with all teams, repositories, quiet hours crossing midnight, `[look].agent_tab_owner`, and key overrides preserved

#### Scenario: Invalid agent_tab_owner type fails with exact line diagnostic

- **WHEN** `[look]` sets `agent_tab_owner = "no"` instead of a boolean
- **THEN** configuration validation fails reporting the exact file path, 1-based line number, and expected boolean type
