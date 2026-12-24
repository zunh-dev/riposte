# Design

## Context

The [desktop bridge](../../../../docs/gui-architecture.md) already receives classified PRs and a validated keymap. The TUI exercises the same focus contexts and eligibility rules.

## Goals / Non-Goals

Keep the existing Inbox layout and make the entire review loop keyboard accessible. Leave global desktop accelerators and provider shortcuts intact. Avoid changes to shared protocol and storage.

## Decisions

- Use the shared role and preferred workflow. Parsing author names would miss configured bots and account aliases. Keep a fixed place for the cue even on compact rows.
- Translate GPUI events into configured keys by focused surface. Build the same intents as buttons and apply the existing stale checks. Avoid duplicating decision writes or implementing desktop-only launch rules.
- Generate hints from the active keymap. Preserve the configured case and sanitized Unicode text. Alert users when an action is unavailable. Use explicit confirmation for auto and quit.

## Risks / Trade-offs

- A shortcut can collide with an agent or search field. Resolve global accelerators first, then route ordinary keys only to the focus owner.
- An updated snapshot can change a decision under the cursor. Keep captured identities and reject stale commands. Test both typing and confirmation in the real GPUI event loop.
