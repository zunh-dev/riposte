# Design

## Context

The [desktop Inbox](../../../../docs/gui-design.md) combines text buttons, icon buttons, links, pickers and grouped choices.

## Goals / Non-Goals

Keep peer actions level in both themes and compact windows. Preserve established control roles, the relative emphasis of the primary action and all shortcuts.

## Decisions

Use a shared 32 px action height, center labels and icons, and draw primary and secondary fills to the same edge. Compare the outer boundary of a choice group with its peers. Keep the individual segments inset and preserve the size of specialized controls such as switches.

## Risks / Trade-offs

Equal layout bounds can conceal an inset fill. Check both rendered pixels and layout bounds, including hover, and keep text contrast on secondary surfaces.
