# Design

## Context

The [desktop Inbox](../../../../docs/gui-design.md) already resolves eligible workflows, provider and finish settings. The approved sketch places the permission choice beside a single launch action.

## Goals / Non-Goals

Keep the common case one click. Show both possible finish modes and their consequences. Preserve the existing direct workflow shortcuts, session handling and backend.

## Decisions

Keep the selection local to the current idle PR. Start with the first eligible workflow and its configured finish. Reset on changing PR or workflow. Preserve the selection across ordinary refreshes and provider changes. Use the existing hold dispatch and Auto confirmation paths for Start and Enter. Explicit shortcuts and palette commands still name a workflow and mode. Render only eligible workflows and omit a redundant picker when there is one.

## Risks / Trade-offs

A stale control must never start work on a different PR. Validate selections against the displayed PR and reject obsolete launches. Never launch when changing options. Keep the primary action reachable at the minimum desktop width.
