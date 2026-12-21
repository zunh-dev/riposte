# Tech spec

How Riposte is architected in Rust, how it integrates cleanly across four coding agents, what Rust-specific engineering challenges it must solve, and how it stays verifiable from day one. Product goals live in [`docs/product.md`](product.md), visual design in [`docs/design.md`](design.md), configuration in [`docs/configuration.md`](configuration.md), and threat analysis in [`docs/security.md`](security.md).

## Architectural overview

Riposte compiles to a single local Rust binary with two primary runtime faces (plus a clean boundary reserved for a future native desktop GUI crate):

1. **Interactive terminal dashboard** (`riposte`, `riposte --demo`) for you.
2. **Read-only CLI commands** (`state`, `watch`, `hold`, `ask`, `history`, `done`, `config`) invoked by your coding agents running `/attack`, `/defend`, `/fleche`, and `/riposte`.

Both faces share the exact same pure domain rules and local SQLite database in WAL mode, with zero background daemon required.

```mermaid
flowchart LR
  you([You]) --> tui["riposte-tui (Ratatui)"]
  futureGui["Future: riposte-gui (separate workstream)"] -.-> backend
  agents(["Coding agents<br>Claude · Antigravity · Codex · Grok"]) --> cli["riposte CLI"]

  tui --> backend["riposte-app::backend (UiBackend)"]
  cli --> app["riposte-app (Flows & Edges)"]
  backend --> app

  app --> core["riposte-core (Pure Rust rules, zero I/O)"]
  app --> db[(SQLite WAL)]
  app -->|strictly read-only| gh[GitHub via gh CLI]
  app -->|tabs, status, notifications| host[Rex or standard terminal]
  host --> agents
```

## Cargo workspace and crate boundaries

Using a multi-crate Cargo workspace enforces architectural layering **at compile time** via the crate dependency graph — making boundary violations structurally impossible rather than relying solely on convention.

