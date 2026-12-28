# Design: Unified desktop notifications, floating toasts, and Notification Center

Shared workspace architecture, pure domain rules, and desktop notification platform boundaries are documented in [`docs/architecture.md`](../../../../docs/architecture.md) and [`docs/gui-design.md`](../../../../docs/gui-design.md). This document covers only the design decisions specific to unifying in-app and OS desktop notifications.

## Unified notification feed & two-way OS sync

- `LiveActor` (`crates/riposte-app/src/backend.rs`) appends newly claimed `AlertEvent`s (after generation 1 startup baseline, whether focused or unfocused, outside quiet hours or in post-quiet summaries) to a bounded ring buffer (`alert_feed: Vec<AlertFeedItem>`, max 32 entries, each carrying a strictly monotonic `seq: u64`) published inside `AlertsSnapshot`. Using a bounded sequence-numbered buffer ensures zero dropped PR alerts even when `tokio::sync::watch` coalesces rapid snapshots.
- Existing `evaluate_alerts` behavior in `riposte-core::alert` stays untouched for TUI and OS dispatch semantics; OS dispatch remains suppressed when focused or when `[alerts].notify = false`, while `Inbox::receive` ingests unseen `AlertFeedItem` entries (`seq > last_alert_feed_seq`) into `NotificationCenter` using the exact same canonical tags (`pr:<slug>`, `summary:riposte`) and friendly formatting (`format_desktop_notification`) as OS delivery.
- `Inbox` owns a `NotificationCenter` storing up to 50 newest-first `NotificationEntry` items with `id`, `tag`, `category` (`PullRequest`, `Agent`, `App`), `tone` (`Info`, `Attention`, `Success`, `Error`), `title`, `body`, `pr_key`, `created_at`, `unread`, `toast_visible`, `pinned_toast`, `action`, and `os_tag: Option<String>`.
- Merging by canonical `tag` guarantees zero duplicate entries when both `AlertsSnapshot.alert_feed` and `DesktopTerminalHost` deliver the same unfocused PR alert.
- Two-way sync invariants:
  - **Viewing/selecting a PR** in focused Inbox marks matching entries read, hides their floating toasts, and dismisses both `pr:<slug>` and `agent:<slug>` OS notifications.
  - **Dismissing a toast (`×`), removing a history item, or clicking Clear all** dismisses any synced `os_tag` via `cx.dismiss_system_notification`.
  - **Clicking an OS notification** activates Riposte, selects the target PR (or Needs you summary), dismisses the OS banner, and marks matching Notification Center entries read and hides their toasts.
  - **Pruning resolved PR alerts** in `prune_resolved_notifications` also clears `os_tag` on matching history entries while preserving history until the user clears it.

## Zero-layout-shift layout & toast lifecycle

- Root window `col()` order in `board.rs`:
  1. Fixed 58 px `header` (always at `y = 0`; never shifts vertically).
  2. Rare critical system strips (`critical_notices`: `auto_exposure`, `reload_error`, `signed_out`, `offline`) placed above the body+modal container so safety warnings remain visible and clickable even while a dialog or Week is open.
  3. Relative body container holding the Inbox/Week layout, 52 px session strip, **bottom-right floating toast stack** (`absolute`, `right: 16px`, `bottom: 66px`, `w: 380px`, max 3 visible cards, hidden while Notification Center popover is open), and active dialog/popover layer (`Dialog::Notices` renders as a top-right popover at `top: 8px`, `right: 16px`, `w: 420px` anchored beneath the toolbar Bell button).
- Auto-hide timers use `cx.background_executor().timer(Duration::from_secs(secs))` scoped to each entry's unique `id`. Auto-hiding sets `toast_visible = false` while preserving the entry (and unread badge) inside Notification Center history. Pinned update toasts (`app:update`) and `toast_duration = "stay"` skip auto-hide.

## Clean agent terminal notification parsing

- `parse_terminal_notification(provider, pr_key, title, body)` in `crates/riposte-gui/src/terminal.rs` sanitizes all text via `clean_single_line`, removes redundant provider prefixes (`Claude`, `Claude Code`, `Antigravity`, `Codex`, `OpenAI Codex`, `Grok`, `Grok Build`), strips redundant `/attack`/`/defend`/`/fleche`/`/riposte` command headers and duplicate PR slugs already shown in the mono PR pill, separates a crisp `title` from a multi-line wrappable `body` (bounded to 320 chars), and coalesces identical consecutive messages within 5 seconds.
- When `[alerts].agent_messages` is `"all"` and the desktop window is unfocused (with `[alerts].notify = true`, not in quiet hours, and `allow_system_notifications = true`), agent terminal notifications also post a read-only OS notification tagged `agent:<owner>/<repo>#<number>` (`parse_desktop_notification_tag` recognizes `agent:<slug>` as `DesktopNotificationTarget::AgentSession(pr_key)` with strictly read-only `Open in Riposte` / `Open on GitHub` actions) and play `[alerts].sound` once via `SystemTerminalHost::play_alert_sound` on the Tokio runtime.

## `[alerts]` schema & Settings → Notifications

- `AlertsConfig` adds optional keys:
  - `in_app: bool` (default `true`)
  - `toast_duration_secs: Option<u64>` (TOML `toast_duration`: `"3s"`–`"60s"` or `"stay"`, default `Some(8)` = `"8s"`)
  - `agent_messages: AgentMessageAlerts` (TOML `agent_messages`: `"off"` | `"in_app"` | `"all"`, default `InApp`)
- `riposte_app::settings::Edit::OptionalText` removes the key from its TOML table when trimmed input is empty so users can clear `[alerts].quiet` cleanly in Desktop Settings without breaking comments or validation.
- Desktop Settings adds a dedicated `Notifications` page (`Page::Notifications`, `Glyph::Bell`) directly after `General`, moving `Desktop notifications` and `Notification sound` there alongside `In-app popups`, `Popup duration`, `Agent terminal alerts`, `Quiet hours`, and `External agent alerts`. Clicking **Settings** inside the Notification Center popover opens Settings directly on `Notifications`.

## Rust-specific concerns

- Zero `unsafe`, zero `unwrap`/`expect`/`panic` in production code.
- All external strings (PR titles, terminal OSC 9/777 payloads, error messages) pass `riposte_core::clean::clean_single_line` before storage, rendering, or OS delivery.
- Demo mode keeps `allow_system_notifications = false` so OS Notification Center and audio are never touched in `--demo` or headless GPUI tests.
