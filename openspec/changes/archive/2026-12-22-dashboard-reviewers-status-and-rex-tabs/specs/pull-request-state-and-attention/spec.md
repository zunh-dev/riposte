## REMOVED Requirements

### Requirement: Canonical coding agent catalog and session priority

**Reason**: Replaced with truthful agent liveness separation where stale waits or silent inactivity become unconfirmed (`{Agent} activity unknown`) rather than falsely claiming the agent stopped.
**Migration**: Callers distinguish `SessionSignal::Unconfirmed` from confirmed unexpected `SessionSignal::Stopped`.

## ADDED Requirements

### Requirement: Canonical coding agent catalog and truthful session liveness

The system MUST recognize Claude, Antigravity, Codex, and Grok in canonical order and resolve linked sessions in priority order: confirmed unexpected exit, permission prompt, sign-in prompt, open question, fresh open hold (`< 90 s`), fresh active watch (`< 90 s`), active work (`< 15 m`), and unconfirmed activity (`{Agent} activity unknown`) falling back to ordinary pull request classification.

#### Scenario: Terminal permission and open question take precedence over active work

- **WHEN** a linked Antigravity session reports active work while also holding an open question
- **THEN** the pull request is classified in "needs you" with status `Antigravity asks — <question>`
- **AND** if a terminal permission prompt is also active, the permission prompt takes precedence with status `Antigravity asks for permission`

#### Scenario: Stale wait or silent inactivity becomes unconfirmed rather than falsely stopped

- **WHEN** a linked Grok session has a watch or hold heartbeat at least 90 seconds old without a confirmed exit, or has been silent without affirmative work evidence for 15 minutes
- **THEN** the pull request falls back to ordinary pull request classification annotated with `Grok activity unknown` and is NOT flagged as stopped

#### Scenario: Confirmed unexpected exit places pull request in needs you

- **WHEN** a linked Claude session is confirmed to have exited unexpectedly
- **THEN** the pull request is classified in "needs you" with list status `Claude stopped`

## MODIFIED Requirements

### Requirement: Pull request blockers, readiness, and review progress

The system MUST compute blockers, typed overview facts, deduplicated pending review summaries (`team <slug>`, `You` for viewer, completeness metadata when truncated), and readiness items covering checks, approvals, independent change requests, informational pending reviews, merge conflicts, labeled review points (`1 open point`, `2 of 3 points resolved · 1 open`, `2 points resolved`), draft, and stacked bases, omitting review progress when total threads equal 0.

#### Scenario: Ready pull request reports passing readiness and resolved points

- **WHEN** an open non-draft pull request targeting the default branch has passing required checks, an approval from Mina, no merge conflicts, and 3 of 3 review points resolved
- **THEN** blockers are empty, readiness marks all required checks as passing with labeled `3 points resolved`, and review progress reports 3 of 3

#### Scenario: Pending review assignments and coexisting verdicts render independently without blocking merge readiness

- **WHEN** an approved pull request also has pending review requests for Aiko and team `WEB` (or coexisting approvals and change requests)
- **THEN** pending reviews render as `Pending reviews (2)  Aiko, team WEB` without independently blocking `is_merge_ready`, and coexisting approvals and change requests both appear in readiness

#### Scenario: Unreviewed pull request omits empty review progress

- **WHEN** a pull request has 0 total review threads
- **THEN** review progress is absent rather than reporting 0 of 0
