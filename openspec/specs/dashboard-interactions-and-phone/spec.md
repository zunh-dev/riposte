# dashboard-interactions-and-phone Specification

## Purpose

Defines Riposte's interactive terminal dashboard modals and tools, accident-proof pointer and keyboard invariants, full narrow/phone navigation sheets, one-shot motion highlights and feedback banners, and verified-host-only browser links.

## Requirements

### Requirement: Modal layer stack and resize preservation

Each pushed modal MUST capture its caller surface, selected pull request, scroll anchor, and draft text, restoring caller state when popped if still visible. Terminal resize MUST preserve the full modal stack and any active draft while discarding active pointer captures. Escape MUST pop strictly one layer in priority order: editor, top modal, search editing, week, details, applied filter, then pinned auto notice.

#### Scenario: Resize preserves modal stack and draft while Escape pops one layer at a time

- **WHEN** the user opens a question modal, enters custom reply text, resizes the terminal, and presses Escape repeatedly
- **THEN** the resize retains both the question modal and typed reply draft while clearing any active pointer capture
- **AND** the first Escape closes only the editor, the second Escape closes the question modal restoring caller state, and neither dismisses a pinned automatic-finish warning

### Requirement: Calling-you-in question modal and isolated text editor

The question modal MUST display provider, pull request identity, full prompt, wrapped context, 2 to 4 ordered options with recommended label and explanations, and optional independent work note. Selecting a shown option by digit or tap, delegating, or submitting non-empty editor text MUST target the exact question identity, revision, and session. Terminal permission or sign-in prompts MUST expose only Open agent.

#### Scenario: Question options, custom reply editor, and non-auto-closing invalidation

- **WHEN** the user opens a question, edits a reply with printable keys, Backspace, or bracketed paste, or the question settles while open
- **THEN** typing and pasted text edit only the reply while behind-field shortcuts remain inert and Backspace removes one grapheme cluster
- **AND** if the question is answered, settled, or replaced while open, the modal stays open, freezes all choice and send controls, preserves the draft, and shows `Already answered. Close to return.`

### Requirement: Commit-pinned go-ahead confirmation and scroll-to-confirm gating

Go-ahead confirmation MUST display agent, action, full 40-character commit SHA, checks, reviews, impact, full unellipsized review text, and `"Only {Agent} will act on this commit."`. Cancel MUST start underlined, Enter MUST remain inert, and confirmation MUST stay disabled until backend verification succeeds, the hold heartbeat is younger than 90 seconds, and any overflowing plan is scrolled to the end. Expired holds MUST fail closed with `Hold expired. Nothing sent.`.

#### Scenario: Verification lag, overflow scrolling, and stale commit freeze

- **WHEN** a go-ahead dialog opens under lagging cache, offline, missing evidence, overflowing plan text, or a fresh superseding commit, check change, or review change
- **THEN** lagging cache displays `Latest checks and approvals are still loading for this commit.` with confirmation disabled, and overflowing verified plans keep confirmation disabled until scrolled to the bottom
- **AND** any superseding change freezes the dialog without auto-closing or retargeting, displaying the exact invalidation reason, any latest 40-character commit SHA, and only Close

#### Scenario: Expired hold fails closed even when previously verified

- **WHEN** a hold's heartbeat reaches 90 seconds or older while the dialog is open or on dispatch
- **THEN** confirmation is disabled and rejected with `Hold expired. Nothing sent.`

### Requirement: Not-yet deferral and stop-session confirmation dialogs

The Not-yet dialog MUST display `"{Agent} will wait and ask again."`, 3 preset notes (`Wait for me`, `After the release`, `I want to look first`), and a custom note editor, freezing without auto-closing while preserving any drafted note if the hold changes. Stop confirmation MUST display the agent, title, open-PR reassurance, and underlined Cancel, ignoring Enter and freezing with `Session ended. Nothing stopped.` if the session ends while open.

#### Scenario: Presets, custom note editor, and ended-session freeze

- **WHEN** the user opens Not-yet or Stop confirmation and either submits a choice or the underlying hold or session ends while open
- **THEN** submitting sends the exact viewed hold or session identity without accepting Enter on confirmation
- **AND** if the hold or session ends while open, controls freeze without auto-closing and wait for explicit dismissal

### Requirement: Coding agent picker with transient per-PR override

The Agent picker MUST display the effective next-launch provider and winning source (`picker`, `repo`, `team`, or `default`), the fallback chain, and all 4 providers (`Claude`, `Antigravity`, `Codex`, `Grok`) with readiness in words. Selecting a ready provider MUST set a per-PR override cleared on successful launch, PR change, or reset (`0 Use configured agent`) without altering config or active sessions; selecting an unavailable provider MUST show its remedy without launching.

