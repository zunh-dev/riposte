# agent-sessions Specification

## Purpose

Manages multi-agent pull request workflow sessions across Claude Code, Antigravity, OpenAI Codex, and Grok Build, including provider capability gating, next-launch resolution, readiness diagnostics, Rex and non-Rex launch or attach handoff, and safe session stopping.

## Requirements

### Requirement: Four verified provider adapters and capability gating

Riposte MUST support four coding agent providers in canonical picker order: Claude (`claude`), Antigravity (`agy`), Codex (`codex`), and Grok (`grok`). Each provider MUST declare explicit capabilities for native JSON status, native background lifecycle, session-ID launch flags, and tool-free print reports. Only Claude MAY enable tool-free print reports (never using `--bare`), and Grok native background lifecycle MUST require `tmux` on `PATH`.

#### Scenario: Provider capabilities match verified CLI behavior

- **WHEN** Riposte inspects capabilities for Claude, Antigravity, Codex, and Grok on a host without `tmux`
- **THEN** only Claude reports native JSON status, native background support, and tool-free print-report support
- **AND** Antigravity, Codex, and Grok report tool-free print-report support disabled and Grok enables native background support only when `tmux` is present on `PATH`

### Requirement: Next-launch provider resolution and fallback chain

Riposte MUST resolve the next coding agent for a pull request independently of any active session in strict precedence order: explicit override, repository override, team override, then global default (defaulting to Claude). Resolution MUST return the winning provider, the winning source, the full lower-precedence fallback chain in order, and the effective finish mode (`hold` or `auto`).

#### Scenario: Next-launch resolution reports winning source and ordered fallbacks

- **WHEN** a pull request in `acme/api` (team `API` with agent Antigravity, repository `acme/api` with agent Codex, global default Claude) is resolved without an explicit override
- **THEN** Riposte resolves Codex from repository `acme/api` with ordered fallbacks Antigravity from team `API` followed by Claude from global default

### Requirement: Four-provider readiness and repository folder diagnostics

Riposte MUST probe all four providers in canonical picker order, reporting for each its binary name, readiness state (ready, missing binary, not signed in, missing skills, or skills version mismatch), plain-English reason, and exact remediation command. Riposte MUST also diagnose whether a pull request's repository is mapped and whether its local folder exists, never silently skipping an unavailable winning provider.

#### Scenario: Missing binary or repository folder blocks launch with exact remedy

- **WHEN** a user starts a workflow whose winning provider binary is absent from `PATH` or whose repository lacks a local folder mapping
- **THEN** Riposte refuses to launch a broken session and returns the exact missing prerequisite and remediation command without falling back silently to another provider

### Requirement: Contextual workflow eligibility enforcement

Before launching a workflow on a pull request with known metadata, Riposte MUST enforce contextual eligibility: `defend` is allowed only on the user's own open or draft pull requests, `attack` is allowed only on teammate or update-bot pull requests, and `fleche` is allowed only on update-bot pull requests. Closed or merged pull requests MUST be rejected.

#### Scenario: Ineligible workflow requests are rejected before launch

- **WHEN** a user invokes `riposte start defend acme/api#118` on a pull request authored by Jonas or `riposte start attack acme/web-app#95` on their own pull request
- **THEN** Riposte rejects the launch with a clear plain-English explanation and spawns no agent process

### Requirement: One active session per pull request and launch routing

Riposte MUST enforce at most one active session per pull request, focusing or attaching when a non-stopped session already exists. Inside Rex, new sessions MUST launch via `rex run --shell=none` (creating missing sessions via `rex new`), parse `block_ids` and `window_id` from JSON, label tabs deterministically (`/attack`, `/defend`, `/fleche` plus validated PR reference respecting `[look].agent_tab_owner`), and pass `--name` to Claude Code without PR titles.

#### Scenario: Starting on a pull request with an active session focuses instead of duplicating

- **WHEN** `riposte start attack acme/api#118` runs while Codex already has an active session linked to `acme/api#118`
- **THEN** Riposte focuses or attaches to the existing Codex session rather than launching a second session

#### Scenario: Newly launched workflow tabs receive deterministic labels respecting agent_tab_owner

- **WHEN** Riposte launches `/defend` on `acme/web-app#249` inside Rex with `agent_tab_owner = true` versus `agent_tab_owner = false`
- **THEN** Riposte passes `--label "/defend acme/web-app#249"` (or `"/defend web-app#249"` when `false`), renames the created Rex window to that exact label, passes `--name` with that label to Claude Code, and never includes pull request title text

### Requirement: Stable session identity on focus, attach, and stop

Focusing (`riposte go <pr>`), attaching, and stopping (`riposte stop <pr> [--yes]`) MUST target the stable local session identifier verified against its pull request. Inside Rex, Riposte MUST resolve the target block's owning `session_id` and `window_id`, scope `rex focus -s` and `rex block close -s` while clearing `REX_BLOCK`, pass `window_id` to `session.select`, skip `session.select` on focus failure or missing blocks, and require confirmation to stop unless `--yes` is given.

#### Scenario: Stale session target cannot stop a replacement session

- **WHEN** a stop or attach action targets an earlier local session identifier after that session ended and a new session linked to `acme/api#118`
- **THEN** Riposte rejects the stale target cleanly and leaves the replacement session untouched

#### Scenario: Rex focus falls back cleanly when Remote Control refuses

- **WHEN** `riposte go acme/web-app#95` attempts a Rex client session switch and Remote Control refuses
- **THEN** Riposte reports a clean target session-name hint without crashing or leaking escape sequences

#### Scenario: Cross-session Rex focus selects the exact sibling tab and skips missing blocks

- **WHEN** Riposte runs inside a separate Rex session and focuses `acme/web-app#252` while `acme/web-app#249` is active in the `web-app` session, or targets a closed block
- **THEN** Riposte resolves `#252`'s owning `session_id` and `window_id`, runs `rex focus -s <session_id> <block_id>`, and calls `rex do session.select session_id=<session_id> window_id=<window_id>`
- **AND** when the target block is absent or cannot be focused, Riposte returns a hint without calling `session.select`

### Requirement: Session listing CLI

`riposte sessions` MUST list linked agent sessions showing each session's provider, pull request, role, finish mode, sanitized status, and stable local session identifier, reporting clearly when no active sessions exist and sanitizing all displayed fields.

#### Scenario: Sessions command lists active linked workflows cleanly

- **WHEN** `riposte sessions` runs while Claude and Codex are linked to `acme/web-app#95` and `acme/api#118`
- **THEN** Riposte prints both sessions with provider, pull request, role, finish mode, status, and local session identifier and exits with code 0
