## MODIFIED Requirements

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
