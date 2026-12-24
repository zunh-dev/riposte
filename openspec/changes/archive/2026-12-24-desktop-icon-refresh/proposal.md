# Proposal

## Why

After #69, macOS still shows the old sword for a rebuilt development bundle. The toolbar also shows jagged edges along the folded R and its outer curve.

## What Changes

Refresh the bundle’s icon when the artwork changes. Render the toolbar mark at its display size so its edges stay smooth, preserving the approved artwork.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `desktop-inbox` covers the desktop mark in the toolbar and Dock after a rebuild.

## Impact

macOS development launcher, desktop toolbar rendering and tests. No new dependencies.
