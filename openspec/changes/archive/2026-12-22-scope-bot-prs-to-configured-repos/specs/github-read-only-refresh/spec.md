## ADDED Requirements

### Requirement: Configured-repository scoping for update-bot overview queries

The overview update-bot search bucket MUST include only pull requests belonging to configured repositories (the case-insensitive union of `[[team]].repos` and `[[repo]].name`) under configured `owners`. When no configured repositories exist under `owners` (including minimal `owners`-only configurations), the overview query MUST omit the update-bot bucket while keeping `authored`, `reviewRequested`, and `reviewed` buckets owner-scoped.

#### Scenario: Update-bot overview bucket scopes to configured repositories and omits unconfigured repos

- **WHEN** `owners = ["acme"]`, configured repositories contain `acme/web-app` and `acme/api`, and `acme/other-tool` has an open Dependabot pull request without a viewer review request
- **THEN** the update-bot overview query scopes to configured repositories and drops `acme/other-tool` update-bot nodes before detail fetches and snapshot persistence
- **AND** an open Dependabot pull request in `acme/other-tool` returned in `reviewRequested` or `reviewed` is retained

#### Scenario: Minimal owners-only configuration omits the update-bot overview bucket

- **WHEN** `owners = ["acme"]` with zero `[[team]].repos` and zero `[[repo]]` entries
- **THEN** the overview query runs with only the `authored`, `reviewRequested`, and `reviewed` buckets and omits the update-bot search bucket
