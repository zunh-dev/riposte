# Tasks: Desktop Inbox and Week View Polish

- [x] 1. Make the Desktop Inbox top-left Riposte logo and wordmark clickable with shared `Back` (`Esc`) behavior and tests.
- [x] 2. Implement pure brief history condensation (`riposte-core::pull`), distinct event icons (`riposte-gui::icons`), visual hierarchy, `ReviewRequested` target display, and updated History UI + tests.
- [x] 3. Scope `StuckPr` strictly to viewer-involved open PRs (`riposte-core::week`, `riposte-app`, `riposte`), fix Stuck PR left alignment, and make Week 8-week chart bars interactive with per-week tooltips and week jump + tests.
- [x] 4. Shrink-wrap the Details PR link with flush-aligned ghost hover + underline, add subtle ghost hover to text links, and test link geometry/interaction.
- [x] 5. Style the toolbar Refresh (`Up to date` / `Refreshing`) control as a secondary button and animate `Glyph::Refresh` rotation while refreshing (honoring reduced motion) + tests.
- [x] 6. Update docs (`docs/gui-design.md`, `docs/product.md`, `site/src/docs.html`), archive OpenSpec change, run `mise run check`, `mise run gui-check`, `mise run audit`, conduct independent code review, fix findings, and merge PR.
