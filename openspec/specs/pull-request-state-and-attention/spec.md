# pull-request-state-and-attention Specification

## Purpose

Deterministically classifies pull requests and linked multi-agent sessions into attention groups with plain-English status sentences, working-hours overdue tracking, blockers, news, review rounds, and team counts.

## Requirements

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

### Requirement: Versioned question and commit-pinned hold records

The system MUST track each agent question and go-ahead hold with an opaque identifier and revision scoped to a session, keep proposed approval review lines distinct from merge plans, and allow go-ahead confirmation only when the hold is open, verified against fresh evidence, and matches the exact identifier, revision, session, and full head commit SHA.

#### Scenario: Combined flèche hold carries distinct review lines and merge plan

- **WHEN** a Grok session holds for approval and merge on `acme/design-kit#64`
- **THEN** the hold preserves both the exact review lines and the merge method and base branch separately and reports status `Grok asks to approve and merge`

#### Scenario: Unverified or superseded hold blocks confirmation

- **WHEN** a hold's verification state is cache lag, superseded, offline, or missing evidence, or the target revision or commit SHA differs
- **THEN** go-ahead confirmation is rejected

### Requirement: Contextual role and workflow eligibility

The system MUST allow "defend" only on pull requests authored by the user, "attack" only on teammate or update-bot pull requests, and "flèche" only on open pull requests authored by Renovate, Dependabot, or a configured update bot, while disallowing all workflows on closed or merged pull requests.

#### Scenario: Teammate and own pull requests expose only applicable workflows

- **WHEN** evaluating workflows for an open pull request authored by the user versus an open pull request authored by Mina
- **THEN** the user's own pull request allows only "defend" and Mina's pull request allows only "attack"

#### Scenario: Update-bot pull requests allow flèche and attack

- **WHEN** evaluating workflows for an open pull request authored by Renovate or a configured update bot
- **THEN** the pull request allows "flèche" and "attack" and disallows "defend"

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

### Requirement: Role-specific news detection and review round counting

The system MUST detect pull request changes since a role's last seen marker for author, reviewer, and lander roles, count a review round whenever a non-author human or bot raises points followed by pushed fixes, and exclude bots from counting as the first human review.

#### Scenario: Bot remarks count as review rounds but not as first human review

- **WHEN** an automated review bot raises review points, the author pushes a fix commit, and Mina later submits a human review
- **THEN** the round count increments by 1 for the bot feedback cycle and the first human review timestamp is Mina's review

#### Scenario: Author and reviewer detect relevant news after last seen marker

- **WHEN** new commits arrive after a reviewer's previous seen marker or new review points and failing checks arrive after an author's seen marker
- **THEN** news detection reports the new commits to the reviewer and the new feedback and failing checks to the author

### Requirement: Team assignment and unfiltered attention counts

The system MUST map each pull request to a team by matching a configured team key prefix (`KEY-<digits>`) in the cleaned title in configuration order, falling back to configured repository mappings, leaving unmatched pull requests under `All` only, and computing `All` and per-team "needs you" counts before filtering.

#### Scenario: Title key prefix wins over repository fallback

- **WHEN** a pull request in `acme/api` is titled `WEB-311 Mark months held` and teams `WEB` (repo `acme/web-app`) and `API` (repo `acme/api`) are configured
- **THEN** the pull request is assigned to team `WEB`

#### Scenario: Per-team counts reflect all pull requests before filtering

- **WHEN** 3 pull requests need attention across teams `WEB`, `API`, and an unmatched repository
- **THEN** `All` reports 3, `WEB` reports 1, `API` reports 1, and `KIT` reports 0 regardless of active team selection

### Requirement: Attention grouping, plain-English statuses, ordering, and overdue tracking

The system MUST place each open or merged-today pull request into exactly one group ordered "needs you", "delegated", "waiting", then "done today", sort "needs you" longest working-time wait first, sort "done today" most recently merged first with a default visible cap of 5, exclude closed and older merged pull requests, and mark "needs you" items overdue when elapsed working hours are greater than or equal to the configured threshold (default 8 hours).

#### Scenario: Working-hours overdue boundary skips weekends and days off

