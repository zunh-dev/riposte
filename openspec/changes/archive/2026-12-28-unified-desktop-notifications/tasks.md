## 1. Pure Domain Rules (`riposte-core`)

- [x] 1.1 Extend `DesktopNotificationTarget`, `desktop_notification_tag_for_agent`, and `parse_desktop_notification_tag` in `crates/riposte-core/src/alert.rs` to validate read-only `agent:<owner>/<repo>#<number>` OS notification tags alongside `pr:<slug>` and `summary:riposte`, plus helper `format_agent_desktop_notification`.
- [x] 1.2 Add unit tests in `riposte-core::alert` covering `agent:<slug>` tag round-trips, sanitization, strictly read-only actions, and invalid tag rejection.

## 2. Configuration & Backend Feed (`riposte-app`)

- [x] 2.1 Add `AgentMessageAlerts` (`off`, `in_app`, `all`) and optional `[alerts]` keys (`in_app`, `toast_duration`, `agent_messages`) with strict bounds/enum/spelling validation and formatting helpers in `crates/riposte-app/src/config.rs`.
- [x] 2.2 Add `Edit::OptionalText` in `crates/riposte-app/src/settings.rs` so clearing optional keys like `[alerts].quiet` removes the key cleanly while preserving comments and formatting.
- [x] 2.3 Expose `[alerts]` in-app settings on `ConfigSnapshot` and a bounded monotonic `alert_feed: Vec<AlertFeedItem>` on `AlertsSnapshot` in `crates/riposte-app/src/backend.rs` and `crates/riposte-app/src/demo.rs` so Desktop Inbox receives PR alerts both focused and unfocused.
- [x] 2.4 Add unit tests for `[alerts]` parsing/validation, `Edit::OptionalText` removal/update, and backend `alert_feed` publication across focused and unfocused states.

## 3. Unified Desktop Notification Center & Floating Toasts (`riposte-gui`)

- [x] 3.1 Add `Glyph::Bell` in `crates/riposte-gui/src/icons.rs` and replace `format_terminal_notification` with structured `parse_terminal_notification` in `crates/riposte-gui/src/terminal.rs` stripping redundant provider and slash-command prefixes while preserving sanitized multi-line bodies.
- [x] 3.2 Implement `NotificationCenter` state, deduplication, 50-item history, category filters (`All`, `Pull requests`, `Agents`), auto-hide timers, floating bottom-right toast stack, top-right Bell popover (`Dialog::Notices`), and two-way OS notification dismissal sync in `crates/riposte-gui/src/notifications.rs` and `crates/riposte-gui/src/board.rs`.
- [x] 3.3 Pin the 58 px toolbar permanently at the top of the window (`y = 0`), keep only rare critical system strips (`auto_exposure`, `reload_error`, `signed_out`, `offline`) below the toolbar above modals/Week, and route updates, PR alerts, agent messages, and action feedback through the unified Notification Center with zero vertical layout shift.
- [x] 3.4 Add the dedicated `Settings → Notifications` page (`Page::Notifications`) in `crates/riposte-gui/src/settings.rs` with guided toggles, 3-way `Agent terminal alerts` picker, `Popup duration` input, optional `Quiet hours` input, and direct navigation from the Notification Center popover.
- [x] 3.5 Update existing GUI tests and add comprehensive headless GPUI tests verifying zero layout shift, structured agent notification parsing, floating toast auto-hide & dismissal, Notification Center filters/clearing/PR navigation, two-way OS sync (PR + agent alerts), and `Settings → Notifications` editing/clearing quiet hours.

## 4. Docs & Verification

- [x] 4.1 Update `docs/configuration.md`, `docs/gui-design.md`, and `site/src/docs.html` for the unified Notification Center, floating toasts, and new `[alerts]` settings.
- [x] 4.2 Run adversarial self code review, fix all findings, archive the OpenSpec change, verify `mise run check` and `mise run gui-check`, push branch, and open a single PR for user review (do NOT merge).
