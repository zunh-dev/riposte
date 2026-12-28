## MODIFIED Requirements

### Requirement: Verified confirmation

Go ahead MUST open a separate confirmation showing the provider, PR, action, 40-character commit, check status (including in-progress checks on approval-only holds), approvals, impact and complete applicable review and merge plan. Only explicit confirmation of the verified version may signal the agent. Plain Enter MUST never confirm. Riposte MUST never write to GitHub.

#### Scenario: Evidence changes

- **WHEN** evidence is loading, offline, incomplete or superseded during confirmation
- **THEN** confirmation is disabled with the reason and the original dialog stays open
- **AND** a superseded plan can never be confirmed

#### Scenario: Approval confirmation shows running checks without blocking go-ahead

- **WHEN** a verified approval-only hold has in-progress CI checks with zero failures
- **THEN** the confirmation dialog displays the running check status and enables explicit confirmation without requiring checks to finish first

#### Scenario: Expired or abandoned holds do not advertise go-ahead

- **WHEN** a stored hold has an expired heartbeat (>= 90 seconds old), is superseded, belongs to a closed PR or a stopped or watching session, or mismatches the current commit after verification
- **THEN** Details hides the go-ahead callout instead of claiming the agent is waiting for go-ahead
- **AND** if a hold expires while its confirmation dialog is already open, confirmation stays disabled with `Hold expired. Nothing sent.`

### Requirement: Edit shared settings

Settings SHALL offer guided changes for notifications, appearance, refresh intervals (`[refresh].focused` and `[refresh].unfocused`), agents, working hours, team keys, finish modes, common shortcuts and a full TOML editor. Only explicit Save of valid changes may replace the shared configuration. Guided edits SHALL retain unrelated content and comments. Demo changes MUST stay in memory. Typed shortcuts in Settings MUST NOT invoke PR actions.

#### Scenario: Another editor saves

- **WHEN** the file has changed since opening Settings
- **THEN** saving refuses to overwrite it and keeps the draft visible

#### Scenario: Fixing invalid settings

- **WHEN** a draft is invalid
- **THEN** the editor reports the problem and keeps the last working configuration

#### Scenario: Adjusting refresh intervals from General settings

- **WHEN** a reviewer edits active or background refresh intervals on the General page and saves
- **THEN** Settings validates both durations, writes minimal comment-preserving edits to `[refresh]`, and applies the new cadence live

### Requirement: In-app Skills and Doctor diagnostics

Desktop Settings SHALL include a **Health** page reporting Doctor diagnostics and per-provider embedded skill installation status across all 4 supported providers (`claude`, `antigravity`, `codex`, `grok`). The page SHALL offer an explicit **Install / update skills** action that updates managed skill files while preserving hand-edited files, SHALL refresh live provider readiness so stale skill warnings clear across Details and the Agent Picker, and SHALL keep demo mode read-only and in memory.

#### Scenario: Inspecting Health and installing missing skills

- **WHEN** a reviewer opens Settings and switches to **Health**
- **THEN** the desktop displays Doctor check statuses alongside each provider's skill status
- **AND** selecting **Install / update skills** or **Refresh health** updates managed skill files without overwriting hand-edited files, refreshes the Health statuses, and immediately re-probes shared provider readiness so PR Details and the Agent Picker drop stale skill warnings

#### Scenario: External skill updates clear stale warnings automatically

- **WHEN** a provider currently shows a skill mismatch or missing-skills warning and skills are updated outside Settings
- **THEN** regaining window focus or completing a scheduled refresh re-probes provider readiness and clears the stale warning without requiring a restart

#### Scenario: Demo mode keeps Health changes off disk

- **WHEN** a reviewer opens **Health** in demo mode
- **THEN** the desktop displays deterministic in-memory checks without modifying user skill directories on disk
