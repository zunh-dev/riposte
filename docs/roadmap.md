# Roadmap & GitHub issue organization

How all work on Riposte is planned, tracked in GitHub issues and milestones, and driven through OpenSpec changes.

## Issue workflow (Spec-Driven Development)

Every behavior change follows a single predictable loop:

1. **GitHub issue** defines the user outcome (or a **prove-first** assumption to verify) and assigns a milestone and area label.
2. **OpenSpec change** (`openspec/changes/<slug>/`) specifies observable requirements, scenarios, design decisions, and ordered tasks before writing application code.
3. **Pull request(s)** implement tasks with tests and reference both the GitHub issue and the OpenSpec change slug.
4. **Archive & close:** The final PR archives the OpenSpec change into `openspec/specs/` and closes the GitHub issue.

Small bug fixes that preserve existing specification behavior only need a GitHub issue and regression test, without a new OpenSpec change.

## Label taxonomy

### Type

| Label | Color | Meaning |
|---|---|---|
| `type:feature` | `#0E8A16` | New user-facing capability backed by an OpenSpec change |
| `type:spike` | `#5319E7` | Time-boxed research or verification task |
| `type:bug` | `#D73A4A` | Broken or incorrect behavior |
| `type:chore` | `#CFD3D7` | Tooling, CI, dependency maintenance, or refactoring |
| `type:docs` | `#0075CA` | Documentation and specification updates |

### Area

| Label | Color | Meaning |
|---|---|---|
| `area:core` | `#1D76DB` | `riposte-core` pure domain rules |
| `area:app` | `#006B75` | `riposte-app` workflows, SQLite store, GitHub client, config |
| `area:agents` | `#7057FF` | Multi-agent adapters (`claude`, `agy`, `codex`, `grok`) and embedded skills |
| `area:tui` | `#FBCA04` | `riposte-tui` terminal screens, theme, phone layout, UX overhaul |
| `area:cli` | `#C5DEF5` | `riposte` CLI binary and subcommands |
| `area:gui` | `#E99695` | Future desktop GUI workstream (separate spec track) |
| `area:security` | `#B60205` | Threat model, sanitization, read-only guards, supply chain |

### Special workflow flags

| Label | Color | Meaning |
|---|---|---|
| `prove-first` | `#D93F0B` | Must complete and update `docs/architecture.md` before dependent issues start |
| `openspec` | `#0052CC` | Requires an OpenSpec proposal prior to implementation |
| `security` | `#B60205` | Security advisory or vulnerability fix |

## Milestones

| Milestone | Theme | Exit gate |
|---|---|---|
| **0.1 Core & Engine** | Pure rules, read-only GitHub client, SQLite WAL store, config, and core skill CLI (`state`, `watch`, `hold`, `ask`, `history`, `done`) | All engine specs archived in `openspec/specs/`; skills can drive real PRs via `riposte` CLI |
| **0.2 Multi-Agent & Skills** | First-class adapters for Claude Code, Antigravity, Codex, and Grok Build; embedded `/attack`, `/defend`, `/fleche`, `/riposte` skills; `setup` & `doctor` | All 4 agents verified end-to-end with safe skill installation and `riposte doctor` |
| **0.3 TUI Dashboard** | Astra 6.3 TUI UI/UX overhaul (`#19`) followed by responsive Ratatui dashboard (desktop + Rex phone), `--demo` mode, alerts, Rex integration, hold/question dialogs, `list` | Verified at 120/80/42 cols in dark/light/`NO_COLOR`, Rex (macOS + phone), and 2+ terminals |
| **0.4 The Week & Reports** | Working-hours metrics, 8-week trends, GitHub history backfill, fact-checked multi-agent weekly reports | Week view + `riposte week` verified across DST and all configured agents |
| **0.5 TUI Dogfooding & Polish** | Post-daily-use refinement pass based on real workflows across macOS, Linux, Rex desktop/phone, and all four coding agents | Real-world friction resolved and locked with updated golden snapshot tests |
| **1.0 Public Release** | Cross-platform release packaging (macOS Apple Silicon & Linux x86_64/ARM64), checksums, docs polish, performance benchmark gates | Tagged signed release passing full `check`, `audit`, and clean install test |
| **GUI (Future Workstream)** | Native desktop GUI designed and built directly in GPUI (`gpui-cn` + `libghostty-vt`, `#21`) as an isolated package (`crates/riposte-gui`) + living design/architecture docs | Runnable Dark/Light desktop GUI wired to `UiBackend` + embedded `libghostty-vt` passing headless tests while root TUI `mise run check` stays green |

