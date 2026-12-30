## ADDED Requirements

### Requirement: Merge-queue exclusion and repository merge-method capabilities

The system MUST model repository allowed merge methods with optional viewer default and pull request merge-queue flags (`merge_queue_enabled`, `in_merge_queue`), returning `false` from `is_merge_ready` whenever `in_merge_queue` is true.

#### Scenario: Pull request already in merge queue is not merge-ready

- **WHEN** an open non-draft pull request targeting the default branch has passing checks, required approvals, clean mergeability, zero open threads, and `in_merge_queue = true`
- **THEN** `is_merge_ready` is false and the pull request is not eligible for direct merge

### Requirement: Pure direct-merge eligibility for idle author pull requests

The system MUST allow direct merge ONLY when the viewer is the pull request author (`Role::Author`), `is_merge_ready` is true, `head_sha` is a valid 40-character lowercase hexadecimal SHA, no active session, open question, or open hold exists, and either `merge_queue_enabled` is true or at least one merge method is allowed.

#### Scenario: Author-owned ready pull request without active session is eligible for direct merge

- **WHEN** an open non-draft pull request authored by the viewer has `is_merge_ready = true`, a valid 40-character `head_sha`, allowed squash merge, and no active session, open hold, or open question
- **THEN** direct-merge eligibility returns true

#### Scenario: Teammate, bot, draft, stacked, queued, or session-bound pull requests are ineligible

- **WHEN** evaluating direct-merge eligibility for a teammate pull request, an update-bot pull request, a draft or stacked pull request, a pull request with an active session or open hold, or a pull request with an invalid or short commit SHA
- **THEN** direct-merge eligibility returns false
