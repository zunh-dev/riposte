# Spec Delta

## ADDED Requirements

### Requirement: Interactive dashboard and agent handoffs

The homepage MUST provide a keyboard and pointer operated sample dashboard and independent examples of Attack, Defend and Flèche. Examples MUST use invented PRs, run entirely in the browser and allow a reset without side effects.

#### Scenario: Several sessions report to one dashboard

- **WHEN** a visitor selects sample PRs and starts the matching skills
- **THEN** each session has its own tab and the dashboard shows its progress
- **AND** reviewing a teammate’s PR leaves the merge to its author while a bot package update can be merged by the reviewer

### Requirement: Responsive manual navigation

The manual MUST offer chapter navigation and a current section outline that adapt to the available width. Local fonts MUST ship with their licenses and load only from the same origin.

#### Scenario: Reader navigates a subsection

- **WHEN** the current heading changes during scrolling or navigation
- **THEN** the chapter and active heading are indicated in the available navigation
- **AND** narrow screens provide chapter links through an accessible menu

## MODIFIED Requirements

### Requirement: Identical OS support and installation module on both pages

Both pages MUST offer the same supported platforms, four pinned installation methods, checksum checks before extraction and an offline demo. The homepage MAY summarize setup and link to full PATH, compiler, Windows issue and upgrade guidance in the manual. Identical commands and release URLs MUST use shared build inputs.

#### Scenario: Deep links and history select the matching install method

- **WHEN** a visitor opens either page at an installation method or returns via browser history
- **THEN** the requested method opens, an empty fragment or #install selects Installer and unrelated fragments preserve the current choice
- **AND** the support information and #demo remain visible

### Requirement: Authentic manufactured TUI media with reduced-motion fallbacks

Screenshots and recordings MUST use paired dark and light demo-mode renders with invented examples. The interactive preview MUST be identifiable as a simulation. The reply walkthrough MUST require explicit activation, offer a transcript and avoid playback when reduced motion is requested.

#### Scenario: User-initiated playback respects reduced motion and theme changes

- **WHEN** a visitor opens the walkthrough with reduced motion enabled
- **THEN** the transcript is available without requesting a video
- **AND** if playback is active, changing the theme, enabling reduced motion or hiding the tab stops playback
- **AND** the board remains usable without the recording
