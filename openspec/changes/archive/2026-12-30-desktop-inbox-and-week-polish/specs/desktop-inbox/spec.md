# desktop-inbox Delta Specification

## ADDED Requirements

### Requirement: Clickable toolbar brand acts as Back

Clicking the top-left Riposte logo and wordmark in the desktop toolbar SHALL show a subtle ghost hover state without shifting layout and SHALL invoke the same `Back` behavior as pressing `Esc` in the current view (returning from Week to Inbox, collapsing an expanded terminal or Details focus, clearing an active search filter, dismissing dismissible toasts, or opening an unacknowledged auto-exposure notice).

#### Scenario: Clicking the brand returns from Week and clears active filters

- **WHEN** the user opens Week and clicks the top-left Riposte brand
- **THEN** the desktop returns to Inbox
- **AND** clicking the brand while a search filter is active clears the filter without altering toolbar layout

### Requirement: Differentiated History trail with brief condensation

Details History SHALL use distinct icons per event kind, emphasize high-signal milestones over low-signal noise, and display the requested reviewer or team on `ReviewRequested` events. Brief mode SHALL show a condensed summary (collapsing consecutive commits and thread resolutions, filtering bot-only noise when other events exist, and preserving recent milestones up to 5 rows or 3 on compact width) while **View all** shows the full raw trail.

#### Scenario: Brief History surfaces prior review alongside fix commits and requested reviewer

- **WHEN** a PR has a human review followed by multiple consecutive fix commits, a bot comment, and a review request directed at Mina
- **THEN** brief History collapses the consecutive commits into a single counted row with the latest short SHA, displays that review was requested from Mina, keeps the prior human review visible, and hides the bot comment until **View all** is opened

### Requirement: Interactive Week bars and flush-aligned stuck PRs

Each bar in the Week view's 8-week metric charts SHALL provide a full-height interactive hover target displaying that bar's ISO week, date range, and formatted metric value (or `No data`) and clicking a bar SHALL navigate Week to that ISO week. Stuck pull request rows SHALL align flush-left with the `Stuck pull requests` heading and highlight cleanly on hover.

#### Scenario: Clicking an earlier Week chart bar loads that ISO week

- **WHEN** the user opens Week and activates an earlier bar in an 8-week metric chart
- **THEN** the bar exposes its ISO week and metric label and activating it dispatches `LoadWeek` for that ISO week
- **AND** stuck pull request titles share the same left edge as the `Stuck pull requests` heading

### Requirement: External PR link hover and animated Refresh button

The Details PR link (`owner/repo#N ↗`) SHALL tightly wrap its slug and icon (without claiming empty header space) and show flush-aligned ghost hover and underline feedback. The toolbar refresh control (`Up to date` / `Refreshing` / sync status) SHALL render with secondary button framing matching adjacent toolbar actions and SHALL smoothly rotate its refresh icon while a refresh is in progress unless reduced motion is enabled.

#### Scenario: Refresh control looks like a toolbar button and respects reduced motion

- **WHEN** a refresh is in progress with motion enabled versus reduced motion enabled
- **THEN** the toolbar refresh control renders with secondary button framing matching adjacent `Week` and `Commands` controls
- **AND** its refresh icon rotates only while refreshing with motion enabled and stays static when idle or under reduced motion
