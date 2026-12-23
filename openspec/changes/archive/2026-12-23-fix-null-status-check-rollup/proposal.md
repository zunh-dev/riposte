# Proposal

## Why

GitHub's GraphQL API returns `"statusCheckRollup": null` whenever a pull request's head commit has zero CheckRuns and zero StatusContexts (because `StatusCheckRollup.state` is a non-null enum with no empty variant). Repositories without CI checks configured — or PRs where no checks exist — therefore always receive `statusCheckRollup: null`.

Currently, Riposte's detail parser filters out `null` rollups and returns `None` for checks. That turns "no CI checks configured" into unknown check evidence:

- Readiness displays `Checks unknown` instead of `No required checks`.
- Hold verification (`Approve`, `Merge`, and `ApproveAndMerge`) fails closed with `MissingEvidence` (`Readiness evidence incomplete.`), dimming `[ g Go ahead ]` and disabling `[ y Confirm go ahead ]` in the dashboard even when an agent is ready and holding for user approval.
- Repositories whose classic branch protection enables strict up-to-date branches (`requiresStatusChecks: true`) with zero specific required status check contexts configured also hit the same false `MissingEvidence` stall.

## What Changes

- Extend the read-only detail GraphQL `branchProtectionRule` selection with `requiredStatusCheckContexts` and `requiredStatusChecks { context }` (verified via read-only `gh api graphql` at unchanged `cost = 1` / `nodeCount = 251` per PR) so Riposte distinguishes branch protection rules that require specific status checks from rules with zero required status check contexts.
- Update detail check-rollup decoding to map an explicit `"statusCheckRollup": null` on a loaded head commit to an empty check list (`Some(vec![])`, rendered as `No required checks`) whenever branch protection does not require specific status checks, while continuing to fail closed (`None`) when the head commit is missing, `statusCheckRollup` is omitted, check contexts are truncated or malformed, or required status checks have not reported yet.
- Record the verified `BranchProtectionRule` field & cost check in the Prove-First table in `docs/architecture.md`.
- Add unit and integration tests covering `statusCheckRollup: null`, branch protection with required vs zero required check contexts, fail-closed `Merge`/`ApproveAndMerge` on `Blocked` branches, `Approve` hold verification + `GO` flow on zero-CI repos, and permanent `ChecksChanged` supersession if a check later appears.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `github-read-only-refresh`: Decode explicit `statusCheckRollup: null` on a loaded head commit as an empty check list (`No required checks`) unless branch protection requires specific unreported status checks, while keeping missing/omitted/truncated/malformed check payloads fail-closed.
- `skill-workflow-cli`: Allow `Approve` holds on open pull requests with `statusCheckRollup: null` and no required status checks to reach `Verified` with `No required checks` readiness evidence and enable dashboard go-ahead, while permanently superseding as `ChecksChanged` if any check later appears.

## Impact

- `crates/riposte-app/src/github.rs`: query `requiredStatusCheckContexts` and `requiredStatusChecks { context }` on `baseRef.branchProtectionRule`, add explicit `RequiredStatusChecksPolicy` resolution, decode `statusCheckRollup: null` cleanly in `parse_detail_checks`, and add unit tests.
- `crates/riposte-app/tests/skill_flows.rs`: add end-to-end hold verification integration tests covering `statusCheckRollup: null` (decoded through `parse_details_payload`) on `Approve`, `Merge`, and `ApproveAndMerge` holds, plus late-arriving check supersession.
- `docs/architecture.md`: record the verified `BranchProtectionRule` schema/cost check in the Prove-First table.