## Initial issue backlog

### Milestone 0.1 — Core & Engine

1. **`[Spike] Prove GitHub GraphQL two-step refresh budget and gh event listen behavior`** (`type:spike`, `prove-first`, `area:app`) — Measure exact GraphQL point cost for overview + detail queries and verify `gh event listen` availability and fallback cadence; update Prove-First table in `docs/architecture.md`.
2. **`Implement pure text sanitization and validated PR identifiers`** (`type:feature`, `openspec`, `area:core`, `area:security`) — `riposte-core::clean` (ANSI/OSC/CSI/BiDi/control stripping + property/fuzz tests) and strict `PrKey` validation + canonical `github.com` URL construction.
3. **`Implement TOML configuration parser, line-precise diagnostics, and config CLI`** (`type:feature`, `openspec`, `area:app`, `area:cli`) — XDG config resolution, full schema including `[agent]` and per-team/repo overrides, Levenshtein typo suggestions, live file watching, and `riposte config docs|path|check`.
4. **`Implement SQLite WAL store, versioned migrations, and cross-process actor`** (`type:feature`, `openspec`, `area:app`) — Bundled SQLite WAL store isolated off Tokio worker threads, `0700`/`0600` permissions, change-counter polling, and concurrent multi-process tests.
5. **`Implement strictly read-only GitHub client and two-step refresh engine`** (`type:feature`, `openspec`, `area:app`, `area:security`) — Sanctioned `riposte-app::program` subprocess runner, `ReadOnlyQuery` guard rejecting mutations, two-step GraphQL refresh, rate-limit backoff, and cached startup snapshots.
6. **`Implement pure PR state, blockers, news, rounds, and board classification rules`** (`type:feature`, `openspec`, `area:core`) — Pure deterministic `pull` and `board` rules covering Author, Reviewer, and Lander roles, attention groups, overdue tracking, and plain-English status sentences.
7. **`Implement skill workflow CLI: state, watch, history, hold, ask, done`** (`type:feature`, `openspec`, `area:app`, `area:cli`) — Settling windows, commit-pinned holds with 30 s heartbeats, non-blocking `ask` questions, timeline condensation, and clean `SIGINT` shutdown.

### Milestone 0.2 — Multi-Agent & Skills

1. **`[Spike] Prove CLI launch, status, skill paths, and tool-free print mode for Claude, Antigravity, Codex, and Grok`** (`type:spike`, `prove-first`, `area:agents`) — Verify exact CLI flags and capabilities across `claude`, `agy`, `codex`, and `grok`; record results in `docs/architecture.md`.
2. **`Implement AgentAdapter layer for Claude Code, Antigravity, Codex, and Grok Build`** (`type:feature`, `openspec`, `area:agents`, `area:app`) — Tiered capability adapters, session linking/heartbeats, Rex and non-Rex launch/attach/stop, and `riposte start|sessions|go|stop`.
3. **`Author embedded multi-agent skills (/attack, /defend, /fleche, /riposte) and safe installer`** (`type:feature`, `openspec`, `area:agents`, `area:cli`) — Embedded skills compiled via `include_str!`, multi-agent target directory installer with diff review and backups, version-mismatch hints, and `riposte skills install|status`.
4. **`Implement riposte setup and riposte doctor`** (`type:feature`, `openspec`, `area:app`, `area:cli`) — Auto-discovery of recent PRs, local clones, installed agent CLIs, and Rex sessions; comment-preserving append; full diagnostic checks.

### Milestone 0.3 — TUI Dashboard

