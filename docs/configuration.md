# Configuration

The [desktop Inbox](gui-design.md), [terminal dashboard](design.md) and CLI share `~/.config/riposte/config.toml` (or `$XDG_CONFIG_HOME/riposte/config.toml` when set). Edit the [TOML](https://toml.io) in Desktop Settings or with a text editor.

## Make it, change it, check it

| You want to | Do this |
|---|---|
| Create the file | Run `riposte setup`. It inspects your recent PRs, local clones, installed agents, and Rex sessions, previews the file, and writes it after confirmation. |
| Add new repos or teams later | Run `riposte setup` again. It appends only missing entries without touching existing lines or comments. |
| Change a setting | Open **Settings** from the desktop gear or edit `config.toml` in any editor and save. A running dashboard reloads automatically within a second. |
| Validate it | Run `riposte config check`. It checks syntax, unknown keys, agent binaries, and local repository folders. |
| Let an agent update it | Ask your coding agent (for example, "add this repo to riposte" or "mark next week as days off") using the embedded `/riposte` skill. |
| Start fresh | Move the existing file aside and run `riposte setup`. |

Desktop Settings offers guided edits for notifications, appearance, refresh intervals, agents, watch timings, working hours, team keys, finish modes, common shortcuts, desktop and skill updates (**Updates**), and diagnostics (**Health**). The **config.toml** tab edits the entire draft. **Save changes** validates the file first. If another editor saved changes, copy your draft before reopening Settings. In demo mode, changes last only until you quit.

Symlinked dotfile setups are supported: `riposte setup` follows symlinks when appending.

### Updating with the `/riposte` skill

`riposte skills install` installs `/riposte` into your configured coding agents. The skill reads `riposte config docs` for your installed version, makes minimal comment-preserving edits, and runs `riposte config check`.

An agent may only enable `finish = "auto"` (or add a repository to an `auto` team) when you explicitly ask for that exact change. Whenever `finish = "auto"` becomes active while the dashboard is running, Riposte displays a persistent warning banner until you explicitly dismiss it.

## The smallest valid file

```toml
owners = ["acme"]
```

That alone shows your pull requests. Adding `[[team]]` creates team tabs; adding `[[repo]]` enables launching coding agents in local checkouts.

## A complete file

```toml
owners = ["acme"]
update_bots = ["acme-renovate"]

[agent]
default = "claude"         # claude | antigravity | codex | grok
report = "claude"          # optional separate agent for weekly reports

[me]
work_days = ["mon", "tue", "wed", "thu", "fri"]
work_hours = "09:00-17:00"
respond_within = "8h"      # working hours before a PR is marked overdue
days_off = ["2026-12-24", "2026-12-25"]

[[team]]
key = "WEB"                # issue key prefix in PR titles
repos = ["acme/web-app"]   # fallback for PRs without a known issue key
finish = "hold"            # ask before approving or merging
agent = "antigravity"      # optional team-level agent override

[[team]]
key = "API"
repos = ["acme/api"]
finish = "auto"            # allow agent to approve/merge automatically
agent = "codex"

[[repo]]
name = "acme/web-app"
folder = "~/code/web-app"

[[repo]]
name = "acme/api"
folder = "~/code/api"
rex_session = "backend"    # defaults to the repository name
agent = "grok"             # optional repo-level agent override
maintainer = true          # discover incoming PRs and allow maintainer landing

[alerts]
notify = true
sound = true
in_app = true
toast_duration = "8s"      # "3s"–"60s" or "stay"
agent_messages = "in_app"  # "off" | "in_app" | "all"
phone = false
quiet = "18:00-08:30"

[look]
emoji = true
motion = true
agent_tab_owner = true

[updates]
check = true

[refresh]
focused = "30s"
unfocused = "2m"

[watch]
poll = "1m"
settle = "1m"
max_settle = "3m"

[keys]
browser = "b"
```

## Settings reference

Only `owners` is required. Every other field has a sensible default.

### Top-level scope

| Setting | Default | Meaning |
|---|---|---|
| `owners` | *(required)* | GitHub organizations or users whose repositories are tracked. PRs elsewhere are ignored. |
| `update_bots` | `[]` | Additional GitHub logins treated as package update bots alongside Renovate and Dependabot. |

### `[agent]`: coding agents

Supported provider values are `"claude"`, `"antigravity"`, `"codex"`, and `"grok"`.

| Setting | Default | Meaning |
|---|---|---|
| `default` | `"claude"` | Default coding agent launched for `/attack`, `/defend`, and `/fleche`. |
| `report` | inherits `default` | Coding agent used in tool-free print mode when drafting the weekly report. |

Resolution precedence when launching a workflow on a PR: explicit CLI `--agent` flag or dashboard picker → `[[repo]].agent` → `[[team]].agent` → `[agent].default`.

### `[me]`: working time

Controls overdue thresholds and [weekly flow numbers](product.md#the-week).

| Setting | Default | Meaning |
|---|---|---|
| `work_days` | `["mon", "tue", "wed", "thu", "fri"]` | Working days (`mon` through `sun`). |
| `work_hours` | `"09:00-17:00"` | Two-digit 24-hour range within one calendar day. The weekly report reminder fires 3 hours before the end of your last working day. |
| `respond_within` | `"8h"` | Maximum working-time wait before a PR in **Needs you** is marked overdue (e.g., `"8h"`, `"90m"`, `"1h30m"`). |
| `days_off` | `[]` | ISO dates (`YYYY-MM-DD`) excluded from working-hours calculations. |

### `[[team]]`: header tabs

Teams appear in file order in the desktop sidebar and the terminal tabs. Keys `1`–`9` follow that order. The terminal hides the tabs when fewer than two teams are configured.

| Setting | Default | Meaning |
|---|---|---|
| `key` | *(required)* | Issue key prefix matched in PR titles (for example, `WEB` matches `WEB-311 Mark months`). |
| `repos` | `[]` | Repositories assigned to this team when the PR title has no recognized key. |
| `finish` | `"hold"` | Sets the terminal launch default and the initial desktop selection. **Ask first** (`"hold"`) pauses before approval or merge. **Auto** (`"auto"`) allows the agent to finish on its own. Changing the desktop selector for one launch leaves this setting unchanged. |
| `agent` | inherits `[agent].default` | Optional default coding agent for this team. |

### `[[repo]]`: local clones

Required only for repositories where you want Riposte to launch coding agent sessions. Pull requests from unmapped repositories still appear on the board; in Desktop Details you can link a discovered local clone with one click or pick a folder inline, or run `riposte setup` to discover clones under sibling directories of configured repositories and common developer folders.

| Setting | Default | Meaning |
|---|---|---|
| `name` | *(required)* | `owner/repo` slug (for example `"acme/web-app"`). |
| `folder` | *(required)* | Local path to the primary Git clone (starts with `/` or `~/`). |
| `rex_session` | repository name | Rex session name where agent tabs open (created if absent). |
| `agent` | inherits team / default | Optional coding agent override for this repository. |
| `maintainer` | `false` | Opt-in maintainer mode for open-source or inner-source repositories: discovers incoming PRs without a review request (`Needs triage`), enables maintainer landing in `/attack` and Direct Merge (`M`) once approved, and keeps external-contributor PRs clamped to `hold` by default. |

### `[alerts]`: interruptions

| Setting | Default | Meaning |
|---|---|---|
| `notify` | `true` | Enable OS alerts for the three interrupt events when Riposte is in the background. In Rex, `false` disables Rex alert notifications and sounds. |
| `sound` | `true` | Play a short sound with OS notifications on non-Rex terminals (in Rex, Rex's own sound settings govern). |
| `in_app` | `true` | Show floating toast popups in Desktop Inbox while Riposte is focused. Even when `false`, notifications still record in the Notification Center history and unread badge. |
| `toast_duration` | `"8s"` | How long non-pinned floating toasts remain visible before auto-hiding into the Notification Center (`3s`–`60s`, or `"stay"` to keep them until dismissed). |
| `agent_messages` | `"in_app"` | Where embedded agent terminal OSC notifications appear: `"off"` ignores them, `"in_app"` surfaces them in floating toasts and the Notification Center only, and `"all"` also posts read-only OS notifications while Riposte is unfocused outside quiet hours. |
| `phone` | `false` | Allow agent sessions to also send their own notifications while the dashboard is open. |
| `quiet` | none | Quiet window such as `"18:00-08:30"` (may cross midnight). Pending items summarize once quiet hours end. |

### `[look]`: appearance

| Setting | Default | Meaning |
|---|---|---|
| `emoji` | `true` | Set `false` to omit emojis while keeping all plain-English labels. |
| `motion` | `true` | Set `false` to disable transition highlights when PRs move between groups. |
| `agent_tab_owner` | `true` | Include the repository owner in new agent tab names. Set `false` for `/defend web-app#249` instead of `/defend acme/web-app#249`. |

### `[updates]`: desktop release checks

| Setting | Default | Meaning |
|---|---|---|
| `check` | `true` | Allow the desktop app to check GitHub Releases at most once every 24 hours (read-only via `gh`, sends no user or repo metadata). Set `false` to disable automatic checks; manual checking remains available in **Settings → Updates** and the **Riposte → Check for Updates…** menu item. |

### `[refresh]`: pull request refresh cadence

Controls steady-state read-only GitHub polling while respecting Riposte's shared hourly GraphQL budget and low-quota backoff.

| Setting | Default | Meaning |
|---|---|---|
| `focused` | `"30s"` | How often to refresh while the dashboard window is focused (`15s`–`10m`, e.g. `"20s"`, `"30s"`, `"1m"`). Open PRs with in-progress checks or unknown mergeability also rotate details on this cadence (minimum `30s`). |
| `unfocused` | `"2m"` | How often to refresh while the dashboard window is unfocused (`30s`–`30m`, must be at least `focused`; defaults to `max("2m", focused)` when omitted). |

### `[watch]`: agent watch reactivity

Controls `riposte watch` polling and burst settling while coding agents wait for pull request updates. Formal review decisions (`APPROVED`, `CHANGES_REQUESTED`, `DISMISSED`), merges, closes, user answers, and `--checks` completions always wake immediately without waiting for `settle`. While a desktop or terminal dashboard is open, `riposte watch` also detects fresher detailed dashboard snapshots within 2 seconds at zero extra GitHub GraphQL cost.

| Setting | Default | Meaning |
|---|---|---|
| `poll` | `"1m"` | Fallback read-only GitHub polling interval when no event stream or fresher dashboard snapshot is available (`15s`–`5m`, e.g. `"30s"`, `"1m"`). |
| `settle` | `"1m"` | Quiet wait after comment-only reviews, standalone comments, or commit pushes so rapid bursts coalesce (`0s`–`5m`; `"0s"` wakes immediately). |
| `max_settle` | `"3m"` | Maximum cumulative burst-settling wait before waking under continuous comments or pushes (`30s`–`15m`, must be at least `settle`; defaults to `max("3m", settle)` when omitted). |

### `[keys]`: custom keybindings

Both interfaces use the same board bindings. [Desktop shortcuts](gui-design.md#keyboard-and-decisions) also let you leave the embedded terminal and open Settings. Use the action names and defaults in the [keymap](design.md#default-keymap). Bind an action to a single character (case sensitive) or a named key (`enter`, `space`, `tab`, `backtab`, `up`, `down`, `left`, `right`, `pageup`, `pagedown`, `esc`). Each override replaces that action's defaults. For example, `browser = "b"` frees `o` on the board.

Reject duplicate bindings within a focus context, including collisions with retained defaults. A shared key across mutually exclusive contexts is valid. Reserve physical Enter for `main`, `send`, `apply_filter` and `write_report`. In particular, reject it for `go_ahead`, `merge`, `confirm`, `confirm_stop`, `start_auto` and `fleche_auto`.

Printable characters, including space, must always reach the text field. Require named non-printable keys for every action active in Editor or Search, including shared actions (`back`, `send`, `apply_filter`, `previous_result`, `next_result`, `page_up`, `page_down`). For example, reject `back = "z"` and `send = "space"`. Keep the last valid map on reload errors.

## Diagnostics and common fixes

Invalid settings never fall back silently. Riposte names the exact file, line number, and closest valid key:

```text
~/.config/riposte/config.toml has a mistake:
  line 8: unknown setting "me.respond_witin". Did you mean "respond_within"?
```

While the dashboard is running, saving an invalid edit preserves the last good configuration and shows the error banner until fixed.

| Symptom | Cause |
|---|---|
| No team tabs in header | Fewer than two `[[team]]` entries are configured |
| Expected PR is missing | Repository owner is not in `owners`, or you are not involved in the PR |
| PR appears only under `All` | PR title lacks a configured team key and its repo is not listed under any `[[team]].repos` |
| Starting an agent reports missing folder | Add a `[[repo]]` entry or run `riposte setup` |
| Everything shows overdue after time off | Add those dates to `[me].days_off` |