#### Scenario: Picking ready, unavailable, and reset providers

- **WHEN** the user selects a ready provider, selects an unavailable provider, resets to configured choice, or changes the selected pull request
- **THEN** selecting a ready provider updates next-launch display to `picker` without launching and clears automatically after successful launch or selecting another pull request
- **AND** selecting an unavailable provider displays its exact remediation message in place without launching

### Requirement: Live Find filter with grapheme subsequence highlighting

Find MUST split the trimmed lowercase query on whitespace and match PRs where every token is an ordered grapheme subsequence in any complete cleaned lowercase source field (title, team, repo, `#number`, author/byline, provider, status clauses, activity including `watching`, or overview facts). Find MUST keep board order, unfiltered tab counts, repository-first previews, older Done today matches, underlined graphemes, Enter to apply, and distinct Clear and Apply targets.

#### Scenario: Live subsequence filtering, preview navigation, apply, and cancel

- **WHEN** the user types a multi-token query in Find (such as `api #98 Mina` or `Claude watching`), previews matches with Up/Down, and either applies with Enter or cancels with Escape
- **THEN** matching rows render in the shared repository-first geometry with underlined grapheme spans including older Done today items while tab counts stay unfiltered, and empty results show `No matches. Clear filter.`
- **AND** Enter applies the filter returning to List without launching, whereas Escape restores the prior filter and selection

### Requirement: Dynamic keybinding help and complete notices sheet

Help MUST render effective rebound keys across contexts, including unavailable actions with plain-English reasons. Notices (`!` or banner tap) MUST list all active notices with `finish = "auto"` first, displaying every newly exposed team and repository.

#### Scenario: Help reflects rebound keys and Notices orders all active banners

- **WHEN** custom keybindings are active or multiple notices including `finish = "auto"`, reload error, and offline status exist
- **THEN** Help lists the active rebound keys and plain-English reasons for unavailable PR actions
- **AND** Notices displays `finish = "auto"` first followed by reload error, auth, offline, and report notices

### Requirement: Scroll-to-acknowledge multi-scope auto-finish warnings

Acknowledging a `finish = "auto"` reload warning in Notices MUST remain disabled until the user has viewed or scrolled through every affected team and repository, then explicitly presses `y` or taps Acknowledge. A newer exposure identifier MUST reset scroll position and require fresh acknowledgement.

#### Scenario: Keyboard-only acknowledgement of a multi-scope auto warning

- **WHEN** a live reload introduces multiple `finish = "auto"` teams and repositories overflowing the Notices sheet
- **THEN** pressing `y` before viewing all affected scopes does not acknowledge the warning, scrolling to the end enables `y` acknowledgement for that exposure identifier, and a newer exposure identifier resets scroll and disables acknowledgement again

### Requirement: Complete desktop controls and keyboard-free phone thumb loop

Board controls MUST support role-specific hold/auto starts, flèche, context-sensitive Enter, decisions, attach, browser open, stop, find, notices, help, and week, consuming unavailable keys with exact plain-English feedback. Details MUST expose separate hold and auto starts plus Pick agent before launch, keeping 4-button separation between Go ahead and Stop on phone. Phone Menu MUST provide full-width 3-row buttons for Find, Week, Help, Refresh, Done toggle, Notices when active, and Quit.

#### Scenario: Unavailable board shortcuts and full phone Menu navigation

- **WHEN** the user presses an unavailable board shortcut or taps Menu on a 42x24 or 38x16 phone viewport
- **THEN** unavailable shortcuts consume the key and show the exact plain-English reason (`No go-ahead pending.`, `No session to stop.`, `Defend is for your own PRs.`, `Attack is for teammates' PRs.`, or `Flèche is for bot updates.`)
- **AND** Phone Menu exposes full-width 3-row thumb controls completing the full workflow without a keyboard

### Requirement: Pointer press-release capture and 500 ms stability guards

Pointer input MUST hit-test only the topmost active layer, capture target identity and bounds on press, activate only on release over the same target, and cancel on drag, scroll (3 lines), resize, or target change. Changed hit rectangles MUST cancel activation for 500 ms with `Layout changed. Tap again.`, leaving unchanged targets unaffected. A second pointer activation under 500 ms inside the previous target's footprint MUST be ignored even across modal dismissal.

#### Scenario: Stability guard at 499, 500, and 501 ms and cross-layer double-tap guard

