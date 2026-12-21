# Proposal

## Why

Issue #15 completes Riposte's interactive terminal dashboard and phone experience on top of the baseline Ratatui dashboard (`#14`). Users need safe, accident-proof modal decision flows (calling-you-in questions, commit-pinned go-ahead confirmations, not-yet deferrals, stop confirmations, agent picking, live search, keybinding help, complete notices with `finish = "auto"` acknowledgement, and full phone navigation menus), backed by pointer stability guards, motion/feedback timers, and verified-host-only links.

## What Changes

- Implement the full focus and modal layer stack in `crates/riposte-tui` (`Question`, inline/sheet `Editor`, commit-pinned `GoAhead`, `NotYet`, `Picker`, `Search`, `Help`, `Stop`, `Notices`, `PhoneMenu`, and a clean `Week` transition surface) across wide, medium, and narrow phone viewports.
- Enforce all no-accidents invariants: press-and-release pointer capture, 500 ms layout-change stability guard, 500 ms cross-layer double-tap guard, non-auto-closing invalidation freeze on stale holds/questions/sessions, scroll-to-confirm on overflowing Go-ahead plans and multi-scope `finish = "auto"` notices, `Enter` inertness on confirmations/choices, repeat/release filtering, bracketed-paste data isolation, in-flight submission deduplication, and 2 s graceful Quit flush.
- Wire complete desktop and phone workflow controls (`a`/`A`, `d`/`D`, `f`/`F`, context-sensitive `Enter`, `g`, `n`, `p`, `t`, `o`, `x`, `/`, `!`, `?`, `w`) with plain-English unavailable-action reasons, per-PR ad-hoc picker overrides, and the 100% keyboard-free phone thumb loop via `PhoneMenu`.
- Add one-shot motion highlights (1,000 ms on visible group transitions, disabled when `look.motion = false`) and 3,000 ms footer/phone feedback banners while preserving 0 idle redraws, plus verified-host-only `OSC 8` browser links constructed strictly from `PrKey::github_url()`.
- Add comprehensive `insta` golden snapshots and automated fake-clock/boundary input-effect tests covering every dialog, phone sheet, and timing boundary (499/500/501 ms, 999/1,000 ms, 2,999/3,000 ms, 2 s quit flush).

## Capabilities

### New Capabilities

- `dashboard-interactions-and-phone`: Interactive decision modals and tools (Question, Editor, Go ahead, Not yet, Agent picker, Find, Help, Stop, Notices with `finish = "auto"` acknowledgement, Phone Menu), no-accidents pointer/keyboard/submission invariants, motion highlights and feedback banners, verified-host-only browser links, and full desktop/phone golden and behavioral verification.

### Modified Capabilities

None.

## Impact

- Extends `crates/riposte-tui` (modularizing interaction state, pointer stability, dialogs/overlays, and event loop timers) with zero new crate dependencies and zero UI crate leaks into `riposte-core` or `riposte-app`.
- Keeps all GitHub access strictly read-only (zero writes) and routes all actions exclusively through `UiBackend` (`subscribe`, `dispatch`, `attach_handoff`, `shutdown`).
