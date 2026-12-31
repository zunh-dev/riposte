# Tech spec

How Riposte is architected in Rust, how it enforces strict purity and security boundaries at compile time, how it integrates cleanly across four coding agents, what Rust-specific engineering challenges it must solve, and how it supports the native desktop client. Product goals live in [`docs/product.md`](product.md), visual design in [Terminal design](design.md) and [Desktop Inbox](gui-design.md), configuration in [`docs/configuration.md`](configuration.md), and threat analysis in [`docs/security.md`](security.md).

## Architectural overview

The CLI and terminal dashboard share a binary. The desktop client builds separately.

1. **Interactive terminal dashboard** (`riposte`, `riposte --demo`) for you.
2. **Read-only workflow CLI** (`state`, `watch`, `hold`, `ask`, `history`, `done`, `config`) invoked by your coding agents running `/attack`, `/defend`, `/fleche`, and `/riposte`.
3. **Desktop Inbox** (`riposte-gui`, `riposte-gui --demo`) for native PR decisions and embedded terminals.

All three share the pure domain rules and local SQLite database in WAL mode. External agent sessions can outlive a dashboard. Closing the desktop client ends its embedded processes.

```mermaid
flowchart LR
  you([You]) --> tui["riposte-tui (Ratatui + Crossterm)"]
  you --> gui["riposte-gui (GPUI + Ghostty)"] --> backend
  agents(["Coding agents<br>Claude · Antigravity · Codex · Grok"]) --> cli["riposte CLI (clap)"]

  tui --> backend["riposte-app::backend (UiBackend actor)"]
  cli --> app["riposte-app (Flows & Edges)"]
  backend --> app

  app --> core["riposte-core (Pure Rust rules, zero I/O)"]
  app --> db[(SQLite WAL actor)]
  app -->|read-only GraphQL + confirmed direct merge| gh["GitHub via gh CLI"]
  app -->|tabs, status, resume, alerts| host["Rex or OS host"]
  host --> agents
```

## Cargo workspace and crate boundaries

A four-crate Cargo workspace enforces architectural layering **at compile time** through the crate DAG — boundary erosion fails compilation instead of relying on discipline alone.