1. **`[Design] TUI UI/UX overhaul with ChatGPT Astra 6.3 (implementation-ready spec)`** (`#19`, `type:docs`, `area:tui`, `openspec`) — Produce exact 120/80/42-col character-cell wireframes, Ratatui layout geometry, WCAG-verified theme tokens, focus/hitbox matrices, copy/emoji tables, and backend data deltas to update `docs/design.md` before implementing `riposte-tui`.
2. **`[Spike] Prove OSC 11 terminal probing and Rex status, resume, palette, and phone tap protocols`** (`#12`, `type:spike`, `prove-first`, `area:tui`, `area:app`) — Verify non-blocking terminal background detection (< 100 ms) and Rex protocol behavior across desktop and mobile; record findings in `docs/architecture.md`.
3. **`Implement UiBackend boundary, DemoBackend, and riposte list`** (`#13`, `type:feature`, `openspec`, `area:app`, `area:cli`) — Frontend-agnostic snapshot/action actor trait (ready for both TUI and future GUI), deterministic invented demo world, and `riposte list [--json] [--team] [--known]`.
4. **`Implement baseline Ratatui dashboard, RAII terminal lifecycle, and accessible themes`** (`#14`, `type:feature`, `openspec`, `area:tui`) — Built directly against the finalized `#19` Astra 6.3 spec: `TerminalGuard` + panic-safe restoration + child-attach suspend/resume, WCAG >= 5:1 dark/light/256/16/`NO_COLOR` palettes, responsive 110+/70–109/38–69 breakpoints, and golden snapshot tests.
5. **`Implement interactive dialogs, no-accidents invariants, and phone layout`** (`#15`, `type:feature`, `openspec`, `area:tui`) — Built against `#19`: calling-you-in question modal, commit-pinned go-ahead confirmation dialog, `finish = "auto"` warning banner, tap-friendly mobile layout, and 500 ms tap stability guard.
6. **`Implement alerts engine, quiet hours, and Rex/OS host integration`** (`#16`, `type:feature`, `openspec`, `area:core`, `area:app`, `area:tui`) — Three-reason alert rules, deduplication, coalescing, quiet hours, single-channel audio/notification routing, `riposte alert`, and `riposte palette`.

### Milestone 0.4 — The Week & Reports

1. **`Implement working-hours calendar, weekly metrics, and eight-week trends`** (`#17`, `type:feature`, `openspec`, `area:core`, `area:app`) — Timezone/DST-safe `jiff` working-hours math, medians, agent-share metrics, GitHub historical backfill, and Week TUI screen.
2. **`Implement fact-checked multi-agent weekly report generator`** (`#18`, `type:feature`, `openspec`, `area:app`, `area:agents`, `area:cli`) — Sandboxed tool-free print invocation across any configured agent, strict PR/URL/number fact verification, hand-edit protection, Friday afternoon reminder, and `riposte week`.

### Milestone 0.5 — TUI Dogfooding & Polish

1. **`TUI dogfooding polish: refine ergonomics from real daily multi-agent usage`** (`#22`, `type:feature`, `openspec`, `area:tui`) — Resolve visual, keyboard, mobile-tap, and multi-agent friction surfaced during real daily use of Milestones `0.3` and `0.4`, updating `docs/design.md` and `insta` golden snapshots.

### Milestone 1.0 — Public Release

1. **`Harden performance benchmarks, release archives, and documentation for 1.0`** (`type:chore`, `area:cli`, `area:security`) — Automated startup (< 100 ms) and frame (< 16 ms) benchmarks in CI, cross-platform macOS/Linux release verification, immutable signed releases, and install guides.

### Future Workstream — Desktop GUI

1. **`[Design & UI] Build native desktop GUI in GPUI (gpui-cn + libghostty-vt) with Astra 6.3`** (`#21`, `type:feature`, `area:gui`, `openspec`) — Design and implement the native desktop GUI directly in isolated `crates/riposte-gui` (wired to `UiBackend` with PR-anchored `libghostty-vt` terminals, Dark/Light themes, headless `#[gpui_kit::test]` suite, and living `docs/gui-design.md` / `docs/gui-architecture.md`).
