# Desktop Inbox

The Inbox keeps the decision, the evidence and the agent together. Run `mise run gui-dev -- --demo` to explore it without accounts or a repository. The [build notes](gui-architecture.md) cover the native dependencies.

## Window and hierarchy

A 57 px toolbar holds the unfiltered attention counts, refresh status, command palette, appearance and Week. The board occupies 39% up to 580 px. The 52 px session strip stays visible while filtering or looking at Week. A session click reveals its PR even when that means clearing a filter.

- **Board** follows the [shared attention rules](design.md). Each open row pairs a fixed workflow label with ownership. **Defend** shows **You**, **Attack** names the author and **Flèche** shows **Bot**. Update bots also offer Attack in Details. Merged rows omit the launch label. Search includes the original author, team, repository, title, status, ownership and primary workflow. Try `mine`, `attack` or `fleche`. Overdue waits include a word as well as color. Done today starts at five rows.
- **Details** lead with the PR link, next agent, title and short commit. A decision sits above readiness and recent history. View all reveals the remaining events in the same scroll area.
- **Terminal** starts at 27% of the window height, or 24% below 730 px. Drag the divider to resize. Expand uses the details column and retains the board. A tinted header, cursor and shortcut badge indicate terminal focus. Switching PRs, collapsing the pane or opening Week parks the terminal. The agent keeps running.
- **Week** pairs eight weekly samples with team counts, agent shares and stuck PRs. Time medians use the configured work calendar. The final bar represents the selected week. Only an improving trend turns green. The report stays below the scrolling metrics.

Standard windows start at 1280 × 800. `--compact` starts at 960 × 680 with tighter spacing and a one-event history preview. `--wide` starts at 1728 × 1080. The interface uses system sans at 13–15 px with 21–24 px titles. JetBrains Mono carries PR numbers, commits, paths, metrics and terminal text.

## Appearance

Follow system appearance by default. Use the toolbar to switch or choose **Follow system theme** in Commands. The title uses the configured emoji preference. Reduced motion applies to GPUI controls. Neither the progress labels nor the terminal cursor needs an idle animation.

| Role | Light | Dark |
|---|---|---|
| Details / board / toolbar | `ffffff f6f7fa fbfbfc` | `1b1c21 15161a 1f2025` |
| Text / secondary / muted | `1a1d27 424854 555d6d` | `f2f3f7 d1d3df adb4c6` |
| Accent / selected / callout | `454bb6 e9ebff f4f5ff` | `b6baff 2a2d49 222436` |
| Ready / needs you / error | `0d694d 784c07 aa3036` | `76dbb3 ffd07a ff9c98` |
| Button and terminal selection, background / text | `5154ca ffffff` | `aeb3ff 151736` |
| Terminal / cursor | `f7f8fb 454bb6` | `111217 b6baff` |

Amber in the dashboard signals **Needs you** only. The terminal keeps the standard ANSI ordering. [The palette](../crates/riposte-gui/src/style.rs) specifies all 16 normal and bright entries. Tests check 5:1 for normal text and ANSI foregrounds on their default surfaces and 4.5:1 on selected rows.

## Keyboard and decisions

The `Inbox` key context contains `Input` and `Terminal`. In the terminal, typing, Tab, Shift+Tab, Escape, Ctrl+C and Shift+Enter go to the agent. The application intercepts these navigation shortcuts first.

| Intent | macOS | Linux |
|---|---|---|
| Commands | ⌘K | Ctrl+K |
| Find | ⌘F | Ctrl+F |
| Back to board | ⌘B | Alt+B |
| Next Needs you | ⌘J | Alt+J |
| Focus / expand / hide terminal | ⌘L / ⌘E / ⌘T | Alt+L / Alt+E / Alt+T |
| Close / quit | ⌘W / ⌘Q | Alt+W / Alt+Q |

Ctrl+Shift also works in place of Alt for navigation on Linux. The command palette searches available actions for the current PR or week. Use the arrows and Enter to choose one. The board and dialogs honor [custom bindings](configuration.md#keys-custom-keybindings). Press `?` for the effective [dashboard shortcuts](design.md#default-keymap).

- Move with `j` and `k` or the arrows. Cycle teams with Tab and Shift+Tab or jump with digits. Space focuses Details. Search with `/`, preview with arrows and apply with Enter. Escape backs out one level.
- Use `a`, `d` or `f` for Attack, Defend or Flèche with hold. Uppercase opens auto confirmation. Enter on an idle PR uses its configured finish. An existing session takes priority. Use `p` to pick a provider and `t` to focus or attach.
- Enter opens a pending question. Use the displayed number, `r` for a reply or `l` to delegate. While editing, letters and digits only enter text. Enter sends a nonempty reply or note.
- Enter on a hold inspects Details. Press `g` to review the pinned commit, evidence, impact and proposed text. Scroll through the plan and press `y` or click the confirmation. Stale plans stay blocked. Use `n` to send a preset or custom note. The stop shortcut `x` and active-agent quit shortcut `q` also require confirmation.
- Press `!` to inspect notices. Auto warnings stay pinned until acknowledged. In Week, use left and right for dates, `r` for a new draft and `o` for the report.