- **WHEN** a target shifts at a coordinate and a pointer clicks after 499 ms, 500 ms, and 501 ms, or a second tap lands inside a dismissed modal button's footprint within 500 ms
- **THEN** the 499 ms click is blocked with `Layout changed. Tap again.`, both 500 ms and 501 ms clicks activate cleanly, and the cross-layer double-tap under 500 ms is ignored with zero click-through

### Requirement: Input isolation, submission deduplication, and 2 s graceful Quit flush

Repeat and release key events MUST be ignored for decisions, confirmations, and workflow starts. Bracketed paste MUST be treated strictly as sanitized plain text data inside Editor and Search only. Submitted actions MUST stay disabled until backend completion. Pressing Quit while a decision or answer dispatch is in flight MUST wait up to 2 seconds for local acknowledgement, keeping the UI open with `Decision not confirmed. Check the session.` on timeout without automatically resending.

#### Scenario: Paste isolation, repeat rejection, and 2 s Quit timeout

- **WHEN** repeat/release confirmation keys arrive, bracketed paste containing `y`, newlines, and ANSI escapes arrives in Editor, or Quit is pressed during a stalled decision dispatch
- **THEN** repeat and release events do not trigger confirmations or starts, bracketed paste inserts sanitized text without activating shortcuts, and a 2-second Quit timeout keeps the UI open with `Decision not confirmed. Check the session.` and zero duplicate dispatches

### Requirement: One-shot motion highlights and 3,000 ms feedback banner

A visible pull request changing attention group MUST highlight its title bold and underlined for 1,000 ms (restarting on another move, skipping initial load, filter changes, and offscreen moves, and cancelling immediately when motion is disabled). Transient feedback MUST replace desktop footer hints or the phone middle navigation zone for 3,000 ms while keeping keyboard shortcuts and phone Back/paging active, arming one-shot timers so idle frames stay 0.

#### Scenario: Fake-clock timer boundaries and zero idle redraws

- **WHEN** virtual time advances to 999 ms and 1,000 ms after a group move, or to 2,999 ms and 3,000 ms after feedback, with no further events
- **THEN** motion highlight is active at 999 ms and cleared at 1,000 ms (absent when motion is disabled), feedback is active at 2,999 ms and cleared at 3,000 ms, and 0 idle redraws occur afterward

### Requirement: Verified-host-only OSC 8 browser links

Browser links MUST be constructed exclusively as canonical GitHub pull request URLs (`https://github.com/<owner>/<repo>/pull/<number>`) and MUST emit `OSC 8` hyperlink metadata only on hosts whose capabilities verify `OSC 8` support, falling back cleanly to the host browser action on unverified hosts.

#### Scenario: Verified hosts emit canonical OSC 8 links while unverified hosts emit none

- **WHEN** pull request links render on a host with `OSC 8` support enabled versus a host without `OSC 8` support
- **THEN** only the verified host records and emits `OSC 8` hyperlink sequences targeting the canonical GitHub pull request URL, and unverified hosts emit zero `OSC 8` escape sequences

### Requirement: Direct commit-pinned merge modal and phone sheet

When an idle open PR is eligible for direct merge (authored or approved maintainer-landed with merge access), the terminal dashboard MUST expose `M Merge` in Details and `Merge…` on Phone Details while keeping workflow launch controls available and `Enter` read-only. Activating Merge MUST open a commit-pinned **Confirm merge** modal/sheet with method selection, inert `Enter`, scroll-to-confirm gating, stale freeze, and a dynamic error fallback (`d Start Defend` or `a Start Attack`).

#### Scenario: TUI direct merge modal verifies method selection, inert Enter, stale freeze, and Defend fallback

- **WHEN** the user presses `M` (or clicks Merge) on an idle ready-to-merge author pull request
- **THEN** the TUI opens the **Confirm merge** modal displaying the full 40-character commit SHA, allowed merge methods, checks, and reviews with `Enter` inert
- **AND** pressing `y` dispatches `UserAction::MergePullRequest` for the displayed commit, target branch, and selected method
- **AND** if the commit or readiness changes while open, the modal freezes without auto-closing; if the merge is refused, the modal shows the error and offers `d Start Defend`

#### Scenario: TUI direct merge modal supports approved maintainer-landed PRs with Attack fallback

- **WHEN** the user presses `M` on an idle approved maintainer-landed pull request with merge access
- **THEN** the TUI opens the **Confirm merge** modal and if the merge is refused offers `a Start Attack` as the fallback control
- **AND** an authored pull request with read-only repository permission hides `M Merge`
