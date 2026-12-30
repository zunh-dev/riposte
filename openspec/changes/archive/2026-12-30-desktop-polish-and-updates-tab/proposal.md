## Why

Real-world use of Desktop Inbox v0.9.0 highlighted nine polish and usability issues that make everyday interactions feel mechanical or cluttered:

1. Hovering the top-left Riposte brand shows a pill button background instead of a simple pointer cursor.
2. Direct commit-pinned merge displays static `"Merging…"` text for several seconds with no progress indicator.
3. Brief History mechanically slices the top 5 items (including a phantom red `Closed` event GitHub emits alongside `Merged`, fulfilled review requests, and superseded dismissals), hiding earlier reviews and fix commits; History icons use double-ring circles with cramped padding and low dark-mode contrast; and commit hashes are static text rather than clickable GitHub commit links.
4. Hovering the PR link (`owner/repo#N ↗`) stacks both a chunky background pill and an underline.
5. PR card workflow badges stay static (`Defend` / `Attack` / `Flèche`) even while an agent is actively working or waiting on you.
6. Clicking an earlier Week bar shifts the whole 8-week chart window backward, chopping off the current week and jumping bars under the pointer instead of moving only the highlight.
7. Several UI transitions snap abruptly with no subtle micro-animations (queue chevrons, toasts, popovers/modals, expanded History, active sessions strip).
8. The Keyboard shortcuts modal jams unrelated actions onto single rows with unstyled key strings (`w ? q`, `y y y`, `0 1 2 3 4 5 6 7 8 9`) and labels its dismiss button `Cancel`.
9. Desktop updates and bundled Agent skills live inside Settings → **Health**, burying **Doctor diagnostics** below the fold instead of living in a dedicated **Updates** page.

## What Changes

- **Restrained hover cues:** Make the top-left Riposte brand pointer-only on hover (no background pill or tooltip), and make the Details PR link underline-only on hover (no background box).
- **Direct merge progress animation:** Show a `gpui_cn::Spinner` inside the disabled **Merging…** primary button paired with a quiet status line inside **Confirm merge** while merging (static under reduced motion).
- **Thoughtful History trail & clickable commits:** Filter phantom `Closed` events co-emitted with `Merged` across brief and full History; redesign History icons with spacious bare inner glyphs (zero circle-in-circle clutter) and crisp dark/light contrast; upgrade `summarize_brief_history` to strip superseded requests/dismissals, group review-request bursts, and select key narrative beats across rounds; fix double-space spacing on dismissal rows; and make commit hashes in History and the Details header clickable links to validated `https://github.com/<owner>/<repo>/pull/<number>/commits/<sha>` URLs via `UserAction::OpenCommit`.
- **Dynamic PR card workflow badges (Quiet live dot):** Switch active PR cards from `Defend` / `Attack` to `Defending` / `Attacking` (and `Flèche` with live dot), using a gentle breathing dot while `Working`, a calm steady dot while `Watching`, an amber cue while waiting on you, and idle static labels when stopped — mirrored in the bottom **Active sessions** strip.
- **Anchored 8-week Week charts:** Keep the 8-week chart window anchored to the latest 8 weeks whenever the selected week falls within that range (sliding only when stepping older than 8 weeks ago), moving only the highlight bar and allowing clicks to jump both backward and forward across the chart.
- **Subtle micro-animations:** Add fast (120–140 ms) ease-out transitions for queue chevrons, floating toasts, Notification Center popover, modal entrances, and expanded History rows — all disabled under reduced motion, zero idle CPU, and keeping row selection and terminal input 0 ms instant.
- **Redesigned Keyboard shortcuts modal:** Use a wide 2-column layout with one clear action per row, tactile keycaps (`[↑]` / `[k]`, `[1]`–`[9]`, `[⌘]` `[K]`), deduplicated shared keys, and a **Close** button.
- **Dedicated Settings → Updates page:** Move **Riposte Desktop** updates, **Automatic update checks**, and **Agent skills** into a dedicated **Updates** page in Settings (plus `Check for Updates…` in the macOS app menu), leaving **Health** clean and focused on **Doctor diagnostics**.

## Capabilities

### New Capabilities

- None (refines existing desktop inbox, core PR history/URL helpers, and UI backend actions/snapshots).

### Modified Capabilities

- `desktop-inbox`: Pointer-only toolbar logo, underline-only PR link hover, merge-in-progress spinner, redesigned History icons/brief narrative/commit links, dynamic Quiet live dot workflow badges, anchored Week charts, subtle micro-animations, 2-column Keyboard shortcuts modal with tactile keycaps, and dedicated Settings → Updates page.
- `ui-backend-and-list`: Adds `UserAction::OpenCommit` with strict validated GitHub commit URL opening and exposes anchored 8-week chart window/samples on `WeekSnapshot`.

## Impact

- `crates/riposte-core/src/pull.rs`: Adds `PrKey::github_commit_url`, `normalize_display_history`, grouped review-request targets on `BriefHistoryEntry`, and narrative-aware `summarize_brief_history`.
- `crates/riposte-core/src/week.rs`: Adds `anchored_chart_window` and `WeeklyMetrics.chart: WeekChartWindow` (`weeks`, `selected_index`, and per-metric bar arrays) while leaving `rolling_weeks` and series `samples` intact for TUI/CLI compatibility.
- `crates/riposte-app/src/host.rs`, `backend.rs`, `demo.rs`: Adds `TerminalHost::open_commit_url`, `UserAction::OpenCommit`, `WeekSnapshot.chart: WeekChartSnapshot`, and dual-window backfill start coverage (`rolling[0].min(chart_weeks[0])`).
- `crates/riposte-gui/src/board.rs`, `icons.rs`, `decisions.rs`, `sidebar.rs`, `week.rs`, `keys.rs`, `settings.rs`, `notifications.rs`, `main.rs`, `intents.rs`, `style.rs`, `tests.rs`: Implements all 9 visual, interaction, and Settings improvements with headless GPUI tests.
- `docs/gui-design.md`, `docs/configuration.md`: Updates documentation for Updates vs Health pages, History commit links, anchored Week charts, and dynamic workflow badges.
