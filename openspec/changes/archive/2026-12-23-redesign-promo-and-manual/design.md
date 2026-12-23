# Design

## Context

The public site builds offline from the workspace version, installer and demo assets. The homepage introduces a terminal dashboard. The manual serves readers who often arrive at a specific command or key.

## Goals / Non-Goals

Preserve canonical routes, existing document fragments, command examples and deployment safeguards. Show the common keyboard workflow and parallel agent tabs using sample data. Keep application behavior, release automation and hosting unchanged.

## Decisions

- Keep the static HTML builder. Generate pinned instructions and downloads from the same inputs in both layouts. The homepage links to the full setup reference.
- Share navigation, appearance and local fonts. Load the terminal and agent interactions only on the homepage. Keep the early theme preference and use the same local storage key on both pages.
- Enhance real links and readable markup. Use a responsive manual with chapter links, an active outline and a local search dialog. Keep command text selectable and limit copy controls to safe examples.
- Use fictional fixtures for interactions. Keep the original paired demo captures for static fallbacks, enlarged views and optional playback. Offer a transcript inside the viewer.
- Allow same-origin fonts in the content security policy. Ship their licenses and bound the size of page-specific resources.

## Risks / Trade-offs

Custom typography and the illustration add transfer cost. Measure the complete page bundles, keep media off the critical path where possible and test under the deployed policy. Verify keyboard navigation, narrow layouts, theme switching and reduced motion in a browser in addition to deterministic offline tests.
