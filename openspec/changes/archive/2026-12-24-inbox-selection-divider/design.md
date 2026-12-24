# Design

## Context

The [desktop Inbox](../../../../docs/gui-design.md) reserves the same border width for every card.

## Goals / Non-Goals

Remove the extra line while retaining row spacing and the existing hover treatment.

## Decisions

Inspect the next rendered row to account for filters, folds and group headings. Keep the line outside layout so the scroll index and card bounds stay stable. Share the group label and activity verb between frontends. Keep the existing machine-readable group and compact CLI values stable. Let narrow terminal layouts retain their normal text fitting rules.

## Risks / Trade-offs

A three-row group has no separators while the middle card is selected. Its own outline separates both neighbors.

## Dashboard wording

Name the agent and the action awaiting permission. Keep the distinction between an agent asking a question, requesting a go-ahead and monitoring a review. Label time from readiness to merge and counts of agent questions in everyday language. Use the same concepts at phone widths. Preserve the existing confirmation gates, keys, settings format and report schema.

## App identity

Use the approved indigo Fold monogram with a mint stem for the desktop icon. Keep the existing vector-to-ICNS build so Dock and Finder sizes are rasterized independently.
