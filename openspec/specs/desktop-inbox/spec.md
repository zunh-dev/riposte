# desktop-inbox Specification

## Purpose

Bring review decisions, agent sessions and weekly progress together in a native desktop window.

## Requirements

### Requirement: Live and demo Inbox

The desktop client SHALL show live shared state by default and use only in-memory actions and terminal fixtures in demo mode. The Inbox SHALL show unfiltered team attention counts, local search and the ordered Needs you, Delegated, Waiting and Done today groups. Show the longest wait first in Needs you, label overdue items and limit Done today to 5 until expanded.

#### Scenario: An interrupt arrives during filtering

- **WHEN** another team needs a decision while a filter is active
- **THEN** the count updates without stealing focus or changing a still-visible selected PR

### Requirement: Details and launch

Details SHALL include identity, blocker, commit, readiness, pending reviewers, thread counts, newest-first history, browser access and eligible workflows with explicit hold and auto modes. The next-launch picker SHALL show the winner, sources, fallback order and remedies for all 4 providers.

#### Scenario: Changing providers

- **WHEN** a provider is picked for a PR with a linked agent
- **THEN** only the next launch changes and opening the existing session never creates a duplicate

#### Scenario: Choosing how to finish

- **WHEN** an idle eligible PR is selected
- **THEN** Details show one Start action and an Ask first or Auto selector initialized from the PR’s finish setting
- **AND** choosing a mode describes what the selected agent can approve or merge without starting work or editing settings

#### Scenario: Starting the selected workflow

- **WHEN** the reviewer clicks Start or presses Enter on the idle PR
- **THEN** Ask first starts the selected workflow in hold mode, while Auto opens a separate confirmation for that PR, agent and workflow
- **AND** canceling the confirmation leaves the session unstarted, and direct launch shortcuts keep their explicit modes

#### Scenario: Bot update with a choice of workflows

- **WHEN** both Flèche and Attack are available
- **THEN** one workflow picker initially shows Flèche and permits switching to Attack before starting
- **AND** changing PR or workflow restores the configured finish, while routine refreshes preserve the current choice
- **AND** a PR with one eligible workflow names it on Start and omits the workflow picker

#### Scenario: Readiness icons align with the first line of text

- **WHEN** Details displays single-line or wrapped readiness entries alongside pending reviews
- **THEN** every 15-pixel readiness icon centers vertically against the 19-pixel first line of its 13-pixel label with an 8-pixel horizontal gap, and paired columns share the same vertical baseline

### Requirement: Versioned questions and decisions

The desktop client MUST bind each response to the displayed session, decision ID and revision. Questions SHALL show context, 2–4 options with recommendation first, independent work, reply and delegation. Not yet SHALL support presets and a custom note. Both hold decisions MUST identify the original full head.

#### Scenario: A question is replaced while composing

- **WHEN** a replacement appears while a reply is being edited
- **THEN** the draft remains visible and the old reply cannot answer the replacement

### Requirement: Verified confirmation

Reviewing a hold MUST open a separate confirmation showing the provider, PR, action, 40-character commit, check status (including in-progress checks on approval-only holds), approvals, impact and complete applicable review and merge plan. Only explicit confirmation of the verified version may signal the agent. Plain Enter MUST never confirm, and hold confirmation MUST never write to GitHub directly.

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

### Requirement: Inbox row separators

The Inbox SHALL draw a divider only between adjacent unselected PRs in the same visible group.

#### Scenario: Selection moves through a group of three

- **WHEN** selection moves from the first PR to the second and then to the third
- **THEN** the only divider moves from below the second PR to none and then to below the first PR
- **AND** no divider touches the selected card or follows the last row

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

Desktop Settings SHALL separate diagnostics and updates into **Updates** and **Health** pages: **Updates** SHALL host Riposte Desktop release checks, the automatic update-check toggle, **What's new**, and per-provider Agent skills (**Install / update skills**, refreshing live provider readiness while keeping demo mode off disk), while **Health** SHALL focus on **Doctor diagnostics** at the top of the page.

#### Scenario: Inspecting Health and installing missing skills

- **WHEN** a reviewer opens Settings and switches to **Updates** versus **Health**
- **THEN** **Health** displays **Doctor diagnostics** directly at the top with **Refresh health**, while **Updates** displays Riposte Desktop release checks, the automatic update-check toggle, and all 4 providers' Agent skill statuses
- **AND** selecting **Install / update skills** updates managed skill files without overwriting hand-edited files, refreshes skill statuses, and immediately re-probes shared provider readiness so Details and the Agent Picker drop stale skill warnings

