# configuration Specification

## Purpose

Loads, validates, live-reloads, and inspects Riposte's TOML configuration with span-accurate spelling diagnostics, safe context-scoped keybindings, automatic-finish exposure tracking, and CLI commands.

## Requirements

### Requirement: XDG-aware configuration path resolution

The system MUST resolve the configuration file path to `$XDG_CONFIG_HOME/riposte/config.toml` when `XDG_CONFIG_HOME` is set and non-empty, or `~/.config/riposte/config.toml` otherwise, and MUST accept an explicit path override when supplied.

#### Scenario: XDG configuration home takes precedence over home directory

- **WHEN** `XDG_CONFIG_HOME` is set to `/tmp/custom-config`
- **THEN** configuration path resolution returns `/tmp/custom-config/riposte/config.toml`

#### Scenario: Explicit override replaces default resolution

- **WHEN** a caller supplies an explicit configuration file path
- **THEN** configuration loading and `riposte config path` use that exact path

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

### Requirement: Team and repository mappings with agent precedence

The system MUST validate unique `[[team]]` keys (defaulting `finish` to `"hold"` and allowing `"auto"`) and unique `[[repo]]` `owner/repo` entries whose `folder` starts with `/` or `~/`, whose `rex_session` defaults to the repository name, and whose optional boolean `maintainer` defaults to `false`, and MUST resolve agent precedence as explicit override, then repository, then team, then `[agent].default`.

#### Scenario: Repository agent overrides team and default agents

- **WHEN** `[agent].default` is `claude`, team `API` sets `agent = "codex"`, and repository `acme/api` sets `agent = "grok"`
- **THEN** launching without an explicit agent resolves to `grok` for `acme/api`, while an explicit override wins over all configured levels

#### Scenario: Repository maintainer flag defaults to false and validates boolean type

- **WHEN** a `[[repo]]` entry omits `maintainer`, sets `maintainer = true`, or sets `maintainer = "yes"`
- **THEN** omitting `maintainer` defaults to `false`, setting `maintainer = true` marks the repository as maintainer-landed, and setting a non-boolean value fails reporting the file path and exact 1-based line number

#### Scenario: Invalid repository folder or duplicate team key is rejected

- **WHEN** a `[[repo]]` folder is a relative path such as `code/web-app` or two `[[team]]` entries share key `WEB`
- **THEN** configuration validation fails with the file path and 1-based line number of the offending entry

### Requirement: Span-accurate diagnostics with spelling suggestions

The system MUST never silently ignore invalid settings or unknown keys, and MUST report the configuration file path, exact 1-based line number, clear reason, and closest valid key suggestion for unknown settings at top-level or nested tables.

#### Scenario: Unknown nested key reports exact line and suggestion

- **WHEN** `config.toml` has `respond_witin = "8h"` on line 8 under `[me]`
- **THEN** validation fails citing the file path, line 8, unknown setting `me.respond_witin`, and suggestion `Did you mean "respond_within"?`

### Requirement: Context-scoped custom keybinding validation

The system MUST expose the effective keymap per focus context, replace an action's defaults when overridden under `[keys]`, accept single case-sensitive characters or supported named keys, allow shared keys across mutually exclusive contexts, and reject duplicate bindings within any focus context including collisions with retained defaults.

#### Scenario: Replacing a default frees the old key while collisions fail

- **WHEN** `[keys]` sets `browser = "b"`
- **THEN** `browser` binds to `b` and `o` is freed on the board
- **AND** when `[keys]` binds `browser = "q"` colliding with board `quit`, validation fails

### Requirement: Text-entry and Enter-key safety invariants

The system MUST reserve physical `enter` exclusively for `main`, `send`, `apply_filter`, and `write_report` (rejecting `go_ahead`, `merge`, `confirm`, `confirm_stop`, `start_auto`, `fleche_auto`, and all other actions), and MUST require named non-printable keys (never single characters or `space`) for every action active in Editor or Search including `back`, `send`, `apply_filter`, `previous_result`, `next_result`, `page_up`, and `page_down`.

#### Scenario: Dangerous Enter bindings and printable editor bindings are rejected

- **WHEN** `[keys]` binds `go_ahead = "enter"`, `merge = "enter"`, `confirm = "enter"`, `back = "z"`, or `send = "space"`
- **THEN** configuration validation rejects each binding with a clear diagnostic message

### Requirement: Live reload and automatic-finish exposure tracking

The system MUST detect configuration file changes within 1 second, keep the last valid configuration alongside structured reload error details when an edit is invalid, and compute newly exposed `finish = "auto"` teams and repositories on each valid reload with a monotonically increasing exposure identity so acknowledging an earlier warning cannot clear a later exposure.

#### Scenario: Invalid reload preserves last valid config and new auto exposure gets fresh identity

- **WHEN** an invalid edit is saved over a valid configuration
- **THEN** the reloader retains the previous valid configuration and surfaces file, line, message, and suggestion details
- **AND** when a later valid reload adds `finish = "auto"` to team `WEB` after an earlier `API` exposure was acknowledged, a new higher exposure identity is emitted listing `WEB`

### Requirement: Configuration CLI subcommands

