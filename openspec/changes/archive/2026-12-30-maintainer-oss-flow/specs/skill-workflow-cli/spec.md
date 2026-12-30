## MODIFIED Requirements

### Requirement: Pull request state inspection and seen markers

`riposte state <pr> --role <author|reviewer|lander> [--all]` MUST fetch fresh read-only pull request details within the rolling hourly budget, evaluate role-specific news (or full state with `--all`), landing ownership, external-fork trust context, blockers, readiness, review progress, and open or answered questions, record per-role seen markers including merge readiness, and print sanitized plain-English output without storing comment bodies.

#### Scenario: State prints sanitized news and marks items seen for the role

- **WHEN** `riposte state acme/web-app#95 --role author` runs against a pull request containing escape sequences in its title and new review feedback
- **THEN** Riposte outputs sanitized plain-English status and readiness lines, records seen markers for `(acme/web-app#95, author)`, and a subsequent `state` call without `--all` reports no new updates

#### Scenario: State reports maintainer landing and untrusted external fork context

- **WHEN** `riposte state acme/design-kit#64 --role reviewer --all` runs on an external fork pull request where the viewer has `Admin` permission, or `--role author` runs on a pull request where the viewer has `Read` permission
- **THEN** the reviewer output explicitly prints `Landing: maintainer (you can merge)` and `Origin: external fork (untrusted code — review statically before running local commands)`
- **AND** the read-only author output explicitly prints `Landing: maintainer (read-only — you cannot merge)`

### Requirement: Commit-pinned hold registration and safe preview validation

`riposte hold <pr> --role <author|reviewer|lander> --head <sha> --text-file <path>` MUST require a 40-char lowercase hex SHA and a structured plan keeping review text and merge details distinct, rejecting invalid SHAs, missing fields, or unsafe preview characters with exit code 2, and bumping revision on replacement. `reviewer` MUST default to `Approve` and allow `ApproveAndMerge`/`Merge`; `author` MUST allow only `Merge`.

#### Scenario: Hostile escape or bidirectional characters in proposed review text are rejected

- **WHEN** `riposte hold` receives a short SHA or a plan whose proposed review text contains ANSI escape or bidirectional override characters
- **THEN** Riposte rejects the hold with exit code 2 rather than silently altering the text that would be posted

#### Scenario: Replacing an open hold at the same commit SHA bumps revision

- **WHEN** an agent registers a second hold for the same session and identical 40-character commit SHA
- **THEN** the prior open hold becomes superseded and decisions targeting the earlier revision are rejected

#### Scenario: Reviewer role accepts approve, approve_and_merge, and merge plans while author rejects approve

- **WHEN** `riposte hold` parses a structured `approve_and_merge` or `merge` plan for `--role reviewer` versus an `approve` plan for `--role author`
- **THEN** the `reviewer` plans parse cleanly while the `author` approval plan is rejected with exit code 2

### Requirement: Backend hold revision verification state machine

Hold verification MUST treat cached/pre-hold reads as lagging cache, discard out-of-order results, report offline/missing evidence on gaps, and enforce action-specific readiness: `Approve` allows `Blocked`/`Behind` branches, open threads, and pending checks with zero failures while latching reviews, threads, and checks; `ApproveAndMerge` and `Merge` require passing checks, clean reviews, zero open threads, `Mergeable`, and MUST fail closed on `Read`/`Triage` permission.

#### Scenario: Pre-hold reads stay in lagging cache and superseded revisions stay terminal

- **WHEN** a cached snapshot or in-flight read started before hold registration completes, or an older refresh result arrives out of order
- **THEN** the hold remains in lagging cache or retains its newer verification result
- **AND** once fresh post-hold evidence observes a different commit SHA, failing check, or changed review, the revision stays permanently superseded

#### Scenario: Approval holds verify on protected branches and open threads while catching later changes

- **WHEN** an `Approve` hold registers on an open pull request whose protected branch reports `Blocked` or `Behind` with passing required checks and pre-existing open review threads
- **THEN** fresh post-hold verification transitions the hold to `Verified` with latched readiness evidence and enables go-ahead confirmation
- **AND** any subsequent review (including author-submitted reviews), individual thread resolution change (even with unchanged totals, including across transient `Offline` or `MissingEvidence` reads), check failure, merge conflict, or new commit permanently supersedes the hold while `Merge` and `ApproveAndMerge` fail closed on open threads, aggregate `CHANGES_REQUESTED`, deficits exceeding one approval, and non-clean mergeability (`Blocked`/`Behind`)

#### Scenario: Approval holds verify while CI checks are in progress and survive clean check completion

- **WHEN** an `Approve` hold registers on an open pull request whose required checks are pending or whose unstable mergeability has zero failing checks and at least one pending check
- **THEN** fresh post-hold verification transitions the hold to `Verified` with running-check readiness evidence and enables go-ahead confirmation
- **AND** if those pending checks finish passing, skipped, or neutral before confirmation or during the final pre-`GO` re-check (including mergeability clearing from `Unstable` or `Blocked`), the hold remains `Verified` and can still emit `GO`
- **AND** if any check fails, a previously passing check regresses to pending, a new check appears on a previously check-free commit, or reviews, threads, or the commit SHA change, the hold permanently supersedes

#### Scenario: Approval holds verify on repositories with no CI checks while catching later checks

- **WHEN** an `Approve` hold registers on an open pull request whose head commit returns a null check rollup with no required status checks configured and a protected `Blocked` branch awaiting approval
- **THEN** fresh post-hold verification transitions the hold to `Verified` with `No required checks` readiness evidence and enables dashboard go-ahead confirmation
- **AND** if any check later appears or fails before confirmation or during the final pre-`GO` re-check, the hold permanently supersedes as checks changed

#### Scenario: Pending optional checks wait as missing evidence and routine refreshes supersede stale holds

- **WHEN** an unverified `Merge` or `ApproveAndMerge` hold observes pending required checks or unstable mergeability whose loaded checks show zero failures and at least one pending non-required check
- **THEN** verification reports missing evidence rather than permanently superseding the hold, and transitions to `Verified` once a fresh read observes passing checks and clean mergeability
- **AND** when a routine refresh fetches fresh details for a pull request with an open hold showing a new commit, new approval or review change, or check failure, the hold is immediately re-verified and permanently superseded without extra GitHub requests
- **AND** starting `riposte watch` for a session closes any open hold belonging to that session as gone, while `riposte state` closes any expired open hold (>= 90 seconds without a heartbeat) for that session as gone

#### Scenario: Merge and approve_and_merge holds fail closed on read-only or triage repository permission

- **WHEN** a `Merge` or `ApproveAndMerge` hold is verified against a pull request whose repository `viewerPermission` is `Read` or `Triage`
- **THEN** verification permanently supersedes the hold with `PlanChanged`
- **AND** an `Approve` hold on the same pull request still verifies cleanly
