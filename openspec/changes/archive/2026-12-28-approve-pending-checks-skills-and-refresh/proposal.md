# Proposal: Approve Holds During Running Checks, Live Skill Readiness Refresh, and Faster Configurable PR Refresh

## Why

1. **Approval holds are blocked while CI checks are still running.** When a reviewer finishes reviewing a pull request locally and their agent holds for approval (`action = "approve"`), in-progress required or optional CI checks currently keep hold verification in missing-evidence state, disabling **Confirm go-ahead** and showing unavailable checks even though approving a pull request does not merge it.
2. **Stale skill mismatch warnings linger in PR Details after installing skills.** Updating skills from Desktop Settings → **Health** (or externally via `riposte skills install`) refreshes the Health page, but the shared dashboard snapshot keeps its earlier provider-readiness result so PR Details and the Agent Picker continue showing an outdated `Skills X != Y` warning until an unrelated manual refresh or restart.
3. **Pull request status updates feel slow (up to 5 minutes).** Unfocused polling defaults to 5 minutes, unchanged-overview detail rotation defaults to 5 minutes, overview fingerprints omit `mergeStateStatus`, and a focus-gain refresh that coalesces or arrives during an unfocused refresh can leave the 5-minute unfocused delay active even while focused. Users also have no setting to tune refresh speed for their workflow.

## What Changes

- **Allow approval-only holds while CI checks are in progress:**
  - Verify `Approve` holds when required or optional checks are running with zero failing checks, recording truthful running-check evidence in the go-ahead dialog so reviewers can confirm approval immediately.
  - Keep failing checks, missing/truncated check or review evidence, merge conflicts, and unknown mergeability strictly blocked, and keep `Merge` and `ApproveAndMerge` holds strictly gated on passing checks and clean mergeability.
  - Preserve a verified `Approve` hold when pending checks finish cleanly (passing, skipped, or neutral) before confirmation or during the final pre-`GO` re-check, while still superseding immediately on any check failure, regression, newly appearing check, review/thread change, or new commit.
- **Keep provider skill readiness fresh in live snapshots:**
  - Trigger a background provider-readiness re-probe immediately after Desktop Settings **Install / update skills** and **Refresh health**.
  - Automatically re-probe provider readiness on window focus regain and scheduled refreshes whenever any installed provider has an unresolved skill or authentication issue (without spawning extra probes for absent binaries).
- **Make pull request status refreshes faster and configurable:**
  - Add `[refresh]` configuration (`focused` default `30s`, allowed `15s`–`10m`; `unfocused` default `2m`, allowed `30s`–`30m`, with `unfocused >= focused`) and expose both settings in Desktop Settings → **General** with immediate live reload.
  - Include `mergeStateStatus` in the read-only overview query and fingerprint (zero extra GraphQL points), rotate stale quiet PR details every 2 minutes (scaled by focused cadence up to 5 minutes), and refresh PRs with in-progress checks or unknown mergeability on the focused cadence within the existing 400/500 rolling GraphQL budget.
  - Fix focus-transition and coalesced-refresh scheduling so regaining focus or editing `[refresh]` immediately adopts the active cadence instead of waiting out an older unfocused delay.

## Impact

- **Capabilities modified:** `skill-workflow-cli`, `desktop-inbox`, `configuration`, `github-read-only-refresh`.
- **Docs updated:** `docs/configuration.md`, `docs/architecture.md`, `site/src/docs.html`.
- **Security & invariants preserved:** Zero GitHub mutations, zero new dependencies, strict fail-closed merge holds, full commit-SHA pinning, and shared 400/500 points/hour GraphQL budget guardrails remain intact.
