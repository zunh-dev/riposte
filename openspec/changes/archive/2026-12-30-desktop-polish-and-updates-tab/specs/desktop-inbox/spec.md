## MODIFIED Requirements

### Requirement: Clickable toolbar brand acts as Back

Clicking the top-left Riposte logo and wordmark in the desktop toolbar SHALL display a pointer cursor without a button hover background or tooltip and SHALL invoke the same `Back` behavior as pressing `Esc` in the current view.

#### Scenario: Clicking the brand returns from Week and clears active filters

- **WHEN** the user opens Week and clicks the top-left Riposte brand
- **THEN** the desktop returns to Inbox without painting a button hover box around the brand
- **AND** clicking the brand while a search filter is active clears the filter without altering toolbar layout

### Requirement: External PR link hover and animated Refresh button

The Details PR link (`owner/repo#N ↗`) SHALL tightly wrap its slug and icon and show underline-only hover feedback (without a background box). The toolbar refresh control SHALL render with secondary button framing matching adjacent toolbar actions and SHALL smoothly rotate its refresh icon while refreshing unless reduced motion is enabled.

#### Scenario: Refresh control looks like a toolbar button and respects reduced motion

- **WHEN** a refresh is in progress with motion enabled versus reduced motion enabled
- **THEN** the toolbar refresh control renders with secondary button framing matching adjacent `Week` and `Commands` controls
- **AND** its refresh icon rotates only while refreshing with motion enabled and stays static when idle or under reduced motion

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

## ADDED Requirements

### Requirement: Dynamic PR card workflow badges and merge-in-progress feedback

Open PR cards SHALL show idle labels (`Defend`, `Attack`, `Flèche`) and shift active sessions to `Defending`, `Attacking`, or `Flèche` with a breathing dot while working (still under reduced motion), a steady dot while watching, and an amber cue when waiting on you, mirrored in **Active sessions**. While a direct merge runs in **Confirm merge**, the modal SHALL display a spinner in the disabled **Merging…** button and a calm status line.

#### Scenario: Active card and session strip distinguish working, watching, and needs-you states

- **WHEN** a PR has an active working session versus a watching session versus an open hold or stopped session
- **THEN** the PR card displays `Defending` or `Attacking` with a live dot while active, switches to amber when waiting on user input, and returns to static `Defend` or `Attack` when stopped
- **AND** **Confirm merge** displays a spinner inside the disabled **Merging…** button while `MergePullRequest` is pending

### Requirement: Scannable 2-column Keyboard shortcuts modal and subtle micro-animations

The **Keyboard shortcuts** modal SHALL present one clear action per row across two columns using tactile keycaps that clearly separate alternatives, ranges, and chords while reflecting configured `[keys]` bindings, with a **Close** button. Subtle one-shot UI transitions (queue chevrons, toasts, popovers, modals, and expanded History) SHALL stay fast (<= 150 ms), disable cleanly under reduced motion, and leave row selection and terminal input instantaneous.

#### Scenario: Keyboard shortcuts modal displays tactile keycaps and Close button

- **WHEN** the user opens Keyboard shortcuts
- **THEN** the modal renders two columns with a **Close** button, dedicated rows per action, range keycaps for team and option numbers, and dynamic custom bindings without concatenating unrelated actions
