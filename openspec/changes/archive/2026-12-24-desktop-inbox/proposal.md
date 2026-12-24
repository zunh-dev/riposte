# Proposal

## Why

Issue #21 brings the PR decision loop and interactive coding agents into one native desktop window. The selected Inbox layout keeps urgent reviews visible during pairing.

## What Changes

- Add a separately built desktop client with live and offline modes, grouped PRs, decision dialogs, Week and local reports.
- Embed a terminal per linked PR with explicit focus, parking, recovery and guarded shutdown.
- Reuse the backend's reservations and decision protocol. Keep existing CLI and TUI behavior.

## Capabilities

### New Capabilities

- `desktop-inbox` covers the desktop surface, terminal hosting and input safety.

### Modified Capabilities

None.

## Impact

An isolated GPUI package adds desktop dependencies and separate verification tasks. The app layer supports choosing an embedded launch destination. No database migration or GitHub writes.
