## ADDED Requirements

### Requirement: Refresh cadence preferences

The configuration schema MUST accept an optional `[refresh]` table with duration keys `focused` (default `"30s"`, valid range `15s` to `10m`) and `unfocused` (default `"2m"`, valid range `30s` to `30m`), supporting `m` and `s` units such as `"30s"`, `"2m"`, or `"1m30s"`. Validation MUST reject unknown keys, malformed durations, out-of-range values, or `unfocused < focused` with the file path, exact 1-based line number, and closest key suggestion.

#### Scenario: Refresh cadence defaults apply when omitted

- **WHEN** `config.toml` omits `[refresh]`
- **THEN** configuration validation succeeds with `refresh.focused` set to 30 seconds and `refresh.unfocused` set to 2 minutes

#### Scenario: Custom refresh intervals validate bounds and ordering

- **WHEN** `[refresh]` sets `focused = "20s"` and `unfocused = "1m"`
- **THEN** configuration validation succeeds with 20-second focused and 60-second unfocused intervals
- **AND** setting `focused = "10s"`, `unfocused = "20s"`, `unfocused < focused`, or an unknown key under `[refresh]` fails citing the exact file path, 1-based line number, and reason
