# Design: Desktop Inbox and Week View Polish

## 1. Clickable Toolbar Brand (`Back` parity)

Extract `Inbox::back_intent(&self, context: FocusContext) -> Intent` in `crates/riposte-gui/src/keys.rs` so `KeyAction::Back` and clicking the top-left Riposte brand share one source of truth. Clicking the brand resolves the active context (`Week` vs `Board`, or active search / dialog if reachable) and dispatches the exact `Back` intent: leaving Week, collapsing expanded terminal or details focus, clearing active search, dismissing toasts, or opening an unacknowledged auto-exposure notice. Style the brand wrapper with flush-aligned negative left offset (`px(6.)`, `ml(px(-6.))`, `rounded(px(7.))`, `.hover(|e| e.bg(rgb(c.hover)))`) so its visual resting position stays identical to before.

## 2. History Trail Condensation, Targets, Icons, and Hierarchy

### Pure brief-trail condensation (`riposte-core::pull`)

Add `BriefHistoryEntry` and `summarize_brief_history(newest_first: &[PrEvent], max_entries: usize) -> Vec<BriefHistoryEntry>` in `riposte-core::pull` (pure, zero I/O, deterministic):

- Collapses consecutive `CommitPushed` runs by the same author into a single entry recording `count` and the newest commit SHA/timestamp (so 4 consecutive fix pushes take 1 line instead of crowding out earlier reviews).
- Collapses consecutive `ThreadResolved` events into a single counted entry (`N review points resolved`).
- Excludes bot-only comments (`CommentAdded { is_bot: true, .. }`) from the brief summary unless the PR has no other non-bot entries, while **View all** continues to display every raw event verbatim.
- Keeps up to `max_entries` (5 on normal desktop width, 3 in compact width), preserving the latest human review / approval / changes-requested / merge milestone if newer pushes/requests would otherwise push it past the cap.

### Distinct icons, targets, and visual hierarchy (`riposte-gui`)

Extend `Glyph` in `crates/riposte-gui/src/icons.rs` with dedicated icons:

- `ChangesRequested` (warning/diff mark, amber `c.need`)
- `Comment` (plain speech bubble for comments, distinct from formal reviews)
- `ReviewRequested` (user-plus / reviewer mark, accent/secondary)
- `Dismissed` (slash/circle-off mark, muted `c.sub`)
- `Ready` (eye/ready mark, `c.accent`)
- Reuse `Glyph::Merge` for `Merged` (instead of `Glyph::Branch`), `Glyph::Approved` for approvals, `Glyph::Resolved` for resolved review points, `Glyph::Commit` for pushes, `Glyph::Clear` for closed, `Glyph::File` for draft.

Display `ReviewRequested { target }` using `ReviewTarget::User { login }` (`Review requested from <login>`) and `ReviewTarget::Team { team_slug }` (`Review requested from @<team_slug>`), sanitizing all external identifiers through `clean`.

Differentiate visual weight across three tiers:

- **High-signal milestones** (`Approved`, `ChangesRequested`, `Merged`, `Closed`, human `ReviewSubmitted { Commented }`, `ReviewRequested`, `MarkedReadyForReview`): tinted icon badge, stronger text emphasis (`bold` / semantic color).
- **Normal events** (commits, human comments, resolved threads, reopened): standard `c.second` label and neutral icon badge.
- **Low-signal events** (bot comments, bot reviews, dismissed reviews, converted to draft): muted `c.sub` text and subtle `bot` chip for bots.

## 3. Week View Refinements

### Viewer-scoped Stuck PRs (`riposte-core::week` + `riposte-app`)

Add `pub viewer_teams: &'a [String]` to `WeeklyMetricsInput` and pass `&viewer.teams` from `compute_weekly_metrics_from_store` (and `Viewer` in `backend.rs` / `riposte`). In `compute_weekly_metrics`, require `viewer_known` and viewer involvement for `stuck`:

- authored by viewer, OR
- directly requested reviewer matching viewer, OR
- team review request matching any of `viewer_teams`, OR
- viewer has submitted a review on the PR, OR
- viewer has a recorded session on the PR, OR
- `pr.overview_viewer_involved == true`.

Unrelated org PRs (including org-wide update-bot PRs cached during 8-week backfill) are excluded.

### Interactive 8-week chart bars & flush-aligned Stuck PRs (`riposte-gui`)

- Give each metric bar a full-height (`38 px`) interactive hit container aligned to the bottom with hover highlight, pointer cursor, GPUI tooltip showing `<ISO-week> (<compact date range>) · <formatted metric value or No data>`, and click handler dispatching `UserAction::LoadWeek { iso_week: Some(week.to_string()) }`.
- Format Stuck PR rows with flush-aligned negative horizontal margin (`px(8.)`, `py(6.)`, `mx(px(-8.))`, `rounded(px(7.))`, `.hover(|e| e.bg(rgb(c.hover)))`) so PR slugs align vertically with the `Stuck pull requests` heading.

## 4. PR Link Hover Feedback

In `crates/riposte-gui/src/board.rs`, remove `.flex_1()` from the `Open in browser` slug control and place it inside a `.flex_1().min_w_0()` wrapper with `.max_w_full()` so its hit area tightly wraps the slug + `↗` icon while still truncating cleanly on narrow widths. Style it with flush-aligned ghost hover + underline (`px(6.)`, `ml(px(-6.))`, `rounded(px(7.))`, `.hover(|e| e.bg(rgb(c.hover)).underline())`). Add matching subtle ghost hover (`rounded(px(7.))`, `.hover(|e| e.bg(rgb(c.hover)))`) to `Inbox::link` in `crates/riposte-gui/src/style.rs`.

## 5. Refresh Button Framing and Spin Animation

In `crates/riposte-gui/src/board.rs`, render the toolbar `Refresh` control with `action_body(c)` (matching adjacent `Week` and `Commands` secondary buttons at 32 px height) with semantic text/icon color when `Signed out`, `Offline`, or `Rate limited`. When `shows_refresh_spinner()` is true (`is_refreshing()` while neither signed out nor offline) and `!cx.reduce_motion()`, spin `Glyph::Refresh` clockwise via `Icon::rotate(radians(phase * TAU))` driven by a lightweight 30 fps view timer that stops automatically as soon as refreshing ends or reduced motion activates (zero idle wakeups).
