# Design

## Context

The macOS bundle contained Fold while both the running application and Finder reported the sword. Updating the bundle timestamp alone made both APIs return Fold. The toolbar scaled a large texture down to 29 logical pixels.

## Goals / Non-Goals

Preserve the approved artwork and toolbar geometry. Scope any refresh to Riposte’s development bundle.

## Decisions

Update the bundle timestamp if the icon is newer, including artwork already generated on earlier launches. Rasterize the embedded vector at the toolbar’s physical pixel dimensions and reuse it while the display scale is unchanged. Keep the existing desktop dependencies and architecture.

## Risks / Trade-offs

The Dock can keep an earlier process icon until relaunch. Check both the macOS application icon and the toolbar at native resolution after a fresh launch.
