# dashboard-baseline Specification

## Purpose

Defines Riposte's baseline interactive terminal dashboard: crash-safe terminal lifecycle and child-attach handoff, WCAG-verified accessible palettes and chrome glyphs, responsive desktop and phone board/details geometry with hit mapping, stable selection, and zero-CPU idle rendering.

## Requirements

### Requirement: Crash-safe terminal lifecycle and chained panic restoration

Entering the dashboard MUST enable raw mode, alternate screen, mouse capture, and bracketed paste. Normal exit or unwind MUST disable mouse capture and bracketed paste, leave the alternate screen, show the cursor, and disable raw mode idempotently. A chained panic hook MUST restore terminal state before invoking the prior hook so panic output remains readable.

#### Scenario: Normal drop, double restore, and panic unwind restore cooked terminal state

- **WHEN** the terminal session drops normally, restores twice, or triggers the installed panic hook
- **THEN** mouse capture and bracketed paste disable, the alternate screen exits, the cursor shows, and raw mode disables cleanly without failing on repeated restoration
- **AND** on panic, restoration completes before the previous panic hook runs

### Requirement: Clean interactive attach suspend and resume handoff

Before spawning an interactive child outside Rex, the dashboard MUST drop its active terminal event stream, disable mouse capture and bracketed paste, leave the alternate screen, show the cursor, and disable raw mode. After the child exits or errors, the dashboard MUST re-enter TUI mode, clear the screen, dispatch an immediate refresh, and resume event streaming.

#### Scenario: Interactive handoff surrenders and reclaims the terminal in exact order

- **WHEN** the user initiates an interactive child attach handoff
- **THEN** the event stream stops and cooked terminal state restores before the child runs
- **AND** after the child exits or returns an error, raw TUI mode re-enters, the screen clears, an immediate refresh dispatches, and event streaming resumes

### Requirement: Accessible multi-depth themes and WCAG 2.2 contrast enforcement

The dashboard MUST map all 9 semantic roles across dark/light RGB, 256-color, ANSI 16, `NO_COLOR`, and native plain modes, enforcing at least 5.0:1 normal contrast and 4.5:1 selected contrast. `NO_COLOR` MUST take priority with unset colors; unknown backgrounds or unverified palettes MUST fall back to native plain mode.

#### Scenario: All semantic roles meet WCAG minima across reference palettes and modes

- **WHEN** themes resolve against the four dark (`#000000`, `#1E1E2E`, `#282A36`, `#002B36`) and four light (`#FFFFFF`, `#EFF1F5`, `#FAFAFA`, `#FDF6E3`) fixtures across RGB, 256-color, ANSI 16, `NO_COLOR`, and unknown backgrounds
- **THEN** every role achieves at least 5.0:1 normal contrast and 4.5:1 selected contrast, `NO_COLOR` leaves foreground and background unset, and unknown backgrounds resolve to native plain mode

### Requirement: Safe selected-row tinting and ANSI bold-to-bright mitigation

Truecolor selection with a known background MUST blend channels as `floor((92 * bg + 8 * text + 50) / 100)` and drop the tint if any semantic role falls below 4.5:1 against it, falling back to cursor-only `REVERSED`. Lower color depths and unknown backgrounds MUST never tint rows. When ANSI bold brightening is enabled or unknown, `BOLD` on indices `0..=7` MUST become `UNDERLINED`.

#### Scenario: Borderline contrast rejects tint and ANSI bold-brightening swaps BOLD to UNDERLINED

- **WHEN** a truecolor background yields any role below 4.5:1 against the computed tint, or an ANSI 16 host has bold brightening enabled or unknown
- **THEN** the selected-row tint is dropped in favor of cursor-only `REVERSED`, and ANSI indices `0..=7` replace `BOLD` with `UNDERLINED` before drawing

### Requirement: Fixed 13-emoji vocabulary and ambiguous-wide ASCII chrome

UI chrome MUST restrict emojis strictly to the 13 verified 2-cell symbols (`🤺`, `🔔`, `🤖`, `⏳`, `🎉`, `🧊`, `🚀`, `🙋`, `✅`, `❌`, `👀`, `🔧`, `💬`) measuring width 2 in narrow and wide modes, dropping each glyph and trailing space when emoji is off. On ambiguous-wide hosts, borders, readiness marks, arrows, bars, and punctuation chrome MUST substitute single-cell ASCII equivalents.

#### Scenario: Plain mode drops emojis cleanly and ambiguous-wide mode substitutes single-cell ASCII

- **WHEN** emoji display is disabled or ambiguous-wide ASCII chrome mode is active
- **THEN** all 13 UI emojis are omitted along with their following space without losing words, and box/glyph chrome uses single-cell ASCII equivalents with exact alignment