| Crate / Path | Layer | Allowed dependencies | Responsibility |
|---|---|---|---|
| `crates/riposte-core` | Rules (pure) | `std` (+ pure data crates like `serde`, `thiserror`, `jiff`, `unicode-width`, `unicode-segmentation`) | Pull request state, blockers, news, rounds, attention grouping, alert rules, working-hours metrics, external text sanitization (`clean`). Zero I/O, zero async, zero wall-clock calls. |
| `crates/riposte-app` | Flows & Edges | `riposte-core` + I/O, SQLite, TOML, Tokio, tracing | Frontend-agnostic `UiBackend` boundary, config loader & validator, SQLite WAL store & migrations, strictly read-only GitHub client, multi-agent CLI adapters, Rex & OS host integration, sanctioned subprocess runner (`program`), embedded skills, demo backend, workflows (`gather`, `follow`, `hold`, `question`, `session`, `setup`, `doctor`, `weekly`). |
| `crates/riposte-tui` | Face (TUI) | `riposte-core`, `riposte-app` (via `UiBackend`), `ratatui`, `crossterm` | Terminal lifecycle guard, accessible palettes, responsive views (desktop, compact, phone, week), unified key/mouse/tap action dispatch. |
| `crates/riposte` | Main binary | `riposte-core`, `riposte-app`, `riposte-tui`, `clap` | CLI parsing, exit codes, wiring live or demo backends into TUI and subcommands. |
| `skills/` | Content | None | Embedded Markdown skill definitions (`/attack`, `/defend`, `/fleche`, `/riposte`), compiled into `riposte-app` via `include_str!`. |
| `crates/riposte-gui` *(future)* | Face (GUI) | `riposte-core`, `riposte-app` (via `UiBackend`), chosen GUI framework | Separate future workstream specced independently later (see [Future GUI client boundary](#future-gui-client-boundary-separate-workstream)). |

### Compile-time safety invariants

1. **`unsafe_code = "forbid"`** across the entire workspace.
2. **`unwrap_used = "deny"`, `expect_used = "deny"`, `panic = "deny"`, `print_stdout = "deny"`, `print_stderr = "deny"`** in production code (tests allow `expect` via `clippy.toml`).
3. **Single subprocess boundary:** `clippy.toml` forbids `std::process::Command` and `tokio::process::Command` workspace-wide via `disallowed-types`. Only `riposte-app::program` opts in with an explicit `#[expect(clippy::disallowed_types)]`, ensuring no shell strings (`sh -c`) and strict argv-only execution everywhere.
4. **Pure rules guarantee:** `riposte-core` carries no runtime, filesystem, network, or process dependencies and accepts timestamps/timezones as explicit function parameters.

## CLI command surface

| Command | Caller | Purpose |
|---|---|---|
| `riposte [--demo]` | You | Opens the TUI dashboard (or deterministic demo mode) |
| `riposte list [--json] [--team WEB] [--known]` | You / scripts | Prints the board as plain sentences or structured JSON |
| `riposte start <attack\|defend\|fleche> <pr> [--auto] [--agent <provider>]` | You / scripts | Starts an agent workflow using default or overridden provider |
| `riposte sessions` | You | Lists active coding-agent sessions linked to pull requests |
| `riposte go <pr>` / `riposte stop <pr>` | You / scripts | Focuses/attaches to the PR's session, or stops it after confirmation |
| `riposte week [YYYY-WNN]` | You | Prints weekly numbers or drafts the fact-checked weekly report |
| `riposte setup` / `riposte doctor` | You | Proposes initial configuration / verifies prerequisites, agents, and skills |
| `riposte skills install\|status [--agent <provider>]` | You | Installs or checks embedded skills across configured agent directories |
| `riposte config docs\|path\|check` | You / `/riposte` | Prints embedded config docs, resolves config path, or validates TOML |
| `riposte state <pr> --role <author\|reviewer\|lander> [--all]` | Skills | Prints outstanding items and marks them seen for that role |
| `riposte watch <pr> --role <author\|reviewer\|lander> [--checks] [--max-hours N]` | Skills | Blocks until settled news or user answer arrives, then prints it |
| `riposte history <pr>` | Skills | Prints condensed local-time PR timeline for final reports |
| `riposte hold <pr> --role … --head <sha> --text-file <path>` | Skills | Registers commit-pinned hold and blocks until `GO`, `NOT YET`, `STALE`, or `GONE` |
| `riposte ask <pr> --role … --text-file <path>` | Skills | Records question + options and returns immediately (`--settled <id>` closes it) |
| `riposte done <pr>` | Skills | Marks workflow complete and clears watch/seen tracking |
| `riposte alert [needed\|new\|merged]` | You | Previews notification and sound behavior |
| `riposte palette list\|choose <pr>` | Rex | Backs Rex command palette integration |

**Exit codes:** `0` success, `1` failure, `2` usage error, `3` GitHub sign-in required (`gh auth login`), `130` interrupted (`SIGINT`).

## Multi-agent adapter architecture

Riposte treats **Claude Code**, **Antigravity**, **Codex**, and **Grok Build** as first-class providers behind an `AgentAdapter` trait in `riposte-app::agent`.

### Tiered integration model

Because every agent runs inside a terminal (or Rex tab) and invokes the same `riposte` CLI commands, the **core lifecycle works uniformly across all four providers**:

- **Tier 1 (Universal — all 4 agents):** Linking a session to a PR, renewing heartbeats every 30 s inside `watch` and `hold`, asking questions (`ask`), holding for go-ahead (`hold`), and reporting activity transitions all flow through SQLite + `riposte` CLI commands. Even hand-started sessions show up automatically.
- **Tier 2 (Provider introspection & lifecycle):** Each `AgentAdapter` implements provider-specific launch arguments, session ID extraction, live status polling (where supported, gracefully falling back to Riposte heartbeats + Rex tab state where not), and non-Rex background/attach/stop commands.
- **Tier 3 (Sandboxed weekly report writer):** Each adapter declares its tool-free, non-interactive print-mode invocation so any configured agent can draft the weekly report prose safely without tool access or workspace side effects.

### Provider capability matrix

| Provider | Binary | Interactive launch (Rex / terminal) | Session / background control (non-Rex) | Live status source | Tool-free print mode (weekly report) | Skill install path |
|---|---|---|---|---|---|---|
| **Claude Code** | `claude` | `claude --session-id <uuid> <prompt>` | `claude --bg` / `claude attach` / `claude stop` | `claude agents --json` + Riposte heartbeat | `claude --print --bare --tools ""` *(verify exact isolation flags in spike)* | `~/.claude/skills/<name>/SKILL.md` |
| **Antigravity** | `agy` | `agy --prompt-interactive <prompt>` | `agy conversations` / Rex tab *(verify detached launch in spike)* | Riposte heartbeat + Rex tab status *(verify `agy agents` / ACP status)* | `agy --print --output-format text --disable-slash-commands` *(verify tool-free isolation)* | `~/.agents/skills/<name>/SKILL.md` |
| **OpenAI Codex** | `codex` | `codex <prompt>` | `codex resume <id>` / `codex agents` *(verify detached launch in spike)* | Riposte heartbeat + Rex tab status *(verify app-server/agents output)* | `codex exec -s read-only` *(verify tool-free isolation)* | `~/.codex/skills/<name>/SKILL.md` + `~/.agents/skills/` |
| **Grok Build** | `grok` | `grok --session-id <uuid> <prompt>` | `grok persist list\|attach\|stop` / `grok sessions` | Riposte heartbeat + Rex tab status *(verify `grok persist list` / `sessions` JSON)* | `grok --single --no-memory --no-subagents --disallowed-tools <all>` *(verify tool-free isolation)* | `~/.agents/skills/<name>/SKILL.md` *(verify `~/.grok` skill discovery)* |

Every unverified flag or machine-readable output format is gated by an explicit **Prove-first** spike before implementation (see [Prove first](#prove-first)).

## Core mechanics

### Strictly read-only GitHub refresh

- Riposte delegates GitHub authentication and requests to the `gh` CLI (`gh api graphql`, `gh event listen`) so Riposte never handles or stores raw OAuth tokens.
- **Read-only enforcement:** Every GraphQL document passes through a `ReadOnlyQuery` guard that tokenizes outside strings/comments and rejects any `mutation` or `subscription` keyword; automated tests scan the codebase to verify zero mutation code paths exist.
- **Two-step GraphQL budget:**
  1. Overview query for all candidate PRs (excluding comment bodies): ~2–3 GraphQL points.
  2. Per-PR detail query only for PRs whose overview changed, plus up to 4 stale PRs (> 5 min old) per refresh to catch resolved threads and mergeability updates.
  - Refresh cadence: every 60 s when focused, every 5 min unfocused, plus immediate on manual `r`, terminal focus gain, or session state transition.
  - Steady-state rate stays under **500 points/hour** (out of GitHub's 5,000/hour budget). Below 500 remaining points, polling backs off and the header reports rate-limit throttling.
- **Local startup cache:** Last known sanitized PR metadata (never comment bodies) is stored in SQLite so startup renders immediately (< 100 ms) while fresh data loads.

### Watching, calling you in, and go-ahead holds

- **`watch`:** Subscribes to `gh event listen` when available with a 5-minute full-state safety poll (or 90 s fallback if events are unavailable). Applies comment-burst settling (60 s for authors, 150 s for reviewers) and polls SQLite every 2 s for user answers from `riposte ask`.
- **`ask`:** Writes a validated question + 2–4 options to SQLite and exits immediately so the agent can continue independent work. The dashboard detects the SQLite change counter within 500 ms.
- **`hold`:** Records a commit-pinned hold (`head_sha`, role, planned approval/merge summary) renewed by a 30 s process heartbeat. On user confirmation in the dashboard, `hold` re-verifies against GitHub that the PR head still matches `head_sha` and remains ready before printing `GO <sha>` to the agent (or `STALE` / `NOT YET <note>` / `GONE`).

### Cross-process SQLite storage

All processes (dashboard + active agent CLI invocations) share `$XDG_DATA_HOME/riposte/riposte.db` (default `~/.local/share/riposte/riposte.db`) in **WAL mode**:

| Table | Purpose | Retention |
|---|---|---|
| `snapshots`, `refreshed` | Cached PR summaries (no comment bodies) and last full refresh time | While PR is active |
| `seen` | Per-role high-water markers of already-reported events | Until `done` |
| `sessions` | Linked PR ↔ agent provider, session ID, Rex block ID, heartbeat | 1 year |
| `holds` | Open and resolved go-ahead holds pinned to commit SHA | 1 year |
| `questions` | Open, answered, and settled `ask` items | 1 year |
| `stories`, `past` | Historical PR events (who, what, when — no comment text) and backfill range | 1 year |
| `reports` | Generated weekly report paths and SHA-256 checksums (protects hand edits) | Indefinite |
| `alerted` | Active deduplicated alert keys | While condition remains true |

Directories are created `0700` and database/report files `0600`. Derived metrics are never persisted — only raw events — so rule refinements immediately recalculate past weeks cleanly.

### Alerts and Rex integration

- **Alert routing priority** (strictly one channel makes sound):
  1. Terminal status protocol (Rex open status protocol, probed at startup) — provides badge, count, notification, and click-to-focus tab using Rex's native settings.
  2. OS native alerts (`osascript` + `afplay` on macOS with argv-only parameter passing; `notify-send` + `pw-play`/`paplay`/`aplay` on Linux; synthesized short PCM tones embedded/generated without external audio assets).
  3. Terminal BEL fallback (e.g., over plain SSH).
- **Rex extras:** Window/tab creation in the repo's Rex session, cross-session tab focus (`session.select` when Remote Control is enabled, friendly fallback message when disabled), resume protocol support, and optional Lua command palette hook invoking `riposte palette list|choose`.

### Weekly numbers and fact-checked reports

- **Counting is 100% deterministic Rust** (`riposte-core::week`), using configured working days, working hours, and `days_off` with exact local timezone & DST handling.
- **Drafting is sandboxed prose:** Riposte renders verified facts, invokes the configured report agent in tool-free print mode with a 45 s timeout, then parses every PR reference, URL, and number (including spelled-out numbers) in the returned draft. Unverified claims are marked for human review, unauthorized URLs are stripped, omitted PRs/numbers are appended, and if the agent times out or is unavailable, the structured facts file itself is written.

## Rust-specific engineering challenges and mitigations

Building a responsive, multi-process, security-sensitive terminal application in Rust introduces specific pitfalls that we design for explicitly upfront:

| # | Challenge | Why it matters in Rust | Concrete mitigation |
|---|---|---|---|
| 1 | **Terminal raw mode, panic safety, and session attach/resume** | If the TUI panics, receives `SIGTERM`/`SIGINT`, or suspends to run an interactive child (`claude attach`, `codex resume`, `grok persist attach`), failing to restore raw mode / alternate screen / mouse capture leaves the terminal unusable — and `crossterm::event::EventStream` keeps reading stdin if not dropped before spawning the child. | Use an RAII `TerminalGuard` plus a chained panic hook; keep `panic = "unwind"` in `[profile.release]` so `Drop` guards execute even on panic; implement an explicit suspend/resume protocol that drops the event reader, restores cooked mode, runs the child to completion, then re-enters raw mode and calls `terminal.clear()`. |
| 2 | **Async Tokio event loop vs synchronous `rusqlite` FFI** | `rusqlite` wraps C SQLite synchronously. Calling queries directly on Tokio worker threads blocks frame rendering (breaking the 16 ms budget) and causes UI stalls during WAL checkpoints or lock waits. | Isolate SQLite behind a dedicated single-threaded DB actor (or bounded `spawn_blocking` worker) communicating over Tokio `mpsc` + `oneshot` channels. Never hold a DB connection or lock across `.await` points. |
| 3 | **Cross-process SQLite locking, bundled ABI, and file permissions** | Multiple processes (dashboard + N agents running `watch`/`hold`) write concurrently. System `libsqlite3` versions differ across macOS/Linux; WAL/SHM sidecar files can inherit overly broad permissions. | Compile with `rusqlite` (`bundled` feature) for a deterministic, reproducible SQLite version; configure `journal_mode = WAL`, `busy_timeout = 5000`, `synchronous = NORMAL`, and short `BEGIN IMMEDIATE` write transactions; enforce `0700` parent directories and `0600` file permissions on DB creation. |
| 4 | **SQL correctness without heavy ORM or offline cache friction** | `sqlx` compile-time macros require live DBs or committed `.sqlx/` query caches and pull async pool complexity; raw unchecked SQL strings drift silently from migrations. | Keep plain, readable SQL queries alongside embedded versioned migrations in `riposte-app::store`, paired with mandatory integration tests running every query against fresh migrated temp SQLite files in CI. |
| 5 | **Unicode grapheme clusters, emoji cell width, and hostile ANSI/BiDi input** | Rust `str::len()` counts UTF-8 bytes and `.chars().count()` counts Unicode scalars — neither equals terminal display columns. Combining marks, ZWJ emojis, and terminal width mismatches break Ratatui borders, while ANSI/OSC/BiDi characters enable terminal spoofing. | Sanitize every external string at ingestion through `riposte-core::clean` (stripping CSI/OSC/ESC, C0/C1 controls, BiDi overrides/isolates, zero-width formatters) with fuzz/property tests; measure and truncate exclusively by grapheme cluster (`unicode-segmentation`) + display width (`unicode-width`); restrict UI emojis to verified deterministic 2-cell codepoints. |
| 6 | **Terminal capability probing (`OSC 11`, Rex protocols) without hanging** | Querying background color or Rex support reads escape responses from `/dev/tty`. Inside tmux, non-interactive pipes, or slow SSH links, blocking reads hang startup or race with `crossterm`'s input parser. | Probe terminal capabilities once *before* initializing `crossterm`'s event loop with a hard <= 100 ms timeout and non-TTY detection; abstract behind a `TerminalProbe` trait so headless tests never touch `/dev/tty`. |
| 7 | **Deterministic time and DST testing in pure + async Rust** | Working-hours math across DST transitions, midnight-spanning quiet hours, 60 s/150 s burst settling, and 30 s hold heartbeats become flaky or slow if tied to `SystemTime::now()`. | Pass `jiff::Zoned` / `jiff::Timestamp` explicitly into all `riposte-core` functions (using `jiff` for IANA TZ & DST correctness); drive `riposte-app` async flows via an injectable `Clock` trait and `tokio::time::pause()` / `advance()`. |
| 8 | **Subprocess lifecycle, orphan children, and cancellation** | Dropping a `tokio::process::Child` does **not** kill the OS child process by default — risking leaked `gh event listen` processes after exit or cancellation. | Centralize all spawning in `riposte-app::program` (enforced by Clippy `disallowed-types`), always enable `kill_on_drop(true)` on long-lived child handles, enforce explicit timeouts on short commands, and propagate `tokio_util::sync::CancellationToken` on `SIGINT`/`SIGTERM`. |
| 9 | **Line-precise TOML error diagnostics and comment preservation** | Standard `serde` deserialization into structs gives terse errors for unknown fields without helpful spelling suggestions, and serializing structs back to TOML destroys user comments. | Use span-aware TOML parsing (`toml` / `toml_edit`) with custom Levenshtein "Did you mean …?" diagnostics for unknown keys and values; never rewrite `config.toml` programmatically (only `setup` appends new sections cleanly). |
| 10 | **Cross-agent CLI heterogeneity without brittle coupling** | Claude Code exposes `claude agents --json`, whereas Antigravity, Codex, and Grok Build have different flags, session tracking commands, skill directories, and print-mode isolation semantics. | Encapsulate differences behind `AgentAdapter` with explicit capability flags (`has_native_status_json`, `has_native_background`, `supports_print_report`) so heartbeat-based status works identically everywhere and provider-specific capabilities are opt-in and prove-first verified. |
| 11 | **Compile times, dependency bloat, supply chain, and cross-platform builds** | Large Rust dep graphs (`reqwest` + OpenSSL, proc-macro sprawl) slow incremental builds, bloat binaries, and widen CVE surface; `bundled` SQLite needs a C compiler on each target. | Keep dependencies strictly minimal (zero OpenSSL — delegate HTTP/auth to `gh`); run `cargo-shear` in `lint` and `cargo-deny` in `audit`; build macOS ARM64/x86_64 and Linux x86_64/ARM64 release binaries on native GitHub Actions runners without caches. |
| 12 | **Preparing cleanly for a future native Rust GUI** | Desktop Rust GUI frameworks (e.g., Rune, Iced, GPUI, Slint) enforce main-thread UI ownership (especially on macOS AppKit) and retained/reactive rendering, unlike Ratatui's immediate-mode terminal loop. | Decouple `riposte-tui` completely from business state via `riposte-app::backend::UiBackend` (`Command` channel + immutable `DashboardSnapshot` stream). A future `riposte-gui` crate can own the OS main thread and subscribe to snapshots without touching `riposte-core` or rewriting workflows. |

## Future GUI client boundary (separate workstream)

A native desktop GUI client is a planned separate workstream that will be specced independently (product, design, and technical architecture) after the TUI is established.

- **Framework selection deferred:** Modern Rust GUI frameworks such as **Rune** (among other contenders) will be evaluated in their own dedicated tech spec once GUI design research is complete.
- **Zero premature GUI dependencies:** No GUI crates, windowing libraries, or GPU toolkits are added to the TUI workspace today.
- **Clean seam preserved:** `riposte-core` (pure rules) and `riposte-app` (async backend actor, SQLite store, GitHub read-only client, multi-agent adapters) remain 100% frontend-agnostic so a future `crates/riposte-gui` plugs directly into `UiBackend`.

## Architectural choices

| # | Choice | Rationale | Trade-off |
|---|---|---|---|
| 1 | **Multi-crate Cargo workspace** | Compile-time enforcement of pure rules (`riposte-core`) vs I/O (`riposte-app`) vs UI (`riposte-tui`, future `riposte-gui`). | Slightly more `Cargo.toml` boilerplate upfront. |
| 2 | **Ratatui + Crossterm for TUI** | Mature, fast immediate-mode Rust TUI with headless `TestBackend` for deterministic viewport testing at 120, 80, and 42 columns. | Terminal probing and raw-mode suspend/resume must be managed carefully. |
| 3 | **Strictly read-only toward GitHub** | Makes accidental merges or approvals from Riposte bugs impossible. | Approving/merging requires a live agent session. |
| 4 | **No persistent background daemon** | Nothing to install, supervise, or debug; active agent sessions keep following PRs when the dashboard closes. | Alerts only fire while the dashboard is open (or via agent notifications). |
| 5 | **Delegate to `gh`, `git`, `rex`, and agent CLIs** | Reuses battle-tested auth, keychains, and CLI protocols; Riposte never stores tokens. | Few milliseconds of process spawn overhead per call. |
| 6 | **Bundled SQLite in WAL mode (events, not aggregates)** | Single local file, zero system library mismatch, safe cross-process sharing, rules can evolve and recompute history. | Requires C toolchain on build hosts (`cc`). |
| 7 | **Embedded skills via `include_str!`** | Installed skills and CLI commands stay version-locked; zero external asset lookup failures. | Skill edits require rebuilding (mitigated by `--from <dir>` during development). |

## Dependencies

Every third-party crate must earn its place, pass `cargo-deny` (licenses, advisories, bans, sources), and be listed here before adoption.

### Active in skeleton

None. The initial four-crate skeleton compiles with the Rust standard library alone.

### Planned for TUI milestones (added per OpenSpec change)

| Crate | Target crate(s) | Purpose |
|---|---|---|
| `serde`, `serde_json` | `riposte-core`, `riposte-app`, `riposte` | Serialization for snapshots, CLI JSON output, GitHub/agent JSON parsing |
| `thiserror` | `riposte-core`, `riposte-app`, `riposte-tui` | Typed domain and edge errors |
| `jiff` | `riposte-core`, `riposte-app` | Timezone- and DST-aware working-hours arithmetic and ISO week math |
| `unicode-width`, `unicode-segmentation` | `riposte-core`, `riposte-tui` | Accurate grapheme truncation and terminal column width measurement |
| `tokio`, `tokio-util` | `riposte-app`, `riposte-tui`, `riposte` | Async orchestration, cancellation tokens, subprocess/timer management |
| `rusqlite` (`bundled`) | `riposte-app` | Local SQLite WAL persistence and embedded migrations |
| `toml` / `toml_edit` | `riposte-app` | Span-aware TOML configuration parsing and comment-preserving appends |
| `directories` | `riposte-app` | XDG-compliant config/data path resolution |
| `tracing`, `tracing-subscriber` | `riposte-app`, `riposte` | Structured opt-in diagnostic logging (redacting sensitive fields) |
| `ratatui`, `crossterm` | `riposte-tui` | Responsive TUI rendering, mouse/tap events, headless `TestBackend` |
| `clap` | `riposte` | Typed CLI flags, subcommands, and shell completions |
| `insta`, `proptest` *(dev only)* | Workspace tests | Golden TUI frame snapshots and property/fuzz testing of `clean` & rules |

## Testing and quality strategy

| Layer | Coverage | Mechanism |
|---|---|---|
| Pure domain rules (`riposte-core`) | Blockers, news, attention groups, alerts, working hours, DST, trends | Table-driven unit tests + `proptest`; near-100% branch coverage |
| Async & time flows (`riposte-app`) | Settling windows, quiet hours, 30 s heartbeats, stale holds | `tokio::time::pause()` + injectable `Clock` (hours simulated in ms) |
| External edges | GitHub GraphQL payloads, Rex events, Claude/Antigravity/Codex/Grok CLI outputs | Recorded sanitized fixtures with invented names (`acme/*`, Mina, Jonas, Aiko) |
| SQLite concurrency | Multi-process WAL writes, migrations, `SQLITE_BUSY` retry | Real temporary SQLite files tested across concurrent processes/threads |
| TUI screens | 120, 80, and 42 columns; dark, light, and `NO_COLOR` | Ratatui `TestBackend` + `insta` golden snapshots reviewed like code |
| Hostile input | ANSI/OSC/CSI escapes, BiDi spoofing, odd Unicode widths | `proptest` + fuzz targets on `riposte-core::clean` |
| Security invariants | Zero GitHub mutations, zero shell spawning, WCAG >= 5:1 contrast | Dedicated automated tests + `clippy.toml` `disallowed-types` |

## Performance budgets

| Metric | Target |
|---|---|
| Startup to first painted frame (from SQLite cache) | <= 100 ms |
| Key press or tap to next frame | <= 16 ms |
| Idle dashboard | 0 redraws, < 0.5% CPU |
| Memory footprint | < 40 MB dashboard, < 15 MB per waiting skill command |
| GitHub GraphQL usage | < 500 points / hour steady state |

## Toolchain, CI, and release workflow

`mise install` provisions the pinned Rust toolchain and every check/audit/docs/OpenSpec tool with checksum verification in `mise.lock` and a 3-day `minimum_release_age`.

- **`mise run check`** (runs on every push & PR): `rustfmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo shear`, `taplo fmt --check && taplo check`, `cargo nextest`, `cargo test --doc`, `cargo build --workspace --locked`, `openspec validate --all --strict --no-interactive`, `typos`, `markdownlint-cli2`, and offline `lychee`.
- **`mise run audit`** (runs daily + on dependency/workflow changes): `cargo deny check` (advisories, licenses, bans, sources), `gitleaks`, `actionlint`, and `zizmor --offline .github`.
- **Automated dependency updates:** Renovate opens one grouped weekly PR for Cargo, mise, and pinned GitHub Actions (respecting the 3-day cooldown), while security advisories open immediately.
- **Releases:** `mise run release <version>` verifies `main` is green, pushes a signed tag, and GitHub Actions builds macOS (ARM64, Intel) and Linux (x86_64, ARM64) binaries without caches, generating SHA-256 checksums.

## Prove first

External assumptions that **must** be verified before implementing features built on them. Each open row maps to a `prove-first` GitHub spike issue (see [`docs/roadmap.md`](roadmap.md)).

| Assumption | Status | Notes / Fallback |
|---|---|---|
| GitHub two-step GraphQL overview + incremental detail stays < 500 pts/hr | ❓ Open spike | Measure exact point cost via `rateLimit { cost remaining }` with `gh api graphql`. |
| `gh event listen` delivers PR review/push events reliably | ❓ Open spike | Fallback: 90 s polling in `riposte watch`. |
| Claude Code (`claude`): `--session-id`, `--bg`, `claude agents --json`, and tool-free `--print` isolation | ❓ Open spike | Verify exact flags on current `claude` CLI; fallback to heartbeat if JSON schema shifts. |
| Antigravity (`agy`): interactive launch, skill directory discovery, conversation listing, and tool-free `--print` mode | ❓ Open spike | Verify `--prompt-interactive`, `~/.agents/skills`, and `--print --disable-slash-commands`; heartbeat covers status if no live JSON API exists. |
| OpenAI Codex (`codex`): interactive launch, `codex resume`, skill discovery, and tool-free `codex exec` | ❓ Open spike | Verify skill path (`~/.codex/skills` vs `~/.agents/skills`) and read-only/tool-free report mode; heartbeat covers live status. |
| Grok Build (`grok`): `--session-id`, `grok persist`, skill discovery, and tool-free `--single` mode | ❓ Open spike | Verify `--disallowed-tools` coverage and `grok persist list` output format; heartbeat covers live status. |
| Rex status & resume protocols, `session.select`, and mobile phone tap/link delivery | ❓ Open spike | Graceful fallback to OS notifications, terminal BEL, and standard terminal focus hints. |
| Non-blocking `OSC 11` background detection in Ratatui/Crossterm across Rex, Ghostty, iTerm2, and tmux | ❓ Open spike | Hard 100 ms timeout with dark-theme default and explicit config/env override. |
