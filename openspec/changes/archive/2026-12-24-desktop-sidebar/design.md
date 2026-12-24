# Design

## Context

The [desktop architecture](../../../../docs/gui-architecture.md) already streams ordered board data and parks embedded sessions.

## Goals / Non-Goals

Preserve keyboard triage, confirmation boundaries and one shared configuration. Leave TUI layout, new config keys and release packaging out of scope.

## Decisions

- Project the ordered rows into sidebar counts and visible groups locally. Keep fold state separate from search. Route direct session selection through the same reveal logic as keyboard interrupts.
- Draw outline icons from local vector paths. Bundle the macOS development executable with its icon so Dock identity also works during review.
- Use the existing parser and atomic setup writer. Keep the original file snapshot for conflict detection and run filesystem work off the UI thread. Refuse unsafe text before presenting editable content. Demo uses a separate memory document.

## Risks / Trade-offs

The sidebar reduces terminal width. Bound both navigation columns and preserve expanded terminal mode. Avoid moving terminal focus on background changes. Protect the editor from ordinary board bindings and surface validation failures locally.