### Requirement: Responsive viewport breakpoints and top notice reservation

The dashboard MUST reserve top notice rows first (desktop: up to 2 single-line notices, auto warning first; phone: one 3-row band with overflow count). Below 38×16, it MUST center `Resize to 38 × 16.` safely clipped to 0×0. Widths `>= 110` MUST show side-by-side 55% list and details; `70..=109` MUST stack 55% list over details; `38..=69` MUST show single-surface phone cards or 3-row buttons.

#### Scenario: Breakpoints switch cleanly across too-small, narrow, medium, and wide viewports

- **WHEN** the dashboard renders at `37x16`, `38x15`, `38x16`, `42x24`, `69x24`, `70x16`, `80x28`, `109x28`, `110x16`, and `120x36`
- **THEN** sizes below `38x16` show only the centered resize message (plus pinned warning if active), `38..=69` show the narrow phone layout, `70..=109` stack list over details, and `>= 110` split list and details side by side at exact cell boundaries

### Requirement: Row budget shedding and grapheme-safe text fitting

Pull request rows MUST omit progress bars and bare fractions on the board and Find results (keeping Week sparklines), show labeled review points (`1 open point`, `2 points resolved`), right-align `[points]  [author]  [repo#number]  [age]` on line 1, and give line 2 full width for lead status plus ` · ` and deduplicated readiness facts. Rows MUST measure cleaned graphemes, protect title width `max(12, min(22, title_width))` before shedding, and wrap clauses without edge separators.

#### Scenario: Long Unicode titles and narrow widths shed metadata without splitting graphemes

- **WHEN** rows containing combining marks, wide CJK glyphs, review points, and long titles render across boundary widths (`38` to `120` columns and `256` columns)
- **THEN** no `█` or `░` progress bar or bare fraction renders on the board, no grapheme cluster splits, no line overflows its inner width, and metadata sheds cleanly while line 2 packs full-width status and readiness overview clauses

### Requirement: Assigned reviewers in Details and named reviewer History

Details MUST render assigned pending reviewers (`Pending reviews (N)  Aiko, team WEB`) alongside independent approval and change-request lines across wide, medium, and phone layouts without treating pending assignments as merge blockers. History lines MUST name requested reviewers and dismissed review authors (`Asked Aiko to review`, `Asked team WEB to review`, `Asked you to review`, `Mina's review dismissed by Jonas`).

#### Scenario: Details displays pending reviewers and named History events cleanly

- **WHEN** a pull request has pending review requests (`Aiko`, `team WEB`) and timeline `ReviewRequested` and `ReviewDismissed` events
- **THEN** wide, medium, and phone Details show `Pending reviews (2)  Aiko, team WEB` and History renders `Asked Aiko to review`, `Asked team WEB to review`, and `Mina's review dismissed by Jonas`

### Requirement: Unified half-open cell hit map

Every render pass MUST build a unified hit map recording half-open cell rectangles `[x, x+w) × [y, y+h)` tagged with layer, target action, and stable pull request or session identities for tabs, pull request rows, details actions, phone buttons, notices, and footer hints, excluding inert gaps and decorative rules.

#### Scenario: Rendered controls produce exact non-overlapping half-open hit rectangles

- **WHEN** the dashboard renders across wide, medium, and narrow phone viewports
- **THEN** the hit map records exact half-open cell bounds matching rendered tabs, rows, buttons, notices, and footer controls while excluding blank gaps and borders

### Requirement: Stable selection survival and Done today expansion cap

Selection MUST retain the active pull request identifier across reorders, group moves, and refreshes, falling back to next surviving open neighbor, previous open neighbor, first visible open item, first merged item, or none. `Done today` MUST cap display at the 5 newest merged pull requests by default and toggle full expansion in place without losing a visible selection.

#### Scenario: Selection survives reorders, merges, filters, and Done today expansion

- **WHEN** pull requests reorder, move groups, filter by team, or toggle `Done today` beyond 5 merged items
- **THEN** selection keeps the same pull request when visible, follows the fallback chain when removed or merged, and expands or collapses `Done today` in place

### Requirement: Zero-CPU idle event loop and safe tab-title synchronization

The dashboard event loop MUST wait reactively on terminal input, backend snapshot updates, and shutdown signals without polling timers, rendering strictly on initial paint, snapshot changes, input state changes, or resizes with 0 redraws while idle. It MUST update the terminal tab title only when the unfiltered `Needs you` count or emoji setting changes.

#### Scenario: Idle dashboard emits zero redraws and deduplicates terminal tab titles

- **WHEN** the dashboard remains idle with no incoming input or snapshot updates across elapsed time
- **THEN** zero additional frames are rendered while idle
- **AND** the terminal tab title updates only when the unfiltered `Needs you` count or emoji flag changes
