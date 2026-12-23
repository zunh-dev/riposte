# Design

## Context

The [proposal](proposal.md) calls for fine lines on two backgrounds. The manual displays the smallest file at thumbnail size, where a faint mask or blade can disappear.

## Decisions

- Use the same transparent drawing for both themes. Darken the lines in the light theme so the foil remains visible against white. This keeps the dotted background visible and avoids a second set of theme assets.
- Resize each variant directly from the master. Preserve the alpha channel at full quality because most of the fine contour detail lives in the edges. Compress the color channels to fit the existing transfer budgets.

## Risks

Thin curves can blur when scaled. Check the rendered mask, foil and silhouette in both themes at phone, desktop and manual sizes.
