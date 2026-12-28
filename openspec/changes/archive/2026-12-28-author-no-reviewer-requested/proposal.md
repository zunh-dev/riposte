# Proposal

## Why

When the user opens a non-draft pull request (for example from a coding agent session) and checks pass without requesting any reviewer yet, Riposte currently places it in **Waiting** (`Waiting for approval`) even though nobody has been asked to review it. The same stall occurs after partial approval (`1 of 2` approvals) or a comment-only/dismissed review leaves zero pending reviewers while approvals are still required.

## What Changes

- Classify open, non-draft authored pull requests that still require approvals, have complete detail and review-request evidence, have no higher-priority blockers or running checks, and have zero pending review requests into **Needs you** with primary status `No reviewer requested` (compact `Request review`).
- Append secondary context `Needs N more approval(s)` when partial approvals exist, or optional `N thread(s) resolved` when all review threads are resolved and no approvals exist yet.
- Stay fail-closed in **Waiting** whenever review-request data is truncated or incomplete (including unmapped reviewer totals), at least one user or team reviewer is requested, checks are running, or the PR is a draft or overview-only snapshot.
- Update product and design wording documentation and pure core unit tests covering brand-new PRs, partial approvals, comment-only/dismissed review handoffs, truncated review requests, and alert suppression for authored PRs.

## Capabilities

### New Capabilities

### Modified Capabilities

- `pull-request-state-and-attention`: Add classification requirement for authored pull requests requiring approval with zero pending reviewers.

## Impact

- `crates/riposte-core/src/board.rs`: New `AttentionReason::NoReviewerRequested` and `RowClauseKind::NoReviewerRequested` variants; author classification step updated with complete pending-review check, running optional-check guard, and truthful wait-start timestamp; unit tests.
- `crates/riposte-core/src/pull.rs`, `crates/riposte-gui/src/board.rs`: Render `Review requests unknown` without trailing spacing when live review-request evidence is missing/truncated with zero loaded reviewers.
- `crates/riposte-core/src/alert.rs`: Unit test verifying authored `NoReviewerRequested` PRs emit no alerts.
- `crates/riposte-app/src/github.rs`: Fail-closed `reviewRequests` completeness parsing when `reviewRequests`, `nodes`, `pageInfo.hasNextPage`, or `totalCount` is missing/mismatched or contains unparsed reviewer nodes; unit tests.
- `docs/product.md`, `docs/design.md`: Document `No reviewer requested` under **Needs you** and status wording table.
- No new dependencies, no GitHub writes, no storage schema migration, and no alert spam (authored PRs remain excluded from `New` alerts).
