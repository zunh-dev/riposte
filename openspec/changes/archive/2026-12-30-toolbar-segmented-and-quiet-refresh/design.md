## Context

Desktop Inbox keeps a fixed 58 px toolbar across Inbox and Week. Previously, view navigation (`Week`/`Inbox`) lived on the right as a filled button alongside a text-labeled `Refresh` button and `Commands`, directly next to four bare utility icons. Routine 30-second background refreshes changed the Refresh button width and ran a fast `0.9 s` indigo spin continuously in peripheral vision.

## Goals / Non-Goals

**Goals:**

- Unify the toolbar visual language so navigation (`Inbox | Week`), command launcher (`Commands ⌘K`), and utility icons (`Refresh`, `Notifications`, `Theme`, `Shortcuts`, `Settings`) each have a clear, non-competing visual role.
- Eliminate horizontal layout shift completely by making `Refresh` a fixed 32×32 icon-only button.
- Make routine background polls non-distracting (static icon + subtle 5 px accent corner dot) while keeping explicit manual refreshes responsive (smooth rotation until the manual refresh completes).
- Preserve all existing keyboard shortcuts (`w`, `r`, `⌘K`, `!`, `?`, `⌘,`), reduced-motion guarantees (`Theme::holds_still(cx)`), and 32 px outer-edge toolbar row alignment.

**Non-Goals:**

- Changing refresh polling intervals, GitHub GraphQL queries, or TUI/CLI behavior.
- Adding new dependencies.

## Decisions

### 1. Segmented `Inbox | Week` switcher on the left

- Placing `Inbox` and `Week` inside a single 32 px bordered segmented control (`id("view-switcher")`) directly right of the Riposte brand establishes clear top-level view hierarchy and removes a heavy pill from the right side.
- Clicking `Inbox` or `Week` dispatches `Intent::SetWeek(false)` / `Intent::SetWeek(true)` so clicking the already-active segment is a calm no-op while switching from Week back to Inbox preserves active search/team filters.

### 2. Subtle `Commands ⌘K` pill + 1 px hairline divider + uniform 5-icon rail

- Right of the flexible spacer: a bordered subtle `Commands` pill showing its platform shortcut cap (`⌘K` / `Ctrl+K`), a 1 px × 18 px vertical divider (`c.cut`), and five matching 32×32 ghost icon buttons (`17 px` glyphs): `Refresh`, `Notifications` (expands cleanly only when unread count > 0), `Theme`, `Keyboard shortcuts`, and `Settings`.

### 3. Quiet background sync vs. responsive manual refresh

- `is_manual_refreshing()` checks `self.pending.iter().any(|a| matches!(a, UserAction::Refresh { force_pr: None }))` (set on click, `r`, Commands, or app menu). `is_background_refreshing()` is `self.snapshot.refresh.refreshing && !self.is_manual_refreshing()` while online, signed in, and not rate limited.
- Only manual refreshes and retries start the `33 ms` spin timer (`shows_manual_refresh_spinner()`), so routine 30-second background polls run zero spin timers and render a static icon with a quiet 5 px breathing corner dot (`refresh-sync-dot`, static under reduced motion).
- Idle offline, signed-out, and rate-limited states tint the refresh icon (`c.need` / `c.bad`) with a steady haloed corner dot (`refresh-status-dot`) and clear tooltip/aria copy (`Offline — click to retry`, `Signed out — click to retry`, `Rate limited — click to retry`), switching immediately to spinning `"Retrying…"` when the user triggers a manual refresh.
- Idle healthy states compute live freshness age in the tooltip (`"Up to date · <age> ago   r"` or `"just now"`) without cluttering the toolbar chrome.

## Risks / Trade-offs

- **Risk: Existing tests checking `Week` height at `32 px` directly or expecting background refresh to start `refresh_spin_task`.** Mitigation: Align `view-switcher` at 32 px outer height (matching Finish/Merge selectors) and update `adjacent_controls_align_across_inbox_and_dialogs` and `toolbar_logo_acts_as_back_and_refresh_button_animates_with_motion_respect` to assert the new segmented switcher, quiet background dot, and manual-only rotation explicitly.
