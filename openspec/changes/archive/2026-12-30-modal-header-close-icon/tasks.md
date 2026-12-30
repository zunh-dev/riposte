## 1. Shared modal header close icon helper

- [x] 1.1 Add `close_icon_button` (and `Binding::Back` tooltip formatting) to `crates/riposte-gui/src/style.rs` so all desktop modal headers share a subtle 32 × 32 `×` ghost icon button with `Role::Button`, accessible label, hover state, and live `Esc` tooltip.

## 2. Unify all modal headers and confirmation footers

- [x] 2.1 Update `Inbox::modal` in `crates/riposte-gui/src/decisions.rs` to replace the upper-right filled `Cancel`/`Close` button with the 32 × 32 `×` close icon (dimmed and non-interactive while a direct merge is pending), and place secondary `Cancel` in the bottom-right footer of confirmation modals (`Stop session?`, `Start with Auto?`, `Quit Riposte?`, `Confirm merge`, and actionable `Hold`).
- [x] 2.2 Align the upper-right `×` close icons in `Settings` (`settings.rs`), `What's new` (`decisions.rs`), and `Notification Center` (`notifications.rs`) with consistent hover, ARIA role/label, and `Esc` tooltip behavior.

## 3. Docs, tests, review, and archive

- [x] 3.1 Update `docs/gui-design.md` and `crates/riposte-gui/src/tests.rs` to verify the 32 × 32 header `×` icon on `Commands`, `Keyboard shortcuts`, `Settings`, `ReleaseNotes`, and confirmation modals, footer `Cancel` alignment on confirmations, and dimmed non-interactive `×` during an in-flight merge.
- [x] 3.2 Run `mise run check`, `mise run gui-check`, `mise run audit`, independent adversarial code review, fix findings, and archive the OpenSpec change.