- **WHEN** a pull request enters "needs you" at 16:00 Friday under 09:00–17:00 Monday–Friday working hours with an 8-hour response threshold
- **THEN** at 10:00 Monday the working wait is 2 hours (not overdue) and at 16:00 Monday the working wait is 8 hours (marked overdue)

#### Scenario: Done today excludes earlier days and exposes 5-item default cap

- **WHEN** 6 pull requests merged today and 1 pull request merged yesterday in the user's local timezone
- **THEN** the yesterday pull request is excluded, all 6 merged-today pull requests appear newest-first in "done today", and the default unexpanded view shows the 5 most recently merged

### Requirement: Configured-repository inclusion for update-bot pull requests

For open update-bot pull requests where the viewer is not the author, has no direct or team review request, has not previously submitted a review, and has no active linked agent session, board classification MUST include the pull request only when its repository matches a configured repository (`[[team]].repos` or `[[repo]].name`, case-insensitively). Under a minimal `owners`-only configuration with no configured repositories, unrequested and unreviewed update-bot pull requests MUST be excluded.

#### Scenario: Unconfigured-repository update-bot pull requests are excluded unless viewer is involved

- **WHEN** `acme/web-app` is configured via `[[team]].repos` or `[[repo]]` and `acme/other-tool` is not configured, and both have open Dependabot pull requests
- **THEN** the `acme/web-app` Dependabot pull request appears in "needs you" as `Package update ready`
- **AND** an unrequested, unreviewed `acme/other-tool` Dependabot pull request is excluded from the board
- **AND** an `acme/other-tool` Dependabot pull request where the viewer's review is requested, previously reviewed by the viewer, or linked to an active session still appears

#### Scenario: Minimal owners-only configuration excludes unrequested org-wide bot pull requests

- **WHEN** no `[[team]].repos` and no `[[repo]]` entries are configured and an open Renovate pull request exists in `acme/other-tool` without viewer review request, prior review, or active session
- **THEN** the board excludes that pull request

### Requirement: Author pull requests requiring approval without pending reviewers

When an open, non-draft pull request authored by the user has complete evidence, no higher-priority blocker or running checks, fewer effective approvals than required, and zero pending review requests, the system MUST classify it in "needs you" with primary status `No reviewer requested` (compact `Request review`), and MUST keep it in "waiting" when review requests are truncated, incomplete, or non-empty.

#### Scenario: Open authored pull request with no reviewer requested enters needs you

- **WHEN** an open, non-draft pull request authored by the user has passing required checks, complete detail, review, thread, and review-request evidence, requires 1 approval, has 0 approvals, and has 0 pending reviewers
- **THEN** the pull request is classified in "needs you" with primary status `No reviewer requested` (compact `Request review`)
- **AND** no "new" interruption alert is emitted for the user's own pull request

#### Scenario: Partially approved authored pull request with no pending reviewers reports missing approvals

- **WHEN** an open, non-draft pull request authored by the user requires 2 approvals, has 1 effective approval from Mina, has complete review-request evidence with 0 pending reviewers, and has no higher-priority blockers or running checks
- **THEN** the pull request is classified in "needs you" with primary status `No reviewer requested` and secondary clause `Needs 1 more approval`

#### Scenario: Truncated review requests, active reviewers, drafts, and running checks stay in waiting

- **WHEN** an open pull request authored by the user requires approval and either has at least one pending user or team reviewer, has truncated or incomplete review-request evidence, is an overview-only snapshot, is a draft, or has required or optional checks still running
- **THEN** the pull request remains in "waiting" rather than reporting `No reviewer requested`

### Requirement: Merge-queue exclusion and repository merge-method capabilities

The system MUST model repository allowed merge methods with optional viewer default and pull request merge-queue flags (`merge_queue_enabled`, `in_merge_queue`), returning `false` from `is_merge_ready` whenever `in_merge_queue` is true.

#### Scenario: Pull request already in merge queue is not merge-ready

- **WHEN** an open non-draft pull request targeting the default branch has passing checks, required approvals, clean mergeability, zero open threads, and `in_merge_queue = true`
- **THEN** `is_merge_ready` is false and the pull request is not eligible for direct merge

### Requirement: Pure direct-merge eligibility for idle author pull requests

