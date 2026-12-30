## ADDED Requirements

### Requirement: Read-only repository merge-method and merge-queue metadata

Batched detail GraphQL queries MUST fetch read-only scalar fields `mergeCommitAllowed`, `squashMergeAllowed`, `rebaseMergeAllowed`, and `viewerDefaultMergeMethod` on each repository alongside `isMergeQueueEnabled` and `isInMergeQueue` on each pull request without increasing query point cost.

#### Scenario: Detail query decodes repository merge methods and merge-queue flags without extra GraphQL cost

- **WHEN** a batched detail response returns `mergeCommitAllowed = false`, `squashMergeAllowed = true`, `rebaseMergeAllowed = false`, `viewerDefaultMergeMethod = "SQUASH"`, `isMergeQueueEnabled = false`, and `isInMergeQueue = false`
- **THEN** Riposte records `repo_merge_methods` allowing only `Squash` with default `Squash` and `merge_queue_enabled = false`, `in_merge_queue = false`

### Requirement: Guarded direct merge execution via gh CLI

The system MUST isolate direct GitHub merges inside a single argv-only executor invoking `gh pr merge <number> --repo <owner>/<repo>` with `--match-head-commit <40-char-sha>` (and strategy flag unless queued) without a shell, `--admin`, `--auto`, `--delete-branch`, or a local repository folder, while keeping GraphQL strictly read-only.

#### Scenario: Guarded merge executor constructs shell-free SHA-pinned arguments and rejects invalid SHAs

- **WHEN** executing a direct squash merge for `acme/web-app#95` at a valid 40-character commit SHA versus an invalid or truncated SHA
- **THEN** the valid request invokes `gh pr merge 95 --repo acme/web-app --squash --match-head-commit <40-char-sha>` directly via argv without `--admin`, `--auto`, or `--delete-branch`
- **AND** a merge-queue request omits the merge strategy flag while retaining `--match-head-commit <40-char-sha>`
- **AND** an invalid or short commit SHA is rejected before spawning `gh`