#### Scenario: External skill updates clear stale warnings automatically

- **WHEN** a provider currently shows a skill mismatch or missing-skills warning and skills are updated outside Settings
- **THEN** regaining window focus or completing a scheduled refresh re-probes provider readiness and clears the stale warning without requiring a restart

#### Scenario: Demo mode keeps Health changes off disk

- **WHEN** a reviewer opens **Health** or **Updates** in demo mode
- **THEN** the desktop displays deterministic in-memory checks and skill statuses without modifying user skill directories on disk

### Requirement: Read-only desktop update checker

When `[updates].check` is enabled in live mode, the desktop SHALL perform a read-only release check at most once every 24 hours and support an explicit **Check for updates** action. When a newer stable release exists, the desktop SHALL show a dismissible update notification with a sanitized preview and a dedicated **What's new** modal showing bounded plain-text highlights (up to 8 items) and opening only the validated GitHub release URL. Demo mode MUST NOT perform network checks.

#### Scenario: Newer release displays dismissible banner with validated release link

- **WHEN** a live release check discovers version `0.8.0` while running `0.7.2` with release notes containing a summary, `## What’s new` bullets, and install instructions
- **THEN** the desktop shows a dismissible update notification naming `0.8.0` with a sanitized preview and a **What's new** action
- **AND** selecting **What's new** opens a dedicated scrollable modal showing the summary and bounded plain-text highlights (up to 8 items, stripping terminal control characters, bidi overrides, and untrusted Markdown link URLs) with **Download on GitHub** opening only `https://github.com/zunh-dev/riposte/releases/tag/v0.8.0`
- **AND** malformed or untrusted release tags are ignored

#### Scenario: Missing or boilerplate-only release body falls back cleanly

- **WHEN** a newer release has an empty body or contains no extractable summary or highlights
- **THEN** the update notification falls back to `"A newer stable desktop release is ready to view on GitHub."`
- **AND** opening the **What's new** modal displays a plain fallback notice alongside the validated **Download on GitHub** action

#### Scenario: Update check respects opt-out and 24-hour throttle

- **WHEN** `[updates].check` is `false` or a check with evaluated release notes completed fewer than 24 hours ago
- **THEN** automatic startup update checks are skipped while cached release highlights remain available offline and manual checking remains available in Settings
- **AND** demo mode never performs network update requests

### Requirement: Desktop release packages

Release builds SHALL produce standalone desktop artifacts alongside CLI archives, each bundling a version-matched companion `riposte` binary and recorded in `checksums.txt`: an ad-hoc signed macOS Apple Silicon `.dmg`, and Linux `amd64` and `arm64` `.AppImage` and `.deb` packages that install `riposte-gui` without overwriting an existing standalone `riposte` CLI binary.

#### Scenario: macOS DMG packages app bundle and companion CLI

- **WHEN** the macOS desktop release packager runs for version `X.Y.Z`
- **THEN** it produces a verified `Riposte-darwin-arm64.dmg` containing an ad-hoc signed `Riposte.app` with matching `Riposte` and `riposte` executables reporting `X.Y.Z` and an `Applications` symlink

#### Scenario: Linux packages bundle companion CLI without colliding on PATH

- **WHEN** the Linux desktop release packager runs for `amd64` or `arm64`
- **THEN** it produces an executable `Riposte-linux-<arch>.AppImage` and `Riposte-linux-<arch>.deb` containing `riposte-gui`, its companion `riposte` binary, the `.desktop` entry, and the SVG icon
- **AND** installing the `.deb` exposes `riposte-gui` on `/usr/bin` without creating or overwriting `/usr/bin/riposte`

### Requirement: Inline repository folder discovery and linking

When a selected open pull request lacks a valid local repository folder, Desktop Details SHALL provide inline discovery and linking controls. In live mode, Riposte SHALL search sibling roots of configured repositories and safe developer directories in the background once per repository, offer one-click **Link folder** confirmation for a matching Git clone, and offer **Choose folder…** via the native directory picker with Git origin validation and comment-preserving saves.

#### Scenario: Discovered local clone links with one click

