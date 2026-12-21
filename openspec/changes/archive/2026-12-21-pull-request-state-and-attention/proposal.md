# Proposal

## Why

Issue #6 requires deterministic, pure domain rules that turn pull request facts and coding agent session signals into attention groups, wait ordering, overdue indicators, review progress, blockers, news, rounds, and plain-English status sentences. Implementing these rules in `riposte-core` ensures the CLI, TUI dashboard, and future desktop GUI share identical behavior without any I/O or hidden wall clock.

## What Changes

- Define multi-agent provider metadata in canonical picker order (Claude, Antigravity, Codex, Grok), workflow kinds (Attack, Defend, Flèche), roles (author, reviewer, lander), finish modes (hold, auto), versioned question and hold records, and deterministic agent-state resolution rules.
- Define pure pull request domain models and rules for update-bot detection, role and workflow eligibility, blockers and readiness checklists, review point progress, per-role news detection, review round counting, and first human review tracking.
- Define a DST-safe working-hours calendar and compact age formatter reusable by both overdue evaluation and future weekly metrics.
- Define pure board classification rules that assign teams, group every pull request into exactly one attention group (`Needs you`, `With agent`, `Waiting`, `Done today`), produce plain-English status sentences matching `docs/design.md`, sort deterministically, enforce the 5-item default `Done today` cap metadata, and compute unfiltered per-team `Needs you` counts.

## Capabilities

### New Capabilities

- `pull-request-state-and-attention`: Classifies pull requests and linked coding agent sessions into attention groups with deterministic ordering, working-hours overdue evaluation, workflow eligibility, blockers, readiness, news, review rounds, and plain-English status sentences.

### Modified Capabilities

None.

## Impact

- Pure domain modules in `crates/riposte-core`: `agent.rs`, `pull.rs`, `board.rs`, and working-hours calendar support in `week.rs`.
- Comprehensive table-driven unit tests proving every group, role, priority rule, overdue boundary, team assignment fallback, and zero-hidden-clock determinism.
- Provides the pure domain contract consumed by `riposte-app` workflows (#5, #7, #9, #13, #17) and `riposte-tui` (#14, #15).
