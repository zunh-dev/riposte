# Design spec

How Riposte's terminal interface looks, moves, and speaks. Functional behavior is defined in the [product spec](product.md) and [`openspec/`](../openspec); technical implementation lives in the [tech spec](architecture.md); key and appearance settings live in [configuration](configuration.md).

## Three rules

1. **Glance, then act.** Answering "does anything need me?" takes one second from across the desk. Answering "what exactly?" takes one more.
2. **Color and emoji assist; words carry meaning.** Take all color and emoji away and zero facts disappear, because plain words carry every state.
3. **Calm by default.** Strong color means something waits on you right now. Nothing blinks, spins, or celebrates for longer than a glance.

## Baseline TUI layout

### Main dashboard (wide viewport, >= 110 columns)

```text
🤺 Riposte   All (3)   WEB (1)   API (1)   KIT (1)                    up to date
━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
🔔 Needs you                                  │ WEB-311 Mark months held at…
▸ WEB-311 Mark months…    ███░ 3/3  20m       │ acme/web-app#95 · head 3f9c2ab
  Ready to merge · Claude holds   web-app #95 │
                                              │ ✓ Checks passing
  API-408 Export archived… ██░ 2/3  45m       │ ✓ Approved by Mina
  Antigravity asks: Should…  Mina  api #121   │ ✓ No merge conflicts
                                              │ ✓ 3/3 review points resolved
  Update tokens-cli v4.2.1          9h        │
  Package update ready   renovate  kit #64    │ Claude holds before merge:
                                              │ Squash into main (deploys web)
🤖 With agent                                 │
  API-402 Retry webhook…  █░░ 1/3   15m       │ History
  Codex: re-reviewing…     Jonas   api #118   │ 14:39  ✅ Mina approved
                                              │ 14:22  🔧 Claude fixed 3 pts
  WEB-319 Date picker…    ██ 2/2    10m       │ 13:55  👀 Mina reviewed (3 pts)
  Grok is watching             web-app #98    │
                                              │ ┌──────────────┐ ┌───────────┐
⏳ Waiting                                    │ │ g Go ahead   │ │ n Not yet │
  WEB-324 Sidebar width             5m        │ └──────────────┘ └───────────┘
  CI is running                web-app #99    │  t Claude   o Browser   x Stop
                                              │
🎉 Done today                                 │
  KIT-88 High-contrast focus rings  Aiko  #61 │
──────────────────────────────────────────────┴─────────────────────────────────
↑/↓ move  ←/→ team  g go ahead  n not yet  t agent  p pick agent  w week  ? help
```

- **Header:** Team tabs in configuration order (`All`, then each `[[team]]` when two or more exist), each showing its live **Needs you** count, plus data freshness (`up to date`, `updated 4 min ago`, `from 08:12`, or `offline since 14:02`). A thick underline sits under the active tab.
- **List:** Fixed group order — 🔔 **Needs you**, 🤖 **With agent**, ⏳ **Waiting**, and compact 🎉 **Done today**.
- **Details:** Title, repository/number/head commit, quiet readiness table (`✓` ok, `✗` problem, `○` pending), active agent hold or question card, newest-first condensed history, and contextual buttons where only the single primary button gets a colored border.
- **Footer:** Displays only keys valid right now; PR-specific actions also appear as clickable buttons in the details pane.

### Row anatomy and progressive shedding

Every open PR row occupies two crisp lines with two aligned outer edges:

- **Left edge (scannable vertical column):** Sanitized title on line 1; plain-English status sentence on line 2.
- **Right edge (quiet metadata):** Review progress bar (`resolved/total`) and elapsed wait age on line 1; author name (omitted for your own PRs), short repo name, and `#number` on line 2.

When horizontal width shrinks, fields shed in strict priority order:

1. Graphical progress bar (numeric `2/3` stays)
2. Author name
3. Repository name (`#number` stays)
4. Tail of the PR title (`…`)

The status sentence is **never truncated** — it wraps cleanly onto an additional line when needed.

**Done today** displays up to the five newest merged PRs as calm one-line rows (`m` expands the rest). Moving down past the last open PR enters Done today smoothly so you can review merged timelines and summaries.

### Multi-agent visual identity

All four supported agents (**Claude**, **Antigravity**, **Codex**, **Grok**) share the semantic `Agent` color role (`#8AB4FF` dark / `#2456B8` light) so the dashboard stays calm rather than turning into a rainbow:

- **In rows:** The agent name prefixes its status cleanly (`Claude holds`, `Antigravity asks: …`, `Codex: re-reviewing fixes`, `Grok is watching`).
- **In details:** A quiet metadata line shows `Agent: Codex · reviewer · hold` (or `Agent: none · default Claude`).
- **Agent picker (`p`):** Opens a compact inline menu listing installed providers (`1 Claude`, `2 Antigravity`, `3 Codex`, `4 Grok`) with availability cues (`✓ ready`, `○ not installed`), letting you switch the provider for the next launch without editing `config.toml`.

