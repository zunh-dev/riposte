# Spec Delta

## MODIFIED Requirements

### Requirement: Verified confirmation

Reviewing a hold MUST open a separate confirmation showing the provider, PR, action, 40-character commit, check status (including in-progress checks on approval-only holds), approvals, impact and complete applicable review and merge plan. Only explicit confirmation of the verified version may signal the agent. Plain Enter MUST never confirm. Riposte MUST never write to GitHub.

#### Scenario: Evidence changes

- **WHEN** evidence is loading, offline, incomplete or superseded during confirmation
- **THEN** confirmation is disabled with the reason and the original dialog stays open
- **AND** a superseded plan can never be confirmed

#### Scenario: Approval confirmation shows running checks without blocking go-ahead

- **WHEN** a verified approval-only hold has in-progress CI checks with zero failures
- **THEN** the confirmation dialog displays the running check status and enables explicit confirmation without requiring checks to finish first

#### Scenario: Expired or abandoned holds do not advertise go-ahead

- **WHEN** a stored hold has an expired heartbeat (>= 90 seconds old), is superseded, belongs to a closed PR or a stopped or watching session, or mismatches the current commit after verification
- **THEN** Details hides the decision callout
- **AND** if a hold expires while its confirmation dialog is already open, confirmation stays disabled with `Hold expired. Nothing sent.`

#### Scenario: An agent requests approval, merge or both

- **WHEN** the reviewer inspects a hold and opens the confirmation
- **THEN** both titles SHALL identify the agent and the requested action, including the merge method and destination when supplied. Titles may shorten destinations beyond 32 display columns. The confirmation shows the full branch in the plan.
- **AND** the review and confirmation buttons, available command and session indicator distinguish approval alone, merge alone and approval followed by merge

### Requirement: Desktop sidebar and queues

The sidebar SHALL display counts and select Needs you, Delegated, Waiting, Done today or All PRs independently of team. Each group SHALL collapse and expand by mouse or keyboard. Search SHALL span the team's queues and offer a visible clear control. Hidden rows MUST be excluded from row navigation.

#### Scenario: Focused review

- **WHEN** a reviewer selects Delegated and then WEB
- **THEN** only WEB items with an agent appear and the sidebar identifies both filters

#### Scenario: Finding a hidden PR

- **WHEN** a reviewer searches for a PR in a collapsed group and then clears the search
- **THEN** the match is accessible during search and the previous group visibility returns afterward

#### Scenario: The selected PR changes queues during refresh

- **WHEN** a selected PR moves between queues and still matches the active team and search
- **THEN** the Inbox SHALL keep the same PR selected and reveal its new row without moving keyboard focus, opening the destination group and expanding Done today beyond 5 if needed
- **AND** a single queue follows the PR, All PRs stays on All PRs and active search keeps its filters and saved folds

#### Scenario: Nothing is selected

- **WHEN** PRs change queues while the current queue has no selected PR
- **THEN** the Inbox SHALL stay on that queue and respect collapsed groups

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
- **AND** adjacent filled buttons visibly extend to the same edges at rest and on hover, including the action review button and Not yet

### Requirement: Unified floating toasts and Notification Center

Desktop Inbox SHALL keep its 58-pixel toolbar pinned at the top with zero vertical shift from everyday notifications. PR alerts, cleaned agent terminal messages, updates, and app feedback SHALL enter a 50-item Notification Center surfaced via upper-right floating toasts below the toolbar and system notices while focused and a toolbar Bell popover (shortcut `!`) with filters, per-item removal, Clear all, PR navigation, and two-way OS notification dismissal sync.

#### Scenario: Agent terminal notification renders as a floating toast without layout shift and records in history

- **WHEN** an embedded Claude terminal on `acme/api#378` emits an OSC notification with title `Claude Code · /defend acme/api#378` and a multi-sentence body while Riposte is focused
- **THEN** Riposte keeps the toolbar fixed at the top without vertical shift, renders a compact toast showing `Claude`, PR pill `api#378`, a short event headline without duplicate provider or command text, and an **Open PR** action
- **AND** the complete cleaned message is stored in the Notification Center history, updates the toolbar Bell unread badge, and preserves keyboard focus

#### Scenario: Notification Center filters, navigates, clears history, and syncs OS dismissal

- **WHEN** a user opens the Notification Center via the toolbar Bell button or `!`
- **THEN** unread entries are marked read, active pinned system alerts remain visible with their actions (including `y` to acknowledge auto exposure), and history items can be filtered (`All`, `Pull requests`, `Agents`), clicked to jump to their PR, removed individually, or cleared via **Clear all**
- **AND** removing an item, clicking **Clear all**, or viewing its PR dismisses any synced OS notification for that PR or agent session

#### Scenario: Notification settings control in-app popups and agent terminal routing

- **WHEN** `[alerts].in_app` is `false` or `[alerts].agent_messages` is `"off"` or `"all"`
- **THEN** setting `in_app = false` suppresses floating popups while still recording notifications and unread counts in the Notification Center
- **AND** setting `agent_messages = "off"` ignores embedded terminal notifications, `"in_app"` keeps them inside Riposte only, and `"all"` also delivers them to the OS notification center while Riposte is unfocused outside quiet hours

#### Scenario: Scanning a notification

- **WHEN** a PR alert, agent message, update or app response arrives
- **THEN** the toast SHALL pair a meaningful icon with the event in words, omit the colored left stripe and show at most 1 line of supporting preview
- **AND** the PR pill replaces the repeated identifier prefix on PR alerts, Notification Center retains the cleaned detail and no toast covers an open dialog

#### Scenario: An agent receives permission

- **WHEN** a reviewer confirms a plan and Riposte accepts the decision
- **THEN** the feedback SHALL say what the agent may now do without claiming the PR has been approved or merged

#### Scenario: Compact native banner

- **WHEN** the desktop sends a single-PR or agent notification to the native notification service
- **THEN** the body SHALL preview up to 80 display columns, allowing more space for a long PR identifier, without splitting graphemes or shortening the message in Notification Center
