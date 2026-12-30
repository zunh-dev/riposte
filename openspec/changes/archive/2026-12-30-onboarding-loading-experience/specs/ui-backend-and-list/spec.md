## ADDED Requirements

### Requirement: Initial cold-start refreshing indicator

When `LiveBackend` starts with `auto_start_network_refresh` enabled, generation 1 MUST report `refresh.refreshing = true` so frontends immediately display loading feedback before the scheduled startup refresh begins.

#### Scenario: Cold startup with automatic refresh reports refreshing on generation 1

- **WHEN** the live backend starts with an empty cache and `auto_start_network_refresh` enabled
- **THEN** generation 1 immediately reports `refresh.refreshing = true` and `refresh.has_cache = false` so frontends show loading feedback without flashing an idle refresh prompt
