# Design

## Context

`crates/riposte-core` owns all pure domain rules with zero I/O, zero async runtime, zero wall-clock reads, and zero terminal UI dependencies (`docs/architecture.md`). Issue #6 builds the multi-agent model, pull request rules, working-hours calendar, and board classification layer on top of `safe-reading` (`clean` and `PrKey`). See `proposal.md` for motivation and `specs/pull-request-state-and-attention/spec.md` for normative behavior.

## Goals / Non-Goals

**Goals:**

- Pure, deterministic, `Serialize`/`Deserialize` domain structs and enums ready for consumption by CLI, Ratatui TUI, and a future native GUI without leaking terminal types into `riposte-core`.
- Exact plain-English status sentences matching `docs/design.md#words-and-symbols` and complete field coverage for the `#6 pure board` backend handoff.
- DST-safe working-hours elapsed calculation in `riposte-core::week` using explicit `jiff::Timestamp` and `jiff::tz::TimeZone` inputs so `#17` (weekly metrics) builds directly on the same calendar without duplication.
- 100% deterministic ordering with explicit tie-breakers (`group` -> wait duration/timestamp -> `PrKey`).

**Non-Goals:**

- GitHub GraphQL fetching, SQLite storage, or TOML config file loading (owned by `riposte-app` in #3, #4, #5).
- Alert deduplication/quiet hours (#16) and eight-week median/trend aggregation (#17).

## Decisions

### Shared `WorkingCalendar` in `riposte-core::week`

Working-hours arithmetic lives in `riposte-core::week` (re-exported where convenient in `board`) using `jiff::tz::TimeZone` and `jiff::tz::Disambiguation::Compatible` to resolve each local calendar day's `[start, end]` working window into exact UTC instants before clamping against `[from, to]`.

- **Why:** Computing working seconds in UTC instant space after per-day timezone disambiguation handles spring-forward gaps, fall-back ambiguous hours, weekends, and configured `days_off` cleanly without hidden system-clock reads.
- **Rust-specific concern:** Wall-clock calls (`Timestamp::now()`, `SystemTime::now()`) are completely absent from `riposte-core`; every time-sensitive function accepts `now: jiff::Timestamp` explicitly.

### Agent session signal priority and heartbeat threshold

`resolve_session_signal` evaluates a linked `AgentSessionState` in strict precedence: `Permission > SignIn > Question > Hold (fresh heartbeat < 90 s) > Active > Watch (fresh heartbeat < 90 s) > Stopped`. Merged and closed PRs bypass active-session classification so finished work stays in `DoneToday` (or excluded if closed/older).

- **Why:** Prevents an actively working or idle agent from hiding a pending human decision or crashed process (`docs/architecture.md#agent-state-resolution-rules`).

### Structured decision identity on questions and holds

`QuestionRecord` and `HoldRecord` carry opaque `id`, monotonic `revision`, `session_id`, and (for holds) full `head_sha`, distinct `review_lines` and `merge_plan`, readiness evidence, and `HoldVerification` (`Verified | CacheLag | Superseded | Offline | MissingEvidence`).

- **Why:** Matches `docs/design.md#backend-handoff` and guarantees frontends never parse approval text out of status sentences and never approve stale or unverified revisions.

### Explicit check knowledge (`Option<Vec<CheckStatus>>`)

Required checks distinguish `None` (unknown/unloaded) from `Some(vec![])` (known empty) and `Some(checks)` so readiness never silently treats missing data as passing checks.

## Risks / Trade-offs

- **Title prefix team matching heuristics** → Requiring `<KEY>-<digits>` at the start of the cleaned title (optionally inside `[...]` or `(...)`) avoids false matches on words sharing a prefix (such as `WEB` vs `WEBAPP`), while falling back cleanly to `[[team]].repos` for untitled PRs.
- **Role classification when viewer both reviewed and is re-requested** → Evaluating `FixesReadyToReview` ahead of `ReviewRequested` ensures follow-up pushes after feedback read as `Fixes ready to review` rather than a brand-new review request.