- **WHEN** a live reviewer selects a pull request for `acme/api` with no `[[repo]]` entry and a matching local Git clone exists beside another configured repository or in a safe developer root
- **THEN** Details displays the discovered portable path and a **Link folder** action
- **AND** selecting **Link folder** writes a validated, comment-preserving `[[repo]]` entry to `config.toml` without overwriting concurrent edits, clearing the missing-folder notice upon reload

#### Scenario: Native folder picker validates Git origin before linking

- **WHEN** a reviewer uses **Choose folder…** for `acme/api` and selects a local directory
- **THEN** a Git repository whose `origin` matches `acme/api` is saved immediately (updating an existing missing `[[repo]]` path in place while keeping `rex_session` and `agent`)
- **AND** a non-Git folder or a clone whose `origin` belongs to `acme/web-app` is refused with an inline explanation without modifying `config.toml`
- **AND** a Git repository with an unrecognized remote URL warns the reviewer and requires explicit **Link anyway** confirmation before saving

#### Scenario: Demo mode keeps folder discovery off disk

- **WHEN** a pull request lacks a repository mapping in demo mode
- **THEN** Desktop Details does not automatically scan the local filesystem and any inline folder linking stays strictly in memory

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

### Requirement: Direct commit-pinned merge for ready author pull requests

When an idle open PR is eligible for direct merge (authored or approved maintainer-landed with merge access), Desktop Details SHALL show a primary **Merge…** callout alongside its secondary launcher (**Start Defend** or **Start Attack**) and keep `Enter` read-only. Opening **Merge…** (click, `M`, or Commands) SHALL open a **Confirm merge** modal pinning SHA and target branch with allowed methods, inert `Enter`, stale freeze, and a workflow error fallback.

#### Scenario: Ready author PR exposes primary Merge callout and secondary Start Defend

- **WHEN** an idle author-owned pull request is merge-ready with squash and merge commits allowed
- **THEN** Desktop Details displays a primary **Merge…** callout above a secondary **Start Defend** launcher and works even without a linked local repository folder
- **AND** pressing `Enter` on the board focuses Details without launching Defend or merging
- **AND** an authored pull request with read-only repository permission hides **Merge…**

#### Scenario: Approved maintainer-landed PR exposes primary Merge callout and Attack launcher authority

- **WHEN** an idle approved maintainer-landed pull request with merge access is merge-ready
- **THEN** Desktop Details displays a primary **Merge…** callout above a secondary **Start Attack** launcher whose explanation and auto-launch confirmation state that the agent can approve and merge
- **AND** when `Attack` with `Auto` is opened on a pull request whose landing permissions are not yet loaded (for example an overview-only external or maintainer-repo pull request with absent `viewer_permission`), the confirmation dialog MUST require refreshing PR permissions before enabling **Start with Auto** so the agent never merges beyond the confirmed scope

#### Scenario: Confirm merge modal pins SHA, filters allowed methods, freezes on stale updates, and falls back to Defend on error

- **WHEN** the author opens **Confirm merge** on a ready pull request
- **THEN** the modal displays the full 40-character commit SHA, full target branch, readiness summary, and only the repository's allowed merge methods (pre-selecting the viewer default), ignores plain `Enter`, and confirms on explicit click or `y`
- **AND** if a new commit or readiness loss arrives while open, confirmation freezes without auto-closing
- **AND** if the merge command is refused (for example because the branch fell behind), the modal displays the sanitized error alongside a **Start Defend** fallback button

#### Scenario: Confirm merge modal falls back to Start Attack on refused maintainer-landed PRs

- **WHEN** the maintainer confirms merge on an eligible maintainer-landed pull request and GitHub refuses the merge
- **THEN** the modal displays the sanitized error alongside a **Start Attack** fallback button

### Requirement: Clickable toolbar brand acts as Back

Clicking the top-left Riposte logo and wordmark in the desktop toolbar SHALL display a pointer cursor without a button hover background or tooltip and SHALL invoke the same `Back` behavior as pressing `Esc` in the current view.

#### Scenario: Clicking the brand returns from Week and clears active filters

- **WHEN** the user opens Week and clicks the top-left Riposte brand
- **THEN** the desktop returns to Inbox without painting a button hover box around the brand
- **AND** clicking the brand while a search filter is active clears the filter without altering toolbar layout

### Requirement: Differentiated History trail with brief condensation

