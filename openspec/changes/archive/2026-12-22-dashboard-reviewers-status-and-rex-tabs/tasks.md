# Tasks

- [x] 1.1 Fix cross-session Rex block resolution (`whoami --json` + `block ls` fallback), `-s <session_id>` scoping on `rex focus` and `rex block close`, `window_id` on `rex do session.select`, and colon-prefixed `block_ids` JSON parsing.
- [x] 1.2 Add deterministic workflow tab naming (`format_agent_tab_label`), `[look].agent_tab_owner` config setting (default `true`), `rex run --label`, `rex window rename`, and `claude --name`.
- [x] 2.1 Add `reviewRequests` completeness fields (`totalCount`, `pageInfo.hasNextPage`) and `detail_loaded` tracking to `riposte-core::pull` and `riposte-app::github`.
- [x] 2.2 Implement `summarize_pending_reviews`, independent review facts in `readiness_items`, labeled review-point wording, and typed `OverviewFact` list in `riposte-core::board`.
- [x] 3.1 Implement truthful agent liveness in `riposte-core::agent`, `riposte-core::board`, `riposte-core::alert`, `riposte-app::store` (migration v6), `riposte-app::flows`, `riposte-app::agent`, and `riposte-app::backend` (30s live liveness polling, 15m unconfirmed fallback, 2-observation Rex exit confirmation, expired-hold fail-closed guard).
- [x] 4.1 Redesign `riposte-tui` PR list rows (drop green bar and bare fraction, full-width line-2 status + readiness overview, adaptive shedding tiers across 38–256 columns), Details assigned reviewers and named History events, stopped/unconfirmed recovery UX, and plain `riposte list` parity.
- [x] 4.2 Update `DemoBackend` fixtures, `insta` golden snapshots, and add comprehensive unit/width/contrast/liveness tests.
- [x] 5.1 Update `docs/design.md`, `docs/configuration.md`, `docs/product.md`, and `docs/architecture.md`, archive OpenSpec change, bump to `v0.5.0`, and pass `mise run check` and `mise run audit`.
