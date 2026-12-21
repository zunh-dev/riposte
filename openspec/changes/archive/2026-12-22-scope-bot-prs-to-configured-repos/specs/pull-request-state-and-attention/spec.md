## ADDED Requirements

### Requirement: Configured-repository inclusion for update-bot pull requests

For open update-bot pull requests where the viewer is not the author, has no direct or team review request, has not previously submitted a review, and has no active linked agent session, board classification MUST include the pull request only when its repository matches a configured repository (`[[team]].repos` or `[[repo]].name`, case-insensitively). Under a minimal `owners`-only configuration with no configured repositories, unrequested and unreviewed update-bot pull requests MUST be excluded.

#### Scenario: Unconfigured-repository update-bot pull requests are excluded unless viewer is involved

- **WHEN** `acme/web-app` is configured via `[[team]].repos` or `[[repo]]` and `acme/other-tool` is not configured, and both have open Dependabot pull requests
- **THEN** the `acme/web-app` Dependabot pull request appears in "needs you" as `Package update ready`
- **AND** an unrequested, unreviewed `acme/other-tool` Dependabot pull request is excluded from the board
- **AND** an `acme/other-tool` Dependabot pull request where the viewer's review is requested, previously reviewed by the viewer, or linked to an active session still appears

#### Scenario: Minimal owners-only configuration excludes unrequested org-wide bot pull requests

- **WHEN** no `[[team]].repos` and no `[[repo]]` entries are configured and an open Renovate pull request exists in `acme/other-tool` without viewer review request, prior review, or active session
- **THEN** the board excludes that pull request
