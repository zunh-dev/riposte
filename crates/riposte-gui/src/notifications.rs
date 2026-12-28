use super::*;
use riposte_app::{
    host::{
        AlertDeliveryChannel, HostCapabilities, HostEnv, HostError, SystemTerminalHost,
        TerminalHost,
    },
    program::BoxFuture,
};
use riposte_core::alert::{
    AlertConfig, AlertReason, CoalescedAlert, DESKTOP_SUMMARY_NOTIFICATION_TAG,
    DesktopNotification, DesktopNotificationActionKind, DesktopNotificationTarget,
    desktop_notification_tag_for_pr, format_desktop_notification, parse_desktop_notification_tag,
};
use std::{
    ffi::OsStr,
    fs,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
use tokio::sync::mpsc;

/// Canonical bundle identifier shared with `crates/riposte-gui/assets/Info.plist`.
pub const APP_BUNDLE_ID: &str = "dev.zunh.riposte";

/// User-visible application display name registered with the desktop notification platform.
pub const APP_DISPLAY_NAME: &str = "Riposte";

/// Bounded channel capacity between `DesktopTerminalHost` (Tokio) and GPUI foreground delivery.
pub const NOTIFICATION_CHANNEL_CAPACITY: usize = 32;

/// Bookkeeping for an active OS notification delivered by Riposte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeliveredNotification {
    pub reason: AlertReason,
    /// Whether the target PR was in `AttentionGroup::NeedsYou` when the notification was posted.
    pub started_in_needs_you: bool,
}

fn info_plist_has_bundle_identifier(bytes: &[u8]) -> bool {
    // Support binary plists (`bplist00`) produced by Xcode or `plutil -convert binary1`.
    if bytes.starts_with(b"bplist00") {
        const NEEDLE: &[u8] = b"CFBundleIdentifier";
        return bytes.windows(NEEDLE.len()).any(|w| w == NEEDLE);
    }
    let Ok(raw) = std::str::from_utf8(bytes) else {
        return false;
    };
    // Strip XML comments (`<!-- ... -->`) so commented keys are never accepted.
    let mut uncommented = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("<!--") {
        uncommented.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        let Some(end) = after.find("-->") else {
            rest = "";
            break;
        };
        rest = &after[end + 3..];
    }
    uncommented.push_str(rest);

    let key_tag = "<key>CFBundleIdentifier</key>";
    let Some(idx) = uncommented.find(key_tag) else {
        return false;
    };
    let after_key = uncommented[idx + key_tag.len()..].trim_start();
    let Some(after_open) = after_key.strip_prefix("<string>") else {
        return false;
    };
    let Some(close) = after_open.find("</string>") else {
        return false;
    };
    !after_open[..close].trim().is_empty()
}

/// Returns `true` when `exe_path` resides inside a packaged macOS `.app` bundle containing a
/// sibling `Contents/Info.plist` with a non-empty `CFBundleIdentifier`, matching
/// `UNUserNotificationCenter`'s bundle-identity requirement without `unsafe` FFI.
pub(crate) fn is_macos_app_bundle_exe(exe_path: Option<&Path>) -> bool {
    let Some(exe) = exe_path else {
        return false;
    };
    let Some(macos_dir) = exe.parent() else {
        return false;
    };
    if macos_dir.file_name().and_then(OsStr::to_str) != Some("MacOS") {
        return false;
    }
    let Some(contents_dir) = macos_dir.parent() else {
        return false;
    };
    if contents_dir.file_name().and_then(OsStr::to_str) != Some("Contents") {
        return false;
    }
    let Some(bundle_dir) = contents_dir.parent() else {
        return false;
    };
    let is_app = bundle_dir
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
    if !is_app {
        return false;
    }
    fs::read(contents_dir.join("Info.plist"))
        .is_ok_and(|raw| info_plist_has_bundle_identifier(&raw))
}

