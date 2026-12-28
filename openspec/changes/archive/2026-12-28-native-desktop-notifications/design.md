# Design: Native Desktop OS Notifications

Shared workspace boundaries, alert deduplication/quiet-hour rules, and security invariants are documented in [`docs/architecture.md`](../../../../docs/architecture.md) and [`docs/security.md`](../../../../docs/security.md).

## Prove-First Findings (`gpui-kit 0.8.1` / `gpui-fast 0.1.12`)

Verified directly against the compiled `gpui-fast-macos 0.1.12` and `gpui-fast-linux 0.1.12` notification backends already vendored in `crates/riposte-gui`:

1. **macOS (`UNUserNotificationCenter`)**:
   - Guards lazily on `NSBundle::mainBundle().bundleIdentifier().is_some()`. Launching `Riposte.app` (which carries `CFBundleIdentifier = dev.zunh.riposte` and `Riposte.icns` in `Contents/Info.plist`) enables native banners with Riposte's icon; unbundled dev builds (`cargo run`) disable `UNUserNotificationCenter` to avoid AppKit's missing-bundle abort.
   - `on_system_notification_response` initializes the center and delegate **without** triggering the macOS permission prompt; `requestAuthorizationWithOptions(Alert | Sound)` runs lazily on the first `show_system_notification`.
   - `UNMutableNotificationContent` sets title, body, and category identifier without calling `setSound(...)`, so native macOS banners are silent by default.
   - `UNNotificationAction` uses `UNNotificationActionOptions::empty()` (background activation), so action callbacks must explicitly call `cx.activate(true)` and `window.activate_window()` to bring Riposte forward.
   - `willPresentNotification` returns `Banner | List` so posting decisions belong strictly to Riposte's focus suppression (`evaluate_alerts`).
   - Ad-hoc signed bundles (`codesign --force --sign -`) can still deliver local `UNUserNotificationCenter` banners on macOS once allowed in System Settings → Notifications, though macOS may re-prompt after rebuilding an ad-hoc signature.
2. **Linux (XDG D-Bus via `notify-rust`)**:
   - Uses `appname` set by `cx.set_app_identity("dev.zunh.riposte", "Riposte")` (matching `riposte.desktop`), delivers interactive actions on a dedicated background thread, does not attach a sound name, does not replace by D-Bus `replaces_id`, and treats `dismiss_system_notification` as a no-op (stale banners age out). Setting `WindowOptions::app_id = Some("riposte")` enables Wayland `xdg_activation_v1` focus on activation.
3. **Windows (Windows Toasts)**:
   - Sets `<audio silent="true"/>`, replaces by 64-bit hashed tag, and dismisses via `ToastNotifier::Hide`.
4. **Test support (`TestAppContext`)**:
   - Exposes `set_app_identity`, `shown_system_notifications`, `delivered_system_notifications`, `dismissed_system_notifications`, and `simulate_system_notification_response`, enabling full deterministic GPUI tests without touching OS Notification Center.

## Architecture & Component Boundaries

1. **Pure formatting & tag validation (`crates/riposte-core/src/alert.rs`)**:
   - `DesktopNotification`: `{ tag, title, body, reason, pr_key, actions }` produced by `format_desktop_notification(&CoalescedAlert) -> DesktopNotification`.
   - `DesktopNotificationActionKind`: strictly `OpenInRiposte` (`id = "open"`) and `OpenOnGitHub` (`id = "github"`). No mutating or go-ahead actions exist in the type system.
   - `parse_desktop_notification_tag(tag) -> Option<DesktopNotificationTarget>` accepts strictly `"summary:riposte"` or `"pr:<valid PrKey slug>"`.
   - All text fields pass `clean_single_line` and bounded grapheme truncation (`<= 80` cells for title, `<= 160` cells for body, `<= 48` cells per summary clause) to prevent control-character spoofing or overflowing OS banners.

