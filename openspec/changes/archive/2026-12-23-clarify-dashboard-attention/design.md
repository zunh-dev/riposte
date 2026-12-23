# Design

## Context

The board already computes unfiltered attention counts and knows when a reviewer is waiting for the author. A running agent can replace the top-level reason while retaining the underlying status clauses.

## Goals / Non-Goals

Make attention, focus and the next actor visible across terminal widths. Keep row budgets, key bindings, hit targets and merge gates intact.

## Decisions

- Use the existing Needs you bell on the active tab only. It occupies the same two cells as the parentheses. Explain counts in Help even when emoji are off.
- Draw a one-cell stroke in the existing left padding. Keep the first-line cursor, its reverse-video fallback and the contrast-tested tint.
- Read structured reviewer status and readiness together. Preserve generic headings for the viewer's own PRs, bot updates, holds and unresolved work.
- Use second person for a solo viewer review. Preserve earlier-commit qualifiers and multi-reviewer attribution.

## Risks / Trade-offs

A terminal can measure glyphs differently. Exercise narrow views and ASCII fallbacks in the buffer tests. Test both a primary and a secondary author wait to avoid depending on translated text or a session's summary reason.