/// Returns `true` when GPUI's native OS notification backend is active for the current process.
///
/// On macOS, `UNUserNotificationCenter` requires launching from a `.app` bundle; unbundled
/// `cargo run` launches return `false` so [`DesktopTerminalHost`] falls back to `osascript`.
pub(crate) fn native_notifications_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        is_macos_app_bundle_exe(std::env::current_exe().ok().as_deref())
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Converts a pure sanitized [`DesktopNotification`] into a GPUI [`SystemNotification`].
pub(crate) fn to_gpui_notification(notif: &DesktopNotification) -> SystemNotification {
    SystemNotification {
        tag: SharedString::from(notif.tag.clone()),
        title: SharedString::from(clean(&notif.title)),
        body: SharedString::from(clean(&notif.body)),
        actions: notif
            .actions
            .iter()
            .map(|action| SystemNotificationAction {
                id: SharedString::from(action.kind.id()),
                label: SharedString::from(clean(&action.label)),
            })
            .collect(),
    }
}

/// [`TerminalHost`] wrapper used by the desktop GUI.
///
/// Routes alerts to GPUI's native OS notification center when `native_tx` is provided (honoring
/// `[alerts].notify`, synchronous window-focus suppression, and playing `[alerts].sound` once
/// through [`SystemTerminalHost::play_alert_sound`] without duplicate banners), and falls back
/// cleanly to [`SystemTerminalHost`] on unbundled macOS development builds.
#[derive(Debug)]
pub(crate) struct DesktopTerminalHost {
    inner: SystemTerminalHost,
    native_tx: Option<mpsc::Sender<DesktopNotification>>,
    window_active: Arc<AtomicBool>,
}

impl DesktopTerminalHost {
    pub(crate) fn new(
        inner: SystemTerminalHost,
        native_tx: Option<mpsc::Sender<DesktopNotification>>,
        window_active: Arc<AtomicBool>,
    ) -> Self {
        Self {
            inner,
            native_tx,
            window_active,
        }
    }
}

impl TerminalHost for DesktopTerminalHost {
    fn capabilities(&self) -> &HostCapabilities {
        self.inner.capabilities()
    }

    fn host_env(&self) -> Option<&dyn HostEnv> {
        self.inner.host_env()
    }

    fn dispatch_alert<'a>(
        &'a self,
        alert: &'a CoalescedAlert,
        config: AlertConfig,
    ) -> BoxFuture<'a, Result<AlertDeliveryChannel, HostError>> {
        Box::pin(async move {
            if !config.notify {
                return Ok(AlertDeliveryChannel::Suppressed {
                    reason: "notifications disabled".to_owned(),
                });
            }

            if self.window_active.load(Ordering::Acquire) {
                return Ok(AlertDeliveryChannel::Suppressed {
                    reason: "desktop window focused".to_owned(),
                });
            }

            if let Some(tx) = &self.native_tx {
                let notif = format_desktop_notification(alert);
                if tx.send(notif).await.is_ok() {
                    // GPUI's macOS (UNMutableNotificationContent) and Linux (notify-rust)
                    // notification backends do not attach default audio, so play the platform
                    // alert cue once when [alerts].sound is enabled.
                    let with_sound = if config.sound && !self.window_active.load(Ordering::Acquire)
                    {
                        self.inner.play_alert_sound().await
                    } else {
                        false
                    };
                    return Ok(AlertDeliveryChannel::OsNative { with_sound });
                }
                return Ok(AlertDeliveryChannel::Suppressed {
                    reason: "desktop window closed".to_owned(),
                });
            }

            self.inner.dispatch_alert(alert, config).await
        })
    }

    fn set_tab_title(&self, needs_you_count: usize, emoji: bool) -> Result<(), HostError> {
        self.inner.set_tab_title(needs_you_count, emoji)
    }

    fn emit_resume(
        &self,
        pid: u32,
        argv: &[String],
        cwd: Option<&Path>,
    ) -> Result<bool, HostError> {
        self.inner.emit_resume(pid, argv, cwd)
    }

    fn clear_resume(&self) -> Result<bool, HostError> {
        self.inner.clear_resume()
    }

    fn open_pr_url<'a>(&'a self, pr_key: &'a PrKey) -> BoxFuture<'a, Result<String, HostError>> {
        self.inner.open_pr_url(pr_key)
    }

    fn open_release_url<'a>(
        &'a self,
        version: &'a ReleaseVersion,
    ) -> BoxFuture<'a, Result<String, HostError>> {
        self.inner.open_release_url(version)
    }
}

