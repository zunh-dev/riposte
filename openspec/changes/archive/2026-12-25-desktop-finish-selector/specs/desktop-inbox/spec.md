## MODIFIED Requirements

### Requirement: Details and launch

Details SHALL include identity, blocker, commit, readiness, pending reviewers, thread counts, newest-first history, browser access and eligible workflows with explicit hold and auto modes. The next-launch picker SHALL show the winner, sources, fallback order and remedies for all 4 providers.

#### Scenario: Changing providers

- **WHEN** a provider is picked for a PR with a linked agent
- **THEN** only the next launch changes and opening the existing session never creates a duplicate

#### Scenario: Choosing how to finish

- **WHEN** an idle eligible PR is selected
- **THEN** Details show one Start action and an Ask first or Auto selector initialized from the PR’s finish setting
- **AND** choosing a mode describes what the selected agent can approve or merge without starting work or editing settings

#### Scenario: Starting the selected workflow

- **WHEN** the reviewer clicks Start or presses Enter on the idle PR
- **THEN** Ask first starts the selected workflow in hold mode, while Auto opens a separate confirmation for that PR, agent and workflow
- **AND** canceling the confirmation leaves the session unstarted, and direct launch shortcuts keep their explicit modes

#### Scenario: Bot update with a choice of workflows

- **WHEN** both Flèche and Attack are available
- **THEN** one workflow picker initially shows Flèche and permits switching to Attack before starting
- **AND** changing PR or workflow restores the configured finish, while routine refreshes preserve the current choice
- **AND** a PR with one eligible workflow names it on Start and omits the workflow picker
