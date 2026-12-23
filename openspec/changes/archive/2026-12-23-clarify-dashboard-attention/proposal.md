# Proposal

## Why

The dashboard in [issue #14](https://github.com/zunh-dev/riposte/issues/14) can show zero on a tab full of PRs. When a teammate's PR passes its checks, the readiness heading also leaves the next actor unclear. Selection can be hard to track across a long row on a low-contrast terminal.

## What Changes

- Connect tab counts to Needs you and mark the selected row across its full height.
- Explain when the author owns the merge and use consistent language for the viewer's reviews.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `dashboard-baseline` clarifies attention counts, row selection and review details.

## Impact

Changes terminal rendering, human-readable review labels, tests and documentation. No change to actions, permissions, session state, grouping or merge policy.
