## Why

In Desktop Inbox, the right side of the 58 px toolbar currently mixes two competing button styles—three solid filled pills (`Up to date`/`Refreshing`, `Week`, `Commands`) beside four bare ghost icon buttons (`Notifications`, `Theme`, `Shortcuts`, `Settings`). Additionally, toggling the refresh caption between `"Up to date"` and `"Refreshing"` shifts the cluster horizontally on every 30-second background poll, and the continuous fast indigo rotation draws peripheral attention during routine quiet syncs.

## What Changes

- **Segmented `Inbox | Week` view switcher:** Move Inbox/Week navigation into a 32 px segmented switcher beside the top-left Riposte brand (with the team breadcrumb shown beside it in Inbox), making the active top-level view immediately unmistakable.
- **Cohesive right-hand toolbar rail:** Replace the mixed solid-pill block with a single subtle bordered `Commands ⌘K` (Linux `Ctrl+K`) trigger, a 1 px vertical hairline divider, and a uniform 5-icon 32×32 ghost rail (`Refresh`, `Notifications`, `Theme`, `Keyboard shortcuts`, `Settings`) with zero horizontal shift.
- **Quiet icon-only Refresh indicator:** Remove the shifting text caption from Refresh, keep a fixed 32×32 icon button with rich live status tooltips, stay calm during routine background polls (static icon + subtle 5 px accent corner dot, zero rotation), spin smoothly only during explicit manual refreshes (`r` or click, static under reduced motion), and show an amber/red status dot and tint when offline, signed out, or rate limited.

## Capabilities

### New Capabilities

- None (refines the existing desktop inbox toolbar layout and refresh behavior).

### Modified Capabilities

- `desktop-inbox`: Moves `Inbox` / `Week` into a left segmented switcher, unifies the right toolbar into a `Commands ⌘K` pill + hairline divider + uniform 5-icon rail, and switches `Refresh` to a fixed-width icon button that signals background auto-polls quietly with a subtle corner dot while rotating only on manual refresh.

## Impact

- `crates/riposte-gui/src/icons.rs`: Adds `Glyph::Chart` for the `Week` segment.
- `crates/riposte-gui/src/main.rs`, `intents.rs`, `style.rs`, `board.rs`: Splits manual vs. background refresh state (`is_manual_refreshing`, `is_background_refreshing`, `shows_manual_refresh_spinner`), adds `Intent::SetWeek(bool)`, renders the segmented `Inbox | Week` switcher, subtle `Commands ⌘K` pill, hairline divider, uniform 5-icon rail, and live Refresh status tooltips/dots.
- `crates/riposte-gui/src/tests.rs`, `docs/gui-design.md`: Updates toolbar alignment, segmented navigation, quiet background refresh vs. manual refresh spin, offline/signed-out status dot, and reduced-motion tests and documentation.