### Window and tab title

The terminal tab title updates to `🤺 (N) Riposte` when `N > 0` pull requests need you, and `🤺 Riposte` when zero need you.

### Fixed emoji vocabulary

Only unambiguous two-column terminal emojis are used (never ambiguous-width characters like `⚠️` or `⚔️` that misalign columns across terminals):

| List groups | Meaning | Details & history | Meaning |
|---|---|---|---|
| 🔔 | Needs you | 🙋 | Agent asks you something |
| 🤖 | With agent | ✅ ❌ | Approved / changes requested |
| ⏳ | Waiting | 👀 | Reviewed |
| 🎉 | Done today | 🔧 | Fixed or pushed |
| 🧊 | Stuck (week screen) | 💬 | Commented |
| | | 🚀 | Merged |

The details readiness table uses quiet typographic marks (`✓`, `✗`, `○`) instead of stacked emojis.

## Responsive breakpoints

The layout adapts continuously as the terminal resizes or moves between desktop and phone:

| Width | Layout |
|---|---|
| `>= 110` columns | Two-column split: list left, details right |
| `70` to `109` columns | Stacked vertical split: list top, details bottom |
| `38` to `69` columns | Single column: list view; selecting a PR opens full-screen details with a clear back target |
| `< 38` columns or `< 16` rows | Calm message requesting a slightly larger viewport |

## Phone layout (via Rex, 38–69 columns)

```text
List view (42 cols)                       PR detail view (42 cols)
────────────────────────────────────────  ────────────────────────────────────────
🤺 Riposte  All(3) WEB(1) API(1)          ← Back                      web-app #95
━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━  ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
🔔 Needs you                              WEB-311 Mark months held at the floor
┌──────────────────────────────────────┐  ✓ Checks  ✓ Approved (Mina)  ✓ Clean
│ WEB-311 Mark months held…       20m  │  Claude holds before merge (3f9c2ab):
│ Ready to merge · Claude holds   #95  │  Squash into main (deploys web)
└──────────────────────────────────────┘
┌──────────────────────────────────────┐  ┌──────────────────────────────────────┐
│ API-408 Export archived…        45m  │  │               Go ahead               │
│ Antigravity asks: Should…      #121  │  └──────────────────────────────────────┘
└──────────────────────────────────────┘  ┌──────────────────────────────────────┐
                                          │               Not yet                │
▼ more                                    └──────────────────────────────────────┘
                                          ┌──────────────────┐ ┌─────────────────┐
                                          │    Open agent    │ │   Open browser  │
                                          └──────────────────┘ └─────────────────┘
                                          ┌──────────────────────────────────────┐
                                          │            Stop session              │
                                          └──────────────────────────────────────┘
```

- **Fingertip targets:** Open PR cards are at least 3 rows tall plus a 1-row gap, tappable across the full card. Done today cards are 2 rows tall plus gap.
- **Full-width buttons:** 3 rows tall without keyboard letter prefixes.
- **Safety separation:** **Go ahead** sits at the top, clearly separated from **Stop session** at the bottom.
- **Zero keyboard dependency:** Scrolling supports swipe plus tappable `▲ more` / `▼ more` edges; links use OSC 8 terminal hyperlinks so taps open in the phone's browser; **Not yet** presents preset reasons (*wait for me*, *after the release*, *I want to look first*) with free text optional.

## Calling you in (agent question view)

```text
┌─ 🙋 Antigravity asks on API-408 (acme/api#121) ──────────┐
│ Should the export include archived items?                │
│                                                          │
│ Mina expects them, and the issue does not specify. The   │
│ existing export excludes them, and two integrations      │
│ parse that CSV format.                                   │
│                                                          │
│ 1  Leave them out (recommended)                          │
│    Keeps existing integrations unchanged                 │
│ 2  Include them                                          │
│    Matches Mina's expectation                            │
│                                                          │
│ r  Write your own answer    l  Let Antigravity decide    │
│                                                          │
│ Meanwhile: Antigravity is continuing tests on other pts. │
└──────────────────────────────────────────────────────────┘
```

- Questions remain under 🔔 **Needs you** and are never truncated in the detail/modal view.
- Up to 4 options appear with the agent's recommendation first.
- In wide layout, number keys select teams while the list has focus; `Enter` focuses the question so `1`–`4` pick an answer, `r` opens custom text entry, and `l` delegates back to the agent.
- Permission or login requests render a single focused button (**Open agent**) because those prompts must be answered inside the agent's terminal.

## Go-ahead confirmation dialog

