## MODIFIED Requirements

### Requirement: Backend hold revision verification state machine

Hold verification MUST treat cached snapshots and pre-hold reads as lagging cache, discard out-of-order results, report offline or missing evidence on connectivity or completeness gaps, and verify matching post-hold evidence per action kind: `Approve` allows `Blocked`/`Behind` branches and pre-existing open threads or change requests while latching every review and thread count so subsequent changes supersede; `ApproveAndMerge` and `Merge` require clean reviews and mergeability.

#### Scenario: Pre-hold reads stay in lagging cache and superseded revisions stay terminal

- **WHEN** a cached snapshot or in-flight read started before hold registration completes, or an older refresh result arrives out of order
- **THEN** the hold remains in lagging cache or retains its newer verification result
- **AND** once fresh post-hold evidence observes a different commit SHA, failing check, or changed review, the revision stays permanently superseded

#### Scenario: Approval holds verify on protected branches and open threads while catching later changes

- **WHEN** an `Approve` hold registers on an open pull request whose protected branch reports `Blocked` or `Behind` with passing required checks and pre-existing open review threads
- **THEN** fresh post-hold verification transitions the hold to `Verified` with latched readiness evidence and enables go-ahead confirmation
- **AND** any subsequent review, thread count change, check failure, merge conflict, or new commit permanently supersedes the hold while `Merge` and `ApproveAndMerge` continue failing closed on open threads or unexplained blocks
