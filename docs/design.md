# Design spec

How Riposte's terminal interface looks, moves, and speaks. Functional requirements live in the [product spec](product.md) and [`openspec/`](../openspec); technical implementation lives in the [tech spec](architecture.md).

## Three rules

1. **Glance, then act.** Answering "does anything need me?" takes one second from across the desk. Answering "what exactly?" takes one more.
2. **Color and emoji assist; words carry meaning.** Strip every color and emoji away and zero facts are lost.
3. **Calm by default.** Strong color means something waits on you. Nothing blinks, spins, or celebrates longer than a glance.

## Baseline TUI architecture

### The main screen

- **Header:** Team tabs in configuration order, each showing its **Needs you** count alongside `All`, plus a data freshness indicator (`up to date`, `updated 4 min ago`, `from 08:12`, or `offline since 14:02`). A thick underline marks the active team.
- **List:** Three active groups always in fixed priority order — 🔔 **Needs you**, 🤖 **With agent**, ⏳ **Waiting** — followed by a compact 🎉 **Done today** section.
- **Details:** Selected pull request metadata, a compact status table (`✓` in order, `✗` not in order, `○` pending/undecided), active agent provider and activity (or pending hold/question), concise newest-first history, and contextual action buttons where only the primary action carries an accent border.
- **Footer:** Only keys valid in the current state and focus context. PR-specific actions also appear as labeled buttons with their shortcut keys.

### Row layout

Each open PR row uses two clean lines and two crisp vertical edges:

- **Left column:** Sanitized PR title on line 1; plain-English status sentence (never truncated — wraps if needed) on line 2.
- **Right column:** Review progress bar (`resolved/total`) and elapsed wait age on line 1; author name (omitted for your own PRs), repository name, and PR number on line 2.
- **Agent badge:** When a coding agent is linked to a PR, the row displays the active agent name (`Claude`, `Antigravity`, `Codex`, or `Grok`) cleanly alongside its activity so multi-agent sessions are distinguishable at a glance without clutter.

**Done today** displays up to the five newest merged PRs as calm one-line rows (`m` expands the rest). Navigating downward past open PRs enters Done today seamlessly so you can inspect any merged PR's history and summary.

### Window and tab identity

The terminal title updates dynamically to `🤺 (N) Riposte` whenever `N > 0` pull requests need you, or `🤺 Riposte` when clear.

### Fixed emoji vocabulary

Only unambiguous two-column terminal emojis are permitted (never ambiguous-width symbols such as `⚠️` or `⚔️` that break grid alignment across terminal emulators):

| In the list | Meaning | In details & history | Meaning |
|---|---|---|---|
| 🔔 | Needs you | 🙋 | Agent calls you in |
| 🤖 | With agent | ✅ ❌ | Approved / changes requested |
| ⏳ | Waiting | 👀 | Reviewed |
| 🎉 | Done today | 🔧 | Fixed or pushed |
| 🧊 | Stuck (in week view) | 💬 | Commented |
| | | 🚀 | Merged |

In the details readiness table, quiet typographic marks replace emojis (`✓`, `✗`, `○`) to prevent visual noise.

## Responsive sizes

The layout adapts live on terminal resize — including switching between desktop monitors and a phone connected through Rex:

| Terminal width | Layout |
|---|---|
| `>= 110` columns | Two-pane split: list on left, details on right |
| `70` to `109` columns | Stacked split: list on top, details below |
| `38` to `69` columns | Single column: list view; selecting a PR opens full-screen details with `Esc` / back target |
| `< 38` columns or `< 16` rows | Calm message requesting a larger viewport |

When horizontal space tightens, elements gracefully shed in fixed priority order: progress bar graphic (numbers remain) → author name → repository name (PR number remains) → title tail (`…`). The status sentence is never truncated; it wraps cleanly.

## Phone layout (via Rex)

- **Touch targets:** Open PR cards are at least 3 rows tall plus a 1-row gap, clickable across the entire card surface. Done today cards are 2 rows tall plus gap.
- **Full-width buttons:** 3 rows tall, spanning the viewport width, omitting keyboard shortcut letters.
- **Safety spacing:** **Go ahead** sits prominently above other actions and physically separated from **Stop**.
- **Tap-only navigation:** No hover states, drags, long presses, or modifier keys required. Scroll works via swipe or tapping `▲ more` / `▼ more`.
- **Native links:** Real OSC 8 terminal hyperlinks open PR URLs directly in the phone browser.
- **Optional typing:** **Not yet** offers preset reasons (*wait for me*, *after the release*, *I want to look first*) before a custom text input option.

