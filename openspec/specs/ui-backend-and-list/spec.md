# ui-backend-and-list Specification

## Purpose

Defines Riposte's frontend-agnostic UI backend contract, live SQLite-and-GitHub actor, deterministic offline demo mode, and the `riposte list` CLI command shared across TUI, CLI, and future GUI frontends.

## Requirements

### Requirement: Coherent frontend-agnostic dashboard snapshots

The UI backend MUST publish coherent dashboard snapshots with a strictly monotonic generation counter and zero terminal or GUI framework types. Each snapshot MUST expose configuration state (including `agent_tab_owner`), refresh metadata, full pre-filtered board classification (including typed readiness overview facts and pending review summaries), team counts, provider readiness, alerts, action outcomes, host capabilities, and week/report snapshots.

#### Scenario: Startup publishes cached state immediately before network refresh

- **WHEN** the live backend starts with previously cached pull requests in local storage
- **THEN** subscribers immediately receive a coherent initial snapshot from cache with generation 1 before any GitHub request finishes
- **AND** subsequent refreshes or local changes publish snapshots with strictly increasing generation numbers

### Requirement: Per-pull-request detail snapshots

Each dashboard snapshot MUST include per-PR details containing detail freshness, newest-first timeline history, strictly observed summary counts (rounds, approvals, approval resets, merged elapsed working seconds), any open question or open hold with its verification state, active session view with attach/stop flags and hints, independent next-launch resolution, and repository folder diagnostics.

#### Scenario: Per-PR details stay aligned with board items and active sessions

- **WHEN** a pull request has an active agent session, open hold, timeline history, and configured repository mapping
- **THEN** the published snapshot exposes its newest-first history, observed counts, hold verification state, session capabilities, next-launch resolution, and repository diagnostic keyed by pull request identifier

### Requirement: Cross-process local change detection and automatic hold verification

The live backend MUST poll local storage change markers at intervals of at most 500 ms to detect updates written by external skill commands (`state`, `watch`, `hold`, `ask`, `done`). Whenever a new open hold revision appears or remains in lagging cache, the live backend MUST automatically trigger a prioritized single-PR read-only GitHub verification refresh and update the hold's verification status so go-ahead confirmation is accepted ONLY when verified.

#### Scenario: External hold registration triggers prioritized read-only verification

- **WHEN** an external skill command registers a new open commit-pinned hold while the live backend is running
- **THEN** the live backend detects the local storage change within 500 ms, fetches fresh read-only pull request details for that pull request, and transitions the hold verification from lagging cache to verified (or permanently superseded if evidence changed)

### Requirement: Typed identity-targeted action dispatch

User actions MUST target stable identities (pull request keys, session identifiers, question or hold identifiers with revisions, reload exposure identifiers) rather than row indices, returning explicit accepted, refused, stale, interactive-handoff, or focused-external outcomes. Acknowledging an earlier auto-exposure identifier MUST NOT clear a newer exposure.

#### Scenario: Stale hold, question, or auto-exposure targets are refused safely

- **WHEN** a caller dispatches a decision targeting an outdated hold revision, an outdated question revision, or an older auto-exposure identifier after a newer reload
- **THEN** the backend refuses or marks the action stale without mutating the newer record and preserves the newer auto-exposure banner

### Requirement: Live configuration reload safety and graceful shutdown

Live configuration reload errors MUST surface file, line, message, and suggestion in the published snapshot while keeping the last valid configuration active. Shutting down the backend MUST flush in-flight decision and answer commands for up to 2 seconds before terminating background tasks.

#### Scenario: Reload errors keep the last valid configuration active

- **WHEN** `config.toml` is edited with invalid syntax while the live backend is running
- **THEN** the published snapshot surfaces the exact file, line, message, and suggestion while keeping the previous valid teams, keymap, and settings active

#### Scenario: Shutdown flushes pending decisions cleanly

- **WHEN** shutdown is called while a hold decision or question answer is in flight
- **THEN** the backend completes the local state update within the 2-second drain window before stopping

