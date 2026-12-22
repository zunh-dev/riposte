## MODIFIED Requirements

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
