# Proposal: Dashboard Reviewers, Status Overview, Rex Tab Naming, and Truthful Agent Liveness

## Why

Daily use of Riposte across multiple concurrent pull requests and Rex sessions surfaced six concrete usability and correctness gaps:

1. **Rex tab targeting landed on the wrong sibling tab.** `rex focus` and `rex block close` omitted `-s <session_id>` while inheriting Riposte's own `REX_BLOCK`, causing cross-session block lookups to fail, and `rex do session.select` omitted `window_id`, opening whichever tab was last active in the target session. `rex run --json` also returned `block_ids: ["block:..."]` with colon prefixes that `parse_rex_id_field` rejected.
2. **Assigned reviewers were invisible in Details and History.** GitHub already returns `reviewRequests`, `ReviewRequestedEvent`, and `ReviewDismissedEvent` targets, yet Details only displayed approval counts and History discarded reviewer and actor names.
3. **Active agents were falsely flagged as stopped.** Hand-started `riposte state` left `activity = None`, and `riposte watch` cleared `activity = None` on entry and cleared `watching = false` on normal wakeup—causing `resolve_session_signal` to immediately report `{Agent} stopped` while the agent was actively working.
4. **Agent tab names were inconsistent and always included the repository owner.** Riposte never passed a Rex window/block label or Claude `--name`, letting free-form AI titles vary across tabs, with no setting to hide the repository owner prefix (`acme/web-app#249` vs `web-app#249`).
5. **The green progress bar and bare `2/2` counter drew visual noise without clarity.** A filled block meter beside an unlabeled fraction added distraction without explaining whether points were open or resolved.
6. **Left-pane PR rows omitted readiness context.** Especially under `With agent`, rows showed only the agent verb (`Claude is watching`) with no at-a-glance checks, approval, or review-point summary.

## What Changes

- **Rex tab targeting and deterministic workflow tab naming:** Resolve any Rex block's live `(session_id, window_id, block_id)` via `REX_BLOCK=<block_id> rex whoami --json` (with `rex ls --json` + `rex block ls -s <id> --json` fallback), scope `rex focus -s` and `rex block close -s`, pass `window_id` to `rex do session.select`, parse colon-prefixed `block_ids` arrays, and label newly launched workflow tabs deterministically as `/attack <ref>`, `/defend <ref>`, or `/fleche <ref>` via `rex run --label`, `rex window rename`, and `claude --name`.
- **Configuration option `[look].agent_tab_owner`:** Add strict boolean `agent_tab_owner` (default `true`) under `[look]` to toggle including or omitting the repository owner in newly launched agent tab names.
- **Assigned reviewers in Details and named reviewer events in History:** Capture `reviewRequests` completeness (`totalCount`, `pageInfo { hasNextPage }`), render independent review facts (approvals, change requests, and informational `Pending reviews (N)`) in wide, medium, and phone Details, and display explicit reviewer/actor names in History (`Asked Aiko to review`, `Asked team WEB to review`, `Asked you to review`, `Mina's review dismissed by Jonas`).
- **Redesigned PR list rows and shared readiness overview:** Remove the `████` progress bar and bare `resolved/total` fraction from the board and Find results; replace with labeled review-point counts (`1 open point`, `2 points resolved`), full-width line-2 status + typed readiness overview clauses (`Claude is watching · Checks pass · No approvals`), and adaptive shedding tiers across 38–256 columns, mirrored in plain `riposte list`.
- **Truthful agent activity and confirmed unexpected-stop detection:** Separate active workflow phases, waiting helpers, unconfirmed inactivity (`{Agent} activity unknown` after 15 minutes without affirmative work evidence, restoring ordinary PR classification with zero stopped alert), and confirmed unexpected exits (via live native status or two consecutive complete Rex inventories 30 seconds apart), while failing closed on expired holds (`>= 90s`).

## Capabilities

### Modified Capabilities

- `agent-sessions`: Cross-session Rex block resolution, exact `session_id`/`window_id` tab focus, colon-prefixed `block_ids` parsing, deterministic workflow tab labels, and live session liveness probing.
- `alerts-and-terminals`: Fire stopped `Person needed` alerts only on confirmed unexpected exits, never on normal wakeups or unconfirmed inactivity.
- `configuration`: Add `[look].agent_tab_owner` boolean setting (default `true`) with live reload.
- `dashboard-baseline`: Remove progress bars and bare fractions, specify labeled review points, full-width line-2 status + readiness overview, updated shedding tiers, assigned reviewers in Details, and named History events.
- `dashboard-interactions-and-phone`: Adaptive Details History stacking, full reviewer wrapping, wrapped-card hit tests, expired-hold fail-closed refusal, and safe stopped-session recovery.
- `github-read-only-refresh`: Fetch `reviewRequests` completeness metadata (`totalCount`, `pageInfo { hasNextPage }`) and mark overview-only vs detailed snapshots accurately.
- `local-store`: Persist `unexpected_exit_at` lifecycle evidence for confirmed unexpected stops while releasing the active PR reservation for replacements.
- `pull-request-state-and-attention`: Independent review facts, pending review summaries, labeled review-point wording, typed overview facts, `SessionSignal::Unconfirmed`, and 15-minute activity freshness.
- `skill-workflow-cli`: Default hand-started `state` to active `Working` and atomically resume `Working` when `watch` or `hold` exits normally.
- `ui-backend-and-list`: Expose `agent_tab_owner`, structured overview facts, pending review summaries, unconfirmed/stopped session metadata, 30-second live liveness polling, and plain `riposte list` parity.

## Impact

- Pure domain types and rules in `crates/riposte-core` (`pull`, `agent`, `board`, `alert`).
- Application layer in `crates/riposte-app` (`config`, `github`, `store`, `flows`, `agent`, `backend`, `demo`).
- Terminal UI and golden snapshots in `crates/riposte-tui` (`views`, `dialogs`, `app`, `theme`, `tests/golden_*`).
- CLI output in `crates/riposte` (`main.rs`).
- Documentation in `docs/design.md`, `docs/configuration.md`, `docs/product.md`, and `docs/architecture.md`.
