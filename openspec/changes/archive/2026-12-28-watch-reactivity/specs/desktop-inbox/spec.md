## MODIFIED Requirements

### Requirement: Edit shared settings

Settings SHALL offer guided changes for notifications, appearance, `[refresh]` intervals, agents, `[watch]` timings (`settle`, `max_settle`, `poll`), working hours, team keys, finish modes, common shortcuts and a full TOML editor. Only explicit Save of valid changes may replace shared configuration. Guided edits SHALL retain unrelated content and comments. Demo changes MUST stay in memory. Typed shortcuts MUST NOT invoke PR actions.

#### Scenario: Another editor saves

- **WHEN** the file has changed since opening Settings
- **THEN** saving refuses to overwrite it and keeps the draft visible

#### Scenario: Fixing invalid settings

- **WHEN** a draft is invalid
- **THEN** the editor reports the problem and keeps the last working configuration

#### Scenario: Adjusting refresh intervals from General settings

- **WHEN** a reviewer edits active or background refresh intervals on the General page and saves
- **THEN** Settings validates both durations, writes minimal comment-preserving edits to `[refresh]`, and applies the new cadence live

#### Scenario: Adjusting watch timings from Agents settings

- **WHEN** a reviewer edits watch comment wait, max wait, or poll interval on the Agents page and saves
- **THEN** Settings validates the durations, writes minimal comment-preserving edits to `[watch]`, and updates the shared configuration
