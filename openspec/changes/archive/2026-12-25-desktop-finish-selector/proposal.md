# Proposal

## Why

In the desktop Inbox, two differently styled starts do the same work with different completion permissions. This makes the common decision on a PR hard to scan and doubles the actions for a bot update.

## What Changes

Adopt the approved Finish selector for #21. Show one Start action, a visible Ask first or Auto selection, and a workflow picker only for PRs that offer more than one workflow. Describe the selected agent’s permission. Keep the existing confirmation and direct shortcuts.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `desktop-inbox` defines how reviewers configure and launch a single desktop session.

## Impact

Desktop details, keyboard handling, tests and usage notes. Existing configuration, CLI behavior and terminal dashboard remain unchanged.
