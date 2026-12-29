# Proposal

## Why

A refresh can switch Details to a different PR just when the selected one needs attention. Generic confirmation titles and long notifications make it harder to see what the agent needs. This addresses #92.

## What Changes

- Follow a selected PR across queues without changing an unselected queue or discarding filters.
- Name approval, merge or both in the decision and confirmation, keeping the verified plan visible.
- Put compact event previews near the bell and keep the full message in Notification Center.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `desktop-inbox` covers selection during refresh, explicit decisions and notification presentation.

## Impact

Desktop GUI, its tests and design guide. The shared decision protocol, permissions, alert delivery rules and dependencies stay unchanged.
