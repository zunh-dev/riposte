## ADDED Requirements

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

Open pull requests in `maintainer = true` repositories MUST be included on the board even without a review request or prior review, classifying unreviewed incoming pull requests without active change requests or open threads in "needs you" as `Needs triage`, and classifying approved, merge-ready maintainer-landed pull requests where the viewer has merge permission in "needs you" as `Ready to merge`.

#### Scenario: Unreviewed external pull request on a maintainer repository enters needs you for triage

- **WHEN** an external contributor opens an unrequested pull request on a `maintainer = true` repository with zero reviews, zero change requests, and zero open threads
- **THEN** the pull request appears in "needs you" with primary status `Needs triage` (with `Checks failed` or `Merge conflicts` as secondary context when present)
- **AND** if another reviewer has already requested changes or opened unresolved threads without viewer involvement, the pull request stays in "waiting"

#### Scenario: Approved maintainer-landed pull request moves to needs you ready to merge

- **WHEN** a maintainer-landed reviewer pull request has at least one effective approval, passes all merge readiness checks, and confirms `viewer_permission` is `Write`, `Maintain`, or `Admin`
- **THEN** the pull request is classified in "needs you" with primary status `Ready to merge` (and secondary `You approved` when the viewer approved) instead of `Waiting for author to merge`
- **AND** when `viewer_permission` is `Read`, `Triage`, or absent, the pull request stays in "waiting"

## MODIFIED Requirements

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
