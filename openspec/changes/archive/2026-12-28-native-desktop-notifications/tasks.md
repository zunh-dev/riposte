# Tasks: Native Desktop OS Notifications

## 1. Pure Desktop Notification Formatting (`riposte-core`)

- [x] Add `DesktopNotification`, `DesktopNotificationAction`, `DesktopNotificationActionKind`, `DesktopNotificationTarget`, `format_desktop_notification`, `desktop_notification_tag_for_pr`, and `parse_desktop_notification_tag` to `crates/riposte-core/src/alert.rs`.
- [x] Add unit tests verifying friendly sanitized single-PR and multi-PR titles/bodies, hostile text stripping, grapheme-safe truncation, stable tags, strict tag parsing, and strictly read-only action sets (never Approve/Merge/Go-ahead).

## 2. Reusable Platform Sound Helper (`riposte-app`)

- [x] Extract `pub async fn play_alert_sound(&self) -> bool` on `SystemTerminalHost` in `crates/riposte-app/src/host.rs` and reuse it in `dispatch_macos_native` and `dispatch_linux_native` so native desktop notifications share single-channel audio parity with zero double sound.
- [x] Add unit test verifying `play_alert_sound` behavior on macOS and Linux.

## 3. Native Desktop Notification Host & GPUI Integration (`riposte-gui`)

- [x] Add `crates/riposte-gui/src/notifications.rs` with `is_macos_app_bundle_exe`, `native_notifications_available`, `DesktopTerminalHost` (wrapping `SystemTerminalHost` with unbundled macOS fallback and `[alerts].notify`/`[alerts].sound` handling), and GPUI `SystemNotification` conversion.
- [x] Register `cx.set_app_identity("dev.zunh.riposte", "Riposte")` in `initialize(cx)`, wire the notification channel across `main()`, `live()`, and `AppShell::retry_live()`, register `cx.on_system_notification_response(...)` in live mode only, and implement `Inbox::deliver_notification`, `Inbox::handle_notification_response`, and automatic stale/viewed notification dismissal.
- [x] Ensure demo mode never posts OS notifications or registers OS notification callbacks.
- [x] Add unit and GPUI tests in `crates/riposte-gui/src/tests.rs` covering bundle detection, `DesktopTerminalHost` native vs fallback routing and sound gating, GPUI notification delivery/replacement/dismissal, clicking body/`open`/`github` actions across filters and Week view, malformed tag/action rejection, auto-dismissal on view/resolution vs `Merged` preservation, and demo isolation.

## 4. Docs, Self-Review, Verification & Archive

- [x] Record verified `gpui-kit` native notification findings in the Prove-First table in `docs/architecture.md` and update `docs/gui-design.md`.
- [x] Perform thorough self code review of full diff and fix all findings.
- [x] Run `openspec validate --all --strict --no-interactive`, `mise run check`, and `mise run gui-check`.
- [x] Sync delta specs to `openspec/specs/desktop-inbox/spec.md` and archive `openspec/changes/native-desktop-notifications/` before opening PR 2.
