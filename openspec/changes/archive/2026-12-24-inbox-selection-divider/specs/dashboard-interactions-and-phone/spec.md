## MODIFIED Requirements

### Requirement: Complete desktop controls and keyboard-free phone thumb loop

Board controls MUST support role-specific hold/auto starts, flèche, context-sensitive Enter, decisions, attach, browser open, stop, find, notices, help, and week, consuming unavailable keys with exact plain-English feedback. Details MUST expose separate hold and auto starts plus Pick agent before launch, keeping 4-button separation between Go ahead and Stop on phone. Phone Menu MUST provide full-width 3-row buttons for Find, Week, Help, Refresh, Done toggle, Notices when active, and Quit.

#### Scenario: Unavailable board shortcuts and full phone Menu navigation

- **WHEN** the user presses an unavailable board shortcut or taps Menu on a 42x24 or 38x16 phone viewport
- **THEN** unavailable shortcuts consume the key and show the exact plain-English reason (`No go-ahead pending.`, `No session to stop.`, `Defend is for your own PRs.`, `Attack is for teammates' PRs.`, or `Flèche is for bot updates.`)
- **AND** Phone Menu exposes full-width 3-row thumb controls completing the full workflow without a keyboard
