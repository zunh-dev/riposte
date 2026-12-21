# Design

## Context

The TUI crate is a skeleton. The architecture in `docs/architecture.md` assigns terminal lifecycle and rendering to the frontend, sanitized data and commands to the backend, and domain decisions to pure rules.

## Goals / Non-Goals

Give implementers shared visual acceptance fixtures across desktop and phone. Keep live terminal verification in #12 and runtime tests in the feature changes.

## Decisions

- Count display cells after cleaning and grapheme segmentation. Byte or scalar counts misplace wide glyphs and hit targets. Give narrow layouts scrollable content so no decision needs an abbreviated sentence or hash.
- Pair a stable cursor with an explicit, separate confirmation step. A moving list or a recycled button position cannot identify the intended PR or decision.
- Check actual color pairs against named backgrounds. A darkness threshold alone cannot guarantee contrast, especially with a remapped ANSI palette.
- Keep the measured examples and interaction rules together in the design document. Link to the settings and domain rules at their existing homes.

## Risks / Trade-offs

- Terminal glyph and palette variation → define conservative plain fallbacks and record what needs physical verification.
- Divergence between drawings and constraints → measure every block and cross-check boundary sizes before handing off to Ratatui.
