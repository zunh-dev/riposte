# Proposal

## Why

Issue #19 needs a measured reference before the first dashboard renderers are built. The existing sketches leave phone target sizes, decision safety, theme fallbacks and the data needed by the views open to interpretation.

## What Changes

- Replace the sketches in `docs/design.md` with cell-accurate frames, layout rules, tested palette values, focus and input tables, copy and a snapshot plan.
- Reconcile the supporting documents and record any new data needs in the relevant engine and agent issues.

## Capabilities

### New Capabilities

None. This is a documentation change. The dashboard, interactions and Week will have their own implementation proposals in #14, #15 and #17.

### Modified Capabilities

None.

## Impact

Guides the engine and adapter milestones and the #13 backend contract. No changes to the Rust workspace, dependencies, terminal protocols or native GUI.
