# Design

## Context

The desktop receives complete snapshots. A queue can change while the PR key and the keyboard target stay the same. Confirmation dialogs hold a copy of the proposed plan. The alert feed also supplies native banners.

## Goals / Non-Goals

Preserve the user's place and make decisions legible from the heading. Keep the existing hold verification, alert routing, read state, timers and stored messages.

## Decisions

- Compare the selected key across snapshots before falling back to the first visible item. Reveal a changed destination using the existing queue controls. Simulating a row click would collapse the terminal and reset Details.
- Derive both headings from the displayed hold and provider. Use short action labels alongside the full plan so a long branch cannot displace the buttons. Inferring permission from workflow names or agent prose risks misrepresenting the plan.
- Derive a compact presentation from each notification at display time. Use existing structured PR titles and show the PR identifier separately. For unstructured messages use the supplied event or a bounded excerpt, without guessing success or failure. Keep the complete sanitized payload for history and use grapheme-safe truncation.
- Stack toasts near the bell to keep the terminal prompt clear. Limit their height and suppress them over dialogs. Place them inside the content area so pinned system warnings remain accessible.

## Risks / Trade-offs

- A PR can leave a search or team. Keep explicit filters in force and let the existing selection fallback handle a missing match.
- Toast previews can omit context. Keep the bell history and explicit navigation actions available.
