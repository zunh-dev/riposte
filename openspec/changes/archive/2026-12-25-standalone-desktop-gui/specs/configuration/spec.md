## ADDED Requirements

### Requirement: Update check preference

The configuration schema MUST accept an optional `[updates]` table with boolean key `check` defaulting to `true`, and MUST reject unknown keys or non-boolean values under `[updates]` with the file path, exact 1-based line number, and closest key suggestion.

#### Scenario: Updates preference defaults to enabled

- **WHEN** `config.toml` omits `[updates]`
- **THEN** configuration validation succeeds with `[updates].check` set to `true`

#### Scenario: Invalid updates.check type fails with exact line diagnostic

- **WHEN** `[updates]` sets `check = "never"` instead of a boolean
- **THEN** configuration validation fails reporting the exact file path, 1-based line number, and expected boolean type
