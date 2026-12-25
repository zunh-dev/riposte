## ADDED Requirements

### Requirement: Standalone desktop CLI and embedded setup onboarding

The desktop bundle SHALL include a matching companion `riposte` CLI binary and place it ahead of external `PATH` entries for embedded workflows and setup. When startup configuration is missing or invalid, the desktop window SHALL offer an interactive **Run setup** action launching the companion setup flow inside an embedded terminal pane and automatically opening the live Inbox when setup exits with status `0`.

#### Scenario: First launch runs embedded setup and enters Inbox

- **WHEN** the desktop opens without an existing `config.toml` and the user selects **Run setup**
- **THEN** the desktop launches `riposte setup` inside an embedded terminal pane with keyboard focus
- **AND** when the setup terminal exits with status `0`, the desktop automatically loads the live Inbox in the same window

#### Scenario: Embedded setup failure preserves terminal output

- **WHEN** the embedded setup terminal exits with a non-zero status or fails to start
- **THEN** the terminal output remains readable with actions to run setup again, retry loading configuration, or switch to demo mode

### Requirement: In-app Skills and Doctor diagnostics

Desktop Settings SHALL include a **Health** page reporting Doctor diagnostics and per-provider embedded skill installation status across all 4 supported providers (`claude`, `antigravity`, `codex`, `grok`). The page SHALL offer an explicit **Install / update skills** action that installs or updates non-hand-edited skill files while preserving hand-edited files, and SHALL keep demo mode read-only and in memory.

#### Scenario: Inspecting Health and installing missing skills

- **WHEN** a reviewer opens Settings and switches to **Health**
- **THEN** the desktop displays Doctor check statuses alongside each provider's skill status
- **AND** selecting **Install / update skills** updates missing or outdated managed skill files without overwriting hand-edited files and refreshes the displayed statuses

#### Scenario: Demo mode keeps Health changes off disk

- **WHEN** a reviewer opens **Health** in demo mode
- **THEN** the desktop displays deterministic in-memory checks without modifying user skill directories on disk

### Requirement: Read-only desktop update checker

When `[updates].check` is enabled in live mode, the desktop SHALL perform a read-only release version check at most once every 24 hours and also support an explicit **Check for updates** action. When a newer stable release exists, the desktop SHALL show a dismissible update banner that opens only the strictly validated GitHub release URL for that version. Demo mode MUST NOT perform network update checks.

#### Scenario: Newer release displays dismissible banner with validated release link

- **WHEN** a live release check discovers version `0.7.0` while running `0.6.4`
- **THEN** the desktop shows a dismissible banner naming `0.7.0` with an action opening `https://github.com/zunh-dev/riposte/releases/tag/v0.7.0`
- **AND** malformed or untrusted release tags are ignored

#### Scenario: Update check respects opt-out and 24-hour throttle

- **WHEN** `[updates].check` is `false` or a check completed fewer than 24 hours ago
- **THEN** automatic startup update checks are skipped while manual checking remains available in Settings
- **AND** demo mode never performs network update requests