```text
┌─ Confirm merge: WEB-311 (acme/web-app#95) ───────────────┐
│ Action   Squash and merge into main                      │
│ Commit   3f9c2ab (matches latest refreshed PR head)      │
│ Checks   ✓ All required checks passing                   │
│ Reviews  ✓ Approved by Mina                              │
│ Impact   Deploys web-app production after merge          │
│                                                          │
│ Note: Riposte signals Claude to run the merge; Riposte   │
│ never writes to GitHub directly.                         │
│                                                          │
│            [ y  Confirm go ahead ]    [ Esc  Cancel ]    │
└──────────────────────────────────────────────────────────┘
```

- Triggered only via `g` (or tapping **Go ahead**) — **never** `Enter`.
- For approvals (`/attack`), displays the exact review text that will be posted in your name.
- For package updates (`/fleche`), displays both the approval text and merge details under one confirmation.
- If the dashboard's cached PR head SHA lags behind the hold's commit SHA, the dialog explicitly warns that checks and approvals for the newer commit are not yet reflected in the list.

## No-accidents invariants

1. **You own the cursor:** Background refreshes never move your selection after initial load. If the selected PR vanishes or merges, selection moves to its nearest open neighbor. Keys act strictly on visible items under the active team/search filter.
2. **Dialogs never auto-close:** If a hold goes stale or a question settles while a dialog is open, the dialog states what changed and waits for explicit dismissal so mid-sentence typing can never fire dashboard hotkeys.
3. **Tap stability window (500 ms):** If an async update shifts rows within 500 ms of a tap, the tap resolves against the pre-shift layout or cancels safely; double-taps never trigger a different secondary action.
4. **Commit-pinned confirmation:** Go-ahead always passes the exact verified commit SHA.
5. **Flush before quit:** Quitting right after confirming an action waits briefly to flush the decision before exiting.
6. **Persistent `finish = "auto"` banner:** If reloading `config.toml` introduces `finish = "auto"` for any team or repo, a yellow banner remains pinned across all screens until explicitly dismissed (`Esc` as lowest-priority action, or tap).
7. **Unavailable keys explain why:** Pressing an inapplicable key shows a clear one-line footer message.

## The week screen

```text
🤺 Riposte · Week 51 (14 Dec – 20 Dec)                ← prev  next →   Esc back
━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
Your PRs                                  Your reviews
  Merged        6 (WEB 3 · API 2 · KIT 1)   Given            9
  Ready→Merged  4.2h   ▅▆▄▇▃▅▃▂  faster     Response time    1.4h  ▄▅▃▆▄▃▂▁ faster
  First review  1.1h   ▃▄▅▃▂▃▂▂  steady
  Rounds        1.5    ▄▃▅▃▃▂▂▂  steady   Agents' share
                                            Rounds handled   78%  (14/18)
🧊 Stuck                                    Called you in    2 times
  API-390 Backfill ledger  6d  waiting on Jonas

Report: not written yet   [ Enter / r  Write report ]   [ o  Open ]
```

- Eight-week sparklines always pair with plain trend words (`faster`, `slower`, `steady`). Only improvements use green; regressions are stated calmly without alarm styling.
- Cached historical metrics display immediately while recent GitHub events refresh behind them; on the very first run, a brief note explains the ~15–20 s backfill.
- On the last working day afternoon, a quiet top banner reminds you it is report time and disappears once you visit the week screen or write the report.

## Color system and accessibility

Riposte preserves your terminal's own background and selects dark or light semantic colors to match (gracefully falling back to 256-color, 16-color, and `NO_COLOR`):

| Semantic role | Dark hex | Light hex | Usage |
|---|---|---|---|
| Needs you | `#F5C04E` | `#855300` | Anything waiting on you |
| Agent | `#8AB4FF` | `#2456B8` | Active coding agents and badges |
| Yours | `#56D4DD` | `#0A6670` | Your own PR markers |
| Others | `#FF8AD8` | `#A8207F` | Teammate author names |
| Good | `#5FD68B` | `#17703D` | Passing checks, progress, "Go ahead", positive trends |
| Bad | `#FF7B72` | `#B42318` | Failures and overdue markers |
| Quiet | `#9BA3AF` | `#5B6470` | Ages, metadata, waiting states |
| Text | `#E6E8EB` | `#1B1F24` | Primary content |
| Lines | `#4A515C` | `#B4BAC4` | Rules and borders (never text) |

- Every text role enforces **>= 5.0:1** WCAG contrast against black, white, and six common terminal themes — verified by automated unit tests. Selected rows enforce **>= 4.5:1** contrast.
- Selected rows blend 8% foreground tint into the terminal background when supported, backed by the leading `▸` indicator and bold text so selection remains clear under `NO_COLOR`.
- Yellow is reserved exclusively for **Needs you**.

## Motion

- Zero continuous spinners or idle animations (0 redraws while idle).
- A brief (~1 s) highlight marks a PR moving between groups; disabled completely when `look.motion = false`.