| Crate / Path | Layer | Dependency rule | Responsibility |
|---|---|---|---|
| `crates/riposte-core` | Rules (pure) | `std` + pure data/math crates only (`serde`, `thiserror`, `jiff`, `unicode-width`, `unicode-segmentation`). Zero I/O, zero async, zero wall-clock, zero UI. | Pull request state, blockers, news, rounds, attention grouping, alert deduplication/quiet rules, working-hours metrics & trends, external text sanitization (`clean`), validated `PrKey`. |
| `crates/riposte-app` | Flows & Edges | `riposte-core` + `tokio`, `rusqlite`, `toml`/`toml_edit`, `directories`, `tracing`. Zero UI crates. | Frontend-agnostic `UiBackend` actor boundary, TOML config loader & validator, SQLite WAL actor & migrations, strictly read-only GitHub GraphQL client, isolated commit-pinned direct merge executor (`merge`), multi-agent `AgentAdapter` implementations, Rex & OS host integration, single sanctioned subprocess runner (`program`), embedded skills, `DemoBackend`, and workflows (`gather`, `follow`, `hold`, `question`, `session`, `setup`, `doctor`, `weekly`). |
| `crates/riposte-tui` | Face (TUI) | `riposte-core`, `riposte-app` (via `UiBackend`), `ratatui`, `crossterm`. | RAII terminal lifecycle, panic safety, child-attach suspend/resume, accessible palettes, responsive views (110+ / 70–109 / 38–69 / phone / week), unified key/mouse/tap action dispatch. |
| `crates/riposte` | Main binary | `riposte-core`, `riposte-app`, `riposte-tui`, `clap`. | CLI parsing, deterministic exit codes, wiring live or demo backends into TUI and subcommands. |
| `skills/` | Embedded content | None | Markdown workflow skills (`/attack`, `/defend`, `/fleche`, `/riposte`) embedded into `riposte-app` via `include_str!`. |
| `crates/riposte-gui` *(isolated)* | Face (GUI) | Excluded from root workspace (`exclude = ["crates/riposte-gui"]`) with its own `Cargo.toml`/`Cargo.lock`/`deny.toml`; depends on `riposte-core`, `riposte-app` (via `UiBackend`), and `gpui-cn` (`libghostty-vt`). | Native desktop GUI designed and built directly in `#21` (see [Desktop client boundary](#desktop-client-boundary)). |

### Workspace-enforced safety invariants

1. **`unsafe_code = "forbid"`** across all crates.
2. **`unwrap_used = "deny"`, `expect_used = "deny"`, `panic = "deny"`, `unimplemented = "deny"`, `dbg_macro = "deny"`, `print_stdout = "deny"`, `print_stderr = "deny"`, `exit = "deny"`** in production code (tests allow `expect` via `clippy.toml`). CLI commands write through `&mut dyn std::io::Write` so output is directly unit-testable.
3. **Single subprocess boundary:** `clippy.toml` forbids `std::process::Command` and `tokio::process::Command` workspace-wide via `disallowed-types`. Only `riposte-app::program` opts in with `#[expect(clippy::disallowed_types)]`, guaranteeing argv-only invocation (never `sh -c`), `kill_on_drop(true)` for streams, and explicit timeouts.
4. **Explicit time injection:** Pure rules in `riposte-core` take `jiff::Zoned` / `jiff::Timestamp` as arguments; async flows in `riposte-app` inject a `Clock` trait so hours of simulated time execute in milliseconds.

## Core trait boundaries

Each external side effect sits behind a small, focused trait in `riposte-app` so flows and screens stay testable without GitHub, a terminal, or live agent CLIs:

| Trait | Role | Implementations |
|---|---|---|
| `UiBackend` | Frontend boundary: `subscribe() -> watch::Receiver<DashboardSnapshot>` + `dispatch(UserAction) -> Result<ActionOutcome>` + `attach_handoff()` | `LiveBackend` (actor-backed), `DemoBackend` (deterministic invented data) |
| `AgentAdapter` | Provider-specific launch, session inspection, attach/stop, tool-free report print mode, and skill install paths | `ClaudeAdapter`, `AntigravityAdapter`, `CodexAdapter`, `GrokAdapter` |
| `GitHubReader` | Read-only overview query, batched/per-PR detail query, history backfill query, and optional event-stream hook (when a verified extension is present) | `GhCliReader` (guarded by `ReadOnlyQuery`), `FixtureReader` (tests) |
| `StoreHandle` | Async handle communicating with the dedicated single-threaded SQLite WAL worker over `mpsc` + `oneshot` | `SqliteStore` (real temp files in tests too) |
| `TerminalHost` | Rex tab creation/focus/status (`OSC 7501`), resume (`OSC 7577`), `session.select`, `rex open`, OS notifications & audio, browser/editor opening | `RexHost`, `StandardTerminalHost`, `NoopHost` (tests) |
| `TerminalProbe` | Startup capability probe (`OSC 11` background luminance, `OSC 7501` query with `CSI c` sentinel, `REX_BLOCK` / `OSC7577_TOKEN` detection) with hard <= 100 ms deadline | `TtyProbe`, `StubProbe` (tests) |
| `Clock` | Wall-clock and monotonic time source | `SystemClock`, `FakeClock` (tests + `tokio::time::pause()`) |

### Dashboard snapshot and decision identity

The [view data inventory](design.md#backend-handoff) is the field checklist for live and demo snapshots. For #4 and #7, persist an opaque identity and revision for each question and hold. Keep the two parts of a combined plan distinct (exact proposed review and merge plan) and preserve line boundaries in cleaned text. Carry the readiness evidence for that head. In a short transaction, compare the targeted record, revision, session and open state before accepting a decision. A replacement, even at the same SHA, invalidates the old decision. The [final read-only check](#go-ahead-hold-flow) still applies.

For #7 and #13, verify holds in the backend. A cached snapshot or an in-flight read started before the hold cannot establish that the hold is current or superseded. Report `cache_lag` until the [automatic refresh](#two-step-read-only-github-refresh) triggered by the SQLite change reads fresh evidence for that revision. Discard out-of-order results. Report `offline` on lost connectivity and `missing_evidence` for incomplete readiness data. A fresh mismatched head or changed plan, checks or reviews makes the revision permanently `superseded`. Only a matching head and complete, unchanged readiness evidence yield `verified`. Recheck eligibility on dispatch.

For #3, identify each newly exposed auto scope on reload and tie acknowledgement to that change. For #9, expose the provider resolution order and each adapter's readiness and remedy independently of the active session. For #13, publish one coherent snapshot per update. Dispatch targets stable identities, never a row index. Renderers own scrolling, focus, layout generations and pointer timing. No terminal types cross this boundary.

## CLI command surface

| Command | Caller | Purpose |
|---|---|---|
| `riposte [--demo]` | You | Opens the TUI dashboard (or deterministic demo mode) |
| `riposte list [--json] [--team WEB] [--known] [--demo]` | You / scripts | Prints the board as plain sentences or structured JSON |
| `riposte start <attack\|defend\|fleche> <pr> [--auto] [--agent <provider>]` | You / scripts | Launches a coding agent session using resolved or explicit provider |
| `riposte sessions` | You | Lists active agent sessions linked to PRs |
| `riposte go <pr>` / `riposte stop <pr>` | You / scripts | Focuses/attaches to the PR's session, or stops it after confirmation |
| `riposte week [YYYY-WNN]` | You | Prints weekly numbers or drafts the fact-checked weekly report |
| `riposte setup` / `riposte doctor` | You | Proposes initial configuration / verifies prerequisites, agents, and skills |
| `riposte skills install\|status [--agent <provider>]` | You | Installs or verifies embedded skills across configured agent directories |
| `riposte config docs\|path\|check` | You / `/riposte` | Prints embedded config docs, resolves path, or validates TOML |
| `riposte state <pr> --role <author\|reviewer\|lander> [--all]` | Skills | Prints outstanding items and marks them seen for that role |
| `riposte watch <pr> --role … [--checks] [--max-hours N]` | Skills | Blocks until settled news or user answer arrives, then prints it |
| `riposte history <pr>` | Skills | Prints condensed local-time PR timeline for completion reports |
| `riposte hold <pr> --role … --head <sha> --text-file <path>` | Skills | Registers commit-pinned hold and blocks until `GO`, `NOT YET`, `STALE`, or `GONE` |
| `riposte ask <pr> --role … --text-file <path>` | Skills | Records question + 2–4 options and exits immediately (`--settled <id>` closes it) |
| `riposte done <pr>` | Skills | Marks workflow complete and clears watch/seen state |
| `riposte alert [needed\|new\|merged]` | You | Previews notification and sound routing |
| `riposte palette list\|choose <pr>` | Rex | Backs Rex command palette integration |

**Exit codes:** `0` ok, `1` error, `2` invalid CLI usage, `3` GitHub sign-in required (`gh auth login`), `130` interrupted (`SIGINT`).

## Multi-agent adapter architecture

Riposte supports **Claude Code** (`claude`), **Antigravity** (`agy`), **OpenAI Codex** (`codex`), and **Grok Build** (`grok`) through a tiered integration model so no provider becomes a second-class citizen.

### Tiered capability design

- **Tier 1 — Universal CLI & SQLite protocol (identical across all 4 agents):** Every agent runs inside a Rex tab or standard terminal and calls `riposte state`, `watch`, `hold`, `ask`, `history`, and `done`. Those commands record the provider, session ID (when available in env), Rex block ID (`REX_BLOCK`), and a 30 s process heartbeat into SQLite. Consequently, hand-started sessions, questions, commit-pinned holds, and stopped-session detection work identically across all four agents.
- **Tier 2 — Provider-specific lifecycle & status:** Each `AgentAdapter` declares explicit capability flags (`has_native_status_json`, `has_native_background`, `supports_session_id_flag`, `supports_print_report`). Where a provider offers structured live status (`claude agents --json`) or native background attach/stop (`claude --bg`/`attach`/`stop`, or `grok persist` when `tmux` is on `PATH`), Riposte uses it; otherwise Riposte falls back seamlessly to Rex tab lifecycle + 30 s SQLite heartbeats without degrading the user's core workflow.
- **Tier 3 — Sandboxed tool-free print mode (weekly report writer):** Each adapter declares `supports_print_report` **only** when the provider exposes a verified hard tool-disable flag so prompt-injected PR text can never execute tools (preserving [`docs/security.md`](security.md)). Today only Claude Code (`--tools ""`) satisfies this invariant (`supports_print_report = true`); `agy`, `codex`, and `grok` set `supports_print_report = false` and fall back to deterministic facts-only output until verified tool-free execution exists.

### Provider capability matrix

Verified in spike `#8` against `claude 2.1.353`, `agy 1.6.1`, `codex-cli 0.179.0`, and `grok 2.0.25`:

| Provider | Binary | Interactive launch (Rex / terminal) | Non-Rex background / resume | Live status source | Tool-free print mode (weekly report, empty temp cwd) | Skill target path(s) |
|---|---|---|---|---|---|---|
| **Claude Code** | `claude` | `claude --name <label> --session-id <uuid> <prompt>` | `claude --bg --name <label> --session-id <uuid> <prompt>`, `claude attach <id>`, `claude stop <id>`, `claude --resume <id>` | `claude agents --json --all` (`--cwd`) + Riposte heartbeat fallback | `supports_print_report = true`: `claude --print --safe-mode --tools "" --disable-slash-commands --strict-mcp-config --no-session-persistence --permission-prompts none --output-format text <prompt>` *(avoid `--bare`: it skips OAuth/keychain auth)* | `~/.claude/skills/<name>/SKILL.md` |
| **Antigravity** | `agy` | `agy --prompt-interactive=<prompt>` | Rex tab or `agy --conversation <id>` *(no native `--bg`/`attach`/`stop`)* | Riposte 30 s heartbeat + Rex tab/`OSC 7501` status *(no CLI JSON status; `agy agentview` is interactive TUI, `agy conversations list` is text-only)* | `supports_print_report = false`: deterministic facts-only fallback *(no `--tools ""` flag; `--print=<prompt>` authenticated isolation unverified)* | `~/.gemini/config/skills/<name>/SKILL.md` *(global primary)* + `~/.agents/skills/<name>/SKILL.md` *(cross-tool fallback)* |
| **OpenAI Codex** | `codex` | `codex -C <dir> <prompt>` | Rex tab or `codex resume <id>` *(no native `--bg`/`attach`/`stop`)* | Riposte 30 s heartbeat + Rex tab/`OSC 7501` status *(`codex agents` is interactive TUI; `codex app-server` is experimental RPC)* | `supports_print_report = false`: deterministic facts-only fallback *(no `--tools ""`; `codex exec -s read-only` retains read-only tools even with `--disable apps`)* | `~/.codex/skills/<name>/SKILL.md` *(primary `$CODEX_HOME/skills`)* + `~/.agents/skills/<name>/SKILL.md` |
| **Grok Build** | `grok` | `grok --session-id <uuid> --cwd <dir> <prompt>` | `grok persist list\|attach\|stop` *(capability-gated: requires `tmux` on `PATH`)*; fallback: Rex tab or `grok --resume <id>` | Riposte 30 s heartbeat + Rex tab/`OSC 7501` status *(`grok sessions list` is text-only; `grok persist list` fails without `tmux`; `grok whoami --format json` & `grok inspect --json` used for doctor checks)* | `supports_print_report = false`: deterministic facts-only fallback *(`--tools ""` / `--tools none` warn and leave all 12 tools enabled; denylisting a subset is not tool-free)* | `~/.agents/skills/<name>/SKILL.md` *(verified active cross-tool path)* + `~/.grok/skills/<name>/SKILL.md` |

### Agent state resolution rules

Intentionally ended or replaced sessions are excluded. For open PRs, linked sessions resolve in strict precedence order separating workflow phase, human decisions, and live process evidence:

| Observed signal | Dashboard group & status |
|---|---|
| Confirmed unexpected exit (explicit terminal native status or two consecutive complete Rex block inventories >= 30 s apart with block absent and no intervening heartbeat or live native process) | 🔔 **Needs you:** `<Agent> stopped` (Details shows resume or restart recovery sentence; releases active reservation) |
| Native status reports permission / login prompt | 🔔 **Needs you:** `<Agent> asks for permission` / `<Agent> needs sign-in` |
| Open `riposte ask` row in SQLite | 🔔 **Needs you:** `<Agent> asks — <question>` (even while agent continues other work) |
| Active `riposte hold` row with fresh heartbeat (< 90 s old) | 🔔 **Needs you:** `<Agent> asks to merge` / `approve` / `approve and merge` |
| Active `riposte watch` heartbeat (< 90 s old) | 🤖 **Delegated:** underlying PR blocker status + right-aligned `<Agent> watching` |
| Recent active work evidence (< 15 m old, including atomic return to `Working` after `watch`/`hold` returns normally) | 🤖 **Delegated:** underlying PR blocker status + right-aligned `<Agent> <verb>` (`reviewing`, `rechecking`, `fixing`, `working`) |
| Expired wait (>= 90 s) or silent inactivity (>= 15 m) without confirmed exit | Ordinary PR classification annotated with `· <Agent> activity unknown` (retains active reservation; never emits a stopped alert) |

## Core runtime flows

### Two-step read-only GitHub refresh

Fetching full PR threads for every PR on every tick exhausts GitHub's shared 5,000-point hourly GraphQL limit. Riposte therefore refreshes in two stages (verified in spike `#1` via live read-only `gh api graphql` `rateLimit` measurements on `gh 2.100.0`):

1. **Overview query (1–3 points):** A 4-bucket aliased `search(..., type: ISSUE, first: 50)` query (authored, review-requested, reviewed, and bot PRs) with metadata and connection `totalCount` fields only (no comment bodies) costs **1 point** (`nodeCount = 200`), or **2 points** (`nodeCount = 400`) when including `commits(last: 1) { statusCheckRollup { state } }`. When `[[repo]].maintainer = true` is configured alongside non-maintainer repos, an opt-in 5th `maintainerPrs` bucket discovers incoming open PRs on those repositories (**3 points**, `nodeCount = 500`, deduplicated from `botPrs`, or **2 points** when all configured repos are maintainer repos and `botPrs` is omitted).
2. **Incremental detail query (1 point single, 2 points per 4-PR batch):** Runs only for PRs whose overview fingerprint changed, plus up to **4 stale PRs** last detailed >= 5 minutes ago (catching resolved review threads and delayed mergeability calculations). Fetching `headRefOid`, `mergeable`, `mergeStateStatus`, `isDraft`, `baseRefName`, `defaultBranchRef`, `commits(last: 1)` with `contexts(first: 50)` + `isRequired`, `reviews(last: 30)`, `reviewRequests(first: 20)`, `reviewThreads(first: 50)` (resolution state + opening-comment `author { __typename login }` only, no comment bodies), and `timelineItems(last: 50)` costs **1 point** (`nodeCount = 251`) per PR, or **2 points** (`nodeCount = 1,004`) when batching 4 PRs across repositories via aliased `repository { pullRequest(...) }` fields in one request.

- **Cadence & baseline budget estimate:** Default `30 s` while focused (`[refresh].focused`), `2 m` unfocused (`[refresh].unfocused`), plus immediate refreshes on `r`, focus gain, or a SQLite state change from a linked session. Under a quiet steady-state baseline (no changed-PR churn, zero extra immediate refreshes, and zero concurrent watchers), estimated usage is **180–300 points/hour** batched focused, or **60–120 points/hour** unfocused.
- **Event stream fallback & SQLite piggybacking (`riposte watch`):** Built-in `gh event listen` does **not** exist in `gh 2.100.0` (`unknown command "event" for "gh"`). While a desktop or terminal dashboard is running, `riposte watch` piggybacks on fresher detailed snapshots written into shared SQLite on its 2 s local check (**0 extra GraphQL points** per watcher) and advances its next fallback poll accordingly. Standalone or as a safety net, `riposte watch` defaults to **`60 s` read-only GraphQL polling** (`[watch].poll`, `60 points/hr` per standalone watched PR), waking immediately on formal review decisions (`APPROVED`, `CHANGES_REQUESTED`, `DISMISSED`), merges, closes, answers, and `--checks` completions, while settling comments/pushes over `[watch].settle` (default `60 s`) capped by `[watch].max_settle` (default `3 m`). An optional event stream activates only if a verified `gh` extension or future subcommand is detected at runtime.
- **Budget guard (500 points/hour soft cap with atomic reservation):** A shared rolling 60-minute spend ledger in SQLite (`BEGIN IMMEDIATE`) atomically reserves the worst-case estimated cost of each query (2 points for a 4-bucket overview or 4-PR batch, 3 points when both `botPrs` and `maintainerPrs` overview buckets run, 1 point for single-PR detail) **before** spawning `gh`, then reconciles to the reported `rateLimit.cost` on completion so concurrent dashboard and `riposte watch` processes cannot race past the ceiling. Immediate refreshes coalesce with a 5 s minimum cooldown; once reserved + spent points reach **400 points/hour**, stale re-reads pause to keep headroom for `riposte watch` and changed-PR details; non-essential overview and detail refreshes defer whenever reserving their worst-case cost would exceed **500 points/hour**. Explicit hold-verification reads are the sole exception so commit-pinned safety never stalls (they still record into the ledger, making 500 points/hour a soft ceiling under active hold bursts). Independently, below 500 remaining GitHub quota points cadence backs off and surfaces throttling, and below 1,000 remaining points historical week backfill defers to protect the live dashboard.
- **Read-only guard:** `ReadOnlyQuery` scans every GraphQL document outside comments and string literals, rejecting any `mutation` or `subscription` operation before calling `gh api graphql`.

### Go-ahead hold flow

```mermaid
sequenceDiagram
  participant A as Coding agent<br>(Claude / Agy / Codex / Grok)
  participant H as riposte hold
  participant DB as SQLite WAL
  participant T as Dashboard (TUI / GUI)
  participant G as GitHub (read-only)

  A->>H: riposte hold <pr> --head 3f9c2ab --text-file plan.txt
  H->>DB: INSERT hold (head=3f9c2ab, heartbeat)
  T->>DB: PRAGMA data_version poll (<= 500 ms)
  T->>T: User presses g, verifies commit & impact, confirms
  T->>DB: Conditional GO for the displayed open hold, revision, session and full head
  H->>DB: Poll decision (<= 2 s)
  H->>G: Re-verify head == 3f9c2ab and still ready
  alt Still matches and ready
    H->>A: stdout: GO 3f9c2ab
    A->>G: Approve / merge with --match-head-commit 3f9c2ab
  else PR changed or pushed
    H->>A: stdout: STALE + updated state
  end
```

### Interactive attach handoff (non-Rex terminals)

When focusing a background session outside Rex (e.g., `claude attach`, `codex resume`, `grok persist attach`), the TUI must cleanly surrender `/dev/tty` and reclaim it afterward:

```mermaid
sequenceDiagram
  participant T as riposte-tui
  participant E as EventStream
  participant P as riposte-app::program
  participant C as Agent CLI child

  T->>E: Drop EventStream (releases stdin reader)
  T->>T: Disable mouse capture, leave alt screen, disable raw mode
  T->>P: Spawn interactive child inheriting stdio
  P->>C: Run until user detaches / exits
  C-->>P: Exit status
  T->>T: Re-enable raw mode, enter alt screen, enable mouse capture
  T->>T: terminal.clear() + immediate backend refresh
  T->>E: Recreate EventStream
```

### Cross-process SQLite WAL storage

All processes share `$XDG_DATA_HOME/riposte/riposte.db` (default `~/.local/share/riposte/riposte.db`) configured with:

- `PRAGMA journal_mode = WAL;`
- `PRAGMA busy_timeout = 5000;`
- `PRAGMA synchronous = NORMAL;`
- `PRAGMA foreign_keys = ON;`
- Short `BEGIN IMMEDIATE` write transactions — no process ever holds an open transaction while waiting on network or user input.
- Dashboard polls `PRAGMA data_version` twice per second (sub-millisecond local read) to detect cross-process writes from `watch`, `hold`, `ask`, and `state`.

| Table | Contents | Retention |
|---|---|---|
| `snapshots`, `refreshed` | Sanitized PR metadata (never comment bodies) and last complete refresh timestamp | While PR is active |
| `seen` | Per-role seen markers for `state` and `watch` | Until `done` |
| `sessions` | PR ↔ provider, session ID, Rex block ID, last heartbeat | 1 year |
| `holds` | Open and resolved commit-pinned go-ahead records | 1 year |
| `questions` | Open, answered, and settled `ask` items | 1 year |
| `stories`, `past` | Raw historical PR events (who, what, when — no comment bodies) and backfill watermark | 1 year |
| `reports` | Generated weekly report paths and SHA-256 checksums (protects hand edits) | Indefinite |
| `alerted` | Active deduplicated alert keys | While condition holds |

Derived metrics are never persisted — only raw events — so rule improvements retroactively recalculate all eight weeks cleanly.

### Alerts and Rex integration

Exactly one notification channel produces sound, chosen in priority order:

1. **Terminal status protocol (`OSC 7501`):** Detected at startup via `OSC 7501 ; ? ST` (paired with a `CSI c` sentinel; `xterm-rex` terminfo also advertises `Pst`). Emits `ESC ] 7501 ; state=...:kind=...:app=riposte:id=...:title=<b64>:msg=<b64> ESC \` with sanitized single-line base64 payloads so Rex displays session indicators, unfocused-tab markers, and Lua `terminal.program_status_changed` events. Because Rex 1.0.1 does not yet guarantee native mobile push alerts solely from `OSC 7501`, OS notifications remain available as an explicit fallback when `OSC 7501` is unsupported or when running outside Rex.
2. **OS native tools:** `osascript` + `afplay` on macOS (arguments passed via argv, never interpolated into AppleScript source); `notify-send` + `pw-play`/`paplay`/`aplay` on Linux, using synthesized short PCM tones.
3. **Terminal BEL fallback:** Used over SSH or headless terminals where OS desktop tools would fire nowhere.

**Rex discovery and verified integrations (Rex 1.0.1, API rev 31):**

- **Detection:** Check `REX_BLOCK` (the pane ID Rex sets inside its terminals; resolve the owning `.session_id` via `rex whoami --json` rather than assuming `REX_SESSION` exists) and `REX_CLIENT`. Because `rex` is not symlinked onto `PATH` by default on macOS, probe `rex` on `PATH` first and fall back to `/Applications/Rex.app/Contents/Helpers/Rex Server.rex/Contents/MacOS/rex`. Do not rely on `TERM=xterm-rex` (uninstalled accounts default to `xterm-256color`).
- **Tabs, focus, and `session.select`:** Open agent tabs via `rex run --shell=none -s <session> -c <dir> --json -- <cmd...>` (creating missing sessions with `rex new <name> -c <dir> --json`, which returns `session_id`; `rex run --json` returns `window_id` and `block_ids: ["block:..."]`). Resolve any target block's owning `session_id` and `window_id` via `REX_BLOCK=<block_id> rex whoami --json` (falling back to `rex ls --json` + `rex block ls -s <session_id> --json`). Always scope cross-session `rex focus -s <session_id> <block_id>` and `rex block close -s <session_id> <block_id>` (clearing inherited `REX_BLOCK`), because `REX_BLOCK` inside Riposte's own Rex pane otherwise restricts block lookups to Riposte's session. Switch clients via `rex [-C <client>] do session.select session_id=<session_id> window_id=<window_id>` so Rex selects the exact tab rather than the session's last active tab (never calling `session.select` if focusing the target block failed). Because client actions require Rex Remote Control (off by default), gracefully show the target session name hint whenever Remote Control refuses or no client is attached.
- **Program Resume Protocol (`OSC 7577`):** Emit `ESC ] 7577 ; pid=<pid>:time=<unix_s>:argv=<b64,...>[:cwd=<b64>]:mac=<sha256_hex> ESC \` only when `OSC7577_TOKEN` is set in the initial process environment (signing `<body_before_:mac=>:<token>` with SHA-256 within the 60 s clock window), and emit `clear=1` on clean exit. Skip silently when `OSC7577_TOKEN` is absent.
- **Browser links & command palette:** Inside Rex, prefer `rex open <url>` (which opens on the connected desktop/mobile client when Remote Control is enabled; otherwise fall back to `open` on macOS, WSL 2 openers `BROWSER`+`xdg-open` / `wslview` / Windows `explorer.exe` (status `0`/`1`) on Linux under WSL 2, or `xdg-open` on standard Linux with `PrKey::github_url()`). Emit `OSC 8` hyperlinks only on verified hosts. Command palette integration uses a small optional Lua snippet in `~/.config/rex/init.lua` combining `rex.action` and `rex.ui.pick` backed by `riposte palette list|choose`.

## Rust-specific engineering challenges and mitigations

Every known and anticipated Rust-specific pitfall for a multi-process, terminal-heavy, multi-agent CLI/TUI is engineered around explicitly:

| # | Challenge | Why it bites in Rust | Concrete mitigation |
|---|---|---|---|
| 1 | **Terminal raw mode, panic safety, and child-attach handoff** | Panics, `SIGINT`/`SIGTERM`, or spawning an interactive child (`claude attach`, `codex resume`, `grok persist attach`) can leave the terminal stuck in raw mode / alternate screen / mouse capture — and a live `crossterm::event::EventStream` races with the child for stdin. | Use an RAII `TerminalGuard` plus a chained `std::panic::set_hook` restoring terminal state before printing panic output; keep `panic = "unwind"` in `[profile.release]` so `Drop` guards always run; strictly drop `EventStream` and restore cooked mode before spawning interactive children, then call `terminal.clear()` on return. |
| 2 | **Async Tokio event loop vs synchronous `rusqlite` FFI** | `rusqlite` calls C SQLite synchronously. Running queries on Tokio worker threads blocks rendering (violating the 16 ms frame budget) and risks stalls during WAL checkpoints or `SQLITE_BUSY` retries. | Isolate all SQLite access inside one dedicated OS thread (`SqliteStore` actor communicating via Tokio `mpsc` + `oneshot` channels). Never hold a connection or lock across an `.await` point. |
| 3 | **Cross-process SQLite concurrency, bundled ABI, and permissions** | Dashboard + N agent sessions write concurrently. System `libsqlite3` varies across macOS and Linux; `-wal` and `-shm` files can inherit broad umask permissions. | Enable `rusqlite`'s `bundled` feature for a deterministic SQLite build; use `WAL` + `busy_timeout = 5000` + short `BEGIN IMMEDIATE` transactions; enforce `0700` parent directories and `0600` permissions on DB and sidecar files; verify with multi-process concurrency tests. |
| 4 | **SQL safety without ORM bloat or offline-cache friction** | `sqlx` macros require live DBs or committed `.sqlx/` query caches and add async pool machinery; unchecked raw SQL drifts from migrations silently. | Keep plain, readable SQL queries alongside embedded versioned migrations in `riposte-app::store`, paired with integration tests executing every query against freshly migrated temporary SQLite files in CI. |
| 5 | **Unicode grapheme clusters, emoji widths, and terminal spoofing** | `str::len()` is bytes and `.chars().count()` is Unicode scalars — neither matches terminal display columns. Combining marks, ZWJ emojis, and inconsistent emoji widths break Ratatui borders, while ANSI/OSC/BiDi characters enable UI spoofing. | Route every external string through `riposte-core::clean` (stripping CSI/OSC/ESC, C0/C1 controls, BiDi overrides/isolates, zero-width formatters) backed by `proptest`/fuzz tests; truncate strictly by grapheme cluster (`unicode-segmentation`) + display width (`unicode-width`); restrict UI emojis to verified 2-column symbols. |
| 6 | **Non-blocking terminal probing (`OSC 11`, `OSC 7501`, Rex protocols)** | Querying terminal background color (`OSC 11`) or status protocol support (`OSC 7501`) reads escape responses from `/dev/tty`. Inside `tmux`/`screen` (without passthrough), pipes, or high-latency SSH links, blocking reads stall startup or collide with `crossterm`. | Probe once *before* starting `EventStream`: skip immediately on non-TTY stdio; otherwise switch `/dev/tty` to raw `termios` (`~ICANON & ~ECHO`, restored via `Drop`), send `OSC 11 ; ? BEL` + `OSC 7501 ; ? ST` followed by a `CSI c` fast-fail sentinel, and read via `poll(2)` under a hard `<= 100 ms` deadline. Parse `rgb:R/G/B` across BEL/ST and 4–16-bit channels; on timeout, parse error, `NO_COLOR`, or ambiguous/unverified palette, fall back to native plain mode per [`docs/design.md#theme-and-contrast`](design.md#theme-and-contrast). Abstract behind `TerminalProbe` so headless tests never touch `/dev/tty`. |
| 7 | **Working-hours DST transitions and deterministic virtual time** | Spring-forward gaps, fall-back ambiguous local hours, midnight-spanning quiet hours, bounded watch settling windows, and 30 s heartbeats cause subtle bugs and flaky tests if tied to `SystemTime::now()`. | Use `jiff` (`Zoned` / IANA TZ database) passed explicitly into pure `riposte-core` rules; drive async flows via an injectable `Clock` trait and `tokio::time::pause()` / `advance()`. |
| 8 | **Subprocess orphans, process groups, and signal teardown** | Dropping a `tokio::process::Child` does **not** kill the OS child process by default — risking leaked `gh`, `rex`, or optional event-stream child processes after exit or cancellation. | Restrict all spawning to `riposte-app::program` (via `clippy.toml` `disallowed-types`), enable `kill_on_drop(true)` on stream children, enforce timeouts on short calls, and wire `SIGINT`/`SIGTERM` to a shared `tokio_util::sync::CancellationToken`. |
| 9 | **Zero-CPU idle TUI loop** | Polling at a tight fixed interval burns CPU and battery while nothing changes. | Drive the TUI event loop purely via `tokio::select!` over terminal input events, `UiBackend` snapshot updates, and targeted one-shot timers (e.g., 1 s motion highlight end); render strictly when state changes (0 redraws while idle). |
| 10 | **Span-accurate TOML diagnostics without destroying comments** | Standard `serde` struct errors lack fuzzy suggestions for unknown fields, and writing structs back to TOML strips user comments. | Use span-aware TOML parsing (`toml` / `toml_edit`) with custom Levenshtein "Did you mean …?" diagnostics; never rewrite existing `config.toml` programmatically (only `setup` appends new entries cleanly). |
| 11 | **Heterogeneous multi-agent CLIs without brittle breakage** | `claude`, `agy`, `codex`, and `grok` evolve independently with different flags, status outputs, and skill directories. | Isolate every provider behind `AgentAdapter` with explicit capability flags and graceful heartbeat fallback, gating all CLI flags behind Prove-First spikes and recorded fixture tests. |
| 12 | **Compile times, dependency bloat, supply chain, and cross-builds** | Proc-macro sprawl and OpenSSL (`reqwest`) bloat builds and CVE exposure; bundled SQLite requires a C compiler per target. | Keep the crate graph minimal (zero OpenSSL — delegate HTTP/auth to `gh`), run `cargo-shear` in `lint` and `cargo-deny` in `audit`, pin `mise.lock` + `Cargo.lock`, and build release binaries on native macOS/Linux runners without caches. |
| 13 | **Native GUI main-thread ownership** | Desktop Rust GUI frameworks (e.g., Rune, Iced, GPUI, Slint) require owning the OS main thread (mandatory on macOS AppKit) and use reactive/retained state trees, unlike Ratatui's immediate-mode loop. | Keep `riposte-core` 100% pure synchronous Rust and isolate Tokio + SQLite behind `riposte-app::backend::UiBackend` (`mpsc` commands + `watch::Receiver<DashboardSnapshot>`). Any GUI crate can own the main thread cleanly without touching core or app logic. |

## Desktop client boundary

The [native Inbox](gui-design.md) uses the same `UiBackend` as the terminal dashboard. Its independent package owns GPUI on the main thread and hosts agent terminals through `SessionHost::Embedded`. See [desktop architecture](gui-architecture.md) for the launch and shutdown protocol, offline build and license policy.

## Architectural choices

| # | Choice | Why | What we accept |
|---|---|---|---|
| 1 | **Multi-crate Cargo workspace** | Compile-time enforcement of pure rules vs I/O vs TUI and GUI. | Slightly more manifest setup upfront. |
| 2 | **Ratatui + Crossterm** | Fast, mature Rust TUI with deterministic headless `TestBackend` rendering at any viewport size. | Explicit terminal guard, probe, and suspend/resume management. |
| 3 | **Read-only GraphQL + single isolated direct-merge boundary** | Makes accidental approvals, comments, or unattended writes structurally impossible while letting you merge an idle ready-to-merge PR you can land (your own PR or an approved maintainer-landed PR) without booting an agent. | Reviews, approvals, comments, and conflict fixes stay in coding agent sessions; `riposte-app::merge` only runs user-confirmed, freshly verified `gh pr merge --match-head-commit <sha>`. |
| 4 | **No background daemon** | Nothing to install, supervise, or troubleshoot; agent sessions keep following PRs independently. | Dashboard alerts fire only while open (or via agent notifications). |
| 5 | **Delegate to `gh`, `git`, `rex`, and agent CLIs** | Reuses OS keychains, auth flows, and evolving protocols; Riposte never handles raw tokens. | Milliseconds of process spawn overhead per call. |
| 6 | **Bundled SQLite in WAL mode (events, not aggregates)** | Deterministic SQLite version, safe multi-process sharing, rules evolve without losing history. | Requires a C compiler (`cc`) on build hosts. |
| 7 | **Embedded skills via `include_str!`** | Installed skills and CLI commands always match the running binary version. | Editing skills requires rebuilding (`--from <dir>` aids development). |

## Dependencies

Every third-party crate earns its place, passes `cargo-deny` (advisories, licenses, bans, sources), and is recorded here before merging. `deny.toml` allows `MIT`, `Apache-2.0`, `Unicode-3.0` (required by `unicode-ident`), and `Zlib` (required by `foldhash`, pulled transitively via `hashbrown` by `rusqlite` and `toml_edit`). XDG configuration and data directories are resolved directly from `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, and `HOME` without extra directory-crate dependencies so macOS and Linux both follow `$XDG_*` consistently.

### Active in workspace

| Crate | Target crate(s) | Purpose |
|---|---|---|
| `serde` | `riposte-core`, `riposte-app` *(planned: `riposte`)* | Domain model serialization, validating `PrKey` and `WorkHours` deserialization, and snapshot/JSON decoding |
| `thiserror` | `riposte-core`, `riposte-app`, `riposte-tui` | Typed domain, edge, and terminal lifecycle errors |
| `jiff` (`tzdb-bundle-always`; `tz-system` only in `riposte-app`/`riposte`) | `riposte-core`, `riposte-app`, `riposte-tui`, `riposte` | Pure DST-safe working-hours calendar, explicit timestamps, local `HH:MM` formatting, ISO week arithmetic, and OS/`TZ` system time zone detection outside `riposte-core` |
| `unicode-width`, `unicode-segmentation` | `riposte-core`, `riposte-tui` | Grapheme-safe truncation, wrapping, and exact terminal cell-width measurement across narrow and ambiguous-wide modes |
| `serde_json` | `riposte-app`, `riposte`, `riposte-core` *(dev)* | SQLite structured JSON columns, GitHub GraphQL payload decoding, `list`/`palette` JSON output, and round-trip tests |
| `tokio`, `tokio-util` | `riposte-app`, `riposte-tui`, `riposte` | Async orchestration, cancellation tokens, zero-CPU idle TUI event loop, subprocess/timer/signal control, and SQLite actor channels |
| `rusqlite` (`bundled`) | `riposte-app` | Local SQLite WAL persistence, atomic decision/budget transactions, and embedded versioned migrations |
| `rustix` (`std`, `termios`, `event`, `fs`, Unix only) | `riposte-app` | Zero-`unsafe` `/dev/tty` raw `termios` guard and `poll(2)` deadline inside non-blocking `TtyProbe` |
| `toml_edit` | `riposte-app` | Span-aware TOML config parsing, line-numbered diagnostics, and comment-preserving setup appends |
| `tracing` | `riposte-app` *(planned: `riposte`)* | Opt-in structured diagnostics (redacting sensitive fields) |
| `ratatui`, `crossterm`, `futures-core` | `riposte-tui` | Responsive terminal rendering, RAII terminal lifecycle, async `EventStream` (`futures-core` already transitive via `crossterm`), mouse/tap events, and headless `TestBackend` |
| `clap` | `riposte` | Typed CLI parsing, help output, and shell completions |
| `gpui-cn` (Ghostty, JetBrains Mono) | `riposte-gui` | Native controls, theme, bundled monospace font and embedded PTY with the Ghostty VT engine |
| `gpui-kit` (GPUI Fast) | `riposte-gui` | Window, focus, layout and entity APIs matching `gpui-cn`, plus headless test support |
| `tokio`, `jiff` | `riposte-gui` | Drive the shared backend off the main thread and use the local time zone for weekly metrics |
| `insta` *(dev only)* | `riposte-tui` tests | Structured golden TUI frame snapshots (rows, cell style runs, cursor, and hit rectangles) |
| `proptest` *(dev only)* | Workspace tests | Property testing on hostile input |
| `tempfile` *(dev only)* | `riposte-app`, `riposte` tests | Isolated temporary directories for config, SQLite WAL concurrency, and CLI tests |

### Planned for TUI milestones (introduced per OpenSpec change)

| Crate | Target crate(s) | Purpose |
|---|---|---|
| `tracing-subscriber` | `riposte` | Opt-in CLI/TUI structured log subscriber |

## Testing and quality strategy

| Layer | Scope | Technique |
|---|---|---|
| Pure domain rules (`riposte-core`) | Blockers, news, attention groups, alerts, working hours, DST, trends | Table-driven unit tests + `proptest`; near-100% branch coverage |
| Async & time flows (`riposte-app`) | Settling windows, quiet hours, 30 s heartbeats, stale holds | `tokio::time::pause()` + `FakeClock` (hours run in milliseconds) |
| External edges | GitHub GraphQL payloads, Rex events, Claude/Antigravity/Codex/Grok CLI outputs | Recorded sanitized fixtures using invented names (`acme/*`, Mina, Jonas, Aiko) |
| SQLite concurrency | Multi-process WAL writes, migrations, `SQLITE_BUSY` retry | Real temporary SQLite files across concurrent processes |
| TUI screens | 120, 80, and 42 columns; dark, light, and `NO_COLOR` | Ratatui `TestBackend` + `insta` golden snapshots reviewed like code |
| Hostile input | ANSI/OSC/CSI escapes, BiDi spoofing, odd Unicode widths | `proptest` + fuzz targets on `riposte-core::clean` |
| Security invariants | Zero GraphQL mutations, isolated SHA-pinned `gh pr merge`, zero shell spawning, WCAG >= 5:1 contrast | Dedicated automated tests + `clippy.toml` `disallowed-types` |

## Performance budgets

| Metric | Target |
|---|---|
| Startup to first painted frame (from SQLite cache) | <= 100 ms |
| Key press or tap to next frame | <= 16 ms |
| Idle dashboard | 0 redraws, < 0.5% CPU |
| Memory footprint | < 40 MB dashboard, < 15 MB per waiting skill command |
| GitHub GraphQL usage | < 500 points / hour steady state |

Startup and frame-render budgets are enforced by automated benchmarks before 1.0.

## Toolchain, CI, and releases

`mise install` provisions the pinned Rust toolchain and every verification tool with checksums in `mise.lock` and a 3-day `minimum_release_age`:

- **`mise run check`** (every push & PR): `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo shear`, `taplo fmt --check && taplo check`, `cargo nextest`, `cargo test --doc`, `cargo build --workspace --locked`, `openspec validate --all --strict --no-interactive`, `typos`, `markdownlint-cli2`, and offline `lychee`.
- **`mise run audit`** (daily + dependency/workflow PRs): `cargo deny check`, `gitleaks`, `actionlint`, `shellcheck`, and `zizmor --offline .github`.
- **Dependency updates:** Renovate opens one grouped weekly PR respecting the 3-day release cooldown, with immediate vulnerability PRs.
- **Releases:** `mise run release <version>` verifies `main` is green, pushes a signed tag, and GitHub Actions builds macOS (Apple Silicon) and Linux (x86_64, ARM64) archives without caches plus `checksums.txt`.

## Prove first

Every assumption depending on an external CLI, terminal protocol, or API must be verified via its spike issue before dependent features begin:

| Assumption | Issue | Status | Verified finding & fallback |
|---|---|---|---|
| Two-step GitHub GraphQL overview + incremental detail stays < 500 pts/hr | `#1` | ✅ Verified | Measured via read-only `gh api graphql` (`gh 2.100.0`): 4-bucket slim overview (`first: 50` × 4) = **1 pt** (`nodeCount = 200`), or **2 pts** (`nodeCount = 400`) with `commits(last: 1)` rollup and scalar `mergeStateStatus`; full per-PR detail (a representative small PR and busy multi-thread public PRs) = **1 pt** (`nodeCount = 251`), or **2 pts** (`nodeCount = 1,004`) per 4-PR cross-repo batch. Extending `reviewThreads(first: 50)` with scalar `id` and `comments(first: 1) { nodes { author { __typename login } } }` (zero comment bodies) and `baseRef.branchProtectionRule` with non-connection lists `requiredStatusCheckContexts` and `requiredStatusChecks { context }` keeps the exact same cost (**1 pt** single PR, **2 pts** / `nodeCount = 1,004` per 4-PR batch); commits with zero check runs or commit statuses return `"statusCheckRollup": null`, and mergeable PRs whose non-required (`isRequired: false`) `CheckRun`s are still `IN_PROGRESS` (`conclusion: null`, `statusCheckRollup.state: "PENDING"`, zero failures) return `"mergeStateStatus": "UNSTABLE"`. Quiet-baseline estimate (no changed-PR churn, immediate refreshes, or watchers): **180–300 pts/hr** batched focused at the default `30 s` (`[refresh].focused`), **60–120 pts/hr** unfocused at the default `2 m` (`[refresh].unfocused`). Enforced across dashboard and watchers via atomic `BEGIN IMMEDIATE` worst-case cost reservations in a shared rolling 60-minute SQLite ledger (pausing stale re-reads at 400 pts/hr and deferring non-essential refreshes when a reservation would exceed 500 pts/hr, with prioritized hold-verification reads as the sole safety exception) plus the 500-point remaining-quota backoff. |
| `gh event listen` delivers PR review/comment/push events reliably | `#1` | ⚠️ Verified with fallback | **Does not exist** as a built-in command in `gh 2.100.0` (`unknown command "event" for "gh"`). Primary path: **2 s local SQLite snapshot piggybacking** on the dashboard's `30 s` focused refreshes (0 extra GraphQL points per watcher) plus configurable fallback read-only GraphQL polling (`[watch].poll`, default **60 s** = 60 pts/hr per standalone watcher) in `riposte watch`; formal review decisions (`APPROVED`, `CHANGES_REQUESTED`, `DISMISSED`), merges, closes, user answers, and `--checks` completions wake immediately, while comments/pushes settle over `[watch].settle` (default `60 s`) capped by `[watch].max_settle` (default `3 m`). Enable event streaming only if a verified optional `gh` extension/subcommand is detected at runtime. |
| Claude Code (`claude`): `--session-id`, `--name`, `--bg`, `claude agents --json --all`, tool-free `--print` isolation | `#8` | ✅ Verified | Verified on `claude 2.1.353`: `-n/--name <name>`, `--session-id`, `--bg`/`attach`/`stop`/`--resume`, `claude agents --json --all` (returns a JSON array without a terminal; empty `[]` when no background/active sessions exist), `--tools ""`, and `~/.claude/skills/` all exist (`supports_print_report = true`; see [Provider capability matrix](#provider-capability-matrix)). **Traps caught:** `--bare` skips OAuth/keychain auth unless `ANTHROPIC_API_KEY` is set, so print mode uses `--safe-mode --tools ""` instead; absence from `agents --json --all` or a `"done"` turn state never proves interactive process death, so only explicit terminal exit statuses (`exited`, `terminated`, `failed`, `crashed`, `stopped`) on an exact `external_session_id` not contradicted by a live Rex block confirm unexpected exit. |
| Antigravity (`agy`): `--prompt-interactive`, `~/.agents/skills`, status/conversation CLI, tool-free `--print` | `#8` | ⚠️ Verified with fallback | Verified on `agy 1.6.1`: `--prompt-interactive=<prompt>`, `--conversation <id>`, and skills in `~/.gemini/config/skills/` (primary) + `~/.agents/skills/` exist (see [Provider capability matrix](#provider-capability-matrix)). No native `--bg`/`attach`/`stop` or JSON status CLI → Rex tab + 30 s SQLite heartbeat fallback. **Traps caught:** no `--tools ""` flag exists and authenticated headless behavior is untested → set `supports_print_report = false` (deterministic facts-only fallback) until verified tool-free execution exists. |
| OpenAI Codex (`codex`): interactive launch, `codex resume`, `~/.codex/skills` vs `~/.agents/skills`, tool-free `codex exec` | `#8` | ⚠️ Verified with fallback | Verified on `codex-cli 0.179.0`: `codex -C <dir> <prompt>`, `codex resume <id>`, and `~/.codex/skills/` (primary) + `~/.agents/skills/` exist (see [Provider capability matrix](#provider-capability-matrix)). `codex agents` is an interactive TUI and `app-server` is experimental → Rex tab + 30 s SQLite heartbeat fallback. **Trap caught:** no `--tools ""` flag (`codex exec -s read-only` retains read-only tools even with MCP apps disabled) → set `supports_print_report = false` (deterministic facts-only fallback) until verified tool-free execution exists. |
| Grok Build (`grok`): `--session-id`, `grok persist list\|attach\|stop`, skill path, tool-free `--single` | `#8` | ⚠️ Verified with fallback | Verified on `grok 2.0.25`: `--session-id`, `--resume`, `grok inspect --json`, `grok whoami --format json`, and `~/.agents/skills/` (+ `~/.grok/skills/`) exist (see [Provider capability matrix](#provider-capability-matrix)). **Traps caught:** `grok persist` requires `tmux` on `PATH` (capability-gate with Rex/heartbeat fallback); `grok sessions list` has no JSON; `--tools ""` and `--tools none` warn and leave all 12 built-in tools enabled → set `supports_print_report = false` (deterministic facts-only fallback) until verified tool-free execution exists. |
| Non-blocking `OSC 11` probing across Rex, Ghostty, iTerm2, and tmux (< 100 ms) | `#12` | ⚠️ Partially verified | Verified non-TTY stdio guard (< 0.01 ms skip) and raw `termios` + `poll(2)` hard `<= 100 ms` deadline design on `/dev/tty` (`CSI c` sentinel, BEL/ST `rgb:R/G/B` parsing). Fallbacks: native plain mode on unknown background ([`design.md#theme-and-contrast`](design.md#theme-and-contrast)); drop emoji and following space when emoji widths are incompatible, and apply single-cell ASCII substitutions for UI chrome on ambiguous-wide hosts ([`design.md#fixed-emoji-vocabulary`](design.md#fixed-emoji-vocabulary)). **Remaining gate (`#12` stays open):** live interactive latency, `crossterm` non-interference, and physical cursor advance across Rex, Ghostty, iTerm2, Alacritty, and `tmux` were not exercised from this non-interactive shell and must be verified on real terminals. |
| Rex status & resume protocols, `session.select`, mobile phone tap delivery, and OSC 8 phone links | `#12` | ⚠️ Partially verified | Verified against local Rex `1.0.1` (`/Applications/Rex.app/Contents/Helpers/Rex Server.rex/Contents/MacOS/rex`, not on `PATH` by default): `REX_BLOCK` + `rex whoami --json` (resolves owning `session_id`, `window_id`, and `block_id` across sessions), `OSC 7501` (`Pst`), `OSC 7577` (`OSC7577_TOKEN` SHA-256 MAC), `rex run --label <label> --json` (`block_ids: ["block:..."]` and `window_id`; `--label` names the block while `rex window rename -s <session_id> <window_id> <label>` sets the sidebar window/tab title up to 128 ASCII chars), `rex block ls -s <session_id> --json` (complete per-session inventory for two-observation disappearance confirmation), cross-session `rex focus -s <session_id> <block_id>` / `rex block close -s <session_id> <block_id>` (without `-s`, inherited `REX_BLOCK` scopes lookups to the caller's session), `rex open`, `rex do session.select session_id=<id> window_id=<wid>` (omitting `window_id` opens whichever tab was last active; Remote Control off by default), and `rex.ui.pick` palette integration. Fallbacks: full keyboard navigation when tap delivery is unavailable, OS notifications (`osascript`/`afplay`, `notify-send`/audio), terminal `BEL` over SSH, `open`/`xdg-open`, verified-host-only OSC 8, and session-name hints. **Remaining gate (`#12` stays open):** live desktop/iOS phone tap coordinate delivery and OSC 8 link handling must be verified on Rex desktop and mobile. |
| macOS development bundle and Dock identity | `#21` | ✅ Verified | Swift AppKit read the SVG and rendered all ten icon sizes. `iconutil` produced a valid ICNS. Direct launch of the bundled executable with `--demo` registered Riposte and its app icon in `NSRunningApplication`. |
| Native desktop OS notifications via `gpui-kit` (`UNUserNotificationCenter` on macOS, XDG D-Bus on Linux, Windows Toasts) | `#21` | ✅ Verified | Verified directly against `gpui-fast-{macos,linux,windows} 0.1.12` already vendored in `riposte-gui` (zero new dependencies, zero `unsafe`): on macOS, `NotificationCenter` guards lazily on `NSBundle::mainBundle().bundleIdentifier().is_some()` (`dev.zunh.riposte` + `Riposte.icns` in `Riposte.app/Contents/Info.plist`), `on_system_notification_response` sets the delegate without triggering the permission prompt until the first `show_system_notification`, `UNMutableNotificationContent` omits `setSound` (so `DesktopTerminalHost` invokes `SystemTerminalHost::play_alert_sound` once when `[alerts].sound = true`, zero double sound), `UNNotificationAction` runs in background (handler explicitly calls `cx.activate(true)` and `window.activate_window()`), and `dismiss_system_notification` removes pending/delivered banners by tag; ad-hoc signed builds (`codesign --force --sign -`) can deliver local notifications once allowed in System Settings (re-signing may require re-granting permission). On Linux, `notify-rust` uses `appname` from `cx.set_app_identity("dev.zunh.riposte", "Riposte")` (ignoring bundle ID) without audio, does not pass a D-Bus `replaces_id` from `tag` (tags echo back on click rather than replacing in place), and treats dismissal as a no-op; `WindowOptions::app_id = Some("riposte")` enables Wayland `xdg_activation_v1` focus on click. On Windows, Toasts set `<audio silent="true"/>`, replace by hashed tag, and dismiss via `ToastNotifier::Hide`. Unbundled macOS `cargo run` launches fall back automatically to `SystemTerminalHost` (`osascript` + `afplay`). **Watchpoint:** macOS `afplay` plays out-of-band from `UNUserNotificationCenter` (bypasses macOS Focus/Do Not Disturb and would double-sound if a future `gpui-fast` update attaches default notification audio). |
| Native Rust desktop GUI + embedded terminal hosting for Claude, Antigravity, Codex, and Grok (GPUI + `libghostty-vt` vs `alacritty_terminal`) | `#21` | ✅ Verified | Measured head-to-head on macOS Apple Silicon (`rustc 1.100.0`, `unsafe_code = "forbid"`): **`gpui-terminal 0.1.0` rejected** (pinned to `gpui 0.2.2`, incompatible with `gpui-kit`/`gpui-component` `0.9`–`1.1` on `gpui 0.3.x`). **`gpui-kit 0.9.1` + `gpui_xterm 0.3.0`** (`alacritty_terminal 0.25.1` + `portable-pty 0.9.0`, pure Rust / zero Zig): 833 locked crates, 51.9 s release build, 20 MB unstripped binary, 565 ms cold / 206 ms warm first frame, 93.0 MB peak RSS; custom `rustix::process::kill_process_group` passed child + grandchild orphan cleanup test, **but** lacked native `Shift+Enter`, macOS `Cmd+C`/`Cmd+V`, `Ctrl+C` interrupt vs copy separation, bracketed paste, and TUI mouse forwarding. **`gpui-cn 0.9.0` (`features = ["ghostty", "jetbrains-mono"]`, `ghostty-vt 0.9.0+ghostty-vt.1.0.1`, `gpui-kit 0.8.1`) selected as winner:** 952 locked crates, 48 s release build (1.46 s incremental), **16 MB** unstripped release binary (including JetBrains Mono + static `libghostty-vt`), **418 ms cold / 141 ms warm** first frame, **88.0 MB** peak RSS, 0.07 s user / 0.03 s sys idle CPU; built-in Ghostty key/mouse encoders (`Shift+Enter`, Kitty keyboard, macOS `Cmd+C`/`Cmd+V`, `Ctrl+C` passthrough, `Shift`+drag selection bypass), `OSC 8` links, `set_visible(false)` idle parking, `needs_confirm_close()`, `StreamSource` seam for future detached PTY sockets, and Unix full-session (`SIGHUP`→`SIGTERM`→`SIGKILL`) + Windows Job Object teardown. Interactive agent sessions verified live on macOS. **Supply chain & CI:** `cargo-deny` passed `advisories ok`, `bans ok`, `sources ok` (0 advisories, 0 GPL/proprietary; GUI `deny.toml` expands allowlist with `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `0BSD`, `CC0-1.0`, `MPL-2.0`, `CDLA-Permissive-2.0`, `Apache-2.0 WITH LLVM-exception`). Offline macOS build verified inside sandbox via SHA-256-pinned `GHOSTTY_RELEASE_DIR` (`ghostty-vt-1.0.1.xcframework.zip`, zero Zig on macOS & Windows GNU; Linux & Windows MSVC build `libghostty-vt` from pinned tarball with Zig 0.17 `--system` deps). **Watchpoints:** track `gpui-cn` upgrade from `gpui-kit 0.8.1` (`gpui-fast`) to mainline `gpui 0.3` and transitive `block 0.1.6` future-incompat warning; keep `riposte-gui` isolated from the lean `riposte` CLI/TUI binary. |
| Repository merge-method and merge-queue GraphQL scalars add 0 extra points | direct-pr-merge | ✅ Verified | Verified live via read-only `gh api graphql`: scalar fields `mergeCommitAllowed`, `squashMergeAllowed`, `rebaseMergeAllowed`, `viewerDefaultMergeMethod` on `Repository` and `isMergeQueueEnabled`, `isInMergeQueue` on `PullRequest` contribute `nodeCount = 0` and keep the batched detail query at **1 pt** single PR / **2 pts** per 4-PR batch. Verified via `gh pr merge --help` that `--match-head-commit <40-char-sha>` enforces head commit pinning and that merge-queue branches omit merge strategy flags (`--squash`/`--merge`/`--rebase`). |
| Maintainer permission/fork scalars and opt-in 5th overview search bucket stay within GraphQL budget | maintainer-oss-flow | ✅ Verified | Verified live via read-only `gh api graphql`: scalar fields `repository.viewerPermission` (`ADMIN`/`MAINTAIN`/`WRITE`/`TRIAGE`/`READ`), `pullRequest.isCrossRepository`, `pullRequest.authorAssociation`, and `maintainerPrs.pageInfo { hasNextPage endCursor }` add `nodeCount = 0` (**0 extra overview or detail cost**). Adding an opt-in 5th `maintainerPrs` search bucket (`first: 50` with `commits(last: 1)`) raises overview cost from `nodeCount = 400` (**2 pts**) to `nodeCount = 500` (**3 pts**) only when both `botPrs` and `maintainerPrs` are active (`botPrs` excludes maintainer repos and is omitted when every configured repo sets `maintainer = true`); paginated `maintainerPrs` follow-up queries cost **1 pt** (`nodeCount = 100`) per 50-PR page. |
