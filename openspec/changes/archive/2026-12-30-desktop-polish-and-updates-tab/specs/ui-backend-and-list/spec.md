## ADDED Requirements

### Requirement: Validated pull request commit URL action and anchored Week chart series

The UI backend MUST support `UserAction::OpenCommit` validating a 7–40 character hex commit SHA and opening only `https://github.com/<owner>/<repo>/pull/<number>/commits/<sha>` (offline in demo mode). `WeekSnapshot` MUST expose `chart` (`weeks`, `selected_index`, and per-metric bar arrays) alongside rolling metrics so desktop charts stay anchored to the latest 8 weeks.

#### Scenario: OpenCommit validates commit SHAs and DemoBackend handles it offline

- **WHEN** a client dispatches `UserAction::OpenCommit` with a valid 40-character hex SHA versus an invalid non-hex string
- **THEN** a valid SHA opens only `https://github.com/<owner>/<repo>/pull/<number>/commits/<sha>` (or returns an offline accepted outcome in demo mode)
- **AND** an invalid SHA is refused without invoking a browser command

#### Scenario: Anchored chart window stays fixed across the latest 8 weeks

- **WHEN** `LoadWeek` selects the previous week within the latest 8-week window
- **THEN** `WeekSnapshot.chart.weeks` remains anchored to the latest 8 weeks with `chart.selected_index` moved to index `6` while headline metrics and trends reflect the selected week