2. **Sound parity without duplication (`crates/riposte-app/src/host.rs`)**:
   - Extract `pub async fn play_alert_sound(&self) -> bool` on `SystemTerminalHost` (`afplay` on macOS, synthesized chime via `pw-play`/`paplay`/`aplay` on Linux), reused by both `SystemTerminalHost` and `DesktopTerminalHost`.

3. **Desktop notification host & GPUI bridge (`crates/riposte-gui/src/notifications.rs`)**:
   - `DesktopTerminalHost` wraps `SystemTerminalHost` and implements `TerminalHost`:
     - Delegates `capabilities`, `host_env`, `set_tab_title`, `emit_resume`, `clear_resume`, `open_pr_url`, and `open_release_url` directly to `SystemTerminalHost`.
     - In `dispatch_alert`: suppresses immediately when `!config.notify` or when the shared synchronous `window_active` flag is `true` (eliminating late in-flight sound/banner races on focus gain); when native desktop notifications are active (bundled macOS `.app` detected via `is_macos_app_bundle_exe`, or Linux/Windows) and the GPUI notification channel is open, formats `DesktopNotification`, sends it to the GPUI foreground bridge, and plays `self.inner.play_alert_sound().await` only when `config.sound` is `true` (returning `AlertDeliveryChannel::OsNative { with_sound }`).
     - When unbundled on macOS (`native_tx` is `None`), falls back cleanly to `self.inner.dispatch_alert(alert, config).await`; when the bridge channel is closed because the window is closing, returns `Suppressed` without spawning `osascript` during quit.
   - `AppShell` / `Inbox` bridge:
     - Calls `cx.set_app_identity("dev.zunh.riposte", "Riposte")` in `initialize(cx)`.
     - Never registers or emits OS notifications in `--demo` mode (`is_demo == true`).
     - Spawns a single foreground receiver task posting incoming `DesktopNotification` values through `cx.show_system_notification(...)` and recording `(tag, reason)` on `Inbox`.
     - Handles `SystemNotificationResponse`:
       - `action_id == None | Some("open")` on `PullRequest(pr_key)`: activates Riposte (`cx.activate(true)`, `window.activate_window()`), closes transient non-editing overlays (preserving dirty Settings and active confirmation/reply modals — if a blocking modal remains open, leaves selection and modal focus untouched), clears expanded terminal state, selects `pr_key` (clearing conflicting filters/search/Week view), and dismisses `tag`.
       - `action_id == None | Some("open")` on `Summary`: activates Riposte, closes transient overlays (preserving blocking modals), clears blocking team filter and expanded terminal state, returns to Inbox Needs you view, and dismisses `tag`.
       - `action_id == Some("github")` on `PullRequest(pr_key)`: dispatches `UserAction::OpenBrowser { pr_key }` (strictly canonical `PrKey::github_url()`, preserving any open dialog/focus in `intents.rs`) and dismisses `tag` without stealing focus.
       - Unknown `action_id`, `(Summary, "github")`, or invalid `tag`: ignored safely without dismissing.
     - Auto-dismisses delivered notifications (`cx.dismiss_system_notification`) when the user visibly views that PR in an active Inbox (not obscured by Week or modals), when the window regains focus over the visible selected PR or summary, or when a `PersonNeeded` PR leaves `Needs you` / a `New` PR that began in `Needs you` leaves `Needs you` or finishes (preserving `New` PRs that began in `Waiting` and `Merged` notifications until viewed or dismissed).

## Rust-Specific Concerns

- **Zero `unsafe` code:** macOS `.app` bundle detection inspects `std::env::current_exe()` (`*.app/Contents/MacOS/<bin>` with sibling `Contents/Info.plist`) purely via `std::path`, matching `gpui-fast-macos`'s bundle check without Objective-C FFI in `riposte-gui`.
- **Bounded async backpressure:** Uses a bounded `tokio::sync::mpsc::channel(32)` from `DesktopTerminalHost` (Tokio runtime) to GPUI's foreground task, falling back cleanly if the window is closing.
- **No unintended permission prompts:** `on_system_notification_response` is registered only in live mode when native notifications are available and never requests macOS authorization until the first real alert fires.
