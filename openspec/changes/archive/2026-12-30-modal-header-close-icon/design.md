## Context

Desktop modals currently have two inconsistent header-dismiss patterns:

- `Settings`, `Notification Center`, and `What's new` use a subtle `×` (`Glyph::Close`) icon button in the upper-right corner (with `Settings` missing rounded hover styling and `ReleaseNotes` / `Notification Center` missing explicit button roles and `Esc` tooltips).
- All 10 modals routed through `Inbox::modal` (`Commands`, `Keyboard shortcuts`, `Weekly report`, `Pick agent`, `Reply to agent`, `Hold`, `Confirm merge`, `Stop session?`, `Start with Auto?`, `Quit Riposte?`) render a filled secondary `Cancel` or `Close` text button in the upper-right header.

## Goals / Non-Goals

**Goals:**

- Use one consistent subtle `×` (`Glyph::Close`) ghost icon button in the upper-right corner of every desktop modal and overlay header, with hover highlight, accessible button role and label, and live `Binding::Back` tooltip (e.g. `"Close   Esc"`).
- Avoid element ID collisions between modal headers (`dialog-close`) and exited terminal headers (`Close`) when both are mounted simultaneously.
- Dim and disable the header `×` icon (with accessibility disabled state and explanatory tooltip) while a direct merge is in flight in `Confirm merge` or while `Settings` is saving.
- Keep an explicit secondary `Cancel` button in the bottom-right footer beside the confirmation/submit action on confirmation and decision-submit modals (`Stop session?`, `Start with Auto?`, `Quit Riposte?`, `Confirm merge`, and both actionable `Hold` modes — Go ahead and Not yet), while keeping utility/reference overlays (`Commands`, `Keyboard shortcuts`, `Weekly report`, `Pick agent`, `Reply to agent`) free of redundant header/footer `Cancel`/`Close` pills.

**Non-Goals:**

- Changing dialog keyboard bindings (`Esc`, `y`, `Enter`), confirmation safety rules, or TUI behavior.

## Decisions

### 1. Shared `close_icon_button_sized`, `close_icon_button`, and `disabled_close_icon_button` helpers in `style.rs`

- `close_icon_button_sized` renders a ghost `×` icon button with consistent hover, active press feedback, accessible button role/label, and live `Binding::Back` tooltip with clean fallback if unbound. `close_icon_button` uses 32 × 32 (`16 px` glyph, `7 px` radius) for modal headers (`dialog-close`, `Close settings`, `release-notes-close`), and `Notification Center` calls `close_icon_button_sized` at compact popover scale (28 × 28, `15 px` glyph, `6 px` radius).
- `disabled_close_icon_button` renders a non-focusable disabled button (`opacity(0.35)`, accessibility disabled flag set, explanatory tooltip) during in-flight direct merge or settings save.
- `style.rs::control` explicitly formats the open toolbar `Notifications` bell tooltip as `"Close notifications   Esc"` instead of `"Notifications   Esc"`.

### 2. Confirmation modal footers vs. utility overlays

- `confirmation(...)` (`Stop session?`, `Start with Auto?`, `Quit Riposte?`), ready/fallback `merge_form` (when not `merge_pending`), and both actionable `hold_form` modes (Go ahead confirmation and Not yet note submission) render `Cancel` beside the primary/confirm button at the bottom-right (`gap(px(8.)).justify_end()`), matching `Settings` and `What's new`.
- `Commands`, `Keyboard shortcuts`, `Weekly report`, `Pick agent`, and `Reply to agent` dismiss via the upper-right `×` icon or `Esc`, keeping headers uncluttered.

## Risks / Trade-offs

- **Existing tests expecting `"Cancel"` in the header of stale/expired `Hold` modals or checking `Hold` header alignment against `"Cancel"`.** Mitigation: Update those assertions to target `"dialog-close"` in the header and footer `"Cancel"` on confirmation modals, and add a coexistence test opening a modal over an exited terminal pane.
