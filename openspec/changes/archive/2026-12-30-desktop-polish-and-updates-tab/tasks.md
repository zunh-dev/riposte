## 1. Core history, commit URLs, and anchored Week charts

- [x] 1.1 Add `PrKey::github_commit_url`, `normalize_display_history` (filtering phantom `Closed` events co-emitted with `Merged`), `BriefHistoryEntry.grouped_targets`, and narrative-aware `summarize_brief_history` in `crates/riposte-core/src/pull.rs` with unit tests.
- [x] 1.2 Add `anchored_chart_window` and `WeekChartWindow` / `WeekChartSnapshot` (`chart.weeks`, `chart.selected_index`, and per-metric bar arrays) in `crates/riposte-core/src/week.rs`, wire them through `crates/riposte-app/src/backend.rs` and `crates/riposte-app/src/demo.rs`, and ensure backfill start covers both windows.
- [x] 1.3 Add `TerminalHost::open_commit_url` and `UserAction::OpenCommit` across `crates/riposte-app/src/host.rs`, `backend.rs`, `demo.rs`, and `crates/riposte-gui/src/notifications.rs` with unit tests.

## 2. Desktop hover polish, merge spinner, History icons & commit links

- [x] 2.1 Remove toolbar brand hover background and tooltip in `crates/riposte-gui/src/board.rs` (keeping pointer cursor + click `Back`) and make the Details PR link underline-only on hover.
- [x] 2.2 Add a `gpui_cn::Spinner` inside the **Merging…** primary button plus a quiet status line inside **Confirm merge** (`crates/riposte-gui/src/decisions.rs`).
- [x] 2.3 Redesign History icons in `crates/riposte-gui/src/icons.rs` and `board.rs` (spacious bare-glyph milestone badges, zero circle-in-circle, crisp dark/light contrast), fix dismissal row spacing, filter phantom `Closed` across brief and full History, render grouped review-request targets, and make History and header commit SHAs clickable GitHub commit links.

## 3. Dynamic PR card badges, anchored Week UI, micro-animations, Shortcuts, and Updates tab

- [x] 3.1 Implement **Quiet live dot** dynamic workflow badges (`Defending` / `Attacking` / `Flèche` + breathing/steady/amber dots) on PR cards (`sidebar.rs`) and mirror them on the bottom **Active sessions** strip (`board.rs`).
- [x] 3.2 Update `crates/riposte-gui/src/week.rs` to render anchored `chart.weeks` / per-metric bar arrays, highlight `chart.selected_index`, and make every unselected bar clickable.
- [x] 3.3 Add subtle reduced-motion-safe micro-animations for queue chevrons (`sidebar.rs`), floating toasts and Notification Center (`notifications.rs`), modals (`decisions.rs`, `settings.rs`), and History expansion (`board.rs`).
- [x] 3.4 Redesign the Keyboard shortcuts modal (`keys.rs`, `decisions.rs`) into a 2-column layout with one action per row, tactile keycaps, and a **Close** button.
- [x] 3.5 Add Settings → **Updates** page (`settings.rs`) housing desktop updates, `[updates].check`, and Agent skills (leaving **Health** focused on Doctor diagnostics), and add `Check for Updates…` to the macOS app menu (`main.rs`).

## 4. Tests, docs, and verification

- [x] 4.1 Update and add comprehensive tests in `crates/riposte-gui/src/tests.rs` (and core/app crates) covering all 9 improvements and reduced-motion behavior.
- [x] 4.2 Update `docs/gui-design.md` and `docs/configuration.md` to match the redesigned Updates page, History trail, anchored Week charts, and dynamic badges.
- [x] 4.3 Run `mise run check`, `mise run gui-check`, `mise run audit`, independent adversarial code review, fix findings, and archive the OpenSpec change.
