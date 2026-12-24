## ADDED Requirements

### Requirement: Inbox row separators

The Inbox SHALL draw a divider only between adjacent unselected PRs in the same visible group.

#### Scenario: Selection moves through a group of three

- **WHEN** selection moves from the first PR to the second and then to the third
- **THEN** the only divider moves from below the second PR to none and then to below the first PR
- **AND** no divider touches the selected card or follows the last row

## MODIFIED Requirements

### Requirement: Live and demo Inbox

The desktop client SHALL show live shared state by default and use only in-memory actions and terminal fixtures in demo mode. The Inbox SHALL show unfiltered team attention counts, local search and the ordered Needs you, Delegated, Waiting and Done today groups. Show the longest wait first in Needs you, label overdue items and limit Done today to 5 until expanded.

#### Scenario: An interrupt arrives during filtering

- **WHEN** another team needs a decision while a filter is active
- **THEN** the count updates without stealing focus or changing a still-visible selected PR

### Requirement: Desktop sidebar and queues

The sidebar SHALL display counts and select Needs you, Delegated, Waiting, Done today or All PRs independently of team. Each group SHALL collapse and expand by mouse or keyboard. Search SHALL span the team's queues and offer a visible clear control. Hidden rows MUST be excluded from row navigation.

#### Scenario: Focused review

- **WHEN** a reviewer selects Delegated and then WEB
- **THEN** only WEB items with an agent appear and the sidebar identifies both filters

#### Scenario: Finding a hidden PR

- **WHEN** a reviewer searches for a PR in a collapsed group and then clears the search
- **THEN** the match is accessible during search and the previous group visibility returns afterward

### Requirement: Desktop identity and controls

The macOS development app SHALL have a Dock icon with the folded Riposte R in indigo and mint. The desktop toolbar SHALL use the same artwork. The desktop SHALL use consistent action heights, show shortcuts separately from button labels, and distinguish history actors, event kinds and commits. Hover and selection SHALL share a corner radius and leave row geometry unchanged.

#### Scenario: Selecting a review

- **WHEN** the pointer hovers over a PR or the selection changes between fully visible rows
- **THEN** the rows and group headings stay in place

#### Scenario: Resizing the terminal

- **WHEN** a reviewer drags the single visible 1 px divider above the terminal
- **THEN** the 8 px hit area adds no gap above the toolbar and the terminal tracks the pointer displacement

#### Scenario: Reading a push

- **WHEN** a push appears in History
- **THEN** the commit abbreviation is visually distinct from the actor and action
