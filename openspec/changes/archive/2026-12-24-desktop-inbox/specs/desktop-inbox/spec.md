# Desktop Inbox

## Purpose

Bring review decisions, agent sessions and weekly progress together in a native desktop window.

## ADDED Requirements

### Requirement: Live and demo Inbox

The desktop client SHALL show live shared state by default and use only in-memory actions and terminal fixtures in demo mode. The Inbox SHALL show unfiltered team attention counts, local search and the ordered Needs you, With agent, Waiting and Done today groups. Show the longest wait first in Needs you, label overdue items and limit Done today to 5 until expanded.

#### Scenario: An interrupt arrives during filtering

- **WHEN** another team needs a decision while a filter is active
- **THEN** the count updates without stealing focus or changing a still-visible selected PR

### Requirement: Details and launch

Details SHALL include identity, blocker, commit, readiness, pending reviewers, thread counts, newest-first history, browser access and eligible workflows with explicit hold and auto modes. The next-launch picker SHALL show the winner, sources, fallback order and remedies for all 4 providers.

#### Scenario: Changing providers

- **WHEN** a provider is picked for a PR with a linked agent
- **THEN** only the next launch changes and opening the existing session never creates a duplicate

### Requirement: Versioned questions and decisions

The desktop client MUST bind each response to the displayed session, decision ID and revision. Questions SHALL show context, 2–4 options with recommendation first, independent work, reply and delegation. Not yet SHALL support presets and a custom note. Both hold decisions MUST identify the original full head.

#### Scenario: A question is replaced while composing

- **WHEN** a replacement appears while a reply is being edited
- **THEN** the draft remains visible and the old reply cannot answer the replacement

### Requirement: Verified confirmation

Go ahead MUST open a separate confirmation showing the provider, PR, action, 40-character commit, required checks, approvals, impact and complete applicable review and merge plan. Only explicit confirmation of the verified version may signal the agent. Plain Enter MUST never confirm. Riposte MUST never write to GitHub.

#### Scenario: Evidence changes

- **WHEN** evidence is loading, offline, incomplete or superseded during confirmation
- **THEN** confirmation is disabled with the reason and the original dialog stays open
- **AND** a superseded plan can never be confirmed

### Requirement: Embedded sessions and focus

The active strip SHALL expose interrupts and switch PRs. Hidden terminals SHALL stay running without painting. The selected terminal SHALL resize, collapse and expand. Focused input including Tab, Shift+Tab, Escape, Ctrl+C and Shift+Enter SHALL go to the agent. Global shortcuts SHALL return to the board, cycle Needs you, control the terminal and open commands.

#### Scenario: Switching during pairing

- **WHEN** another session asks a question
- **THEN** the terminal keeps keyboard focus and the strip identifies the asking session

### Requirement: Safe lifecycle

Stopping MUST require confirmation for the specific session. Closing or quitting with an active session or a terminal requesting confirmation MUST prompt before closing embedded processes. Exits SHALL offer recovery guidance.

#### Scenario: Cancel quit

- **WHEN** the user cancels closing with active agents
- **THEN** sessions remain usable

### Requirement: Desktop appearance and notices

The Inbox SHALL support system, dark and light appearance with matching terminal palettes, 5:1 normal and 4.5:1 selected text contrast, and reduced motion and emoji preferences. It SHALL show empty, offline, sign-in, folder, binary and reload diagnostics. Auto exposure SHALL remain pinned until explicitly acknowledged for that reload.

#### Scenario: A reload occurs during review

- **WHEN** another team gains automatic finishing
- **THEN** the updated warning stays visible above dialogs and Week even if the previous warning was acknowledged

### Requirement: Weekly review

Week SHALL show 8-week charts, working-hour medians, team merge counts, trends, provider shares, stuck PRs, week navigation, the report reminder and local report state with draft and open actions.

#### Scenario: Reviewing a previous week

- **WHEN** a user opens an older week
- **THEN** metrics and report target that ISO week and returning restores the board filter