## Calling you in (agent question view)

- The PR remains under 🔔 **Needs you** displaying the question text directly in the list.
- Opening it shows the full question (never truncated), concise rationale for why human judgement is required, and 2–4 option buttons with the agent's recommended option first.
- In wide mode, number keys switch teams while focus is on the list; pressing `Enter` focuses the question so `1`–`4` pick an option, `r` opens custom reply input, and `l` delegates back to the agent.
- A footer line states what the agent is continuing to do in the background so urgency is clear.
- Permission or sign-in prompts show a single action (**Go to agent**) because those prompts must be resolved inside the agent's terminal session.

## Go-ahead confirmation dialog

Approving or merging is the highest-impact action in Riposte:

- Always requires explicit confirmation; `Enter` never triggers go-ahead.
- Displays exact target commit SHA, branch direction, approving reviewers, checks status, and the exact approval comment or deployment note provided by the agent.
- If the dashboard list holds an older commit SHA than the hold record, the dialog warns explicitly that approvals and checks for the newer commit have not yet refreshed.
- Confirming sends the decision to the waiting agent; once merged, the PR moves calmly to 🎉 **Done today**.

## No-accidents invariants

1. **Selection stability:** Background refreshes never hijack your selection after initial load. If the selected PR disappears or merges, selection moves to its nearest open neighbor. Actions operate strictly on visible filtered items.
2. **Dialogs never auto-dismiss:** If a hold or question becomes stale while a dialog is open, the dialog states that clearly and waits for you to dismiss it — preventing typed characters from executing dashboard hotkeys.
3. **Tap grace window:** If the list rearranges asynchronously within 500 ms of a tap, the tap resolves against the prior frame or ignores destructive transitions, and double-taps never trigger a different secondary action.
4. **Commit-pinned decisions:** Go-ahead always binds to the verified commit SHA.
5. **Graceful quit:** Pending dispatches flush before exiting so a quick `g` → `y` → `q` never drops an action.
6. **Explicit `auto` config acknowledgement:** If `config.toml` changes while running to enable `finish = "auto"` for any team or repo, a yellow banner remains pinned at the top until explicitly dismissed (`Esc` as lowest-priority dismissal, or tap).
7. **Disabled keys explain why:** Pressing an unavailable shortcut displays a concise footer explanation rather than failing silently.

## The week screen

- Four sections: **Your PRs**, **Your reviews**, **Agents' share**, and **Stuck**.
- Eight-week Unicode sparkline bars paired with plain words (`faster`, `slower`, `steady`) rather than ambiguous percentages. Only improvements use green; regressions are stated calmly without alarm styling.
- Cached numbers display immediately while recent GitHub history refreshes in the background. On first run, an informative progress note explains the ~15–20 second initial backfill.
- `←` / `→` navigate weeks; `r` drafts the weekly report; `o` opens it in your editor; `Esc` returns to the dashboard.
- On the last working day afternoon, a subtle banner above the main list reminds you the weekly report is ready to draft, disappearing once viewed or generated.

## Color system and accessibility

Riposte preserves your terminal's native background color and adapts between dark and light semantic palettes (with automatic degradation to 256-color, 16-color, and `NO_COLOR`):

| Semantic role | Dark hex | Light hex | Usage |
|---|---|---|---|
| Needs you | `#F5C04E` | `#855300` | Anything waiting on you |
| Agent | `#8AB4FF` | `#2456B8` | Active agent sessions and badges |
| Yours | `#56D4DD` | `#0A6670` | Your own PR indicators |
| Others | `#FF8AD8` | `#A8207F` | Teammate author names |
| Good | `#5FD68B` | `#17703D` | Passing checks, progress, "Go ahead" |
| Bad | `#FF7B72` | `#B42318` | Failures and overdue items |
| Quiet | `#9BA3AF` | `#5B6470` | Ages, metadata, waiting states |
| Text | `#E6E8EB` | `#1B1F24` | Primary text |
| Lines | `#4A515C` | `#B4BAC4` | Rules and borders (never text) |