Details History SHALL hide synthetic `Closed` events co-emitted with `Merged`, use clean high-contrast icons without double-ring circles, and make commit hashes clickable links to validated GitHub PR commit URLs. Brief mode SHALL strip superseded requests and dismissals, group review-request bursts, collapse consecutive commits and resolutions, and preserve the PR's narrative arc across rounds while **View all** shows the full normalized trail.

#### Scenario: Brief History surfaces prior review alongside fix commits and requested reviewer

- **WHEN** a PR has a human review followed by multiple consecutive fix commits, a bot comment, and a review request directed at Mina
- **THEN** brief History collapses the consecutive commits into a single counted row with the latest short SHA, displays that review was requested from Mina, keeps the prior human review visible, and hides the bot comment until **View all** is opened

#### Scenario: Brief History tells the PR arc without phantom Closed or superseded noise

- **WHEN** a merged PR has a co-emitted `Closed` event, an approval after an earlier review request and dismissal, a bot comment, consecutive fix commits, and an earlier human review
- **THEN** neither brief mode nor **View all** shows the synthetic `Closed` row
- **AND** brief mode drops the fulfilled request, superseded dismissal, and bot comment while surfacing the merge, approval, fix commits, and prior review
- **AND** clicking a commit hash opens the validated `https://github.com/<owner>/<repo>/pull/<number>/commits/<sha>` URL

### Requirement: Interactive Week bars and flush-aligned stuck PRs

Desktop Week 8-week metric charts SHALL stay anchored to the latest 8 weeks whenever the selected week falls within that range (sliding only when stepping older than 8 weeks ago), moving only the highlight bar and allowing clicks on any unselected bar to navigate directly to that ISO week. Stuck pull request rows SHALL align flush-left with the `Stuck pull requests` heading and highlight cleanly on hover.

#### Scenario: Clicking an earlier Week chart bar loads that ISO week

- **WHEN** the user opens Week and activates an earlier bar in an 8-week metric chart
- **THEN** the bar exposes its ISO week and metric label and activating it dispatches `LoadWeek` for that ISO week
- **AND** all 8 chart bars stay anchored to the latest 8 weeks while only the highlight moves to the selected bar, allowing clicks forward and backward across the window
- **AND** stuck pull request titles share the same left edge as the `Stuck pull requests` heading

### Requirement: External PR link hover and animated Refresh button

The Details PR link (`owner/repo#N ↗`) SHALL tightly wrap its slug and icon with underline-only hover (no background box). The 58 px toolbar SHALL pair a left 32 px `Inbox | Week` switcher with a right `Commands` pill, divider, and 32×32 icon rail. `Refresh` SHALL stay fixed-width with live tooltips, show a quiet dot on background polls, and spin only on manual refresh or retry unless reduced motion is active.

#### Scenario: Refresh control looks like a toolbar button and respects reduced motion

- **WHEN** a routine background refresh runs versus an explicit manual refresh or retry with motion enabled or reduced motion enabled
- **THEN** the toolbar displays a 32 px `Inbox | Week` segmented switcher on the left and a `Commands` pill, divider, and fixed 32×32 icon-only `Refresh` button in the right icon rail with zero horizontal shift
- **AND** background auto-polls show a quiet corner sync dot without rotating the icon, manual refreshes and retries rotate the icon only when motion is enabled, and idle offline, signed-out, or rate-limited states show a tinted status dot and live retry tooltip

### Requirement: Non-blocking desktop startup and calm setup onboarding

Live desktop launch SHALL open the native window immediately with a startup spinner while initializing configuration and storage asynchronously. Missing `config.toml` SHALL display a calm welcome card without a red error panel while keeping **Run setup**, **Retry**, **Try demo mode**, **Quit**, and **Copy command** (reserving red **Details** for real failures). Blank embedded setup panes SHALL overlay a non-focus-stealing spinner until first terminal output renders.

#### Scenario: Live startup opens window immediately with a loader before entering Inbox or setup

- **WHEN** the desktop starts in live mode while initialization is still in progress
- **THEN** the native window opens immediately displaying the Riposte mark and a startup spinner
- **AND** once initialization finishes it transitions automatically into Inbox or the setup onboarding screen

#### Scenario: Missing configuration renders a calm welcome card while invalid configuration shows red Details

- **WHEN** the desktop starts with no existing `config.toml` versus a malformed `config.toml`
- **THEN** missing configuration renders a welcome onboarding card without a red error panel while keeping **Run setup**, **Retry**, **Try demo mode**, **Quit**, and **Copy command**
- **AND** malformed configuration displays the red **Details** error panel

