## ADDED Requirements

### Requirement: Native desktop OS notifications

In live bundled desktop mode, Desktop Inbox SHALL deliver alerts through the OS native notification service with Riposte's app identity (`dev.zunh.riposte`, `Riposte`), friendly sanitized copy without a `Riposte ·` prefix, stable per-PR or summary tags, strictly read-only actions, and single-channel sound honoring `[alerts].sound`. Unbundled macOS development runs SHALL fall back to the standard OS alert command, and demo mode MUST NOT post OS notifications.

#### Scenario: Single-PR alert posts native notification with safe actions and replaces duplicates

- **WHEN** an unfocused live Desktop Inbox receives a `PersonNeeded` alert for `acme/api#118` (`Claude asks to approve`) with notify and sound enabled
- **THEN** Riposte delivers a native notification tagged `pr:acme/api#118` with title `Claude asks to approve`, a sanitized body naming `api#118` and the PR title, and strictly read-only actions **Open in Riposte** and **Open on GitHub** (never Approve, Merge, or Go-ahead)
- **AND** a subsequent alert for `acme/api#118` reuses tag `pr:acme/api#118` so it replaces the previous banner, and alert audio plays at most once

#### Scenario: Multi-PR alert coalesces under one summary tag

- **WHEN** multiple pull requests trigger alerts simultaneously or at the end of quiet hours
- **THEN** Riposte delivers one native notification tagged `summary:riposte` summarizing the affected pull requests with an **Open Riposte** action

#### Scenario: Clicking a notification or action navigates safely without mutating GitHub

- **WHEN** the user clicks a single-PR notification body or **Open in Riposte** while Riposte is filtered to another team or showing Week
- **THEN** Riposte activates its window, reveals and selects that pull request, and dismisses the notification
- **AND** clicking **Open on GitHub** opens only the canonical `https://github.com/<owner>/<repo>/pull/<number>` URL and dismisses the notification
- **AND** malformed tags or unrecognized action IDs are ignored safely

#### Scenario: Viewed or resolved pull requests dismiss stale notifications automatically

- **WHEN** a delivered `PersonNeeded` or `New` notification exists for `acme/api#118` and the pull request leaves Needs you or is viewed in an active Riposte window
- **THEN** Riposte dismisses notification tag `pr:acme/api#118` automatically
- **AND** a `Merged` notification remains until clicked or viewed in Riposte, and demo mode never posts or registers OS notifications
