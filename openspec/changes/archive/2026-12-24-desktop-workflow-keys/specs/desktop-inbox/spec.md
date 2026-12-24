# Spec Delta

## ADDED Requirements

### Requirement: Recognizable workflows

Each open Inbox row SHALL identify ownership and show its primary workflow in text. Own PRs show Defend, teammates show Attack, and recognized update bots show Flèche. Attack remains available for deeper bot reviews. Finished rows MUST NOT advertise a launch.

#### Scenario: Mixed queue

- **WHEN** an authored PR, a requested review and an update appear together
- **THEN** the reader can distinguish all 3 without opening Details or relying on color
- **AND** their attention order is unchanged

### Requirement: Keyboard parity

The desktop SHALL honor the configured dashboard bindings in their active context for navigation, search, launch, browser, picker, terminal access, decisions, notices, Week, reports, help and quit. Help and action hints SHALL reflect effective keys. Text fields and terminals MUST keep ordinary typing. Only explicit confirmation inside the matching dialog may authorize a plan, stop a session or start automatic finishing.

#### Scenario: Keyboard-only triage

- **WHEN** the user navigates to a bot update and requests Flèche with automatic finishing
- **THEN** the desktop opens the confirmation for that PR and Enter cannot confirm it
- **AND** pressing Back returns to the same selection

#### Scenario: A question arrives

- **WHEN** a terminal is focused or a reply is being typed
- **THEN** workflow letters and digits remain input
- **AND** when the question has focus its numbered options follow displayed order and target the displayed revision

#### Scenario: Rebinding

- **WHEN** the browser shortcut is changed in a valid configuration reload
- **THEN** Help and the board use its new binding and release the old shortcut
