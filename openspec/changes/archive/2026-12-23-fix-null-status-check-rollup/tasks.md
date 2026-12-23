# Tasks

- [x] Extend `DETAIL_PR_FIELDS_FRAGMENT` in `crates/riposte-app/src/github.rs` with `requiredStatusCheckContexts` and `requiredStatusChecks { context }`, add `RequiredStatusChecksPolicy`, and update `parse_detail_checks` to decode explicit `"statusCheckRollup": null` on a loaded head commit as `Some(Vec::new())` when no specific status checks are required while staying fail-closed otherwise.
- [x] Add unit tests in `crates/riposte-app/src/github.rs` covering `statusCheckRollup: null` (no branch protection, `requiresStatusChecks: false`, `requiresStatusChecks: true` with empty vs non-empty vs omitted required check lists), omitted `statusCheckRollup`, missing head commit, and non-required checks under empty required-check lists.
- [x] Add integration tests in `crates/riposte-app/tests/skill_flows.rs` decoding live-shaped `statusCheckRollup: null` detail payloads through `verify_hold_revision` and `run_hold` (verifying `Approve` holds reach `Verified` with `"No required checks"`, `Merge` / `ApproveAndMerge` stay fail-closed on `Blocked`, and late-arriving checks supersede as `ChecksChanged`).
- [x] Record the verified `BranchProtectionRule` check-context field and unchanged GraphQL cost finding in `docs/architecture.md`.
- [x] Validate OpenSpec specs, sync delta specs into `openspec/specs/`, archive the change, and run `mise run check`.