impl Inbox {
    fn is_inbox_pr_visible(&self) -> bool {
        !self.week
            && !matches!(
                self.dialog,
                Some(Dialog::Settings | Dialog::Help | Dialog::Report(_) | Dialog::Quit)
            )
            && self
                .selected
                .as_ref()
                .is_some_and(|key| self.visible().iter().any(|item| &item.key == key))
    }

    pub fn deliver_notification(
        &mut self,
        notif: DesktopNotification,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.allow_system_notifications
            || self.quitting
            || window.is_window_active()
            || self.window_active.load(Ordering::Acquire)
        {
            return;
        }
        let started_in_needs_you = notif.pr_key.as_ref().is_some_and(|pr_key| {
            self.snapshot
                .board
                .items
                .iter()
                .any(|item| &item.key == pr_key && item.group == AttentionGroup::NeedsYou)
        });
        self.delivered_notifications.insert(
            notif.tag.clone(),
            DeliveredNotification {
                reason: notif.reason,
                started_in_needs_you,
            },
        );
        cx.show_system_notification(to_gpui_notification(&notif));
    }

    pub fn dismiss_notification_tag(&mut self, tag: &str, cx: &mut Context<Self>) {
        if !self.allow_system_notifications {
            return;
        }
        self.delivered_notifications.remove(tag);
        cx.dismiss_system_notification(tag);
    }

    pub fn dismiss_selected_pr_notification(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.allow_system_notifications
            || (!window.is_window_active() && !self.window_active.load(Ordering::Acquire))
            || !self.is_inbox_pr_visible()
        {
            return;
        }
        if let Some(selected) = &self.selected {
            let tag = desktop_notification_tag_for_pr(selected);
            if self.delivered_notifications.remove(&tag).is_some() {
                cx.dismiss_system_notification(&tag);
            }
        }
    }

    pub fn dismiss_notifications_on_focus(&mut self, cx: &mut Context<Self>) {
        if !self.allow_system_notifications {
            return;
        }
        if self
            .delivered_notifications
            .remove(DESKTOP_SUMMARY_NOTIFICATION_TAG)
            .is_some()
        {
            cx.dismiss_system_notification(DESKTOP_SUMMARY_NOTIFICATION_TAG);
        }
        if self.is_inbox_pr_visible()
            && let Some(selected) = &self.selected
        {
            let tag = desktop_notification_tag_for_pr(selected);
            if self.delivered_notifications.remove(&tag).is_some() {
                cx.dismiss_system_notification(&tag);
            }
        }
    }

