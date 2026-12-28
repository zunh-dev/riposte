## MODIFIED Requirements

### Requirement: Edit shared settings

Settings SHALL offer guided changes for appearance, `[refresh]`, `[alerts]` (OS, sound, in-app popups, popup duration, agent alerts, quiet hours, external alerts), agents, `[watch]`, working hours, team keys, finish modes, shortcuts and a full TOML editor. Only explicit Save of valid changes may replace shared configuration. Guided edits SHALL retain unrelated content and comments. Demo changes MUST stay in memory. Typed shortcuts MUST NOT invoke PR actions.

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

#### Scenario: Adjusting notification settings and clearing quiet hours from Notifications settings

- **WHEN** a reviewer opens Settings → Notifications, toggles in-app popups or agent terminal alerts, sets popup duration to `"15s"` or `"stay"`, sets or clears quiet hours, and saves
- **THEN** Settings validates every `[alerts]` field, writes minimal comment-preserving edits (removing `[alerts].quiet` when cleared), and updates the live notification configuration

### Requirement: Native desktop OS notifications

In live bundled desktop mode, Desktop Inbox SHALL deliver eligible alerts through the OS native notification service with Riposte's app identity (`dev.zunh.riposte`, `Riposte`), friendly sanitized copy without a `Riposte ·` prefix, stable per-PR, agent-session, or summary tags, strictly read-only actions, and single-channel sound honoring `[alerts].sound`. Unbundled macOS development runs SHALL fall back to the standard OS alert command, and demo mode MUST NOT post OS notifications.

#### Scenario: Single-PR alert posts native notification with safe actions and replaces duplicates

- **WHEN** an unfocused live Desktop Inbox receives a `PersonNeeded` alert for `acme/api#118` (`Claude asks to approve`) with notify and sound enabled
- **THEN** Riposte delivers a native notification tagged `pr:acme/api#118` with title `Claude asks to approve`, a sanitized body naming `api#118` and the PR title, and strictly read-only actions **Open in Riposte** and **Open on GitHub** (never Approve, Merge, or Go-ahead)
- **AND** a subsequent alert for `acme/api#118` reuses tag `pr:acme/api#118` so it replaces the previous banner, and alert audio plays at most once

#### Scenario: Multi-PR alert coalesces under one summary tag

- **WHEN** multiple pull requests trigger alerts simultaneously or at the end of quiet hours
- **THEN** Riposte delivers one native notification tagged `summary:riposte` summarizing the affected pull requests with an **Open Riposte** action

#### Scenario: Clicking a notification or action navigates safely without mutating GitHub

- **WHEN** the user clicks a single-PR or agent-session notification body or **Open in Riposte** while Riposte is filtered to another team or showing Week
- **THEN** Riposte activates its window, reveals and selects that pull request, marks matching Notification Center entries read, and dismisses the notification
- **AND** clicking **Open on GitHub** opens only the canonical `https://github.com/<owner>/<repo>/pull/<number>` URL and dismisses the notification
- **AND** malformed tags or unrecognized action IDs are ignored safely

#### Scenario: Viewed or resolved pull requests dismiss stale notifications automatically

- **WHEN** a delivered `PersonNeeded` or `New` notification exists for `acme/api#118` and the pull request leaves Needs you or is viewed in an active Riposte window
- **THEN** Riposte dismisses notification tag `pr:acme/api#118` automatically
- **AND** a `Merged` notification remains until clicked or viewed in Riposte, and demo mode never posts or registers OS notifications

## ADDED Requirements

### Requirement: Unified floating toasts and Notification Center

Desktop Inbox SHALL keep its 58-pixel toolbar pinned at the top with zero vertical shift from everyday notifications. PR alerts, cleaned agent terminal messages, updates, and app feedback SHALL enter a 50-item Notification Center surfaced via bottom-right floating toasts while focused and a toolbar Bell popover (shortcut `!`) with filters, per-item removal, Clear all, PR navigation, and two-way OS notification dismissal sync.

#### Scenario: Agent terminal notification renders as a floating toast without layout shift and records in history

- **WHEN** an embedded Claude terminal on `acme/api#378` emits an OSC notification with title `Claude Code · /defend acme/api#378` and a multi-sentence body while Riposte is focused
- **THEN** Riposte keeps the toolbar fixed at the top without vertical shift, renders a floating bottom-right toast showing `Claude`, PR pill `api#378`, the cleanly wrapped body without duplicate provider or command text, and an **Open PR** action
- **AND** the notification is stored in the Notification Center history, updates the toolbar Bell unread badge, and preserves keyboard focus

#### Scenario: Notification Center filters, navigates, clears history, and syncs OS dismissal

- **WHEN** a user opens the Notification Center via the toolbar Bell button or `!`
- **THEN** unread entries are marked read, active pinned system alerts remain visible with their actions (including `y` to acknowledge auto exposure), and history items can be filtered (`All`, `Pull requests`, `Agents`), clicked to jump to their PR, removed individually, or cleared via **Clear all**
- **AND** removing an item, clicking **Clear all**, or viewing its PR dismisses any synced OS notification for that PR or agent session

#### Scenario: Notification settings control in-app popups and agent terminal routing

- **WHEN** `[alerts].in_app` is `false` or `[alerts].agent_messages` is `"off"` or `"all"`
- **THEN** setting `in_app = false` suppresses floating popups while still recording notifications and unread counts in the Notification Center
- **AND** setting `agent_messages = "off"` ignores embedded terminal notifications, `"in_app"` keeps them inside Riposte only, and `"all"` also delivers them to the OS notification center while Riposte is unfocused outside quiet hours
