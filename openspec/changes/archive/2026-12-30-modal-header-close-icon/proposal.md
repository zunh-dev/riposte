## Why

Desktop modals routed through `Inbox::modal` (`Commands`, `Keyboard shortcuts`, `Weekly report`, `Pick agent`, `Reply to agent`, and confirmation dialogs) currently render a filled grey `Cancel` or `Close` text button in the upper-right corner of the modal header. Meanwhile, `Settings`, `Notification Center`, and `What's new` already use a subtle `×` close icon in the upper-right corner. Replacing the heavy header text button with a unified `×` ghost icon button across every modal header removes visual awkwardness and aligns all desktop overlays to one idiomatic pattern.

## What Changes

- Replace the upper-right filled `Cancel` / `Close` button in `Inbox::modal` headers (`Commands`, `Keyboard shortcuts`, `Weekly report`, `Pick agent`, `Reply to agent`, `Hold`, `Confirm merge`, `Stop session?`, `Start with Auto?`, `Quit Riposte?`) with a shared 32 × 32 subtle `×` (`Glyph::Close`) ghost icon button (`id("dialog-close")`, accessible `Close` button, `"Close   Esc"` tooltip).
- Dim and disable the upper-right `×` close icon with an explanatory tooltip while an in-flight direct merge (`Confirm merge`) or save (`Settings`) is running, matching the existing cancel guard.
- Place a secondary `Cancel` button beside the primary action in the bottom-right footer of confirmation and decision-submit modals (`Stop session?`, `Start with Auto?`, `Quit Riposte?`, `Confirm merge`, and both actionable `Hold` modes — Go ahead and Not yet), matching `Settings` (`Cancel` / `Save changes`) and `What's new` (`Close` / `Download on GitHub`).
- Align `Settings`, `What's new`, and `Notification Center` header `×` buttons to the same hover, tooltip, and accessibility pattern.
- Update `docs/gui-design.md`, `openspec/specs/desktop-inbox/spec.md`, and `crates/riposte-gui/src/tests.rs`.

## Capabilities

### Modified Capabilities

- `desktop-inbox`: Unify desktop modal headers to use a subtle upper-right `×` close icon button instead of a filled `Cancel`/`Close` button, and place secondary `Cancel` actions in confirmation modal footers.

## Impact

- `crates/riposte-gui/src/style.rs`, `decisions.rs`, `settings.rs`, `notifications.rs`, `tests.rs`
- `docs/gui-design.md`
- `openspec/specs/desktop-inbox/spec.md`
- Zero new dependencies; no backend, CLI, or GraphQL changes.
