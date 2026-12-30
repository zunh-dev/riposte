## ADDED Requirements

### Requirement: Live progress output during setup discovery

`riposte setup` MUST write and flush step-by-step discovery progress messages to `stderr` before each slow discovery stage (recent 90-day GitHub pull requests, local Git repository scan, installed coding agents, and Rex sessions) so CLI and embedded desktop users receive immediate feedback instead of silence while discovery runs, while keeping `stdout` clean for previews and confirmation prompts.

#### Scenario: Setup flushes progress stages to stderr while keeping stdout preview clean

- **WHEN** `riposte setup` runs discovery across GitHub pull requests, local clones, coding agents, and Rex
- **THEN** `stderr` immediately receives flushed progress lines naming each discovery stage before its work executes
- **AND** `stdout` retains only the proposed configuration preview, prompts, and save summary
