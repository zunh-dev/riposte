## MODIFIED Requirements

### Requirement: Pull request blockers, readiness, and review progress

The system MUST model mergeability (`Mergeable`, `Conflicting`, `Behind`, `Blocked`, `Unstable`, `Unknown`) keeping `is_merge_ready` fail-closed on `Mergeable` with complete check, review, and thread evidence. It MUST compute blockers, typed readiness items, pending review summaries, total and viewer-initiated thread summaries with completeness flags, and blocker-first `RowStatus` explanations without emitting redundant satisfied facts or bogus `Merge status pending`.

#### Scenario: Ready pull request reports passing readiness and resolved points

- **WHEN** an open non-draft pull request targeting the default branch has passing required checks, an approval from Mina, clean mergeability, and 3 of 3 review threads resolved
- **THEN** blockers are empty, `is_merge_ready` is true, readiness marks required checks passing with 3 threads resolved, and `RowStatus` reports `Ready to merge`

#### Scenario: Pending review assignments and coexisting verdicts render independently without blocking merge readiness

- **WHEN** an approved pull request also has pending review requests for Aiko and team `WEB` (or coexisting approvals and change requests)
- **THEN** pending reviews render as `Pending reviews (2)  Aiko, team WEB` without independently blocking `is_merge_ready`, and coexisting approvals and change requests both appear in readiness

#### Scenario: Unreviewed pull request omits empty review progress

- **WHEN** a pull request has 0 total review threads
- **THEN** review progress is absent rather than reporting 0 of 0

#### Scenario: Protected branch awaiting approval explains the wait without bogus merge pending noise

- **WHEN** an open non-draft pull request has passing required checks, `Mergeability::Blocked`, zero approvals, and pending review requests for Aiko and team `WEB`
- **THEN** `is_merge_ready` is false, board `RowStatus` explains `Waiting for 2 reviews` without mentioning `Checks pass` or `Merge status pending`, and Details omits redundant generic merge obstacle lines while showing checks, approvals, and `Pending reviews (2)  Aiko, team WEB`
- **AND** when `Mergeability::Blocked` has no other active blocker, both board and Details surface `Blocked by repo rules`

#### Scenario: Teammate pull request tracks viewer-initiated threads and effective verdicts accurately

- **WHEN** a teammate pull request has viewer-initiated threads open, later resolved with new commits pushed, or an effective viewer approval followed by a comment-only review
- **THEN** open viewer threads report `You have N open threads`, pushed fixes with resolved viewer threads report `Review changes` with `Your N threads resolved`, an effective approval remains intact after a comment-only review reporting `You approved` plus the next remaining condition, and truncated or missing thread authorship never invents personal thread counts

#### Scenario: With-agent rows lead with the immediate PR blocker and concise provider activity

- **WHEN** a linked coding agent session has a fresh watch heartbeat versus active fixing or reviewing work on an open pull request
- **THEN** the pull request stays in `Delegated` with the underlying role-specific blocker as its primary status and displays `{Provider} watching` (`Claude watching`) on the desktop and terminal dashboards when monitoring or `{Provider} {verb}` (`Codex fixing`, `Grok reviewing`) when actively working
- **AND** an unconfirmed session falls back to ordinary classification with `{Agent} activity unknown`, while an agent interruption (`stopped`, `permission`, `sign-in`, `question`, `hold`) owns the status line cleanly without trailing readiness filler

#### Scenario: Incomplete or overview-only snapshots fail closed without false readiness claims

- **WHEN** a pull request snapshot is overview-only (`detail_loaded = false`) or has truncated reviews or review threads
- **THEN** `is_merge_ready` is false and the system reports explicit incomplete-data wording (`Details pending`, `Reviews incomplete`, `Threads incomplete`, or `At least N open threads`) rather than `Ready to merge`, `Package update ready`, or invented exact unresolved counts

### Requirement: Attention grouping, plain-English statuses, ordering, and overdue tracking

The system MUST place each open or merged-today pull request into exactly one group ordered "needs you", "delegated", "waiting", then "done today", sort "needs you" longest working-time wait first, sort "done today" most recently merged first with a default visible cap of 5, exclude closed and older merged pull requests, and mark "needs you" items overdue when elapsed working hours are greater than or equal to the configured threshold (default 8 hours).

#### Scenario: Working-hours overdue boundary skips weekends and days off

- **WHEN** a pull request enters "needs you" at 16:00 Friday under 09:00–17:00 Monday–Friday working hours with an 8-hour response threshold
- **THEN** at 10:00 Monday the working wait is 2 hours (not overdue) and at 16:00 Monday the working wait is 8 hours (marked overdue)

#### Scenario: Done today excludes earlier days and exposes 5-item default cap

- **WHEN** 6 pull requests merged today and 1 pull request merged yesterday in the user's local timezone
- **THEN** the yesterday pull request is excluded, all 6 merged-today pull requests appear newest-first in "done today", and the default unexpanded view shows the 5 most recently merged

### Requirement: Versioned question and commit-pinned hold records

The system MUST track each agent question and go-ahead hold with an opaque identifier and revision scoped to a session, keep proposed approval review lines distinct from merge plans, and allow go-ahead confirmation only when the hold is open, verified against fresh evidence, and matches the exact identifier, revision, session, and full head commit SHA.

#### Scenario: Combined flèche hold carries distinct review lines and merge plan

- **WHEN** a Grok session holds for approval and merge on `acme/design-kit#64`
- **THEN** the hold preserves both the exact review lines and the merge method and base branch separately and reports status `Grok asks to approve and merge`

#### Scenario: Unverified or superseded hold blocks confirmation

- **WHEN** a hold's verification state is cache lag, superseded, offline, or missing evidence, or the target revision or commit SHA differs
- **THEN** go-ahead confirmation is rejected