The system MUST allow direct merge ONLY when `is_merge_ready` is true, `head_sha` is a valid 40-character lowercase hex SHA, no active session, open question, or open hold exists, a merge queue or allowed method is available, and either the viewer is the author without read-only permission OR the PR is maintainer-landed by a reviewer with confirmed merge permission (`Write`, `Maintain`, or `Admin`) and at least one effective approval.

#### Scenario: Author-owned ready pull request without active session is eligible for direct merge

- **WHEN** an open non-draft pull request authored by the viewer has `is_merge_ready = true`, a valid 40-character `head_sha`, allowed squash merge, no read-only viewer permission, and no active session, open hold, or open question
- **THEN** direct-merge eligibility returns true
- **AND** when `viewer_permission` is `Read` or `Triage`, direct-merge eligibility returns false

#### Scenario: Approved maintainer-landed pull request with merge permission is eligible for direct merge

- **WHEN** an idle open non-draft maintainer-landed pull request has `is_merge_ready = true`, a valid 40-character `head_sha`, allowed squash merge, `viewer_permission = Admin`, and at least one effective approval
- **THEN** direct-merge eligibility returns true
- **AND** an unapproved pull request (even with zero required approvals) or a pull request with missing or read-only `viewer_permission` returns false

#### Scenario: Teammate, bot, draft, stacked, queued, or session-bound pull requests are ineligible

- **WHEN** evaluating direct-merge eligibility for an author-landed teammate pull request, an update-bot pull request, a draft or stacked pull request, a pull request with an active session or open hold, or a pull request with an invalid or short commit SHA
- **THEN** direct-merge eligibility returns false

### Requirement: Maintainer landing ownership and external-contributor classification

The system MUST model repository viewer permission, pull request author association, cross-repository origin, and landing ownership (`author` vs `maintainer`), treating non-member associations or cross-repository pull requests with unknown association as external contributor pull requests while excluding trusted org/member forks.

#### Scenario: External fork contributor and maintainer repository resolve to maintainer landing

- **WHEN** evaluating a non-author human pull request from a first-time fork contributor on a repository where the viewer has `Write` or `Admin` permission, or any human pull request on a repository configured with `maintainer = true`
- **THEN** landing ownership resolves to `maintainer` and the viewer is eligible to land when `viewer_permission` confirms `Write`, `Maintain`, or `Admin`
- **AND** a fork pull request authored by a repository `Member` on a non-maintainer repository resolves to `author` landing

#### Scenario: Read-only external authored pull request waits on maintainer to merge

- **WHEN** an open non-draft pull request authored by the viewer on a repository where `viewer_permission` is `Read` or `Triage` satisfies all merge readiness checks
- **THEN** the pull request is classified in "waiting" with status `Waiting for maintainer to merge` rather than `Ready to merge` in "needs you"

### Requirement: Maintainer triage and merge-ready reviewer classification

Open pull requests in `maintainer = true` repositories MUST appear on the board even without prior viewer involvement, classifying unreviewed PRs with complete thread evidence and zero open threads or change requests in "needs you" as `Needs triage`, and classifying approved, merge-ready maintainer-landed PRs with viewer merge access in "needs you" as `Ready to merge`.

#### Scenario: Unreviewed external pull request on a maintainer repository enters needs you for triage

- **WHEN** an external contributor opens an unrequested pull request on a `maintainer = true` repository with zero reviews, zero change requests, complete review-thread evidence, and zero open threads
- **THEN** the pull request appears in "needs you" with primary status `Needs triage` (with `Checks failed` or `Merge conflicts` as secondary context when present)
- **AND** if review threads are truncated (`threads_truncated = true`), the pull request falls through to incomplete evidence rather than `Needs triage`
- **AND** if another reviewer has already requested changes or opened unresolved threads without viewer involvement, the pull request stays in "waiting"

#### Scenario: Approved maintainer-landed pull request moves to needs you ready to merge

- **WHEN** a maintainer-landed reviewer pull request has at least one effective approval, passes all merge readiness checks, and confirms `viewer_permission` is `Write`, `Maintain`, or `Admin`
- **THEN** the pull request is classified in "needs you" with primary status `Ready to merge` (and secondary `You approved` when the viewer approved) instead of `Waiting for author to merge`
- **AND** when `viewer_permission` is `Read`, `Triage`, or absent, the pull request stays in "waiting"
