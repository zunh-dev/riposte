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

Pull request rows MUST omit progress bars and bare fractions on the board and Find results and use a repository-first aligned layout. Desktop rows (`C >= 59`) MUST anchor fixed repository (`R` = 10/12/16/20, bold `Text`) and bold `#number` (`Yours`/`Others`) columns with ownership bylines beneath; phone cards (`38..=69`) MUST move identity and age into the top border. Rows MUST preserve >= 12 title cells and measure cleaned graphemes without splitting graphemes or numbers.

#### Scenario: Long Unicode titles and narrow widths shed metadata without splitting graphemes

- **WHEN** rows containing long repository names, wide PR numbers, cross-owner repository collisions, combining marks, wide CJK glyphs, and long titles render across boundary widths (`38` to `120` columns and `256` columns)
- **THEN** no `█` or `░` progress bar or bare fraction renders on the board, long repository names middle-ellipsize preserving suffixes, colliding repositories show `owner/repo`, indivisible PR numbers never truncate, no grapheme cluster splits, and no line overflows its inner width

#### Scenario: Multi-repo team aligns repositories and highlights every PR number equally

- **WHEN** team `WEB` contains authored, teammate, and bot pull requests spanning `acme/web-app` and `acme/api` across desktop widths (`59` to `256` columns) and phone widths (`38` to `69` columns)
- **THEN** desktop rows align repository, bold `#number`, title, byline, and blocker-first status in fixed columns (`R + 11`) with cyan bold numbers for authored PRs and pink bold numbers for teammate and bot PRs
- **AND** phone cards render `{repo}#{number} by {author}` and age in the top border (moving overflowing agent activity to the bottom border) while preserving `NO_COLOR` cues

### Requirement: Assigned reviewers in Details and named reviewer History

Details MUST render split-styled canonical identity (`owner/repo#number · short_sha · by <owner>` with style-preserving `OSC 8` hyperlinks on verified hosts), complete unwrapped titles and reachable actions across wide, medium, and phone layouts, typed readiness items placing `Pending reviews (N)  Aiko, team WEB` after review verdicts without treating pending assignments as merge blockers, and named reviewer History events.

#### Scenario: Details displays pending reviewers and named History events cleanly

- **WHEN** a pull request has a long title, pending review requests (`Aiko`, `team WEB`), and timeline `ReviewRequested` and `ReviewDismissed` events
- **THEN** wide, medium, and phone Details show split-styled identity with byline, complete unwrapped titles, all eligible actions, `Pending reviews (2)  Aiko, team WEB` in canonical readiness order, and History renders `Asked Aiko to review`, `Asked team WEB to review`, and `Mina's review dismissed by Jonas`

### Requirement: Comment-only review History wording and burst condensation

History across wide Details, medium Details, and phone History MUST render comment-only reviews with inline comments using `💬` and `{Actor} left 1 comment` or `{Actor} left N comments` (`You` for the viewer), keeping `👀 {Actor} reviewed` only for zero-comment or dismissed reviews. Consecutive same-author comment-only reviews with inline comments within 5 minutes on the same local day MUST condense before slicing, summing counts at the latest timestamp.

#### Scenario: Four single inline comments in a burst condense into one count-bearing entry

- **WHEN** Mina posts four single inline review comments within 5 minutes on the same local day before a push and review request, followed by older timeline events
- **THEN** wide Details condenses the four events into one `💬 Mina left 4 comments` line at the latest comment's local time before capping at 6 entries, leaving room for earlier events
- **AND** medium Details shows the condensed entry as one of its 2 history slots and phone History shows one condensed entry

#### Scenario: Isolated single comment, zero-comment review, and separated bursts stay distinct

- **WHEN** Mina posts one inline review comment, submits a zero-inline-comment review summary, or posts another inline comment more than 5 minutes later (or after an intervening push or different author)
- **THEN** the isolated single comment renders `💬 Mina left 1 comment`, the zero-inline-comment review renders `👀 Mina reviewed`, and separated bursts render as separate entries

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

### Requirement: Team attention count labels

The active dashboard tab MUST identify its unfiltered Needs you count with the Needs you bell when emoji are enabled. Disabling emoji MUST keep the count visible. Help MUST explain what the counts mean.

#### Scenario: No PRs need attention

- **WHEN** a team has waiting PRs and no Needs you PRs
- **THEN** its selected tab shows a zero attention count even while the waiting PRs remain visible

### Requirement: Full-height selection marker

A selected PR MUST have a one-cell marker on each visible line in its existing leading padding, retaining the first-line cursor and an ASCII fallback for wide ambiguous glyphs.

#### Scenario: Selection moves

- **WHEN** a different multi-line PR is selected
- **THEN** the marker moves with the selection without changing the content columns or row heights

### Requirement: Reviewer merge handoff

Details MUST identify the author as the next actor when a merge-ready reviewer PR is waiting for the author to merge, including during an active or watching session. The dashboard MUST distinguish the viewer's own review from another reviewer's and preserve earlier approval qualifiers.

#### Scenario: Teammate can merge

- **WHEN** the viewer has approved a teammate's PR and only the author's merge remains
- **THEN** details show that the author is expected to merge alongside the readiness checks

#### Scenario: Viewer is responsible

- **WHEN** a merge-ready PR belongs to the viewer or is a bot update for the viewer to land
- **THEN** details do not indicate that the author must merge

### Requirement: Clear actions and status across dashboards

The desktop and terminal dashboards SHALL identify the next action or the reason for waiting in plain language. Decision prompts MUST distinguish approval, merge and approval followed by merge. Where recovery is available, feedback SHOULD name the next step. Weekly summaries MUST label counts of agent questions separately from other agent actions and describe elapsed times using the measured interval.

#### Scenario: An agent needs permission

- **WHEN** an agent requests permission for approval and merge
- **THEN** the status names the agent and both actions, and the user still reviews the plan before confirming

#### Scenario: A reviewer reads the weekly summary

- **WHEN** the reviewer opens Week
- **THEN** the summary identifies agent questions and time from readiness to merge, and the Week screen displays the weekly report reminder at most once without assuming a fixed weekday

### Requirement: First-run loading message before initial cache arrives

When the terminal dashboard has no cached pull requests (`has_cache = false`), is neither signed out nor offline, and a refresh is in progress (`refreshing = true`), both desktop and phone views MUST display `Loading pull requests...` instead of `No open pull requests.`.

#### Scenario: Uncached initial refresh displays loading message on desktop and phone viewports

- **WHEN** the terminal dashboard renders with zero board items, `has_cache = false`, `refreshing = true`, and no sign-out or offline error on wide desktop (`120x36`) and phone (`48x24`) viewports
- **THEN** both layouts render `Loading pull requests...` instead of `No open pull requests.`