### Requirement: Offline deterministic demo backend

Demo mode MUST run completely offline with zero network calls, zero filesystem writes, zero subprocesses, and a frozen local clock using strictly invented names (`acme/web-app`, `acme/api`, `acme/design-kit`, teams `WEB`, `API`, `KIT`, and people Mina, Jonas, and Aiko). It MUST showcase all four attention groups (at least 6 merged pull requests in Done today), all four coding agents, an overdue verified hold, an open multi-option question with recommendation, and distinct launch sources.

#### Scenario: Demo backend showcases complete invented world with zero external I/O

- **WHEN** a client subscribes to the demo backend
- **THEN** it immediately receives deterministic snapshots covering all four attention groups, at least 6 Done today items, all four coding agents, an overdue verified hold with distinct review and merge plan fields, an open question with recommendation, and distinct Repo, Team, and Default launch sources

### Requirement: Interactive in-memory demo actions

Demo mode MUST handle interactive user actions in memory (deciding holds, answering questions, starting and stopping simulated sessions, acknowledging notices, toggling focus, and refreshing), updating the published snapshot and incrementing generation deterministically without external I/O.

#### Scenario: Demo backend drives interactive workflows deterministically offline

- **WHEN** a client dispatches actions to answer a question, decide a hold, start or stop a session, or refresh against the demo backend
- **THEN** every action succeeds deterministically in memory, increments the snapshot generation, and performs zero network, filesystem, or subprocess I/O

### Requirement: Pull request board listing CLI

`riposte list [--json] [--team <KEY>] [--known] [--demo]` MUST display pull requests in board order using aligned canonical slugs, ownership bylines, and blocker-first `RowStatus`, or sanitized JSON preserving existing fields while adding `row_status`, `mergeability`, and `thread_summary`. `--demo` uses the demo backend; `--known` reads cache only; `--team <KEY>` filters case-insensitively and exits 2 when unknown.

#### Scenario: List honors demo, cache-only, team filter, and JSON modes cleanly

- **WHEN** a user runs `riposte list --demo`, `riposte list --demo --json`, `riposte list --known`, or `riposte list --demo --team WEB`
- **THEN** plain mode outputs sanitized board-ordered groups with aligned canonical slugs, ownership bylines, and blocker-first status clauses, `--json` outputs valid sanitized JSON preserving existing fields alongside `row_status`, `mergeability`, and `thread_summary`, `--known` makes zero GitHub calls, and `--team UNKNOWN` exits with code 2

### Requirement: Periodic live session liveness polling

The live backend MUST poll linked session liveness at startup and every 30 seconds while active sessions exist (never in demo mode), confirming unexpected Rex disappearance only after two consecutive complete inventories at least 30 seconds apart with no intervening positive heartbeat or live native process, and never inferring exit from unsupported, malformed, or failed probes.

#### Scenario: Two consecutive complete Rex misses confirm unexpected exit while a single miss does not

- **WHEN** the live backend observes an active Rex-hosted session missing on one complete Rex inventory versus two consecutive complete inventories 30 seconds apart with no intervening heartbeat or live native process
- **THEN** a single missing observation never marks the session unexpectedly stopped
- **AND** two consecutive complete missing observations confirm an unexpected exit, expose the recovery record, and emit the stopped alert once

### Requirement: Direct commit-pinned pull request merge action

The UI backend MUST support `UserAction::MergePullRequest` carrying validated `pr_key`, full 40-character `head_sha`, `base_branch`, and optional `MergeMethod` for eligible author-owned and approved maintainer-landed PRs. Live mode MUST verify fresh read-only GitHub state (including merge permission and non-author approval) before invoking guarded `gh pr merge` and refresh afterward; demo mode MUST validate and merge purely in memory.

#### Scenario: Live direct merge verifies fresh state, merges, and refreshes board

- **WHEN** a client dispatches `UserAction::MergePullRequest` for an idle ready-to-merge author pull request or an idle approved maintainer-landed pull request with confirmed merge permission matching the fresh commit SHA, base branch, and allowed merge method
- **THEN** the live backend performs a fresh read-only detail check, invokes the guarded `gh pr merge --match-head-commit <sha>`, refreshes the pull request, and returns `ActionOutcome::Accepted`

