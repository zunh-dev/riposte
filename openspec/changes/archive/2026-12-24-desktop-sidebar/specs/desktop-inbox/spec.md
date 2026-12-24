## ADDED Requirements

### Requirement: Desktop sidebar and queues

The sidebar SHALL display counts and select Needs you, With agent, Waiting, Done today or All PRs independently of team. Each group SHALL collapse and expand by mouse or keyboard. Search SHALL span the team's queues and offer a visible clear control. Hidden rows MUST be excluded from row navigation.

#### Scenario: Focused review

- **WHEN** a reviewer selects With agent and then WEB
- **THEN** only WEB items with an agent appear and the sidebar identifies both filters

#### Scenario: Finding a hidden PR

- **WHEN** a reviewer searches for a PR in a collapsed group and then clears the search
- **THEN** the match is accessible during search and the previous group visibility returns afterward

### Requirement: Desktop identity and controls

The macOS development app SHALL have a Riposte Dock icon. The desktop SHALL use consistent action heights, show shortcuts separately from button labels, and distinguish history actors, event kinds and commits. Hover and selection SHALL share a corner radius and leave row geometry unchanged.

#### Scenario: Selecting a review

- **WHEN** the pointer hovers over a PR or the selection changes between fully visible rows
- **THEN** the rows and group headings stay in place

#### Scenario: Resizing the terminal

- **WHEN** a reviewer drags the single visible 1 px divider above the terminal
- **THEN** the 8 px hit area adds no gap above the toolbar and the terminal tracks the pointer displacement

#### Scenario: Reading a push

- **WHEN** a push appears in History
- **THEN** the commit abbreviation is visually distinct from the actor and action

### Requirement: Edit shared settings

Settings SHALL offer guided changes and a full TOML editor. Only explicit Save of valid changes may replace the shared configuration. Guided edits SHALL retain unrelated content and comments. Demo changes MUST stay in memory. Typed shortcuts in Settings MUST NOT invoke PR actions.

#### Scenario: Another editor saves

- **WHEN** the file has changed since opening Settings
- **THEN** saving refuses to overwrite it and keeps the draft visible

#### Scenario: Fixing invalid settings

- **WHEN** a draft is invalid
- **THEN** the editor reports the problem and keeps the last working configuration
