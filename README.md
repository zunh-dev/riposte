# 🤺 Riposte

**One inbox for your GitHub pull requests.** See which PRs need you, hand a review to a coding agent, and check the exact commit before giving the go-ahead. Work in a native desktop window or in your terminal, including from a phone through Rex.

[**Desktop**](#desktop-inbox) · [**Terminal**](#install) · [First run](#first-run) · [Phone](#on-a-phone) · [CLI](#cli) · [`v0.8.1`](https://github.com/zunh-dev/riposte/releases/tag/v0.8.1) [![CI on main](https://github.com/zunh-dev/riposte/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/zunh-dev/riposte/actions/workflows/ci.yml)

| Where you work | What you get | Try the demo |
|---|---|---|
| [Desktop Inbox](#desktop-inbox) (GUI) | A sidebar for teams and queues, PR details and an embedded terminal for each agent | Launch `Riposte.app` / `riposte-gui --demo` (or `mise run gui-dev -- --demo`) |
| [Terminal dashboard](#install) (TUI) | Keyboard navigation, agent tabs in Rex and a [phone layout](#on-a-phone) | `riposte --demo` after installing the CLI |

Both demos use sample PRs. Try `g` on **Mark months held** to inspect Claude’s plan, then `Esc` to go back. Live mode shares your settings, PR history and decisions on the same machine.

## Desktop Inbox

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/desktop-dark.png">
  <img src="docs/assets/desktop-light.png" width="1128" alt="Desktop Inbox with Needs you selected, Claude’s plan for web-app #95, checks, review history and its embedded terminal.">
</picture>

The Desktop Inbox is **standalone** — each desktop bundle embeds its own matching `riposte` CLI, interactive setup onboarding, Settings **Health** diagnostics (Doctor + Skills), and an opt-out 24-hour release check, so you do not need a separate CLI install.

Desktop release packages ship on [Riposte v0.8.1](https://github.com/zunh-dev/riposte/releases/tag/v0.8.1), verified in [checksums.txt](https://github.com/zunh-dev/riposte/releases/download/v0.8.1/checksums.txt):

- **macOS (Apple Silicon — `.dmg`):** Download [Riposte-darwin-arm64.dmg](https://github.com/zunh-dev/riposte/releases/download/v0.8.1/Riposte-darwin-arm64.dmg) and `checksums.txt`, verify with `shasum -a 256 -c --ignore-missing checksums.txt`, open the `.dmg`, and drag `Riposte.app` into `/Applications`. Because release builds are ad-hoc signed without an Apple Developer ID yet, clear macOS Gatekeeper quarantine once after copying (and once again after upgrading):

  ```sh
  xattr -cr /Applications/Riposte.app
  ```

  Try sample PRs offline with `/Applications/Riposte.app/Contents/MacOS/Riposte --demo`.

- **Linux portable (`.AppImage`, x86_64 & ARM64, glibc 2.39+):** Download [Riposte-linux-amd64.AppImage](https://github.com/zunh-dev/riposte/releases/download/v0.8.1/Riposte-linux-amd64.AppImage) or [Riposte-linux-arm64.AppImage](https://github.com/zunh-dev/riposte/releases/download/v0.8.1/Riposte-linux-arm64.AppImage) with `checksums.txt`, verify with `sha256sum -c --ignore-missing checksums.txt`, then run (pass `--demo` for sample PRs or `--appimage-extract-and-run` without FUSE):

  ```sh
  chmod +x Riposte-linux-*.AppImage
  ./Riposte-linux-*.AppImage
  ```

- **Linux Debian / Ubuntu (`.deb`, x86_64 & ARM64, glibc 2.39+):** Download [Riposte-linux-amd64.deb](https://github.com/zunh-dev/riposte/releases/download/v0.8.1/Riposte-linux-amd64.deb) or [Riposte-linux-arm64.deb](https://github.com/zunh-dev/riposte/releases/download/v0.8.1/Riposte-linux-arm64.deb) with `checksums.txt`, verify SHA-256, then install (registers the desktop launcher and `riposte-gui` without overwriting `/usr/bin/riposte`; remove anytime with `sudo apt remove riposte-desktop`):

  ```sh
  sudo apt install ./Riposte-linux-amd64.deb
  ```

- **Windows:** Native Windows desktop app is planned. Today, use the terminal dashboard and CLI via [WSL 2](#install) inside Windows Terminal.

<details>
<summary>Build or install the desktop app from source (macOS & Linux)</summary>

On **Apple Silicon macOS**, install [mise](https://mise.jdx.dev) and the Xcode command line tools, then run from a checkout you trust (`mise run gui-install` installs a release `~/Applications/Riposte.app` with its bundled CLI and needs no `xattr`):

```sh
mise trust
mise install
mise run gui-dev -- --demo
mise run gui-install
```

On **Linux (`x86_64` & `ARM64`)**, install the native Wayland/X11/Vulkan/FreeType/Fontconfig headers, fetch SHA-256-verified Zig `0.17.1` for `libghostty-vt`, and build both release binaries:

```sh
sudo apt-get install -y build-essential cmake curl pkg-config xz-utils \
  libfontconfig1-dev libfreetype-dev libvulkan-dev libwayland-dev \
  libx11-dev libx11-xcb-dev libxcb1-dev libxcb-xkb-dev \
  libxkbcommon-dev libxkbcommon-x11-dev
export ZIG="$(scripts/install-zig.sh)"
cargo build --release --locked --bin riposte
cargo build --manifest-path crates/riposte-gui/Cargo.toml --release --locked --bin riposte-gui
```

See [desktop build requirements](docs/gui-architecture.md#build-and-verification) for offline macOS builds (`GHOSTTY_RELEASE_DIR`).

</details>

Open Commands with `⌘K` (Linux `Ctrl+K`). Use `⌘B` (Linux `Alt+B`) to return from an agent’s terminal to the Inbox. Switching PRs keeps agents running. Quitting ends sessions started in the app. [Desktop guide](https://riposte.zunh.dev/docs/#desktop) · [All desktop shortcuts](docs/gui-design.md#keyboard-and-decisions)

## Install

**Terminal dashboard and CLI.** The `riposte` binary runs in a terminal on **macOS (Apple Silicon)**, **Linux (x86_64 and ARM64, glibc)**, and **Windows via WSL 2**.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/board-dark.png">
  <img src="docs/assets/board-light.png" width="1128" alt="Three PRs need you. Claude is waiting for a decision on web-app #95, Antigravity has a question, and a package update is ready.">
</picture>

*The terminal demo shows the same PRs. The screenshot shows the release label “With agent”, called **Delegated** in the current source.*

```sh
curl -fsSL https://raw.githubusercontent.com/zunh-dev/riposte/v0.8.1/scripts/install.sh | sh
```

The [installer](scripts/install.sh) selects your platform, checks the archive against the release’s SHA-256 checksum, and installs `riposte` in `~/.local/bin`. If your shell can’t find it, run `export PATH="$HOME/.local/bin:$PATH"`. To upgrade later, use the same method you installed with (re-run the latest release’s installer for `~/.local/bin`, or use `mise` below if you installed with `mise`), then run `riposte skills status` (and `riposte skills install` if bundled skills changed).

<details>
<summary>Windows (via WSL 2)</summary>

Run the Linux installer inside **WSL 2** with **Ubuntu 24.04 or 26.04 LTS** (`wsl --install -d Ubuntu-26.04`, glibc 2.39+; works on both x86_64 and ARM64 Windows laptops):

- **Use Windows Terminal** (the tabbed **Terminal** app), not the legacy Windows Console / standalone PowerShell window, which renders monochrome and drops emoji icons. If your shell does not expose `WT_SESSION` or `COLORTERM`, add `export COLORTERM=truecolor` to `~/.bashrc`.
- **Keep Git clones in Linux** (such as `~/dev/...`), not `/mnt/c/...`, for Git speed and Unix `0700`/`0600` file permissions.
- **Browser & reports (`o`):** pull request links and saved weekly reports open automatically in your Windows browser/viewer via `wslview` or Windows `explorer.exe` (while honoring an explicit `BROWSER` override). See the [WSL 2 manual guide](https://riposte.zunh.dev/docs/#windows-wsl).

</details>

<details>
<summary>Install and upgrade with mise</summary>

[mise](https://mise.jdx.dev) fetches the prebuilt release archive for macOS (Apple Silicon), Linux, or Windows (WSL 2) and verifies `checksums.txt`.

```sh
mise use -g github:zunh-dev/riposte@0.8.1
```

To upgrade later:

```sh
mise upgrade github:zunh-dev/riposte --bump
```

*(Pinning `@0.8.1` installs immediately even when `mise` has a `minimum_release_age` cooldown; `@latest` follows your cooldown setting.)*

</details>

<details>
<summary>Download and verify a binary by hand</summary>

Download `checksums.txt` and **one** archive from [Riposte v0.8.1](https://github.com/zunh-dev/riposte/releases/tag/v0.8.1) into an empty directory.

| Platform | Archive |
|---|---|
| macOS · Apple Silicon | `riposte-darwin-arm64.tar.gz` |
| Linux / WSL 2 · x86_64 | `riposte-linux-amd64.tar.gz` |
| Linux / WSL 2 · ARM64 | `riposte-linux-arm64.tar.gz` |

In that directory, run `shasum -a 256 -c --ignore-missing checksums.txt` on macOS or `sha256sum -c --ignore-missing checksums.txt` on Linux / WSL 2. Continue only if your archive says `OK`.

```sh
tar -xzf riposte-*.tar.gz
mkdir -p "$HOME/.local/bin"
install -m 755 riposte "$HOME/.local/bin/riposte"
```

</details>

<details>
<summary>Build from source with Cargo</summary>

Use Rust 1.100.0 or newer and a C compiler for bundled SQLite.

```sh
cargo install --git https://github.com/zunh-dev/riposte --tag v0.8.1 --locked riposte
```

</details>

## First run

For your own PRs, install Git and the [GitHub CLI](https://cli.github.com/). Sign in to GitHub.com with `gh auth login` if needed.

1. `riposte --demo` opens the sample terminal board. Press `?` for help, `Esc` to go back, and `q` to quit.
2. `riposte setup` previews your teams and local clones before saving. It also offers to install the bundled agent skills.
3. `riposte doctor` checks sign-in, folders, and installed agents and suggests fixes.
4. Run `riposte` for the terminal dashboard, or open the standalone [Desktop Inbox](#desktop-inbox) (which also runs `riposte setup` inside the app and includes Settings → **Health**).

Use `↑` and `↓` to move, `Tab` to change teams, `/` to find a PR, and `Space` for details. **Needs you** comes first, followed by **Delegated**, **Waiting**, and **Done today**.

Riposte alerts you when someone else’s PR appears on your board, an agent needs you, or a PR you wrote or reviewed merges. Routine pushes and comments update quietly.

## Work with an agent

**Claude Code** (`claude`), **Antigravity** (`agy`), **OpenAI Codex** (`codex`), and **Grok Build** (`grok`) support all three workflows. Each can watch for changes, ask questions, and wait for your go-ahead.

To start one, sign in to your agent CLI and make sure setup found the [local clone](docs/configuration.md#repo-local-clones) and installed the skills. Press `p` to pick an agent for the next launch.

| Key | Workflow | What the agent does |
|---|---|---|
| `a` | Attack | Reviews a teammate’s PR, posts findings, and checks the fixes. |
| `d` | Defend | Addresses feedback on your PR, resolves threads, and requests another review. |
| `f` | Flèche | Checks a bot’s dependency update and prepares to approve and merge it. |

On the desktop, choose **Ask first** (hold) or **Auto**, then click **Start**. For a bot update, choose **Flèche** or **Attack** first. Auto asks you to confirm the launch. The selector applies to this PR and workflow only.

In either interface, lowercase `a`, `d` and `f` tell the agent to ask before approving or merging. Uppercase `A`, `D` and `F` request Auto. When `Enter` starts a workflow, it follows the desktop selector or the terminal’s configured finish mode (default `hold`).

### Give the go-ahead

On a held PR, press `g` to inspect the commit, checks, reviews, and proposed action. Read to the end, then press `y` to confirm or `Esc` to cancel. **Enter never confirms.** To send the plan back with a note, press `n` on the board.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/go-ahead-dark.png">
    <img src="docs/assets/go-ahead-light.png" width="608" alt="Claude’s plan for acme/web-app#95 shows the full commit, review text, squash into main, and deployment impact above Confirm and Cancel.">
  </picture>
</p>

*A new commit or a change to checks or reviews blocks the old plan. Riposte checks GitHub again before it signals the agent.*

<details>
<summary>Answer a question while the agent keeps working</summary>

In either demo, select **Export history** and press `Enter`. Antigravity is testing the export and needs one decision. Should it include archived items?

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/question-dark.png">
    <img src="docs/assets/question-light.png" width="608" alt="Antigravity recommends leaving archives out to keep two integrations working. You can also include archives or add an opt-in flag.">
  </picture>
</p>

Choose a numbered option, press `r` to write a reply, or press `l` to let the agent decide.

</details>

**Riposte’s GitHub GraphQL queries are strictly read-only.** The sole direct GitHub write is an explicitly confirmed, commit-pinned merge for an idle, ready-to-merge PR you authored. Agents run with your permissions and can post reviews, push fixes, approve, or merge. Holds rely on the agent following instructions. Keep [branch protection](docs/security.md#residual-risks) in place.

## On a phone

In a narrow terminal, each PR gets a card. In [Rex](https://www.superlogical.com/rex) on a phone, tap the card to see details. **Go ahead** opens a separate confirmation. **Not yet** lets you send a preset note without typing.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/phone-list-dark.png">
    <img src="docs/assets/phone-list-light.png" width="368" alt="A 42-column board under Needs you (3) showing cards for web-app#95, api#121, and design-kit#64 with team counts, Find, Menu, and more controls.">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/phone-details-dark.png">
    <img src="docs/assets/phone-details-light.png" width="368" alt="Details for web-app #95 show three resolved threads and separate buttons for Go ahead, Not yet, Open agent, Open browser, and Stop session.">
  </picture>
</p>

*List and details at 42 columns. The keyboard still works when taps are unavailable.*

## Your week

Choose **Week** or press `w` to see eight weeks of merge times, review waits, and agent activity. The clock follows your [working hours and days off](docs/configuration.md#me-working-time). On a weekday schedule of 09:00–17:00, Friday at 16:00 to Monday at 10:00 counts as **two hours**.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/week-dark.png">
  <img src="docs/assets/week-light.png" width="1128" alt="Week 51 shows six merged PRs, nine reviews, a median 4.2 working hours to merge, two stuck PRs, and a Write report action.">
</picture>

*Six PRs merged this week. Two are stuck. One is waiting for Jonas to review and the other for checks to finish.*

Press `r` in Week or run `riposte week --report` to save a local Markdown draft with **Shipped**, **Reviewed**, **Stuck**, and **Next**. If you edit the file, the next run saves a separate copy.

Only **Claude Code** currently drafts prose. When you request a draft with Claude, Riposte passes the week’s facts to Claude in a sandbox with tools disabled (`--tools ""`). Riposte checks PR references, links, and numbers against those facts. With Antigravity, Codex, Grok Build, or an unavailable Claude, Riposte saves a facts-only report. It never publishes your draft.

## CLI

```sh
riposte list --demo --team WEB --json
riposte week --demo
```

<details>
<summary>Board, sessions, reports, and settings</summary>

| Command | What it does |
|---|---|
| `riposte list` | Print the board in dashboard order. Add `--known` for cached data, `--team WEB` to filter, or `--json` for scripts. |
| `riposte start attack acme/api#118 --agent codex` | Start a review or return to its existing session. Use `defend` for your PR or `fleche` for a bot update. |
| `riposte sessions` | List linked sessions. |
| `riposte go acme/api#118` | Focus or attach to a session. |
| `riposte stop acme/api#118` | Ask to stop the session. |
| `riposte week 2026-W51 --json` | Print one ISO week. Omit the week for the current one. |
| `riposte week --report` | Save a local report. Even `riposte week --demo --report` writes a real file. |
| `riposte config path` | Locate `config.toml`. Use `riposte config check` to validate it or `riposte config docs` for help. |
| `riposte skills status` | Check bundled skill versions. Run `riposte skills install` to install or update them. |
| `riposte alert needed` | Preview an alert. Other choices are `new` and `merged`. |

For `start`, use a PR slug or GitHub PR URL. The team’s finish setting applies unless you pass `--auto`. Agent names for `--agent` are `claude`, `antigravity` (the `agy` executable), `codex`, and `grok`. You can set defaults [by team or repository](docs/configuration.md).

The `/attack`, `/defend`, and `/fleche` skills use `state`, `watch`, `hold`, `ask`, `history`, and `done` to stay in sync with the board. The `/riposte` skill helps edit your configuration. See the [CLI reference](docs/architecture.md#cli-command-surface) or run `riposte --help`.

</details>

## Project

The terminal dashboard and CLI share one Rust binary. The desktop app builds separately. All three use a local SQLite database. There’s no background daemon or telemetry.

See the [roadmap](docs/roadmap.md) for remaining platform checks and the [desktop architecture](docs/gui-architecture.md) for session ownership and packaging.

[Configuration](docs/configuration.md) · [Keymap](docs/design.md#default-keymap) · [Architecture](docs/architecture.md) · [Security](docs/security.md) · [Contributing](CONTRIBUTING.md)

Licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
