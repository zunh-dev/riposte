# Desktop Inbox

The Inbox keeps the decision, the evidence and the agent together. Run `mise run gui-dev -- --demo` from the Riposte checkout to explore sample PRs without signing in. The [build notes](gui-architecture.md) cover the native dependencies.

## Window and hierarchy

The toolbar shares the app icon’s folded R. Clicking the top-left Riposte brand acts like `Esc` (`Back`) for the active view. The fixed 58 px toolbar stays pinned at the top of the window without vertical shift and holds the team breadcrumb, a secondary-framed refresh button (spinning while a refresh runs unless reduced motion is enabled), Week, Commands, Notifications bell (with unread/alert badge), appearance, shortcuts and Settings. The sidebar lists the four queues and All PRs above the team filters. **Delegated** shows what an agent is doing or watching. **Waiting** covers PRs waiting on others or on checks without an active agent. It keeps team attention counts visible during search. The middle column shows PRs in the selected queue and team. The 52 px session strip stays visible while filtering or looking at Week. A session click reveals its PR even when that means clearing a filter.

- **Startup and first run** open the window immediately with a centered Riposte startup spinner while loading configuration and local storage asynchronously. When `config.toml` does not exist yet, a calm **Welcome to Riposte** onboarding card launches `riposte setup` inside an embedded terminal (preserving the red **Details** panel for malformed configuration or real startup failures). Until setup prints its first visible progress line, a centered overlay spinner covers the blank terminal without stealing keyboard focus. On a cold uncached Inbox launch, pulsing PR card skeletons fill the board column and a centered spinner fills Details (both holding still under reduced motion), then Inbox opens directly on the first populated queue in attention order as soon as pull requests arrive. A genuinely empty refreshed Inbox offers **Open Settings** alongside **Refresh**.
- **Inbox** opens on the first populated queue in [attention order](design.md). When a selected PR moves, the Inbox follows it into the new queue. An empty queue stays put. All PRs keeps the groups together and reveals the moved row. Click any group heading to fold or expand it. Each open row pairs a workflow with ownership. **Defend** shows **By you**, **Attack** names the author and **Flèche** identifies the bot. Update bots also offer Attack in Details. Merged rows omit the launch label. Search temporarily opens matching groups across the selected team. Clearing it restores the prior selection and folds. It includes the original author, team, repository, title, status, queue, agent activity, ownership and primary workflow. Try `mine`, `attack` or `fleche`. Overdue waits include a word as well as color. Done today starts at five rows.
- **Details** lead with a tightly wrapped PR link (ghost hover + underline), next agent, title and short commit. A decision sits above readiness and recent history. History uses distinct icons across event kinds, emphasizes high-signal milestones over bot or draft noise, names the requested reviewer or team on review requests, and condenses consecutive commits and resolutions in brief view (up to 5 rows, or 3 on compact) while **View all** reveals every raw event. Hover over action buttons to see their shortcuts. When a repository has no local folder configured, Details automatically searches sibling directories of existing clones and common developer folders (`~/code`, `~/dev`, `~/Developer`, `~/src`, `~/projects`, `~/repos`, `~/work`, `~/workspace`, `~/git`, `~/github`) for a matching Git clone and offers one-click **Link folder** or **Choose folder…** (validating the Git origin before saving to `config.toml`).
- **Starting a session** uses one Start button. The Finish selector starts at the configured mode. **Ask first** requires your confirmation before approval or merge. **Auto** describes the permission the agent will get and asks you to confirm before launch. Bot updates offer a choice of Flèche or Attack. Switching workflows or PRs restores the configured finish. Refreshing or picking an agent preserves your choice. Changing the selector never edits settings. When your own idle, non-draft, non-stacked PR is already **Ready to merge**, Details places a primary **Merge…** callout (or **Add to merge queue…**) above a secondary **Start Defend** launcher so you can land it directly without starting an agent or linking a local clone.
- **Terminal** starts at 27% of the window height, or 24% below 730 px. Drag the hairline above the terminal to resize. Its 8 px hit area extends into the header. Expand gives the terminal all three columns. A tinted header, cursor and shortcut badge indicate terminal focus. Switching PRs, hiding the pane or opening Week leaves the agent running. Terminal notifications appear without moving focus. After the process exits, **Close** dismisses its output. Confirming Stop ends the session and closes its pane.
- **Week** pairs eight interactive weekly chart bars (hovering any bar shows its ISO week, date range, and formatted value; clicking jumps to that week) with team counts, agent shares and flush-aligned stuck PRs scoped strictly to viewer-involved pull requests. Time medians use the configured work calendar. The final bar represents the selected week. Only an improving trend turns green. The report stays below the scrolling metrics.
- **Notifications** appear in the upper right below the agent controls, clear of the terminal prompt. An icon and headline identify the event. One supporting line fits a PR number, source or preview and the available actions. Agent messages use a cleaned title or the opening sentence. **Notification Center** (bell or `!`) keeps the full cleaned text for the last 50 entries. Filter by **All**, **Pull requests** or **Agents**, open a PR, remove entries, clear history or jump to **Settings → Notifications**. Updates open **What's new** with release highlights and a validated **Download on GitHub** link.
- **System notices** for auto exposure, invalid configuration, sign-in or offline status remain accessible above dialogs and Week. Everyday notifications leave the toolbar fixed. In packaged builds, unfocused notifications use the app icon, a short preview, per-PR or agent-session replacement tags and read-only **Open in Riposte** and **Open on GitHub** actions. Viewing or resolving a PR, dismissing a toast or clearing history dismisses the matching OS notification. Unbundled macOS development builds fall back to `osascript`. Demo mode never posts OS notifications.

