# Design

## Context

The Prove-First entry in `docs/architecture.md` records the verified desktop stack. The approved Inbox keeps the PR list beside a document with the terminal underneath, leaving the full board height available while pairing.

## Goals / Non-Goals

Keep window types out of the app service, preserve the CLI launch paths and share the store. Detached terminal persistence and release bundles are separate work.

## Decisions

- Forward watch changes and dispatch results to the window asynchronously. SQLite remains on its worker. Polling in render would create idle work.
- Choose interactive launches before platform-specific background routing. Reuse shell-free program specifications and reservations. Keep local terminals keyed by session identity and handle closure explicitly, with terminal owner drop as the unwind fallback.
- Capture decision data on opening a dialog. Compare current evidence on each render and submit. Preserve line boundaries, clean display text and let GPUI shape Unicode.

## Risks / Trade-offs

- A failed spawn or unexpected exit could leave a reservation. Report it against that session only.
- An automatic refresh could retarget a dialog. Preserve the original and disable stale actions.
- Desktop dependencies add build costs. Keep a separate lockfile, build directory and audit.