    pub fn prune_resolved_notifications(&mut self, cx: &mut Context<Self>) {
        if !self.allow_system_notifications || self.delivered_notifications.is_empty() {
            return;
        }
        let mut to_dismiss = Vec::new();
        for (tag, entry) in &self.delivered_notifications {
            match parse_desktop_notification_tag(tag) {
                Some(DesktopNotificationTarget::Summary) => {
                    if matches!(entry.reason, AlertReason::PersonNeeded | AlertReason::New)
                        && self.snapshot.board.all_needs_you_count == 0
                    {
                        to_dismiss.push(tag.clone());
                    }
                }
                Some(DesktopNotificationTarget::PullRequest(pr_key)) => {
                    let item = self.snapshot.board.items.iter().find(|i| i.key == pr_key);
                    let resolved = match entry.reason {
                        AlertReason::PersonNeeded => {
                            item.is_none_or(|i| i.group != AttentionGroup::NeedsYou)
                        }
                        AlertReason::New => item.is_none_or(|i| {
                            i.group == AttentionGroup::DoneToday
                                || (entry.started_in_needs_you
                                    && i.group != AttentionGroup::NeedsYou)
                        }),
                        AlertReason::Merged => item.is_none(),
                    };
                    if resolved {
                        to_dismiss.push(tag.clone());
                    }
                }
                None => to_dismiss.push(tag.clone()),
            }
        }
        for tag in to_dismiss {
            self.delivered_notifications.remove(&tag);
            cx.dismiss_system_notification(&tag);
        }
    }

    fn dismiss_transient_dialog_for_navigation(&mut self) {
        let should_close = match &self.dialog {
            None => false,
            Some(
                Dialog::Commands
                | Dialog::Help
                | Dialog::Notices
                | Dialog::Picker(_)
                | Dialog::Report(_),
            ) => true,
            Some(Dialog::Settings) => !self
                .settings
                .as_ref()
                .is_some_and(|editor| editor.saving || editor.is_dirty()),
            Some(
                Dialog::Hold { .. }
                | Dialog::Ask(..)
                | Dialog::Session(_)
                | Dialog::Launch(..)
                | Dialog::Quit,
            ) => false,
        };
        if should_close {
            self.settings = None;
            self.dialog = None;
        }
    }

    pub fn handle_notification_response(
        &mut self,
        response: SystemNotificationResponse,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.allow_system_notifications || self.quitting {
            return;
        }
        let Some(target) = parse_desktop_notification_tag(response.tag.as_ref()) else {
            return;
        };
        let action = match response.action_id.as_deref() {
            None => DesktopNotificationActionKind::OpenInRiposte,
            Some(raw_id) => match DesktopNotificationActionKind::from_id(raw_id) {
                Some(parsed) => parsed,
                None => return,
            },
        };
        if matches!(
            (&target, action),
            (
                DesktopNotificationTarget::Summary,
                DesktopNotificationActionKind::OpenOnGitHub
            )
        ) {
            return;
        }

        self.dismiss_notification_tag(response.tag.as_ref(), cx);

        match (target, action) {
            (
                DesktopNotificationTarget::PullRequest(pr_key),
                DesktopNotificationActionKind::OpenInRiposte,
            ) => {
                cx.activate(true);
                window.activate_window();
                self.dismiss_transient_dialog_for_navigation();
                if self.dialog.is_some() {
                    return;
                }
                self.expanded = false;
                if self.snapshot.board.items.iter().any(|i| i.key == pr_key) {
                    self.act(Intent::Select(pr_key), window, cx);
                } else {
                    self.notice = Some(format!("{} is no longer on the board.", pr_key.slug()));
                    self.act(Intent::Board, window, cx);
                }
            }
            (
                DesktopNotificationTarget::PullRequest(pr_key),
                DesktopNotificationActionKind::OpenOnGitHub,
            ) => {
                self.dispatch(UserAction::OpenBrowser { pr_key }, window, cx);
            }
            (DesktopNotificationTarget::Summary, DesktopNotificationActionKind::OpenInRiposte) => {
                cx.activate(true);
                window.activate_window();
                self.dismiss_transient_dialog_for_navigation();
                if self.dialog.is_some() {
                    return;
                }
                self.team = None;
                self.expanded = false;
                if self.snapshot.board.all_needs_you_count > 0 {
                    self.act(Intent::Category(Some(AttentionGroup::NeedsYou)), window, cx);
                } else {
                    self.category = None;
                    self.act(Intent::ClearSearch, window, cx);
                }
            }
            (DesktopNotificationTarget::Summary, DesktopNotificationActionKind::OpenOnGitHub) => {}
        }
    }
}