- Every text role enforces **>= 5.0:1** WCAG contrast against pure black/white and common terminal themes, verified by automated unit tests. Selected-row contrast enforces **>= 4.5:1**.
- Yellow is reserved exclusively for **Needs you** so attention cues remain unmistakable.
- Selected rows mix 8% foreground tint into the terminal background when truecolor is available, paired with a crisp leading selection marker (`▸`) and bold typography so selection remains clear even under `NO_COLOR`.

## Motion

- Zero continuous spinners or idle animations — zero CPU and visual calm when nothing changes.
- Brief (~1 second) subtle row highlight when a PR transitions between groups; disabled completely when `look.motion = false`.

## Default keymap

Every action is reachable via keyboard, mouse click, and phone tap, and rebindable under `[keys]` in `config.toml`:

| Key | Action | Key | Action |
|---|---|---|---|
| `↑` `↓` / `k` `j` | Move selection | `g` | Go ahead (confirm dialog) |
| `Enter` | Primary action (never go-ahead) | `n` | Not yet / send back |
| `a` / `A` | Attack (hold / auto) | `t` | Jump to agent session |
| `d` / `D` | Defend (hold / auto) | `o` | Open PR in browser |
| `f` / `F` | Flèche package update (hold / auto) | `p` | Pick agent provider for next launch |
| `←` `→` / `Tab` | Previous / next team | `x` | Stop active session (asks first) |
| `1`–`9`, `0` | Jump to team / All | `r` | Refresh |
| `/` | Filter / find | `?` | Keybinding help |
| `m` | Expand all Done today | `q` | Quit |
| `w` | Toggle Week view | `PgUp` / `PgDn` | Scroll details |
| `Esc` | Back / dismiss | | |

## States and error voice

| State | Presentation |
|---|---|
| Starting | Cached snapshot immediately ("from 08:12") while refreshing |
| Nothing waiting on you | "✨ Nobody's waiting for you." with remaining groups visible below |
| No PRs at all | "No open pull requests." |
| Offline | Last known list preserved; header shows "offline since 14:02" in yellow |
| Signed out of GitHub | Actionable top banner naming `gh auth login` |
| Unconfigured repo folder | PR listed normally; starting explains the exact missing `[[repo]]` entry |
| Agent stopped | Grouped under Needs you ("Codex stopped"); `Enter` jumps to its session |
| Unexpected `finish = "auto"` | Pinned yellow banner until explicitly acknowledged |

**Voice guide:** Short, plain, specific. Never print raw error codes without naming what happened, what still works, and what command fixes it. Workflow names ("attack", "defend", "flèche") appear only locally as keys/buttons and never leak into comments sent to teammates.

## Accessibility and verification matrix

- Full keyboard, mouse, and tap parity.
- `look.emoji = false` strips emojis while keeping every plain-English label intact.
- `riposte list` outputs the identical board as plain text for screen readers and scripts.
- Before any TUI milestone closes, every screen is verified at **120**, **80**, and **42** columns, in **dark**, **light**, and **`NO_COLOR`** modes, in Rex (macOS + phone), and in at least two additional terminal emulators (e.g., Ghostty, iTerm2, Alacritty).

## Planned TUI UI/UX overhaul

Once the baseline TUI milestone (`0.3`) is functioning end-to-end against live data, Milestone **0.5 (TUI UX Overhaul)** is dedicated to elevating craft and clarity beyond the baseline layout:

- Richer multi-agent visual identity (subtle provider glyphs/tags, session phase indicators, and frictionless per-PR agent selection).
- Improved spatial hierarchy, scannability, and diff/review-thread context inside the details pane.
- Streamlined command palette / fuzzy filter ergonomics and responsive spacing polish.
- Golden visual regression snapshots reviewed like code at desktop, compact, and phone viewports.

## Future GUI design (separate workstream)

A native desktop GUI client will **not** simply translate terminal panes into desktop widgets. It is explicitly deferred as a separate workstream with its own future design specification, starting with fresh desktop UI/UX research (including design exploration with ChatGPT Astra 6.3) to achieve native visual quality, typography, motion, and multi-agent spatial orchestration tailored to desktop screens.
