# alerts-and-terminals Specification

## Purpose

Defines Riposte's three-reason pull request interruption engine, cross-window deduplication, DST-aware quiet hours, non-blocking terminal capability probing, single-channel notification and sound routing, Rex protocol integration, safe tab titles, validated browser launching, and `alert` / `palette` CLI commands.

## Requirements

### Requirement: Three exact interrupt reasons

Riposte MUST generate alerts ONLY for three conditions: (1) New — another person's open pull request appears in the user's list (never the user's own), (2) Person needed — a linked agent asks a question, holds for go-ahead, waits for terminal permission or sign-in, or is confirmed to have stopped unexpectedly, and (3) Merged — one of the user's or reviewed pull requests merges. CI failures, routine comments, pushes, unconfirmed agent inactivity, and waiting states MUST NOT produce alerts.

#### Scenario: Only the three interrupt reasons produce alerts

- **WHEN** Riposte evaluates a board containing a newly appeared teammate pull request, an agent hold, a merged pull request, a CI failure on the user's pull request, and a waiting pull request
- **THEN** Riposte produces alert events only for the teammate pull request, the agent hold, and the merged pull request
- **AND** the CI failure, waiting pull request, and the user's own newly opened pull request produce no alerts

#### Scenario: Unconfirmed agent inactivity and normal wakeups produce no stopped alert

- **WHEN** a linked agent returns from `watch` or goes silent for 15 minutes without a confirmed unexpected exit
- **THEN** Riposte emits no stopped alert

### Requirement: Stable cross-restart and multi-window alert deduplication

Each alert condition MUST derive a deterministic deduplication key scoped to the pull request and specific condition or revision so every condition fires at most once across restarts and across multiple concurrent Riposte windows. Resolved conditions that are no longer active MUST be eligible for cleanup while still-active conditions remain deduplicated.

#### Scenario: Each condition fires once across restarts and concurrent windows

- **WHEN** two Riposte windows observe the same newly appeared teammate pull request or agent hold revision, or a single window restarts while the condition remains active
- **THEN** the alert fires strictly once and subsequent evaluations suppress it until a new distinct condition or revision occurs

### Requirement: Focus suppression and DST-aware quiet hours

When focused, Riposte MUST mark active alert conditions seen without emitting an interruption. When unfocused inside a configured quiet window (including midnight-spanning ranges across DST transitions), new alerts MUST defer silently; once quiet hours end, Riposte MUST emit one coalesced summary containing only deferred conditions still relevant. Setting notify to false MUST suppress all interruptions.

#### Scenario: Quiet-hours triggers defer and coalesce to still-relevant items when quiet ends

- **WHEN** two alerts arrive unfocused during a midnight-spanning quiet window (`18:00-08:30`), one resolves before `08:30`, and quiet hours end at `08:30`
- **THEN** no interruption fires during quiet hours and exactly one coalesced summary fires at `08:30` containing only the remaining relevant item

#### Scenario: Focused dashboard suppresses interruption while marking conditions seen

- **WHEN** an alert condition arrives while the dashboard is focused
- **THEN** Riposte marks the condition seen without emitting a notification or sound, and unfocusing afterward does not retroactively fire it

### Requirement: Simultaneous alert coalescing

Multiple simultaneous alert conditions MUST coalesce into a single alert carrying a sanitized plain-English title, message, total count, affected pull request identifiers, and highest-priority reason ordered strictly as Person needed, then New, then Merged.

#### Scenario: Simultaneous triggers coalesce under highest priority reason

- **WHEN** a teammate pull request arrives simultaneously with an agent hold and a merged pull request while unfocused outside quiet hours
- **THEN** Riposte emits exactly one coalesced alert prioritized as Person needed covering all three affected pull requests

### Requirement: Safe dynamic terminal tab title

Riposte MUST format the terminal tab title strictly from the total unfiltered Needs you count and the emoji setting: `🤺 (N) Riposte` for positive `N` and `🤺 Riposte` for zero when emoji is enabled, or `(N) Riposte` and `Riposte` when emoji is disabled. Untrusted pull request titles or external strings MUST NEVER be interpolated into the terminal title.

#### Scenario: Tab title reflects unfiltered count and emoji setting without external text

- **WHEN** the board has 3 Needs you items (including hostile escape sequences in pull request titles) and emoji is toggled on or off
- **THEN** the terminal title is `🤺 (3) Riposte` with emoji enabled, `(3) Riposte` with emoji disabled, and `🤺 Riposte` or `Riposte` when the count is 0

### Requirement: Non-blocking terminal capability probing

Startup terminal probing MUST skip immediately when stdin or stdout is not a TTY or inside `tmux` or `screen`. On interactive TTYs, probing MUST restore original terminal attributes unconditionally on exit, send `OSC 11 ; ?`, `OSC 7501 ; ?`, and a `CSI c` sentinel, finish within 100 ms total, parse `rgb:R/G/B` across BEL/ST and 4-to-16-bit channels into dark or light luminance, respect `NO_COLOR`, and fall back safely to unknown background on timeout or parse error.

#### Scenario: OSC 11 and OSC 7501 responses parse across BEL, ST, and channel widths

- **WHEN** a terminal replies with 16-bit or 8-bit `OSC 11` RGB values terminated by BEL or ST alongside an `OSC 7501` status response and `CSI c`
- **THEN** Riposte parses exact 8-bit RGB channels, classifies dark versus light appearance, and detects `OSC 7501` support within 100 ms
- **AND** on non-TTY stdio, timeout, or malformed input, Riposte falls back safely to unknown appearance without hanging

### Requirement: Single-channel notification and sound routing

Riposte MUST deliver each alert and produce sound through strictly one channel in priority order: (1) `OSC 7501` status protocol with sanitized single-line UTF-8 RFC 4648 base64 payloads when supported (without also triggering OS audio), (2) OS native tools via argv-only execution (`osascript` + optional `afplay` on macOS; `notify-send` + optional synthesized audio on Linux) when not over SSH, and (3) terminal BEL (`\x07`) over SSH or headless hosts when notify and sound are both enabled.

#### Scenario: Rex OSC 7501 delivery never triggers duplicate OS sound

- **WHEN** an alert is dispatched inside a terminal supporting `OSC 7501` with notify and sound enabled
- **THEN** Riposte emits a single sanitized base64 `OSC 7501` sequence and invokes no OS notification or audio subprocess

#### Scenario: Non-Rex macOS and SSH hosts route to their exact single fallback channel

- **WHEN** an alert is dispatched outside Rex on a local macOS terminal versus over an SSH session
- **THEN** local macOS invokes `osascript` with argv parameters (never interpolating text into script source) and optional `afplay`, while SSH emits only terminal BEL when sound is enabled

### Requirement: Signed Program Resume Protocol emission

When `OSC7577_TOKEN` is present and non-empty, Riposte MUST emit `OSC 7577` containing pid, timestamp, base64-encoded argv, optional base64 cwd, and a SHA-256 MAC over `<body_before_:mac=>:<token>`, emit `clear=1` on clean exit, and never log or expose the token. When `OSC7577_TOKEN` is absent, Riposte MUST skip `OSC 7577` silently.

#### Scenario: Signed OSC 7577 resume emits only with token and clears on exit

- **WHEN** `OSC7577_TOKEN` is set in the environment during a Riposte session
- **THEN** Riposte emits a validly signed `OSC 7577` sequence without printing the token itself and emits `clear=1` on clean exit
- **AND** when `OSC7577_TOKEN` is absent, Riposte emits no `OSC 7577` sequence

### Requirement: Validated pull request browser launching

Browser opening MUST accept only a validated pull request identifier and build URLs exclusively as `https://github.com/<owner>/<repo>/pull/<number>`. Inside Rex, Riposte MUST try `rex open <url>` first, then fall back to `open <url>` on macOS, `xdg-open <url>` on standard Linux, or on Linux under WSL 2: `xdg-open` when `BROWSER` is set, else `wslview`, else Windows `explorer.exe` (accepting exit status 0 or 1), falling back to `xdg-open`.

#### Scenario: Browser launch tries Rex open first and falls back to OS launcher

- **WHEN** Riposte opens `acme/web-app#95` inside Rex and `rex open` fails (or outside Rex)
- **THEN** Riposte passes exclusively `https://github.com/acme/web-app/pull/95` via argv to `rex open` and falls back cleanly to `open` or `xdg-open`

#### Scenario: WSL 2 browser launch opens the canonical URL via Windows host without shell wrapper

- **WHEN** Riposte opens `acme/web-app#95` on Linux under WSL 2 (`WSL_DISTRO_NAME` or `WSL_INTEROP` set) without `BROWSER` or `wslview`
- **THEN** Riposte invokes Windows `explorer.exe` via argv with exclusively `https://github.com/acme/web-app/pull/95` and treats exit status `0` or `1` as success

#### Scenario: WSL 2 browser launch honors explicit BROWSER or wslview before explorer.exe

- **WHEN** Riposte opens `acme/web-app#95` on Linux under WSL 2 with `BROWSER` set alongside `xdg-open`, or with `wslview` on `PATH`
- **THEN** Riposte tries `xdg-open` (when `BROWSER` is set) or `wslview` first, and falls back cleanly to Windows `explorer.exe` if the preferred launcher fails

### Requirement: Alert preview CLI

`riposte alert [needed|new|merged]` MUST dispatch a single-channel preview alert (defaulting to `needed`) through the terminal host while respecting configured notify, sound, and quiet-hours settings, printing sanitized plain-English feedback describing the channel used or suppression reason and exiting with code 0.

#### Scenario: Alert preview respects configured channel and quiet-hours suppression

- **WHEN** a user runs `riposte alert needed`, `riposte alert new`, or `riposte alert merged`
- **THEN** Riposte routes the single-channel alert respecting notify, sound, and quiet settings and exits with code 0

### Requirement: Rex command palette CLI

`riposte palette list [--json] [--demo]` MUST print active pull requests in board order as sanitized single-line tab-delimited rows (`<slug>\t<group>\t<title>\t<status>`, stripping tabs from field values) or JSON. `riposte palette choose <pr> [--demo]` MUST validate `<pr>` (exit code 2 on invalid input), focus an active linked session if present, or open the validated GitHub URL otherwise.

#### Scenario: Palette list sanitizes fields and palette choose routes session or browser

- **WHEN** a user runs `riposte palette list --demo` or `riposte palette choose acme/web-app#95`
- **THEN** `palette list` outputs sanitized tab-delimited rows in board order without raw escape sequences or embedded tabs
- **AND** `palette choose` focuses an active session when linked, opens the canonical GitHub PR URL when no session is linked, and exits 2 for malformed pull request arguments
