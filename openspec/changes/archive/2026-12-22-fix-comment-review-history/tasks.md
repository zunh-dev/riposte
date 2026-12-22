# Tasks

- [x] Add `COMMENT_REVIEW_BURST_GAP_SECS` and `condense_history_events` in `crates/riposte-core/src/pull.rs` with unit tests covering single comments, bursts, 5-minute and local-midnight boundaries, interruptions, zero-comment reviews, non-commented verdicts, and oldest-first vs newest-first reversal invariance.
- [x] Update `condense_history_entries` and `format_timeline_event_kind` in `crates/riposte-app/src/flows.rs` to use `condense_history_events` and render comment-only reviews with inline comments as `{author} left 1 comment` / `{author} left N comments`, plus integration tests in `crates/riposte-app/tests/skill_flows.rs`.
- [x] Update wide Details, medium Details, phone History, and `format_history_event_parts_sized` in `crates/riposte-tui/src/views.rs` to condense bursts before slicing and render `💬 {who} left 1 comment` / `{who} left N comments`, add unit/render tests, and update affected golden snapshots.
- [x] Update `docs/design.md` Words and symbols table for comment-only review History wording.
- [x] Sync delta specs into `openspec/specs/`, archive the change, prepare `v0.6.1`, and verify `mise run check` and `mise run audit`.