## Keys

Every action has keyboard, mouse, and tap equivalents, and every key can be rebound in `[keys]`:

| Key | Action | Key | Action |
|---|---|---|---|
| `↑` `↓` / `k` `j` | Move selection | `g` | Go ahead (confirm dialog) |
| `Enter` | Primary action (never go-ahead) | `n` | Not yet / send back |
| `a` / `A` | Attack (hold / auto) | `t` | Go to agent session |
| `d` / `D` | Defend (hold / auto) | `o` | Open PR in browser |
| `f` / `F` | Flèche (hold / auto) | `p` | Pick coding agent for next launch |
| `←` `→` / `Tab` | Previous / next team | `x` | Stop session (asks first) |
| `1`–`9`, `0` | Jump to team / All | `r` | Refresh (or write report in Week) |
| `/` | Find / filter | `?` | Keybinding help |
| `m` | Expand all Done today | `q` | Quit |
| `w` | Toggle Week screen | `PgUp` / `PgDn` | Scroll details |
| `Esc` | Back / cancel / dismiss banner | | |

## States and error voice

| State | Presentation |
|---|---|
| **Starting** | Cached list immediately (`from 08:12`) while fresh data loads |
| **Nothing waiting** | `✨ Nobody's waiting for you.` with remaining groups shown below |
| **No open PRs** | `No open pull requests.` |
| **Offline** | Cached list stays; header shows `offline since 14:02` in yellow |
| **Signed out** | Actionable top banner naming `gh auth login` |
| **Repo missing folder** | PR listed normally; start explains exact missing `[[repo]]` entry |
| **Agent binary missing** | Clear footer/dialog naming the binary (e.g., `codex`, `agy`, `grok`, `claude`) and how to install or switch agents |
| **Agent stopped** | Grouped under Needs you (`Codex stopped`); `Enter` jumps to its session |
| **`finish = "auto"` enabled** | Pinned yellow banner listing affected teams/repos until confirmed |

### Copy guide

Short, plain, specific — always state what happened, what still works, and what to do next:

| Instead of | Write |
|---|---|
| `PR status: CHANGES_REQUESTED (3 unresolved)` | `3 points to answer` |
| `Awaiting reviewer action` | `Waiting for a review from Aiko` |
| `Agent blocked: permission_required` | `Claude asks for permission` |
| `Error: ENOENT: codex` | `Codex CLI isn't installed or isn't on your PATH (press p to pick another agent)` |
| `🔥 Crushed it!` | `Merged at 11:20, after 3 rounds and 2 days` |

Workflow names (`attack`, `defend`, `flèche`) stay strictly local to keys and buttons and never appear in text posted to teammates.

## Accessibility and verification checklist

- Full parity across keyboard, mouse, and touch taps.
- `look.emoji = false` strips emojis while preserving all plain-English labels.
- `riposte list` emits the identical board as plain text for screen readers and scripts.
- Every TUI milestone verifies all screens at **120**, **80**, and **42** columns, in **dark**, **light**, and **`NO_COLOR`** modes, in Rex on macOS and phone, and in at least two additional terminal emulators (e.g., Ghostty, iTerm2, Alacritty).

## Pre-implementation TUI UI/UX overhaul (Issue `#19`, Milestone 0.3)

Before implementing `crates/riposte-tui` (`#14`, `#15`), issue `#19` conducts a dedicated **ChatGPT Astra 6.3** design overhaul directly against this baseline spec so we build the elevated TUI once rather than redesigning it after the fact:

- **Exact implementation-ready outputs:** Measured 120, 80, and 42-col character-cell wireframes, Ratatui layout constraints, WCAG-verified dark/light/256/16/`NO_COLOR` tokens, focus/hitbox matrices, micro-motion rules, copy/emoji tables, and any backend data deltas needed from `riposte-core` / `UiBackend`.
- **Sharper visual craft & multi-agent clarity:** Elevated row/details hierarchy, effortless four-agent visibility and switching (`p`), and instant `/` fuzzy filtering — all respecting terminal cell physics and Rex mobile touch ergonomics.
- **Post-daily-use polish (`#22`, Milestone 0.5):** A lighter dogfooding polish pass follows real daily use of Milestones `0.3` and `0.4`, locking final refinements with `insta` golden snapshots.

## Future GUI design (separate workstream)

The planned native desktop GUI client is a **separate design workstream** and will **not** simply copy terminal panes into desktop chrome:

- Before authoring the standalone GUI design spec, we will run dedicated desktop UI/UX research (including design exploration with ChatGPT Astra 6.3) targeting best-in-class native typography, spatial layout, motion, multi-agent session oversight, and macOS/Linux ergonomics.
- The GUI design spec will live alongside its own dedicated GUI product and technical specs once the TUI foundation is complete.