Standard windows start at 1280 × 800. `--compact` starts at 960 × 680 with tighter spacing and a 3-row condensed history preview. `--wide` starts at 1728 × 1080. The interface uses system sans at 13–15 px with 21–24 px titles. JetBrains Mono carries PR numbers, commits, paths, metrics and terminal text.

Buttons, icon actions, links and pickers in the same row share a 32 px height. The Finish selector aligns by its outer edge. Primary and secondary buttons use the same frame and a solid fill that reaches each edge, including on hover.

## Appearance

Follow system appearance by default. Use the toolbar to switch or choose **Follow system theme** in Commands. The title uses the configured emoji preference. Reduced motion applies to GPUI controls. Neither the progress labels nor the terminal cursor needs an idle animation.

| Role | Light | Dark |
|---|---|---|
| Details / board / toolbar | `ffffff f6f7fa fbfbfc` | `1b1c21 15161a 1f2025` |
| Text / secondary / muted | `1a1d27 424854 555d6d` | `f2f3f7 d1d3df adb4c6` |
| Accent / selected / callout | `454bb6 e9ebff f4f5ff` | `b6baff 2a2d49 222436` |
| Ready / needs you / error | `0d694d 784c07 aa3036` | `76dbb3 ffd07a ff9c98` |
| Secondary button / hover | `e7e9f1 dfe2ec` | `343743 3b3e4b` |
| Button and terminal selection, background / text | `5154ca ffffff` | `aeb3ff 151736` |
| Terminal / cursor | `f7f8fb 454bb6` | `111217 b6baff` |

Amber in the dashboard signals **Needs you** only. The terminal keeps the standard ANSI ordering. [The palette](../crates/riposte-gui/src/style.rs) specifies all 16 normal and bright entries. Tests check 5:1 for normal text and ANSI foregrounds on their default surfaces and 4.5:1 on selected rows.

## Keyboard and decisions

The `Inbox` key context contains `Input` and `Terminal`. In the terminal, typing, Tab, Shift+Tab, Escape, Ctrl+C and Shift+Enter go to the agent. The application intercepts these navigation shortcuts first.

| Intent | macOS | Linux |
|---|---|---|
| Commands | ⌘K | Ctrl+K |
| Find | ⌘F | Ctrl+F |
| Previous / next queue on the board | ⌥↑ / ⌥↓ | Alt+↑ / Alt+↓ |
| Collapse / expand a group on the board | ⌥← / ⌥→ | Alt+← / Alt+→ |
| Settings / save changes | ⌘, / ⌘S | Ctrl+, / Ctrl+S |
| Back to board | ⌘B | Alt+B |
| Next Needs you | ⌘J | Alt+J |
| Focus / expand / hide terminal | ⌘L / ⌘E / ⌘T | Alt+L / Alt+E / Alt+T |
| Close / quit | ⌘W / ⌘Q | Alt+W / Alt+Q |

Ctrl+Shift also works in place of Alt for navigation on Linux. The command palette searches available actions for the current PR or week. Use the arrows and Enter to choose one. The board and dialogs honor [custom bindings](configuration.md#keys-custom-keybindings). Press `?` for the effective [dashboard shortcuts](design.md#default-keymap).

- In [Settings](configuration.md#make-it-change-it-check-it), use ⌘1–8 (Ctrl+1–8 on Linux) to switch sections (General, Notifications, Agents, Working hours, Teams, Shortcuts, Health, config.toml). Tab between fields. Use Space to toggle and left or right to cycle choices. Escape cancels.
- Move with `j` and `k` or the arrows. Cycle teams with Tab and Shift+Tab or jump with digits. Space focuses Details. Search with `/`, preview with arrows and apply with Enter. Escape backs out one level.
- Use `a`, `d` or `f` for Attack, Defend or Flèche with Ask first (hold). Uppercase opens the Auto confirmation. Use `M` on your own idle ready-to-merge PR to open the commit-pinned **Confirm merge** modal (with repository-allowed merge methods, inert `Enter`, stale freeze, fresh pre-flight verification, and a **Start Defend** fallback if GitHub refuses the merge). Enter on an idle PR starts the displayed workflow or opens its Auto confirmation, except on a ready-to-merge PR where Enter focuses Details read-only. An existing session takes priority. Use `p` to pick a provider and `t` to focus or attach.
- Enter opens a pending question. Use the displayed number, `r` for a reply or `l` to delegate. While editing, letters and digits only enter text. Enter sends a nonempty reply or note.
- Enter on a hold inspects Details. The title names the agent and the requested action, including the merge method and destination when applicable. **Review approval…**, **Review merge…** and **Review approval & merge…** open a separate confirmation. Press `g` to review the pinned commit, evidence, impact and proposed text. Scroll through the plan and press `y` or click the confirmation. Stale plans stay blocked. Use `n` to send a preset or custom note. The stop shortcut `x` and active-agent quit shortcut `q` also require confirmation.
- Press `!` (or click the toolbar Bell) to open the Notification Center. Auto warnings stay pinned until acknowledged. In Week, use left and right for dates, `r` for a new draft and `o` for the report.