The system MUST provide `riposte config docs` to output embedded configuration documentation, `riposte config path` to print the resolved configuration path, and `riposte config check` to validate syntax, unknown keys, keybindings, local repository folders, and configured agent binaries while highlighting any `finish = "auto"` teams.

#### Scenario: Config CLI commands print documentation, path, and validation checks

- **WHEN** a user runs `riposte config docs`, `riposte config path`, or `riposte config check`
- **THEN** `docs` outputs the embedded configuration reference, `path` outputs the resolved path, and `check` exits 0 on valid setups (highlighting `auto` teams) or non-zero with line-numbered diagnostics on errors

### Requirement: Update check preference

The configuration schema MUST accept an optional `[updates]` table with boolean key `check` defaulting to `true`, and MUST reject unknown keys or non-boolean values under `[updates]` with the file path, exact 1-based line number, and closest key suggestion.

#### Scenario: Updates preference defaults to enabled

- **WHEN** `config.toml` omits `[updates]`
- **THEN** configuration validation succeeds with `[updates].check` set to `true`

#### Scenario: Invalid updates.check type fails with exact line diagnostic

- **WHEN** `[updates]` sets `check = "never"` instead of a boolean
- **THEN** configuration validation fails reporting the exact file path, 1-based line number, and expected boolean type

### Requirement: Refresh cadence preferences

The configuration schema MUST accept an optional `[refresh]` table with duration keys `focused` (default `"30s"`, valid range `15s` to `10m`) and `unfocused` (default `"2m"`, valid range `30s` to `30m`), supporting `m` and `s` units such as `"30s"`, `"2m"`, or `"1m30s"`. Validation MUST reject unknown keys, malformed durations, out-of-range values, or `unfocused < focused` with the file path, exact 1-based line number, and closest key suggestion.

#### Scenario: Refresh cadence defaults apply when omitted

- **WHEN** `config.toml` omits `[refresh]`
- **THEN** configuration validation succeeds with `refresh.focused` set to 30 seconds and `refresh.unfocused` set to 2 minutes

#### Scenario: Custom refresh intervals validate bounds and ordering

- **WHEN** `[refresh]` sets `focused = "20s"` and `unfocused = "1m"`
- **THEN** configuration validation succeeds with 20-second focused and 60-second unfocused intervals
- **AND** setting `focused = "10s"`, `unfocused = "20s"`, `unfocused < focused`, or an unknown key under `[refresh]` fails citing the exact file path, 1-based line number, and reason

### Requirement: Watch reactivity preferences

The configuration schema MUST accept an optional `[watch]` table with duration keys `poll` (default `"1m"`, range `15s` to `5m`), `settle` (default `"1m"`, range `0s` to `5m`), and `max_settle` (default `max("3m", settle)`, range `30s` to `15m`), supporting `m` and `s` units. Validation MUST reject unknown keys, malformed durations, out-of-range values, or `max_settle < settle` with the file path, exact 1-based line number, and closest key suggestion.

#### Scenario: Watch preferences default cleanly when omitted

- **WHEN** `config.toml` omits `[watch]`
- **THEN** configuration validation succeeds with `watch.poll` set to 60 seconds, `watch.settle` set to 60 seconds, and `watch.max_settle` set to 3 minutes

#### Scenario: Custom watch timings validate bounds, ordering, and spelling

- **WHEN** `[watch]` sets `poll = "30s"`, `settle = "45s"`, and `max_settle = "2m"`, or sets `settle = "0s"`
- **THEN** configuration validation succeeds with the configured durations
- **AND** setting `poll = "10s"`, `settle = "6m"`, `max_settle = "20s"`, `max_settle < settle`, or an unknown key under `[watch]` fails citing the exact file path, 1-based line number, and closest suggestion

### Requirement: In-app notification and toast preferences

The `[alerts]` table MUST accept optional keys `in_app` (boolean, default `true`), `toast_duration` (`"3s"` to `"60s"` or `"stay"`, default `"8s"`), and `agent_messages` (`"off"`, `"in_app"`, or `"all"`, default `"in_app"`). Validation MUST reject invalid types, out-of-range durations, unknown enum values, or unknown keys under `[alerts]` with the file path, exact 1-based line number, and closest suggestion.

#### Scenario: Custom in-app notification preferences validate bounds and enum values

- **WHEN** `[alerts]` sets `in_app = false`, `toast_duration = "stay"` (or `"15s"`), and `agent_messages = "all"` (or `"off"`)
- **THEN** configuration validation succeeds with the configured values
- **AND** setting `toast_duration = "1s"`, `toast_duration = "90s"`, `agent_messages = "desktop"`, or an unknown key under `[alerts]` fails citing the exact file path, 1-based line number, and closest suggestion

### Requirement: Configurable board shortcut for direct merge

The configuration `[keys]` table MUST support `merge` active in the `Board` focus context with default key `"M"`, validating context collisions and rejecting `enter`.

#### Scenario: Default and custom merge shortcut validate cleanly

- **WHEN** `[keys]` omits `merge` versus overriding `merge = "L"`
- **THEN** `merge` defaults to `M` on the board, and overriding it frees `M` while binding `L` cleanly unless colliding in `Board`