#### Scenario: Blank embedded setup terminal shows a loader until the first output arrives

- **WHEN** embedded setup starts and the terminal frame has no visible text yet
- **THEN** the desktop overlays a centered spinner over the terminal pane while keeping terminal keyboard focus
- **AND** once setup prints its first visible text, the overlay disappears automatically so the terminal remains directly readable and interactive

### Requirement: Cold-start Inbox loaders and initial queue landing

During an uncached initial Inbox load, the desktop SHALL show pulsing PR card skeletons in the board column and a centered spinner in Details (static under reduced motion), and SHALL open the first populated queue in attention order when initial pull requests arrive unless the user already changed filters. A completed empty refresh SHALL offer **Open Settings** alongside **Refresh** and reserve search-empty copy for active searches.

#### Scenario: Cold-start Inbox displays skeletons and spinner then lands on the first populated queue

- **WHEN** Inbox opens with zero cached pull requests while the initial GitHub refresh is running
- **THEN** the board column displays pulsing PR card skeletons (static under reduced motion) and Details displays a centered spinner loader
- **AND** when the initial refresh delivers pull requests only in `Waiting`, Inbox opens directly on `Waiting` instead of leaving the user on an empty `Needs you` queue
- **AND** when a completed refresh finds zero open pull requests, Details offers **Open Settings** alongside **Refresh**

### Requirement: Dynamic PR card workflow badges and merge-in-progress feedback

Open PR cards SHALL show idle labels (`Defend`, `Attack`, `Flèche`) and shift active sessions to `Defending`, `Attacking`, or `Flèche` with a breathing dot while working (still under reduced motion), a steady dot while watching, and an amber cue when waiting on you, mirrored in **Active sessions**. While a direct merge runs in **Confirm merge**, the modal SHALL display a spinner in the disabled **Merging…** button and a calm status line.

#### Scenario: Active card and session strip distinguish working, watching, and needs-you states

- **WHEN** a PR has an active working session versus a watching session versus an open hold or stopped session
- **THEN** the PR card displays `Defending` or `Attacking` with a live dot while active, switches to amber when waiting on user input, and returns to static `Defend` or `Attack` when stopped
- **AND** **Confirm merge** displays a spinner inside the disabled **Merging…** button while `MergePullRequest` is pending

### Requirement: Scannable 2-column Keyboard shortcuts modal and subtle micro-animations

The **Keyboard shortcuts** modal SHALL present one clear action per row across two columns using tactile keycaps that clearly separate alternatives, ranges, and chords while reflecting configured `[keys]` bindings, with an upper-right close icon button. Subtle one-shot UI transitions (queue chevrons, toasts, popovers, modals, and expanded History) SHALL stay fast (<= 150 ms), disable cleanly under reduced motion, and leave row selection and terminal input instantaneous.

#### Scenario: Keyboard shortcuts modal displays tactile keycaps and close icon button

- **WHEN** the user opens **Keyboard shortcuts** (`?`)
- **THEN** the modal renders two columns with a subtle upper-right `×` close icon button (no filled `Close` or `Cancel` pill), dedicated rows per action, range keycaps for team and option numbers, and dynamic custom bindings without concatenating unrelated actions

### Requirement: Unified desktop modal close icons and confirmation footers

Every desktop modal and overlay header SHALL use a subtle upper-right `×` close icon button with an accessible close label and hover feedback instead of a filled header `Cancel` or `Close` button. While an in-flight direct merge or settings save blocks dismissal, the header `×` icon SHALL appear disabled and refuse activation. Confirmation and decision-submit modals SHALL place a secondary `Cancel` button beside the footer action.

#### Scenario: Utility modals use an upper-right close icon while confirmations pair footer Cancel with the primary action

- **WHEN** the user opens **Commands**, **Keyboard shortcuts**, **Settings**, **What's new**, **Notification Center**, or a confirmation modal (**Quit Riposte?**, **Stop session?**, **Start with Auto?**, **Confirm merge**, or an actionable **Hold** dialog)
- **THEN** each header displays a subtle `×` close icon button (32×32 on modals, 28×28 on the Notification Center popover) without a filled header `Cancel` or `Close` button, even when an exited terminal pane with its own `Close` link is mounted behind the modal
- **AND** confirmation and decision-submit modals align a secondary `Cancel` button beside the footer action, while an in-flight direct merge hides footer `Cancel` and disables the header `×` icon
