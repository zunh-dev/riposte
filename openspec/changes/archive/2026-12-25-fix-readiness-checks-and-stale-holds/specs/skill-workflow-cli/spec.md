## MODIFIED Requirements

### Requirement: Backend hold revision verification state machine

Hold verification MUST treat cached snapshots and pre-hold reads as lagging cache, discard out-of-order results, report offline or missing evidence on gaps, and enforce action-specific readiness: `Approve` allows `Blocked`/`Behind` branches and pre-existing open threads or change requests while latching every submitted review, aggregate decision, and `(thread_id, is_resolved)` state; `ApproveAndMerge` and `Merge` require clean reviews, zero open threads, and `Mergeability::Mergeable`.

#### Scenario: Pre-hold reads stay in lagging cache and superseded revisions stay terminal

- **WHEN** a cached snapshot or in-flight read started before hold registration completes, or an older refresh result arrives out of order
- **THEN** the hold remains in lagging cache or retains its newer verification result
- **AND** once fresh post-hold evidence observes a different commit SHA, failing check, or changed review, the revision stays permanently superseded

#### Scenario: Approval holds verify on protected branches and open threads while catching later changes

- **WHEN** an `Approve` hold registers on an open pull request whose protected branch reports `Blocked` or `Behind` with passing required checks and pre-existing open review threads
- **THEN** fresh post-hold verification transitions the hold to `Verified` with latched readiness evidence and enables go-ahead confirmation
- **AND** any subsequent review (including author-submitted reviews), individual thread resolution change (even with unchanged totals, including across transient `Offline` or `MissingEvidence` reads), check failure, merge conflict, or new commit permanently supersedes the hold while `Merge` and `ApproveAndMerge` fail closed on open threads, aggregate `CHANGES_REQUESTED`, deficits exceeding one approval, and non-clean mergeability (`Blocked`/`Behind`)

#### Scenario: Approval holds verify on repositories with no CI checks while catching later checks

- **WHEN** an `Approve` hold registers on an open pull request whose head commit returns a null check rollup with no required status checks configured and a protected `Blocked` branch awaiting approval
- **THEN** fresh post-hold verification transitions the hold to `Verified` with `No required checks` readiness evidence and enables dashboard go-ahead confirmation
- **AND** if any check later appears or fails before confirmation or during the final pre-`GO` re-check, the hold permanently supersedes as checks changed

#### Scenario: Pending optional checks wait as missing evidence and routine refreshes supersede stale holds

- **WHEN** an unverified hold observes unstable mergeability whose loaded checks show zero failures and at least one pending non-required check
- **THEN** verification reports missing evidence rather than permanently superseding the hold, and transitions to `Verified` once a fresh read observes passing checks and clean mergeability
- **AND** when a routine refresh fetches fresh details for a pull request with an open hold showing a new commit, new approval or review change, or check failure, the hold is immediately re-verified and permanently superseded without extra GitHub requests
- **AND** starting `riposte watch` for a session closes any open hold belonging to that session as gone, while `riposte state` closes any expired open hold (>= 90 seconds without a heartbeat) for that session as gone
