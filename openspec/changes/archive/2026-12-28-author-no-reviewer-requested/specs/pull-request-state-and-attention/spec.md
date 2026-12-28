# Spec Delta

## ADDED Requirements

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
