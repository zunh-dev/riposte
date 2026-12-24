## MODIFIED Requirements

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

#### Scenario: Relaunch after replacing the app artwork

- **WHEN** the developer rebuilds and relaunches the same macOS bundle after changing the icon
- **THEN** Finder and the running application show the current artwork without a global icon cache reset

#### Scenario: Toolbar on standard and Retina displays

- **WHEN** the toolbar appears at 1× or 2× display scale
- **THEN** the 29-point mark has smooth edges at 29 or 58 physical pixels respectively

#### Scenario: Adjacent desktop actions

- **WHEN** buttons, a workflow picker, a finish selector or a text action share an action row
- **THEN** their outer controls align at the top and bottom at 32 logical pixels high
- **AND** adjacent filled buttons visibly extend to the same edges at rest and on hover, including Go ahead and Not yet
