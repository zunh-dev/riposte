## 1. Toolbar icons, refresh state split, and view-switcher intent

- [x] 1.1 Add `Glyph::Chart` to `crates/riposte-gui/src/icons.rs`.
- [x] 1.2 Add `Intent::SetWeek(bool)` in `crates/riposte-gui/src/main.rs` and `intents.rs`, and split manual vs. background refresh state (`is_manual_refreshing`, `is_background_refreshing`, `shows_manual_refresh_spinner`) so `sync_refresh_spin` only rotates on explicit manual refreshes.

## 2. Segmented switcher toolbar layout and quiet icon-only Refresh

- [x] 2.1 Update `crates/riposte-gui/src/board.rs` and `style.rs` to render the left 32 px `Inbox | Week` segmented switcher (`view-switcher`) beside the brand and team breadcrumb, and the right bordered `Commands ⌘K` pill, 1 px vertical divider, and uniform 5-icon 32×32 rail (`Refresh`, `Notifications`, `Theme`, `Keyboard shortcuts`, `Settings`) with live Refresh tooltips and quiet corner dots.

## 3. Docs, tests, review, and archive

- [x] 3.1 Update `docs/gui-design.md` and `crates/riposte-gui/src/tests.rs` to cover the segmented `Inbox | Week` switcher, zero horizontal shift on Refresh, quiet background dot vs. manual refresh spin, offline/signed-out status dot, and reduced motion.
- [x] 3.2 Run `mise run check`, `mise run gui-check`, `mise run audit`, independent adversarial code review, fix findings, and archive the OpenSpec change.
