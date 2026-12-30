## MODIFIED Requirements

### Requirement: Text-entry and Enter-key safety invariants

The system MUST reserve physical `enter` exclusively for `main`, `send`, `apply_filter`, and `write_report` (rejecting `go_ahead`, `merge`, `confirm`, `confirm_stop`, `start_auto`, `fleche_auto`, and all other actions), and MUST require named non-printable keys (never single characters or `space`) for every action active in Editor or Search including `back`, `send`, `apply_filter`, `previous_result`, `next_result`, `page_up`, and `page_down`.

#### Scenario: Dangerous Enter bindings and printable editor bindings are rejected

- **WHEN** `[keys]` binds `go_ahead = "enter"`, `merge = "enter"`, `confirm = "enter"`, `back = "z"`, or `send = "space"`
- **THEN** configuration validation rejects each binding with a clear diagnostic message

## ADDED Requirements

### Requirement: Configurable board shortcut for direct merge

The configuration `[keys]` table MUST support `merge` active in the `Board` focus context with default key `"M"`, validating context collisions and rejecting `enter`.

#### Scenario: Default and custom merge shortcut validate cleanly

- **WHEN** `[keys]` omits `merge` versus overriding `merge = "L"`
- **THEN** `merge` defaults to `M` on the board, and overriding it frees `M` while binding `L` cleanly unless colliding in `Board`
