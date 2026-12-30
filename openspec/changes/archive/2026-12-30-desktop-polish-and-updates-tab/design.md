## Context

After shipping `v0.9.0`, daily desktop use revealed several visual, layout, and behavioral rough edges across the toolbar, PR cards, History trail, direct merge modal, Week charts, Keyboard shortcuts modal, and Settings navigation.

## Goals / Non-Goals

**Goals:**

- Eliminate heavy-handed hover boxes and cramped double-ring icons in favor of restrained, high-contrast desktop craft.
- Make brief History tell the real PR lifecycle arc without phantom `Closed` rows or superseded bookkeeping noise, and make commit hashes clickable GitHub links.
- Keep Week chart bars anchored in place across the latest 8 weeks so switching weeks moves only the highlight bar.
- Give active PR cards and active session pills live visual rhythm (**Quiet live dot**), add a merge-in-progress spinner, and introduce fast, restrained micro-animations that consume 0% idle CPU and halt under reduced motion.
- Make Keyboard shortcuts instantly scannable in two columns with tactile keycaps, and give desktop + skill updates their own Settings → **Updates** page.

**Non-Goals:**

- Changing TUI or CLI `riposte week` rolling 8-week sparkline calculations or golden snapshots.
- Introducing any new crate dependencies.

## Decisions

### 1. Restrained hover states (Logo & PR Link)

- The top-left Riposte brand renders directly as a `cursor_pointer()` hit target with zero hover background fill and no tooltip popup, keeping click = `ToolbarBack`.
- The Details PR link (`owner/repo#N ↗`) renders with `.hover(|e| e.underline())` and pointer cursor only, removing the background pill and negative horizontal padding.

### 2. Narrative History, phantom `Closed` removal, icon craft, and commit links

- `riposte_core::pull::normalize_display_history` sorts newest-first and drops any `Closed` event within 5 seconds of a `Merged` event. Both full (`View all`) and brief History operate on normalized display history so merged PRs never display a misleading red `Closed` row.
- `summarize_brief_history` filters superseded `ReviewRequested` (same reviewer later submitted a review) and superseded `ReviewDismissed` (same reviewer later approved), collapses consecutive `ReviewRequested` bursts into one grouped entry via `BriefHistoryEntry.grouped_targets`, drops bot-only comments and draft/ready noise when substantive events exist, collapses consecutive commits and thread resolutions, and selects key lifecycle beats (latest outcome, latest substantive verdict, earlier review feedback, intervening fix push, active pending request) in chronological newest-first order.
- History icons use a uniform 22 px track: milestone events (`Merged`, `Approved`, `ChangesRequested`, unmerged `Closed`) use spacious soft semantic circle badges (`22 px`) with bare `12 px` inner marks (`Merge`, `Resolved` checkmark, `Alert`, `Close`) — eliminating double-ring circles — while secondary events render crisp `14 px` bare glyphs centered in the same 22 px column.
- `PrKey::github_commit_url(&self, sha: &str)` strictly validates 7–40 ASCII hex characters and formats `https://github.com/{owner}/{repo}/pull/{number}/commits/{sha}`. `UserAction::OpenCommit` routes through `TerminalHost::open_commit_url` (strictly offline in demo mode).

### 3. Dynamic PR card workflow badges (Quiet live dot) & micro-animations

- Active PR cards derive a 4-state live indicator (`Working`, `Watching`, `NeedsYou`, `Idle`) from the PR's non-stopped session and embedded pane state. `Defend`/`Attack` shift to `Defending`/`Attacking` while active (`Flèche` keeps its name with the live dot), paired with a 6 px breathing dot during `Working` (animated via GPUI repeating ease-in-out bounce, static under reduced motion), a calm steady dot during `Watching`, and an amber cue when `NeedsYou`. The bottom **Active sessions** strip mirrors the exact same indicator.
- Fast one-shot GPUI `with_animation` transitions (120–140 ms ease-out, 0% idle CPU, bypassed when `cx.reduce_motion()`) animate queue collapse chevrons (`0° ↔ -90°`), floating toasts, Notification Center popover, modal cards (keyed on `dialog_generation`), and expanded History rows. Row selection and terminal resizing remain 0 ms instant.

### 4. Anchored 8-week Week chart window

- `riposte_core::week::anchored_chart_window(selected_week, current_week)` locks the 8-bar chart to `current_week.rolling_eight_weeks()` whenever `selected_week` lies within those 8 weeks, shifting left by 1 week at a time only when stepping older than `current_week - 7`.
- `WeeklyMetrics` / `WeekSnapshot` keep existing `rolling_weeks` and `samples` untouched for TUI/CLI compatibility while exposing `chart: WeekChartWindow` / `WeekChartSnapshot` (`weeks`, `selected_index`, and per-metric bar arrays) for Desktop Week. All bars except `chart.selected_index` are clickable to jump directly to their ISO week (both backward and forward).

### 5. 2-column Keyboard shortcuts & Settings → Updates page

- `Dialog::Help` opens a wider 2-column modal with a **Close** button, one unambiguous action per row, and tactile `<kbd>` keycaps clearly distinguishing alternatives (`/`), ranges (`–`), and chords, while reflecting custom `[keys]` bindings dynamically.
- Settings adds `Page::Updates` (containing **Riposte Desktop** version + **Check for updates** + **What's new**, the `[updates].check` toggle moved from General, and **Agent skills** + **Install / update skills**) and leaves **Health** dedicated to **Doctor diagnostics**. The macOS `Riposte` app menu adds **Check for Updates…**.

## Risks / Trade-offs

- **Risk: Existing tests clicking `settings-Health` to inspect skills or What's new.** Mitigation: Update those tests to target `settings-Updates` and add explicit coverage verifying **Health** shows Doctor diagnostics immediately while **Updates** hosts desktop updates, automatic checks toggle, and Agent skills.
- **Risk: Repeating animations burning CPU or flaking headless GPUI tests.** Mitigation: Only mount repeating animations on actively `Working` live dots and active spinners; bypass animations completely when `cx.reduce_motion()` / `Theme::holds_still(cx)` is active; key one-shot modal animations by `dialog_generation` so re-renders never restart them.
