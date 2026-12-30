## ADDED Requirements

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
