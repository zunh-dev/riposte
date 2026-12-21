# Tasks

## 1. Multi-agent models and session state resolution

- [x] 1.1 Implement `AgentProvider`, `Role`, `FinishMode`, `WorkflowKind`, versioned `QuestionRecord`, commit-pinned `HoldRecord`, `AgentSessionState`, and `resolve_session_signal` in `crates/riposte-core/src/agent.rs` and verify unit tests cover canonical picker order, binary/config IDs, decision verification guards, and full signal priority including the 90-second heartbeat boundary.

## 2. Pull request domain rules

- [x] 2.1 Implement `PullRequest` and pure rules (`is_update_bot`, `primary_role`, `eligible_workflows`, `blockers`, `readiness_items`, `review_progress`, `detect_news`, `count_rounds`, `first_human_review_at`) in `crates/riposte-core/src/pull.rs` and verify table-driven tests cover every role, workflow restriction, blocker, readiness state, news transition, and bot-vs-human round rule.

## 3. Working-hours calendar and board classification

- [x] 3.1 Implement DST-safe `WorkingSchedule`, `WorkingCalendar`, and compact age formatting in `crates/riposte-core/src/week.rs` and verify unit tests cover weekends, `days_off`, spring-forward/fall-back DST transitions, and `<1m`/`m`/`h`/`d` boundaries.
- [x] 3.2 Implement `AttentionGroup`, `TeamRule`, team assignment, `classify_board`, status sentences, ordering, 5-item `DoneToday` cap metadata, and unfiltered per-team `NeedsYou` counts in `crates/riposte-core/src/board.rs` and verify table-driven tests cover every attention group, role, status sentence, overdue boundary, team fallback, and tie-breaker.

## 4. Verification

- [x] 4.1 Run `mise run check` and `mise run audit` and verify all lints, tests, doctests, spec checks, doc checks, and dependency audits pass cleanly.

## Workflow follow-up

- Sync delta specs to `openspec/specs/pull-request-state-and-attention/spec.md` and archive the change to `openspec/changes/archive/2026-12-21-pull-request-state-and-attention/`.
- Verify `openspec validate --all --strict --no-interactive` passes cleanly.
