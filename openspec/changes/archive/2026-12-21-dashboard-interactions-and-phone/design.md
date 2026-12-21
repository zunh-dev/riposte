# Design

## Context

See [proposal.md](proposal.md) for motivation and scope, and [`docs/architecture.md`](../../../../docs/architecture.md) for workspace boundaries (`riposte-core` pure, `riposte-app` UI-free, `riposte-tui` owns all `ratatui`/`crossterm` rendering). Issue `#14` delivered the baseline Ratatui dashboard, RAII terminal lifecycle, accessible themes, responsive board/details geometry, unified half-open `HitMap`, and zero-CPU idle loop. Issue `#15` builds every interactive modal, phone sheet, no-accidents pointer/keyboard invariant, one-shot motion/feedback timer, and verified-host-only `OSC 8` hyperlink layer strictly inside `crates/riposte-tui`.

## Goals / Non-Goals

**Goals:**

- Modularize `crates/riposte-tui` cleanly by separating interaction state, text editing, live subsequence find, and pointer stability tracking (`interaction.rs`) plus overlay/modal rendering (`dialogs.rs`) from core board geometry (`views.rs`) and event-loop orchestration (`app.rs`).
- Drive all timing invariants (`500 ms` layout shift & double-tap guards, `1,000 ms` motion highlight, `3,000 ms` feedback banner, `2 s` Quit flush) from `tokio::time::Instant` and one-shot `tokio::time::sleep_until` deadlines so `tokio::time::pause()` tests verify exact millisecond boundaries deterministically while preserving 0 idle redraws.
- Execute dispatched `UserAction`s asynchronously inside `TuiApp` via an internal completion channel so in-flight submissions disable duplicate actions and `q` (Quit) can wait up to 2 seconds for local acknowledgement before timing out safely without auto-resending.
- Emit `OSC 8` PR hyperlinks strictly on verified hosts (`HostCapabilities::osc8_hyperlinks == true`) via `TerminalOps` outside the Ratatui cell buffer, keeping cell buffers free of control characters and constructing URLs exclusively via `PrKey::github_url()`.

**Non-Goals:**

- Full weekly metrics/sparklines and weekly report generation UI (scoped to `#17`–`#18`; `#15` provides a clean `Week` navigation layer ready for `#17`).
- Modifying GitHub read-only constraints or introducing any new third-party crate dependencies.

## Decisions

### Modular layout within `crates/riposte-tui`

- `crates/riposte-tui/src/interaction.rs`: owns `ModalStack`/`ModalFrame`/`ModalKind` (`Question`, `GoAhead`, `NotYet`, `Picker`, `Search`, `Help`, `Stop`, `Notices`, `PhoneMenu`, `Week`), grapheme-safe `TextEditorState`, whitespace-tokenized ordered grapheme-subsequence `FindFilter`, `PointerTracker` (press-release capture, 500 ms layout-shift history, 500 ms cross-layer double-tap guard), `MotionHighlightTracker` (1,000 ms visible group-move highlights), `FeedbackState` (3,000 ms banner), and `InFlightTracker` (deduplication + 2 s Quit flush deadline).
- `crates/riposte-tui/src/dialogs.rs`: renders all desktop floating panels (`64` columns centered, or anchored for Agent picker) and phone full-surface sheets (`42×24` / `38×16`, 3-row bordered buttons, fixed `← Back | ▲ more | ▼ more` header zones), emitting strictly `HitLayer::Overlay` rectangles (while pinned `HitLayer::Notice` remains visible and interactive above overlays).
- `crates/riposte-tui/src/views.rs`: extends `HitTarget` for overlay controls, wires applied `FindFilter` filtering and underlined subsequence spans, renders desktop/phone feedback banners while preserving keyboard and phone Back/paging targets, exposes complete Hold/Auto workflow actions in Details, and records verified-host `Osc8Link` spans.
- `crates/riposte-tui/src/app.rs` & `terminal.rs`: integrates async non-blocking action dispatch, single one-shot timer wakeup in `tokio::select!`, `Event::Mouse` & `Event::Paste` handling, and verified-host-only `TerminalOps::emit_osc8_link` emission after drawing.

### Asynchronous dispatch channel for in-flight deduplication and 2 s Quit flush

Instead of awaiting `backend.dispatch(action)` inline (which would block event handling and prevent `q` from observing an in-flight decision), `TuiApp` spawns each `UserAction` dispatch on the current Tokio runtime and receives completions over an unbounded `mpsc` channel polled in `tokio::select!`. `InFlightTracker` records active action keys so duplicate clicks or keypresses are suppressed until completion, and `Quit` sets a 2-second deadline whenever a decision/answer/stop dispatch is still pending, exiting immediately on acknowledgement or keeping the UI open with `"Decision not confirmed. Check the session."` on timeout without resending.

### Control-character-free buffers with out-of-band verified `OSC 8` emission

Embedding raw `OSC 8` escapes directly inside Ratatui `Cell` strings breaks cell width accounting and violates control-character-free buffer invariants. Instead, rendering records `Osc8Link { x, y, width, url, label, style }` entries strictly when `HostCapabilities::osc8_hyperlinks == true` using `PrKey::github_url()` exclusively. After `terminal.draw`, `TuiApp` emits positioned `OSC 8` links through `TerminalOps::emit_osc8_link` only when verified, leaving `TestBackend` buffers clean and unverified hosts completely escape-free.

### Rust-specific concerns

- **Terminal & panic safety:** Preserves `TerminalGuard` RAII teardown, chained panic restoration, DSR-free `clear_without_cursor_query`, and `suspend_for_handoff` on interactive attach outcomes returned from async dispatches.
- **Unicode width & sanitization:** Every external string passes `riposte_core::clean`, `TextEditorState` edits strictly by extended grapheme clusters (`unicode-segmentation`), `FindFilter` matches lowercase grapheme subsequences and highlights exact grapheme spans, and all wrapping/truncation honors `Theme::display_width` (`width` vs `width_cjk`) without mutating user text punctuation.
- **Zero-CPU idle loop:** `tokio::select!` arms `tokio::time::sleep_until` ONLY when a feedback banner, motion highlight, or 2 s Quit flush deadline is active; pointer stability records expire lazily without waking the loop, guaranteeing 0 idle redraws.
- **Zero `unsafe` & strict lints:** Zero `unsafe`, zero `unwrap`/`expect`/`panic` in production code, and zero new dependencies.

## Risks / Trade-offs

- **Snapshot updates vs baseline stability:** Extending Details with separate Hold/Auto starts on sessionless PRs leaves all existing `#14` baseline snapshots unaffected (all baseline details target PRs with sessions or merged PRs); any unexpected diff in `golden_baseline.rs` will be caught immediately by `cargo nextest`.
- **Layout-shift sensitivity during intentional modal opens:** Comparing hit rectangles only across same-surface renders (plus always flagging shifts caused by notice band height changes) ensures background refreshes and notices trigger the 500 ms stability guard while intentional keyboard/tap transitions remain responsive and protected against click-through by the 500 ms cross-layer double-tap guard.
