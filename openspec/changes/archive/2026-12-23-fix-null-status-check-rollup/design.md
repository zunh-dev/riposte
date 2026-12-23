# Design

Shared workspace architecture, read-only GraphQL budget limits, and hold-verification invariants live in [`docs/architecture.md`](../../../../docs/architecture.md). This document covers only the decisions specific to decoding null `statusCheckRollup` payloads.

## Verified GitHub GraphQL behavior

Read-only `gh api graphql` schema introspection and live cost measurement confirmed:

- `Commit.statusCheckRollup` is nullable (`StatusCheckRollup`), and `StatusCheckRollup.state` is a non-null `StatusState!` enum (`ERROR`, `EXPECTED`, `FAILURE`, `PENDING`, `SUCCESS`) with no empty variant. Whenever a commit has zero CheckRuns and zero StatusContexts, GitHub returns `"statusCheckRollup": null`.
- `BranchProtectionRule` exposes non-connection list fields `requiredStatusCheckContexts: [String]` and `requiredStatusChecks: [RequiredStatusCheckDescription!]` (with `context: String!`). Adding both fields to `DETAIL_PR_FIELDS_FRAGMENT` keeps exact GraphQL query cost unchanged (`cost = 1`, `nodeCount = 251` per single PR; `cost = 2`, `nodeCount = 1,004` per 4-PR batch).

## Decisions

### 1. Distinguish explicit `statusCheckRollup: null` from missing or malformed check evidence

In `crates/riposte-app/src/github.rs::parse_detail_checks`:

- Missing `head_commit`, missing `"statusCheckRollup"` key, non-object non-null rollup, missing/truncated `contexts`, or null/unknown context nodes MUST still return `None` (`CheckRollup::Unknown`, fail-closed).
- Explicit `"statusCheckRollup": null` on a loaded `head_commit` decodes to `Some(Vec::new())` (`CheckRollup::NoneConfigured` -> `No required checks`) when `RequiredStatusChecksPolicy::NoneConfigured`, and continues returning `None` when `RequiredStatusChecksPolicy::Required`.

### 2. Fail-closed `RequiredStatusChecksPolicy` resolution

In `resolve_detail_approval_policy`:

- When `branchProtectionRule` is absent/`null` or `requiresStatusChecks != Some(true)`, resolve to `RequiredStatusChecksPolicy::NoneConfigured`.
- When `requiresStatusChecks == Some(true)`, inspect both `requiredStatusCheckContexts` and `requiredStatusChecks`:
  - If either field is absent (for example partial payloads), unexpected non-null/non-array type, or non-empty, or if both are `null`, fail closed as `RequiredStatusChecksPolicy::Required`.
  - Only when both fields are present, neither is non-empty, and at least one is an explicit empty array `[]` (such as a branch protection rule that only enforces up-to-date branches with zero required status checks) resolve to `RequiredStatusChecksPolicy::NoneConfigured`.

### 3. Safety under Repository Rulesets and late-arriving checks

Repositories using modern Repository Rulesets return `branchProtectionRule: null`. If a ruleset requires status checks that have not yet reported on a fresh push (`statusCheckRollup: null`), GitHub reports `mergeStateStatus: BLOCKED`:

- `is_merge_ready`, `Merge` holds, and `ApproveAndMerge` holds remain strictly fail-closed on `Mergeability::Blocked` (only `Mergeability::Mergeable` — GitHub `CLEAN` / `HAS_HOOKS`, where GitHub itself has verified all rulesets — can verify merge holds or merge readiness).
- `Approve` holds never merge; verifying on `statusCheckRollup: null` latches `HoldReadinessFingerprint` with `required_checks: []` and `non_required_checks: []`. If any check subsequently registers, fails, or completes before confirmation or during the mandatory final pre-`GO` GitHub re-check, `HoldReadinessFingerprint::diff_stale_reason` permanently supersedes the hold with `StaleReason::ChecksChanged`.

No `riposte-core` purity rules, SQLite schema tables, subprocess boundaries, or TUI rendering contracts change; existing `CheckRollup::NoneConfigured` and `evaluate_hold_checks` `"No required checks"` paths already handle `Some(vec![])` cleanly.
