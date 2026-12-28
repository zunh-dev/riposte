## MODIFIED Requirements

### Requirement: Configuration schema and sensible defaults

The system MUST require a non-empty `owners` list of valid GitHub owners and apply documented defaults for `update_bots` (`[]`), `[agent]` (`default = "claude"`, `report` inheriting `default`), `[me]` (Monday–Friday, `09:00-17:00`, `8h` response target, `days_off = []`), `[alerts]` (`notify = true`, `sound = true`, `phone = false`, `in_app = true`, `toast_duration = "8s"`, `agent_messages = "in_app"`), and `[look]` (`emoji = true`, `motion = true`, `agent_tab_owner = true`).

#### Scenario: Minimal configuration parses with documented defaults

- **WHEN** a configuration contains only `owners = ["acme"]`
- **THEN** validation succeeds with default agent `claude`, Monday–Friday `09:00-17:00` working hours, `8h` response target, notifications, sound, and in-app popups enabled, `toast_duration` of 8 seconds, `agent_messages` set to `in_app`, phone alerts disabled, and emoji, motion, and `agent_tab_owner` enabled

#### Scenario: Complete documented example parses cleanly

- **WHEN** the complete TOML example in `docs/configuration.md` is parsed
- **THEN** validation succeeds with all teams, repositories, quiet hours crossing midnight, `[alerts]` in-app settings, `[look].agent_tab_owner`, and key overrides preserved

#### Scenario: Invalid agent_tab_owner type fails with exact line diagnostic

- **WHEN** `[look]` sets `agent_tab_owner = "no"` instead of a boolean
- **THEN** configuration validation fails reporting the exact file path, 1-based line number, and expected boolean type

## ADDED Requirements

### Requirement: In-app notification and toast preferences

The `[alerts]` table MUST accept optional keys `in_app` (boolean, default `true`), `toast_duration` (`"3s"` to `"60s"` or `"stay"`, default `"8s"`), and `agent_messages` (`"off"`, `"in_app"`, or `"all"`, default `"in_app"`). Validation MUST reject invalid types, out-of-range durations, unknown enum values, or unknown keys under `[alerts]` with the file path, exact 1-based line number, and closest suggestion.

#### Scenario: Custom in-app notification preferences validate bounds and enum values

- **WHEN** `[alerts]` sets `in_app = false`, `toast_duration = "stay"` (or `"15s"`), and `agent_messages = "all"` (or `"off"`)
- **THEN** configuration validation succeeds with the configured values
- **AND** setting `toast_duration = "1s"`, `toast_duration = "90s"`, `agent_messages = "desktop"`, or an unknown key under `[alerts]` fails citing the file path, exact 1-based line number, and closest suggestion
