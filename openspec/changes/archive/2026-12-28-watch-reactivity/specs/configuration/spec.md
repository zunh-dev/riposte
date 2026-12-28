## ADDED Requirements

### Requirement: Watch reactivity preferences

The configuration schema MUST accept an optional `[watch]` table with duration keys `poll` (default `"1m"`, range `15s` to `5m`), `settle` (default `"1m"`, range `0s` to `5m`), and `max_settle` (default `max("3m", settle)`, range `30s` to `15m`), supporting `m` and `s` units. Validation MUST reject unknown keys, malformed durations, out-of-range values, or `max_settle < settle` with the file path, exact 1-based line number, and closest key suggestion.

#### Scenario: Watch preferences default cleanly when omitted

- **WHEN** `config.toml` omits `[watch]`
- **THEN** configuration validation succeeds with `watch.poll` set to 60 seconds, `watch.settle` set to 60 seconds, and `watch.max_settle` set to 3 minutes

#### Scenario: Custom watch timings validate bounds, ordering, and spelling

- **WHEN** `[watch]` sets `poll = "30s"`, `settle = "45s"`, and `max_settle = "2m"`, or sets `settle = "0s"`
- **THEN** configuration validation succeeds with the configured durations
- **AND** setting `poll = "10s"`, `settle = "6m"`, `max_settle = "20s"`, `max_settle < settle`, or an unknown key under `[watch]` fails citing the exact file path, 1-based line number, and closest suggestion
