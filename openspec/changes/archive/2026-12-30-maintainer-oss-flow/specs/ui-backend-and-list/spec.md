## ADDED Requirements

### Requirement: External-contributor finish-mode safety clamp

When computing next-launch resolution for an open pull request from an external contributor, the UI backend MUST default `effective_finish` to `hold` even if the assigned team configures `finish = "auto"`, while still permitting explicit user-confirmed auto starts.

#### Scenario: External fork pull request defaults to hold on an auto-finish team

- **WHEN** team `API` sets `finish = "auto"` and an external contributor opens a fork pull request assigned to team `API`
- **THEN** the published detail snapshot resolves `next_launch.effective_finish` to `hold` rather than `auto`

## MODIFIED Requirements

### Requirement: Direct commit-pinned pull request merge action

The UI backend MUST support `UserAction::MergePullRequest` carrying validated `pr_key`, full 40-character `head_sha`, `base_branch`, and optional `MergeMethod` for eligible author-owned and approved maintainer-landed PRs. Live mode MUST verify fresh read-only GitHub state (including merge permission and non-author approval) before invoking guarded `gh pr merge` and refresh afterward; demo mode MUST validate and merge purely in memory.

#### Scenario: Live direct merge verifies fresh state, merges, and refreshes board

- **WHEN** a client dispatches `UserAction::MergePullRequest` for an idle ready-to-merge author pull request or an idle approved maintainer-landed pull request with confirmed merge permission matching the fresh commit SHA, base branch, and allowed merge method
- **THEN** the live backend performs a fresh read-only detail check, invokes the guarded `gh pr merge --match-head-commit <sha>`, refreshes the pull request, and returns `ActionOutcome::Accepted`

#### Scenario: Live direct merge refuses stale commits, changed targets, disallowed methods, or active sessions

- **WHEN** a fresh pre-flight check detects a new head commit, retargeted base branch, lost readiness, disallowed merge method, or an active linked session
- **THEN** the live backend does NOT invoke `gh pr merge` and returns `ActionOutcome::Stale` or `ActionOutcome::Refused` with a plain-English explanation while publishing the updated snapshot

#### Scenario: Live direct merge refuses read-only permissions, unapproved reviewer PRs, or non-maintainer teammate PRs

- **WHEN** a fresh pre-flight check detects read-only viewer permission on an authored PR, missing/read-only permission or zero approvals on a maintainer-landed PR, or an author-landed teammate PR
- **THEN** the live backend does NOT invoke `gh pr merge` and returns `ActionOutcome::Refused` with a plain-English explanation while publishing the updated snapshot

#### Scenario: Demo backend merges an eligible ready pull request offline in memory

- **WHEN** a client dispatches `UserAction::MergePullRequest` against `DemoBackend` for an idle eligible ready-to-merge pull request with matching SHA, base branch, and allowed method
- **THEN** `DemoBackend` marks the pull request merged in memory, moves it into `Done today`, increments snapshot generation, and performs zero external I/O
