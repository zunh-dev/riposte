## MODIFIED Requirements

### Requirement: External PR link hover and animated Refresh button

The Details PR link (`owner/repo#N ↗`) SHALL tightly wrap its slug and icon with underline-only hover (no background box). The 58 px toolbar SHALL pair a left 32 px `Inbox | Week` switcher with a right `Commands` pill, divider, and 32×32 icon rail. `Refresh` SHALL stay fixed-width with live tooltips, show a quiet dot on background polls, and spin only on manual refresh or retry unless reduced motion is active.

#### Scenario: Refresh control looks like a toolbar button and respects reduced motion

- **WHEN** a routine background refresh runs versus an explicit manual refresh or retry with motion enabled or reduced motion enabled
- **THEN** the toolbar displays a 32 px `Inbox | Week` segmented switcher on the left and a `Commands` pill, divider, and fixed 32×32 icon-only `Refresh` button in the right icon rail with zero horizontal shift
- **AND** background auto-polls show a quiet corner sync dot without rotating the icon, manual refreshes and retries rotate the icon only when motion is enabled, and idle offline, signed-out, or rate-limited states show a tinted status dot and live retry tooltip