#### Scenario: Live direct merge refuses stale commits, changed targets, disallowed methods, or active sessions

- **WHEN** a fresh pre-flight check detects a new head commit, retargeted base branch, lost readiness, disallowed merge method, or an active linked session
- **THEN** the live backend does NOT invoke `gh pr merge` and returns `ActionOutcome::Stale` or `ActionOutcome::Refused` with a plain-English explanation while publishing the updated snapshot

#### Scenario: Live direct merge refuses read-only permissions, unapproved reviewer PRs, or non-maintainer teammate PRs

- **WHEN** a fresh pre-flight check detects read-only viewer permission on an authored PR, missing/read-only permission or zero approvals on a maintainer-landed PR, or an author-landed teammate PR
- **THEN** the live backend does NOT invoke `gh pr merge` and returns `ActionOutcome::Refused` with a plain-English explanation while publishing the updated snapshot

#### Scenario: Demo backend merges an eligible ready pull request offline in memory

- **WHEN** a client dispatches `UserAction::MergePullRequest` against `DemoBackend` for an idle eligible ready-to-merge pull request with matching SHA, base branch, and allowed method
- **THEN** `DemoBackend` marks the pull request merged in memory, moves it into `Done today`, increments snapshot generation, and performs zero external I/O

### Requirement: Initial cold-start refreshing indicator

When `LiveBackend` starts with `auto_start_network_refresh` enabled, generation 1 MUST report `refresh.refreshing = true` so frontends immediately display loading feedback before the scheduled startup refresh begins.

#### Scenario: Cold startup with automatic refresh reports refreshing on generation 1

- **WHEN** the live backend starts with an empty cache and `auto_start_network_refresh` enabled
- **THEN** generation 1 immediately reports `refresh.refreshing = true` and `refresh.has_cache = false` so frontends show loading feedback without flashing an idle refresh prompt

### Requirement: Validated pull request commit URL action and anchored Week chart series

The UI backend MUST support `UserAction::OpenCommit` validating a 7–40 character hex commit SHA and opening only `https://github.com/<owner>/<repo>/pull/<number>/commits/<sha>` (offline in demo mode). `WeekSnapshot` MUST expose `chart` (`weeks`, `selected_index`, and per-metric bar arrays) alongside rolling metrics so desktop charts stay anchored to the latest 8 weeks.

#### Scenario: OpenCommit validates commit SHAs and DemoBackend handles it offline

- **WHEN** a client dispatches `UserAction::OpenCommit` with a valid 40-character hex SHA versus an invalid non-hex string
- **THEN** a valid SHA opens only `https://github.com/<owner>/<repo>/pull/<number>/commits/<sha>` (or returns an offline accepted outcome in demo mode)
- **AND** an invalid SHA is refused without invoking a browser command

#### Scenario: Anchored chart window stays fixed across the latest 8 weeks

- **WHEN** `LoadWeek` selects the previous week within the latest 8-week window
- **THEN** `WeekSnapshot.chart.weeks` remains anchored to the latest 8 weeks with `chart.selected_index` moved to index `6` while headline metrics and trends reflect the selected week

### Requirement: External-contributor finish-mode safety clamp

When computing next-launch resolution for an open pull request from an external contributor or a non-author, non-bot pull request lacking trust association metadata (including pre-upgrade cached detailed snapshots), Riposte MUST default `effective_finish` to `hold` even if the assigned team configures `finish = "auto"`, while still permitting explicit user-confirmed auto starts.

#### Scenario: External fork and legacy cached non-author pull requests default to hold on an auto-finish team

- **WHEN** team `API` sets `finish = "auto"` and an external contributor opens a fork pull request assigned to team `API`, or a pre-upgrade cached non-author non-bot snapshot lacks `author_association`
- **THEN** the resolved `next_launch.effective_finish` defaults to `hold` rather than `auto`
