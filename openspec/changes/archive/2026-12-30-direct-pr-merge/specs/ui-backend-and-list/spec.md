## ADDED Requirements

### Requirement: Direct commit-pinned pull request merge action

The UI backend MUST support `UserAction::MergePullRequest` carrying validated `pr_key`, full 40-character `head_sha`, `base_branch`, and optional `MergeMethod`. Live mode MUST verify fresh read-only GitHub state before invoking the guarded `gh pr merge` executor and refresh afterward; demo mode MUST validate and merge purely in memory.

#### Scenario: Live direct merge verifies fresh state, merges, and refreshes board

- **WHEN** a client dispatches `UserAction::MergePullRequest` for an idle ready-to-merge author pull request matching the fresh commit SHA, base branch, and allowed merge method
- **THEN** the live backend performs a fresh read-only detail check, invokes the guarded `gh pr merge --match-head-commit <sha>`, refreshes the pull request, and returns `ActionOutcome::Accepted`

#### Scenario: Live direct merge refuses stale commits, changed targets, disallowed methods, or active sessions

- **WHEN** a fresh pre-flight check detects a new head commit, retargeted base branch, lost readiness, disallowed merge method, or an active linked session
- **THEN** the live backend does NOT invoke `gh pr merge` and returns `ActionOutcome::Stale` or `ActionOutcome::Refused` with a plain-English explanation while publishing the updated snapshot

#### Scenario: Demo backend merges an eligible ready pull request offline in memory

- **WHEN** a client dispatches `UserAction::MergePullRequest` against `DemoBackend` for an idle ready-to-merge author pull request with matching SHA, base branch, and allowed method
- **THEN** `DemoBackend` marks the pull request merged in memory, moves it into `Done today`, increments snapshot generation, and performs zero external I/O
