# Tasks

## 1. Pure release notes parser and cache

- [x] 1.1 Add `ReleaseHighlight` and `ReleaseNotes` with safe Markdown flattening, control/bidi sanitization, section filtering, and strict bounds (`MAX_RELEASE_HIGHLIGHTS = 8`) in `crates/riposte-core/src/version.rs`, with comprehensive unit tests (real release formats, GitHub auto-generated notes, hostile ANSI/bidi/HTML/link inputs, truncation, and empty/boilerplate fallback); verify with `cargo test -p riposte-core`.
- [x] 1.2 Extend `crates/riposte-app/src/updates.rs` to parse `body` from `releases/latest`, persist sanitized `latest_notes` and `notes_loaded` in `UpdateCache` with load-time re-sanitization, expose `notes` on `UpdateCheckOutcome::UpdateAvailable`, and add unit tests covering live parsing, 24h caching, legacy cache refresh, and empty bodies; verify with `cargo test -p riposte-app`.

## 2. Desktop What's new modal, notifications, and docs

- [x] 2.1 Add `Dialog::ReleaseNotes(ReleaseVersion)` and its dedicated scrollable modal in `crates/riposte-gui/src/decisions.rs`, wire `keys.rs`, `intents.rs`, `notifications.rs`, `settings.rs`, and `main.rs` so toasts, Notification Center, Settings → Health (respecting unsaved settings), and Commands open the modal and **Download on GitHub** opens only the validated GitHub URL; add GPUI tests in `crates/riposte-gui/src/tests.rs` and verify with `mise run gui-check`.
- [x] 2.2 Update `docs/gui-design.md` and `docs/security.md` to document the **What's new** modal and release-notes sanitization; run `mise run check` and `mise run gui-check` across all crates and docs.

## Workflow follow-up

- Run adversarial self code review against `main` and resolve all findings.
- Archive the OpenSpec change into `openspec/specs/desktop-inbox/spec.md` and re-verify `mise run check` and `mise run gui-check`.
