# Change: Desktop Inbox and Week View Polish

## Why

Five concrete usability and visual rough edges surfaced during daily use of Desktop Inbox and Week view:

1. Clicking the top-left **Riposte** logo and wordmark does nothing instead of acting like `Esc` / Back.
2. The Details **History** trail reuses the same speech-bubble icon across seven distinct event kinds, renders important milestones and noisy events with flat visual hierarchy, omits who review was requested from, and truncates the brief view to two raw events that hide prior reviews and fix commits.
3. The **Week** view renders static non-interactive sparkline bars without per-week values, indents **Stuck pull requests** rows relative to their section heading, and includes unrelated org-wide open PRs (such as bot PRs pulled during backfill) where the viewer is neither author, requested reviewer, nor participant.
4. The Details PR link (`owner/repo#N ↗`) shows only a pointer cursor on hover (with a hit target stretching across empty header space) rather than a flush-aligned hover affordance matching the desktop design system.
5. The toolbar refresh status (`Up to date` / `Refreshing`) acts as a button without button framing and does not animate its refresh icon while a refresh is running.

## What Changes

- **Clickable toolbar brand (`riposte-gui`):** Make the top-left logo + wordmark interactive with subtle ghost hover feedback, invoking the shared `Back` (`Esc`) behavior.
- **History trail upgrade (`riposte-core`, `riposte-gui`):** Add pure brief-trail condensation in `riposte-core::pull` (collapsing consecutive same-author commits and consecutive thread resolutions, filtering bot-only noise from the brief summary while keeping full raw history in **View all**), add distinct icons per event category, emphasize high-signal milestones over low-signal noise, and show the requested user or team on `ReviewRequested` events.
- **Week view refinements (`riposte-core`, `riposte-app`, `riposte-gui`):** Scope `StuckPr` strictly to viewer-involved open PRs (authored, directly or team requested, reviewed, active/recorded session, or `overview_viewer_involved`), align stuck PR rows flush with the `Stuck pull requests` heading with a clean hover surface, and make every 8-week chart bar interactive with a per-week tooltip and click-to-navigate.
- **Link hover & Refresh button polish (`riposte-gui`):** Shrink-wrap the PR external link with flush-aligned ghost hover + underline (and subtle ghost hover on text links), frame the toolbar refresh control as a real secondary button matching adjacent toolbar actions, and smoothly rotate the refresh icon at a capped rate while refreshing (respecting reduced motion).

## Impact

- Affected specs: `desktop-inbox`, `weekly-numbers`.
- Affected crates: `riposte-core`, `riposte-app`, `riposte-gui`, `riposte`.
- No new dependencies, no GraphQL schema changes, no write paths added.
