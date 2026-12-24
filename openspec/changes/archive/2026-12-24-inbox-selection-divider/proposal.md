# Proposal

## Why

After #68 the separator below an unselected PR can sit directly against the next selected card, creating a second outline. The existing agent heading also leaves it unclear whether the reviewer needs to act.

## What Changes

Show a separator only when both adjacent PRs are unselected and belong to the same visible group. Name the agent queue Delegated across desktop and terminal, and identify monitoring with an explicit watching label. Clarify decisions, recovery, navigation, agent activity and weekly summaries across both interfaces. Use the approved Fold monogram for the macOS app.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `desktop-inbox` defines the boundary between adjacent rows and the queue name.
- `pull-request-state-and-attention` names the shared group and identifies watching agents.
- `dashboard-baseline` sets shared expectations for actionable copy.
- `dashboard-interactions-and-phone` clarifies unavailable actions.
- `weekly-report` describes the reminder without assuming a weekday.

## Impact

Dashboard labels, snapshots, desktop row rendering, public examples and regression tests.
