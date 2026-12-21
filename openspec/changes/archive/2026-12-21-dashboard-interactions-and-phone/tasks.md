# Tasks

## 1. Interaction state, text editor, find filter, and pointer/timer trackers (`riposte-tui::interaction`)

- [x] 1.1 Implement `ModalStack`, `ModalFrame`, `ModalKind` (`Question`, `GoAhead`, `NotYet`, `Picker`, `Search`, `Help`, `Stop`, `Notices`, `PhoneMenu`, `Week`), grapheme-safe `TextEditorState`, and whitespace-tokenized ordered grapheme-subsequence `FindFilter` with match span extraction, verified by unit tests in `crates/riposte-tui/src/interaction.rs`.
- [x] 1.2 Implement `PointerTracker` (press-release capture, drag/scroll/resize cancellation, 500 ms layout-change stability guard, 500 ms cross-layer double-tap guard), `MotionHighlightTracker` (1,000 ms), `FeedbackState` (3,000 ms), and `InFlightTracker` (submission deduplication + 2 s Quit flush deadline), verified by unit tests covering 499/500/501 ms, 999/1,000 ms, and 2,999/3,000 ms boundaries.

## 2. Interactive dialogs, phone sheets, board controls, and verified OSC 8 links (`riposte-tui::dialogs`, `views`, `terminal`)

- [x] 2.1 Implement desktop floating panels (64 columns centered, anchored for Agent picker) and phone full-surface sheets (42x24 / 38x16 with 3-row bordered buttons and fixed paging headers) for Question, inline/sheet Editor, Go ahead (merge/approve/flèche, scroll-to-confirm, lag/offline/missing/stale freeze), Not yet, Agent picker, Find, Help, Stop, Notices (multi-scope `finish = "auto"` scroll-to-acknowledge), Phone Menu, and Week in `crates/riposte-tui/src/dialogs.rs`.
- [x] 2.2 Extend `crates/riposte-tui/src/views.rs` and `crates/riposte-tui/src/terminal.rs` to render applied `FindFilter` highlights, desktop/phone 3,000 ms feedback banners (preserving keyboard and phone Back/paging targets), 1,000 ms motion title highlights, complete Hold/Auto Details controls (keeping 4-button phone Stop separation), and verified-host-only `OSC 8` browser links built strictly from `PrKey::github_url()`.

## 3. Event loop integration, async dispatch, and complete keyboard/mouse/paste handling (`riposte-tui::app`)

- [x] 3.1 Wire `UiState` and `TuiApp` in `crates/riposte-tui/src/app.rs` for the full modal stack, Escape priority order, role-specific workflow starts and unavailable-shortcut reasons, context-sensitive Enter, transient per-PR picker override, non-auto-closing snapshot invalidation freezes, `Event::Mouse` press/drag/release/scroll handling, `Event::Paste` isolation, repeat/release filtering, async action dispatch with 2 s Quit flush, and one-shot `sleep_until` timers with 0 idle redraws.

## 4. Golden snapshot matrix, input-effect suite, and workspace verification

- [x] 4.1 Add the `insta` golden snapshot matrix and deterministic automated input-effect tests in `crates/riposte-tui/tests/golden_interactions.rs` covering every modal, phone sheet, timing boundary (499/500/501 ms, 999/1,000 ms, 2,999/3,000 ms, 2 s Quit timeout), paste/repeat isolation, scroll-to-confirm, multi-scope auto acknowledgement, and zero idle redraws.
- [x] 4.2 Verify `cargo fmt --all`, `mise run check`, `mise run audit`, and zero UI crates in `cargo tree -p riposte-core` and `cargo tree -p riposte-app`.

## Workflow follow-up

- Sync delta spec into `openspec/specs/dashboard-interactions-and-phone/spec.md` and archive the completed change into `openspec/changes/archive/YYYY-MM-DD-dashboard-interactions-and-phone/`.
- Verify `openspec validate --all --strict --no-interactive` passes (`13/13` specs).
