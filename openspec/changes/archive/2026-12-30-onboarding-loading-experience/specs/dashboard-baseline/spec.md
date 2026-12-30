## ADDED Requirements

### Requirement: First-run loading message before initial cache arrives

When the terminal dashboard has no cached pull requests (`has_cache = false`), is neither signed out nor offline, and a refresh is in progress (`refreshing = true`), both desktop and phone views MUST display `Loading pull requests...` instead of `No open pull requests.`.

#### Scenario: Uncached initial refresh displays loading message on desktop and phone viewports

- **WHEN** the terminal dashboard renders with zero board items, `has_cache = false`, `refreshing = true`, and no sign-out or offline error on wide desktop (`120x36`) and phone (`48x24`) viewports
- **THEN** both layouts render `Loading pull requests...` instead of `No open pull requests.`
