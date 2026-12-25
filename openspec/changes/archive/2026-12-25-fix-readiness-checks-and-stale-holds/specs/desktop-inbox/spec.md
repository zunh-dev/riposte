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

#### Scenario: Readiness icons align with the first line of text

- **WHEN** Details displays single-line or wrapped readiness entries alongside pending reviews
- **THEN** every 15-pixel readiness icon centers vertically against the 19-pixel first line of its 13-pixel label with an 8-pixel horizontal gap, and paired columns share the same vertical baseline

### Requirement: Verified confirmation

Go ahead MUST open a separate confirmation showing the provider, PR, action, 40-character commit, required checks, approvals, impact and complete applicable review and merge plan. Only explicit confirmation of the verified version may signal the agent. Plain Enter MUST never confirm. Riposte MUST never write to GitHub.

#### Scenario: Evidence changes

- **WHEN** evidence is loading, offline, incomplete or superseded during confirmation
- **THEN** confirmation is disabled with the reason and the original dialog stays open
- **AND** a superseded plan can never be confirmed

#### Scenario: Expired or abandoned holds do not advertise go-ahead

- **WHEN** a stored hold has an expired heartbeat (>= 90 seconds old), is superseded, belongs to a closed PR or a stopped or watching session, or mismatches the current commit after verification
- **THEN** Details hides the go-ahead callout instead of claiming the agent is waiting for go-ahead
- **AND** if a hold expires while its confirmation dialog is already open, confirmation stays disabled with `Hold expired. Nothing sent.`
