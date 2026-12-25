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

#### Scenario: Unstable merge state distinguishes pending optional checks from failures

- **WHEN** an open pull request reports unstable mergeability with complete check evidence showing zero failing checks and at least one pending non-required check
- **THEN** `is_merge_ready` stays false, readiness reports pending `Checks running` rather than failing `Check failures reported`, and board classification treats the checks as non-urgent `Checks running` (`Waiting` for author and lander roles) without duplicating `Checks running` when required checks are already running
- **AND** when any loaded check is failing or check evidence is missing or contains no pending checks to explain unstable mergeability, readiness reports failing `Check failures reported` and board classification surfaces urgent `Checks failing`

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
