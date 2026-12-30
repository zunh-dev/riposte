use super::*;
use jiff::Timestamp;
use riposte_app::{
    config::AgentMessageAlerts,
    host::{
        AlertDeliveryChannel, HostCapabilities, HostEnv, HostError, SystemTerminalHost,
        TerminalHost,
    },
    program::BoxFuture,
};
use riposte_core::alert::{
    AlertConfig, AlertReason, CoalescedAlert, DESKTOP_SUMMARY_NOTIFICATION_TAG,
    DesktopNotification, DesktopNotificationActionKind, DesktopNotificationTarget, coalesce_alerts,
    desktop_notification_tag_for_agent, desktop_notification_tag_for_pr,
    format_agent_desktop_notification, format_desktop_notification, parse_desktop_notification_tag,
};
use std::{
    collections::{BTreeSet, VecDeque},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
#[cfg(any(target_os = "macos", test))]
use std::{ffi::OsStr, fs};
use tokio::sync::mpsc;

/// Canonical bundle identifier shared with `crates/riposte-gui/assets/Info.plist`.
pub const APP_BUNDLE_ID: &str = "dev.zunh.riposte";

/// User-visible application display name registered with the desktop notification platform.
pub const APP_DISPLAY_NAME: &str = "Riposte";

/// Bounded channel capacity between `DesktopTerminalHost` (Tokio) and GPUI foreground delivery.
pub const NOTIFICATION_CHANNEL_CAPACITY: usize = 32;

/// Maximum number of history entries retained in the in-app Notification Center.
pub const MAX_NOTIFICATION_HISTORY: usize = 50;

/// Maximum number of floating toast cards below the toolbar.
pub const MAX_VISIBLE_TOASTS: usize = 3;

/// Window within which identical consecutive notifications coalesce instead of duplicating.
const DUPLICATE_COALESCE_WINDOW_SECS: i64 = 5;

/// Tag used for the pinned release-update notification.
pub const UPDATE_NOTIFICATION_TAG: &str = "app:update";

/// Maximum number of OS-delivered `dedup_key`s remembered to prevent duplicate or ghost toasts.
const MAX_REMEMBERED_OS_DEDUP_KEYS: usize = 64;

/// Bookkeeping for an active OS notification delivered by Riposte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveredNotification {
    pub reason: AlertReason,
    /// Whether the target PR was in `AttentionGroup::NeedsYou` when the notification was posted.
    pub started_in_needs_you: bool,
    /// PRs summarized under `summary:riposte` so dismissing/viewing all of them dismisses the summary.
    pub covered_prs: BTreeSet<PrKey>,
}

/// Source category for unified Notification Center entries and filter tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationCategory {
    PullRequest,
    Agent,
    App,
}

/// Filter tabs inside the Notification Center popover.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NotificationFilter {
    #[default]
    All,
    PullRequests,
    Agents,
}

impl NotificationFilter {
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::All, "All"),
        (Self::PullRequests, "Pull requests"),
        (Self::Agents, "Agents"),
    ];

    pub const fn matches(self, category: NotificationCategory) -> bool {
        match self {
            Self::All => true,
            Self::PullRequests => matches!(category, NotificationCategory::PullRequest),
            Self::Agents => matches!(category, NotificationCategory::Agent),
        }
    }
}

/// Visual accent tone for floating toasts and Notification Center items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationTone {
    Info,
    Attention,
    Success,
    Error,
}

/// Contextual read-only action offered on a notification card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotificationAction {
    OpenPr(PrKey),
    OpenRelease(ReleaseVersion),
}

/// A short banner preview leaves the complete message available in Notification Center.
const PREVIEW_WIDTH: usize = 80;

/// Conservative vertical estimate (including gap) per floating toast card for viewport fitting.
const ESTIMATED_TOAST_CARD_HEIGHT: f32 = 96.0;

/// Single entry inside Riposte's unified Notification Center.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationEntry {
    pub id: u64,
    pub tag: String,
    pub dedup_key: Option<String>,
    pub claim_id: Option<u64>,
    pub category: NotificationCategory,
    pub tone: NotificationTone,
    pub title: String,
    pub body: String,
    pub pr_key: Option<PrKey>,
    pub action: Option<NotificationAction>,
    pub created_at: Timestamp,
    pub unread: bool,
    pub toast_visible: bool,
    pub pinned_toast: bool,
    pub os_tag: Option<String>,
}

/// Parameter bag for pushing a notification into [`NotificationCenter`].
pub(crate) struct NewNotification {
    pub tag: String,
    pub replace_tag: bool,
    pub dedup_key: Option<String>,
    pub claim_id: Option<u64>,
    pub category: NotificationCategory,
    pub tone: NotificationTone,
    pub title: String,
    pub body: String,
    pub pr_key: Option<PrKey>,
    pub action: Option<NotificationAction>,
    pub created_at: Timestamp,
    pub unread: bool,
    pub toast_visible: bool,
    pub pinned_toast: bool,
    pub os_tag: Option<String>,
}

/// Unified in-memory notification feed shared by floating toasts, Notification Center popover,
/// and OS notification synchronization.
#[derive(Clone, Debug, Default)]
pub struct NotificationCenter {
    entries: Vec<NotificationEntry>,
    next_id: u64,
    seen_os_claims: VecDeque<(String, u64)>,
    pub filter: NotificationFilter,
    pub last_alert_feed_seq: u64,
    pub last_overflow_batch_id: u64,
}

impl NotificationCenter {
    pub fn entries(&self) -> &[NotificationEntry] {
        &self.entries
    }

    pub fn unread_count(&self) -> usize {
        self.entries.iter().filter(|e| e.unread).count()
    }

    pub fn unread_count_for(&self, filter: NotificationFilter) -> usize {
        self.entries
            .iter()
            .filter(|e| e.unread && filter.matches(e.category))
            .count()
    }

    pub fn visible_toasts_up_to(&self, limit: usize) -> Vec<&NotificationEntry> {
        self.entries
            .iter()
            .filter(|e| e.toast_visible)
            .take(limit)
            .collect()
    }

    #[cfg(test)]
    pub fn has_visible_toasts(&self) -> bool {
        self.entries.iter().any(|e| e.toast_visible)
    }

    pub fn has_dismissible_toasts(&self) -> bool {
        self.entries
            .iter()
            .any(|e| e.toast_visible && !e.pinned_toast)
    }

    pub fn filtered_entries(&self) -> Vec<&NotificationEntry> {
        self.entries
            .iter()
            .filter(|e| self.filter.matches(e.category))
            .collect()
    }

    #[cfg(test)]
    pub fn latest_entry(&self) -> Option<&NotificationEntry> {
        self.entries.first()
    }

    pub(crate) fn remember_os_claim(&mut self, dedup_key: String, claim_id: u64) {
        if self
            .seen_os_claims
            .iter()
            .any(|(k, c)| k == &dedup_key && *c == claim_id)
        {
            return;
        }
        self.seen_os_claims.push_back((dedup_key, claim_id));
        while self.seen_os_claims.len() > MAX_REMEMBERED_OS_DEDUP_KEYS {
            let _ = self.seen_os_claims.pop_front();
        }
    }

    pub(crate) fn has_seen_os_claim(&self, dedup_key: &str, claim_id: u64) -> bool {
        self.seen_os_claims
            .iter()
            .any(|(k, c)| k == dedup_key && *c == claim_id)
    }

    pub(crate) fn has_live_unbatched_os_entry(&self, dedup_key: &str) -> bool {
        self.entries.iter().any(|entry| {
            entry.os_tag.is_some()
                && entry.claim_id.is_none()
                && entry.dedup_key.as_deref() == Some(dedup_key)
        })
    }

    pub(crate) fn is_recent_duplicate(
        &self,
        category: NotificationCategory,
        pr_key: Option<&PrKey>,
        title: &str,
        body: &str,
        now: Timestamp,
    ) -> bool {
        let clean_title = clean(title);
        let clean_body = clean(body);
        self.entries.first().is_some_and(|first| {
            first.category == category
                && first.pr_key.as_ref() == pr_key
                && first.title == clean_title
                && first.body == clean_body
                && now
                    .as_second()
                    .saturating_sub(first.created_at.as_second())
                    .abs()
                    <= DUPLICATE_COALESCE_WINDOW_SECS
        })
    }

    pub(crate) fn attach_os_tag_for_prs(&mut self, pr_keys: &[PrKey], os_tag: &str) {
        for entry in &mut self.entries {
            if entry.category == NotificationCategory::PullRequest
                && entry
                    .pr_key
                    .as_ref()
                    .is_some_and(|key| pr_keys.contains(key))
                && entry.os_tag.is_none()
            {
                entry.os_tag = Some(os_tag.to_owned());
            }
        }
    }

    /// Inserts or merges a notification, returning `(entry_id, should_schedule_auto_hide)`.
    pub(crate) fn push(&mut self, incoming: NewNotification) -> (u64, bool) {
        let title = clean(&incoming.title);
        let body = clean(&incoming.body);

        // Merge with an existing entry carrying the same replacement tag (for example `pr:<slug>`,
        // `summary:riposte`, or `app:update`) so OS and alert_feed copies of the exact same claim
        // never duplicate, while a later resolved-and-retriggered claim always surfaces as unread.
        if incoming.replace_tag
            && let Some(pos) = self.entries.iter().position(|e| e.tag == incoming.tag)
        {
            let existing = self.entries.remove(pos);
            let same_event = match (
                (&existing.dedup_key, existing.claim_id),
                (&incoming.dedup_key, incoming.claim_id),
            ) {
                ((Some(a), Some(ca)), (Some(b), Some(cb))) => a == b && ca == cb,
                ((Some(a), None), (Some(b), None)) => a == b && existing.os_tag.is_some(),
                ((None, None), (None, None)) => existing.title == title && existing.body == body,
                _ => false,
            };
            let merged_os_tag = incoming.os_tag.or(existing.os_tag);
            let merged_dedup_key = incoming.dedup_key.or(existing.dedup_key);
            let merged_claim_id = incoming.claim_id.or(existing.claim_id);
            let id = self.alloc_id();
            let toast_visible = if same_event {
                existing.toast_visible
            } else {
                incoming.toast_visible
            };
            let unread = if same_event {
                existing.unread && incoming.unread
            } else {
                incoming.unread
            };
            let entry = NotificationEntry {
                id,
                tag: incoming.tag,
                dedup_key: merged_dedup_key,
                claim_id: merged_claim_id,
                category: incoming.category,
                tone: incoming.tone,
                title,
                body,
                pr_key: incoming.pr_key,
                action: incoming.action,
                created_at: incoming.created_at,
                unread,
                toast_visible,
                pinned_toast: incoming.pinned_toast,
                os_tag: merged_os_tag,
            };
            let auto_hide = entry.toast_visible && !entry.pinned_toast;
            self.entries.insert(0, entry);
            self.entries.truncate(MAX_NOTIFICATION_HISTORY);
            return (id, auto_hide);
        }

        // Coalesce identical consecutive notifications arriving within a 5-second burst, allocating
        // a fresh id when refreshing toast visibility so older auto-hide timers become no-ops.
        let is_duplicate = self.entries.first().is_some_and(|first| {
            first.category == incoming.category
                && first.pr_key == incoming.pr_key
                && first.title == title
                && first.body == body
                && incoming
                    .created_at
                    .as_second()
                    .saturating_sub(first.created_at.as_second())
                    .abs()
                    <= DUPLICATE_COALESCE_WINDOW_SECS
        });
        if is_duplicate {
            let refreshed_id = incoming.toast_visible.then(|| self.alloc_id());
            if let Some(first) = self.entries.first_mut() {
                if let Some(id) = refreshed_id {
                    first.id = id;
                }
                first.created_at = incoming.created_at;
                first.unread |= incoming.unread;
                first.toast_visible |= incoming.toast_visible;
                if incoming.os_tag.is_some() {
                    first.os_tag = incoming.os_tag;
                }
                let auto_hide = first.toast_visible && !first.pinned_toast;
                return (first.id, auto_hide);
            }
        }

        let id = self.alloc_id();
        let entry = NotificationEntry {
            id,
            tag: incoming.tag,
            dedup_key: incoming.dedup_key,
            claim_id: incoming.claim_id,
            category: incoming.category,
            tone: incoming.tone,
            title,
            body,
            pr_key: incoming.pr_key,
            action: incoming.action,
            created_at: incoming.created_at,
            unread: incoming.unread,
            toast_visible: incoming.toast_visible,
            pinned_toast: incoming.pinned_toast,
            os_tag: incoming.os_tag,
        };
        let auto_hide = entry.toast_visible && !entry.pinned_toast;
        self.entries.insert(0, entry);
        self.entries.truncate(MAX_NOTIFICATION_HISTORY);
        (id, auto_hide)
    }

    fn alloc_id(&mut self) -> u64 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }

    pub fn hide_toast_by_id(&mut self, id: u64) -> bool {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id)
            && entry.toast_visible
            && !entry.pinned_toast
        {
            entry.toast_visible = false;
            return true;
        }
        false
    }

    pub fn dismiss_toast(&mut self, id: u64) -> Option<(Option<String>, Option<PrKey>)> {
        let entry = self.entries.iter_mut().find(|e| e.id == id)?;
        entry.toast_visible = false;
        entry.unread = false;
        Some((entry.os_tag.take(), entry.pr_key.clone()))
    }

    pub fn dismiss_non_pinned_toasts(&mut self) -> bool {
        let mut changed = false;
        for entry in &mut self.entries {
            if entry.toast_visible && !entry.pinned_toast {
                entry.toast_visible = false;
                changed = true;
            }
        }
        changed
    }

    pub fn remove_entry(&mut self, id: u64) -> Option<(Option<String>, Option<PrKey>)> {
        let pos = self.entries.iter().position(|e| e.id == id)?;
        let entry = self.entries.remove(pos);
        Some((entry.os_tag, entry.pr_key))
    }

    pub fn entry_category(&self, id: u64) -> Option<NotificationCategory> {
        self.entries.iter().find(|e| e.id == id).map(|e| e.category)
    }

    pub fn mark_tag_read(&mut self, tag: &str) {
        for entry in &mut self.entries {
            if entry.tag == tag {
                entry.unread = false;
            }
        }
    }

    pub fn remove_by_tag(&mut self, tag: &str) -> Option<String> {
        let pos = self.entries.iter().position(|e| e.tag == tag)?;
        self.entries.remove(pos).os_tag
    }

    pub fn clear_all(&mut self) -> Vec<String> {
        let mut os_tags = Vec::new();
        for entry in self.entries.drain(..) {
            if let Some(tag) = entry.os_tag {
                os_tags.push(tag);
            }
        }
        os_tags
    }

    pub fn mark_all_read_and_hide_non_pinned_toasts(&mut self) {
        for entry in &mut self.entries {
            entry.unread = false;
            if !entry.pinned_toast {
                entry.toast_visible = false;
            }
        }
    }

    pub fn mark_filter_read(&mut self, filter: NotificationFilter) {
        for entry in &mut self.entries {
            if filter.matches(entry.category) {
                entry.unread = false;
                if !entry.pinned_toast {
                    entry.toast_visible = false;
                }
            }
        }
    }

    /// Marks pull-request notifications for `pr_key` read and returns any synced OS tags.
    ///
    /// Agent terminal notifications stay alive until the terminal pane itself is focused or the
    /// user explicitly opens the notification, so routine Details actions never wipe agent toasts.
    pub fn mark_pr_viewed(&mut self, pr_key: &PrKey) -> Vec<String> {
        let mut os_tags = Vec::new();
        for entry in &mut self.entries {
            if entry.category == NotificationCategory::PullRequest
                && entry.pr_key.as_ref() == Some(pr_key)
            {
                entry.unread = false;
                entry.toast_visible = false;
                if let Some(tag) = entry.os_tag.take() {
                    os_tags.push(tag);
                }
            }
        }
        os_tags
    }

    pub fn mark_agent_pr_viewed(&mut self, pr_key: &PrKey) -> Vec<String> {
        let mut os_tags = Vec::new();
        for entry in &mut self.entries {
            if entry.category == NotificationCategory::Agent
                && entry.pr_key.as_ref() == Some(pr_key)
            {
                entry.unread = false;
                entry.toast_visible = false;
                if let Some(tag) = entry.os_tag.take() {
                    os_tags.push(tag);
                }
            }
        }
        os_tags
    }

    pub fn clear_os_tag(&mut self, os_tag: &str, mark_read: bool) {
        for entry in &mut self.entries {
            if entry.os_tag.as_deref() == Some(os_tag) {
                entry.os_tag = None;
                if mark_read {
                    entry.unread = false;
                    entry.toast_visible = false;
                }
            }
        }
    }

    pub fn clear_summary_os_tag_on_open(&mut self) {
        for entry in &mut self.entries {
            if entry.os_tag.as_deref() == Some(DESKTOP_SUMMARY_NOTIFICATION_TAG) {
                entry.os_tag = None;
                // Only mark a standalone summary entry read; individual PR entries remain unread
                // until the user views each PR or opens the Notification Center.
                if entry.tag == DESKTOP_SUMMARY_NOTIFICATION_TAG {
                    entry.unread = false;
                    entry.toast_visible = false;
                }
            }
        }
    }
}

/// Formats a compact relative timestamp for notification cards (`just now`, `4m ago`, `2h ago`).
pub(crate) fn format_notification_age(created_at: Timestamp, now: Timestamp) -> String {
    let secs = now
        .as_second()
        .saturating_sub(created_at.as_second())
        .max(0);
    if secs < 45 {
        "just now".to_owned()
    } else if secs < 3_600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3_600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}

#[cfg(any(target_os = "macos", test))]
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
#[cfg(any(target_os = "macos", test))]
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
    let mut body = clean(&notif.body);
    // Keep multi-PR summaries intact and leave room for the number after a long repo name.
    if let Some(key) = &notif.pr_key {
        let identifier = format!("{}#{}", key.repo(), key.number());
        let width = if body.starts_with(&identifier) {
            PREVIEW_WIDTH.max(identifier.len() + 1)
        } else {
            PREVIEW_WIDTH
        };
        body = riposte_core::clean::truncate_graphemes(&body, width, "…");
    }
    SystemNotification {
        tag: SharedString::from(notif.tag.clone()),
        title: SharedString::from(clean(&notif.title)),
        body: SharedString::from(body),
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

    fn open_commit_url<'a>(
        &'a self,
        pr_key: &'a PrKey,
        sha: &'a str,
    ) -> BoxFuture<'a, Result<String, HostError>> {
        self.inner.open_commit_url(pr_key, sha)
    }

    fn open_release_url<'a>(
        &'a self,
        version: &'a ReleaseVersion,
    ) -> BoxFuture<'a, Result<String, HostError>> {
        self.inner.open_release_url(version)
    }
}

fn tone_for_alert_reason(reason: AlertReason) -> NotificationTone {
    match reason {
        AlertReason::PersonNeeded => NotificationTone::Attention,
        AlertReason::Merged => NotificationTone::Success,
        AlertReason::New => NotificationTone::Info,
    }
}

pub(super) struct NotificationCopy<'a> {
    pub headline: &'a str,
    pub detail: &'a str,
    pub provider: Option<&'a str>,
}

// Prefer the agent's own wording. A terminal message is not evidence of a PR state change.
fn lead_sentence(message: &str) -> (&str, &str) {
    let mut next_marker = None;
    for (index, mark) in message.match_indices(['.', '!', '?']) {
        let (lead, rest) = message.split_at(index + mark.len());
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        // Sanitizing terminal text flattens numbered items onto a single line.
        // Keep the first marker with its item and the next marker with the detail.
        if mark == "."
            && let Ok(n) = message[..index].parse::<u32>()
        {
            next_marker = n.checked_add(1).map(|next| format!(" {next}."));
            continue;
        }
        if let Some(marker) = &next_marker
            && let Some(item) = lead.strip_suffix(marker)
        {
            return (item, message[item.len()..].trim_start());
        }
        return (lead, rest.trim_start());
    }
    (message, "")
}

impl NotificationEntry {
    pub(super) fn display_text(&self) -> NotificationCopy<'_> {
        let title = self.title.as_str();
        let body = self.body.as_str();
        let mut copy = NotificationCopy {
            headline: title,
            detail: body,
            provider: None,
        };
        match self.category {
            NotificationCategory::Agent => {
                if let Some((provider, event)) = title.split_once(" · ") {
                    copy.provider = Some(provider);
                    copy.headline = event;
                } else if !body.is_empty() {
                    copy.provider = Some(title);
                    (copy.headline, copy.detail) = lead_sentence(body);
                }
            }
            NotificationCategory::PullRequest => {
                // Native banners prefix the body with the same identifier as our PR pill.
                if let Some(key) = &self.pr_key {
                    let short = format!("{}#{}", key.repo(), key.number());
                    if body == short {
                        copy.detail = "";
                    } else if let Some(detail) = body.strip_prefix(&format!("{short} · ")) {
                        copy.detail = detail;
                    }
                }
            }
            NotificationCategory::App => {
                if self.tag.starts_with("feedback:") && !body.is_empty() {
                    (copy.headline, copy.detail) = lead_sentence(body);
                }
            }
        }
        copy
    }

    fn has_footer(&self, copy: &NotificationCopy<'_>) -> bool {
        self.action.is_some() || self.pr_key.is_some() || copy.provider.is_some()
    }

    fn glyph(&self) -> Glyph {
        match (self.category, self.tone) {
            (NotificationCategory::Agent, _) => Glyph::Terminal,
            (NotificationCategory::PullRequest, NotificationTone::Success) => Glyph::Merge,
            (NotificationCategory::PullRequest, NotificationTone::Attention) => Glyph::Review,
            (NotificationCategory::PullRequest, _) => Glyph::Branch,
            (_, NotificationTone::Error) => Glyph::Clear,
            (_, NotificationTone::Success) => Glyph::Approved,
            (_, NotificationTone::Attention) => Glyph::Bell,
            (_, NotificationTone::Info) if self.tag == UPDATE_NOTIFICATION_TAG => Glyph::Package,
            (_, NotificationTone::Info) => Glyph::Inbox,
        }
    }
}

fn preview(text: &str) -> String {
    riposte_core::clean::truncate_graphemes(text, PREVIEW_WIDTH, "…")
}

impl Inbox {
    fn is_inbox_pr_visible(&self) -> bool {
        !self.week
            && !matches!(
                self.dialog,
                Some(
                    Dialog::Settings
                        | Dialog::Help
                        | Dialog::ReleaseNotes(_)
                        | Dialog::Report(_)
                        | Dialog::Quit
                )
            )
            && self
                .selected
                .as_ref()
                .is_some_and(|key| self.visible().iter().any(|item| &item.key == key))
    }

    pub(crate) fn has_critical_system_alert(&self) -> bool {
        let s = &self.snapshot;
        s.config.auto_exposure.is_some()
            || s.config.reload_error.is_some()
            || s.refresh.signed_out
            || s.refresh.offline_since.is_some()
    }

    fn schedule_toast_auto_hide(&self, entry_id: u64, cx: &mut Context<Self>) {
        let Some(secs) = self.snapshot.config.alerts.toast_duration_secs else {
            return;
        };
        let duration = Duration::from_secs(secs);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update(cx, |v, cx| {
                if v.snapshot.config.alerts.toast_duration_secs.is_some()
                    && v.notifications.hide_toast_by_id(entry_id)
                {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn push_app_notification(
        &mut self,
        title: impl Into<String>,
        body: impl Into<String>,
        tone: NotificationTone,
        pr_key: Option<PrKey>,
        cx: &mut Context<Self>,
    ) {
        let action = pr_key.clone().map(NotificationAction::OpenPr);
        let center_visible = self.dialog == Some(Dialog::Notices)
            && self.notifications.filter.matches(NotificationCategory::App);
        let show_toast = self.snapshot.config.alerts.in_app && self.dialog.is_none();
        let (id, auto_hide) = self.notifications.push(NewNotification {
            tag: format!("app:{}", self.notifications.next_id.wrapping_add(1)),
            replace_tag: false,
            dedup_key: None,
            claim_id: None,
            category: NotificationCategory::App,
            tone,
            title: title.into(),
            body: body.into(),
            pr_key,
            action,
            created_at: Timestamp::now(),
            unread: !center_visible
                && matches!(tone, NotificationTone::Error | NotificationTone::Attention),
            toast_visible: show_toast,
            pinned_toast: false,
            os_tag: None,
        });
        if auto_hide {
            self.schedule_toast_auto_hide(id, cx);
        }
    }

    pub(crate) fn push_feedback(
        &mut self,
        body: impl Into<String>,
        tone: NotificationTone,
        cx: &mut Context<Self>,
    ) {
        let title = match tone {
            NotificationTone::Error => "Error",
            NotificationTone::Attention => "Notice",
            NotificationTone::Success => "Done",
            NotificationTone::Info => "Riposte",
        };
        let show_toast = self.snapshot.config.alerts.in_app && self.dialog.is_none();
        let (id, auto_hide) = self.notifications.push(NewNotification {
            tag: format!("feedback:{}", self.notifications.next_id.wrapping_add(1)),
            replace_tag: false,
            dedup_key: None,
            claim_id: None,
            category: NotificationCategory::App,
            tone,
            title: title.to_owned(),
            body: body.into(),
            pr_key: None,
            action: None,
            created_at: Timestamp::now(),
            unread: false,
            toast_visible: show_toast,
            pinned_toast: false,
            os_tag: None,
        });
        if auto_hide {
            self.schedule_toast_auto_hide(id, cx);
        }
    }

    pub(crate) fn push_update_notification(
        &mut self,
        version: ReleaseVersion,
        cx: &mut Context<Self>,
    ) {
        let center_visible = self.dialog == Some(Dialog::Notices)
            && self.notifications.filter.matches(NotificationCategory::App);
        let show_toast = !self.update_dismissed && self.snapshot.config.alerts.in_app;
        let preview = self
            .available_update_notes
            .as_ref()
            .and_then(ReleaseNotes::notification_preview)
            .unwrap_or_else(|| "A newer stable desktop release is ready to view on GitHub.".into());
        let _ = self.notifications.push(NewNotification {
            tag: UPDATE_NOTIFICATION_TAG.to_owned(),
            replace_tag: true,
            dedup_key: None,
            claim_id: None,
            category: NotificationCategory::App,
            tone: NotificationTone::Info,
            title: format!("Riposte {version} is available"),
            body: preview,
            pr_key: None,
            action: Some(NotificationAction::OpenRelease(version)),
            created_at: Timestamp::now(),
            unread: !center_visible,
            toast_visible: show_toast,
            pinned_toast: true,
            os_tag: None,
        });
        cx.notify();
    }

    pub(crate) fn dismiss_update_notification(&mut self) {
        self.update_dismissed = true;
        let _ = self.notifications.remove_by_tag(UPDATE_NOTIFICATION_TAG);
    }

    pub(crate) fn push_agent_notification(
        &mut self,
        pr_key: PrKey,
        parsed: terminal::ParsedTerminalNotification,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let alerts = self.snapshot.config.alerts;
        if alerts.agent_messages == AgentMessageAlerts::Off {
            return;
        }
        let now = Timestamp::now();
        let focused = window.is_window_active() || self.window_active.load(Ordering::Acquire);
        let terminal_focused = focused
            && !self.week
            && self.dialog.is_none()
            && self.selected.as_ref() == Some(&pr_key)
            && self
                .panes
                .get(&pr_key)
                .is_some_and(|p| p.state.read(cx).focus_handle().is_focused(window));
        let center_visible = self.dialog == Some(Dialog::Notices)
            && self
                .notifications
                .filter
                .matches(NotificationCategory::Agent);
        let duplicate_burst = self.notifications.is_recent_duplicate(
            NotificationCategory::Agent,
            Some(&pr_key),
            &parsed.title,
            &parsed.body,
            now,
        );
        let quiet_now = alerts.quiet.map_or(self.snapshot.alerts.quiet_active, |w| {
            w.is_quiet_at(now, &jiff::tz::TimeZone::system())
        });

        let mut os_tag = None;
        if !duplicate_burst
            && alerts.agent_messages == AgentMessageAlerts::All
            && alerts.notify
            && !focused
            && !quiet_now
            && !self.quitting
        {
            let os_notif = format_agent_desktop_notification(&pr_key, &parsed.title, &parsed.body);
            if self.allow_system_notifications {
                self.notifications.clear_os_tag(&os_notif.tag, false);
                self.delivered_notifications.insert(
                    os_notif.tag.clone(),
                    DeliveredNotification {
                        reason: os_notif.reason,
                        started_in_needs_you: false,
                        covered_prs: BTreeSet::new(),
                    },
                );
                cx.show_system_notification(to_gpui_notification(&os_notif));
                os_tag = Some(os_notif.tag);
                if alerts.sound {
                    let runner = Arc::new(env::DesktopProgramRunner::new(Arc::new(
                        env::desktop_path(),
                    )));
                    let clock = Arc::new(riposte_app::program::SystemClock);
                    let host = SystemTerminalHost::stdout(
                        riposte_app::host::HostCapabilities::default(),
                        runner,
                        clock,
                    );
                    let active_flag = self.window_active.clone();
                    self.runtime.spawn(async move {
                        if !active_flag.load(Ordering::Acquire) {
                            let _ = host.play_alert_sound().await;
                        }
                    });
                }
            } else if !self.snapshot.is_demo {
                // Unbundled macOS development runs (`cargo run`) cannot post via
                // `UNUserNotificationCenter`, so fall back to `osascript` + optional `afplay`
                // without marking a fake dismissible OS tag.
                let runner = Arc::new(env::DesktopProgramRunner::new(
                    Arc::new(env::desktop_path()),
                ));
                let clock = Arc::new(riposte_app::program::SystemClock);
                let host = SystemTerminalHost::stdout(
                    riposte_app::host::HostCapabilities::default(),
                    runner,
                    clock,
                );
                let active_flag = self.window_active.clone();
                let title = os_notif.title;
                let body = preview(&os_notif.body);
                let sound = alerts.sound;
                self.runtime.spawn(async move {
                    if !active_flag.load(Ordering::Acquire) {
                        let _ = host
                            .dispatch_os_notification_fallback(&title, &body, sound)
                            .await;
                    }
                });
            }
        }

        let show_toast = focused && alerts.in_app && !terminal_focused && self.dialog.is_none();
        let (id, auto_hide) = self.notifications.push(NewNotification {
            tag: format!(
                "agent:{}:{}",
                pr_key.slug(),
                self.notifications.next_id.wrapping_add(1)
            ),
            replace_tag: false,
            dedup_key: None,
            claim_id: None,
            category: NotificationCategory::Agent,
            tone: NotificationTone::Info,
            title: parsed.title,
            body: parsed.body,
            pr_key: Some(pr_key.clone()),
            action: Some(NotificationAction::OpenPr(pr_key)),
            created_at: now,
            unread: !center_visible && !terminal_focused,
            toast_visible: show_toast,
            pinned_toast: false,
            os_tag,
        });
        if auto_hide {
            self.schedule_toast_auto_hide(id, cx);
        }
    }

    pub(crate) fn ingest_alert_feed(&mut self, window: &Window, cx: &mut Context<Self>) {
        let items: Vec<_> = self
            .snapshot
            .alerts
            .alert_feed
            .iter()
            .filter(|item| item.seq > self.notifications.last_alert_feed_seq)
            .cloned()
            .collect();
        let overflow = self
            .snapshot
            .alerts
            .alert_feed_overflow
            .clone()
            .filter(|o| o.batch_id > self.notifications.last_overflow_batch_id);
        if items.is_empty() && overflow.is_none() {
            return;
        }
        let focused = window.is_window_active() || self.window_active.load(Ordering::Acquire);
        let center_visible = self.dialog == Some(Dialog::Notices)
            && self
                .notifications
                .filter
                .matches(NotificationCategory::PullRequest);
        let in_app_enabled = self.snapshot.config.alerts.in_app;
        let summary_covers: BTreeSet<PrKey> = self
            .delivered_notifications
            .get(DESKTOP_SUMMARY_NOTIFICATION_TAG)
            .map(|entry| entry.covered_prs.clone())
            .unwrap_or_default();

        // Coalesce items per `(batch_id, pr_key)` in batch order so `PersonNeeded` always wins
        // over `New` within the same refresh while later refreshes stay distinct.
        let mut grouped: Vec<(u64, PrKey, Timestamp, Vec<riposte_core::alert::AlertEvent>)> =
            Vec::new();
        for item in items {
            self.notifications.last_alert_feed_seq = item.seq;
            if let Some((_, _, recorded_at, events)) = grouped
                .iter_mut()
                .find(|(bid, pk, _, _)| *bid == item.batch_id && *pk == item.event.pr_key)
            {
                *recorded_at = item.recorded_at;
                events.push(item.event);
            } else {
                grouped.push((
                    item.batch_id,
                    item.event.pr_key.clone(),
                    item.recorded_at,
                    vec![item.event],
                ));
            }
        }

        for (batch_id, _pr_key, recorded_at, events) in grouped {
            let Some(coalesced) = coalesce_alerts(&events, false) else {
                continue;
            };
            let primary_dedup_key = coalesced.events.first().map(|e| e.dedup_key.clone());
            let claim_id = (batch_id > 0).then_some(batch_id);
            let already_os_delivered = match (&primary_dedup_key, claim_id) {
                (Some(key), Some(cid)) => self.notifications.has_seen_os_claim(key, cid),
                (Some(key), None) => self.notifications.has_live_unbatched_os_entry(key),
                _ => false,
            };
            if already_os_delivered {
                continue;
            }
            let formatted = format_desktop_notification(&coalesced);
            let viewing_same_pr = focused
                && self.is_inbox_pr_visible()
                && formatted
                    .pr_key
                    .as_ref()
                    .is_some_and(|key| self.selected.as_ref() == Some(key));
            let covered_by_summary = formatted
                .pr_key
                .as_ref()
                .is_some_and(|key| summary_covers.contains(key));
            if covered_by_summary {
                let _ = self
                    .notifications
                    .remove_by_tag(DESKTOP_SUMMARY_NOTIFICATION_TAG);
            }
            let show_toast = focused
                && in_app_enabled
                && !viewing_same_pr
                && self.dialog.is_none()
                && !covered_by_summary;
            let action = formatted.pr_key.clone().map(NotificationAction::OpenPr);
            let (id, auto_hide) = self.notifications.push(NewNotification {
                tag: formatted.tag,
                replace_tag: true,
                dedup_key: primary_dedup_key,
                claim_id,
                category: NotificationCategory::PullRequest,
                tone: tone_for_alert_reason(formatted.reason),
                title: formatted.title,
                body: formatted.body,
                pr_key: formatted.pr_key,
                action,
                created_at: recorded_at,
                unread: !center_visible && !viewing_same_pr,
                toast_visible: show_toast,
                pinned_toast: false,
                os_tag: covered_by_summary.then(|| DESKTOP_SUMMARY_NOTIFICATION_TAG.to_owned()),
            });
            if auto_hide {
                self.schedule_toast_auto_hide(id, cx);
            }
        }

        if let Some(overflow) = overflow {
            self.notifications.last_overflow_batch_id = overflow.batch_id;
            let count = overflow.omitted_count;
            let noun = if count == 1 {
                "pull request alert"
            } else {
                "pull request alerts"
            };
            let show_toast = focused && in_app_enabled && self.dialog.is_none();
            let (id, auto_hide) = self.notifications.push(NewNotification {
                tag: format!("overflow:{}", overflow.batch_id),
                replace_tag: true,
                dedup_key: None,
                claim_id: Some(overflow.batch_id),
                category: NotificationCategory::PullRequest,
                tone: NotificationTone::Info,
                title: format!("+{count} more {noun}"),
                body: "See Needs you or All PRs for the full list.".to_owned(),
                pr_key: None,
                action: None,
                created_at: overflow.recorded_at,
                unread: !center_visible,
                toast_visible: show_toast,
                pinned_toast: false,
                os_tag: None,
            });
            if auto_hide {
                self.schedule_toast_auto_hide(id, cx);
            }
        }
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
        let covered_prs: BTreeSet<PrKey> = if notif.tag == DESKTOP_SUMMARY_NOTIFICATION_TAG {
            notif.pr_keys.iter().cloned().collect()
        } else {
            BTreeSet::new()
        };
        self.delivered_notifications.insert(
            notif.tag.clone(),
            DeliveredNotification {
                reason: notif.reason,
                started_in_needs_you,
                covered_prs,
            },
        );
        cx.show_system_notification(to_gpui_notification(&notif));

        if let (Some(dedup_key), Some(claim_id)) = (&notif.dedup_key, notif.claim_id) {
            self.notifications
                .remember_os_claim(dedup_key.clone(), claim_id);
        }

        let skip_summary_duplicate = notif.tag == DESKTOP_SUMMARY_NOTIFICATION_TAG
            && !notif.pr_keys.is_empty()
            && notif.pr_keys.iter().all(|key| {
                self.notifications.entries().iter().any(|entry| {
                    entry.category == NotificationCategory::PullRequest
                        && entry.pr_key.as_ref() == Some(key)
                })
            });
        if skip_summary_duplicate {
            self.notifications
                .attach_os_tag_for_prs(&notif.pr_keys, DESKTOP_SUMMARY_NOTIFICATION_TAG);
        } else {
            let action = notif.pr_key.clone().map(NotificationAction::OpenPr);
            let _ = self.notifications.push(NewNotification {
                tag: notif.tag.clone(),
                replace_tag: true,
                dedup_key: notif.dedup_key,
                claim_id: notif.claim_id,
                category: NotificationCategory::PullRequest,
                tone: tone_for_alert_reason(notif.reason),
                title: notif.title,
                body: notif.body,
                pr_key: notif.pr_key,
                action,
                created_at: Timestamp::now(),
                unread: true,
                toast_visible: false,
                pinned_toast: false,
                os_tag: Some(notif.tag),
            });
        }
        cx.notify();
    }

    pub fn dismiss_notification_tag(&mut self, tag: &str, cx: &mut Context<Self>) {
        self.notifications.clear_os_tag(tag, false);
        if !self.allow_system_notifications {
            return;
        }
        self.delivered_notifications.remove(tag);
        cx.dismiss_system_notification(tag);
    }

    fn release_os_tag(&mut self, os_tag: &str, pr_key: Option<&PrKey>, cx: &mut Context<Self>) {
        if os_tag == DESKTOP_SUMMARY_NOTIFICATION_TAG
            && let Some(pr_key) = pr_key
            && let Some(summary) = self
                .delivered_notifications
                .get_mut(DESKTOP_SUMMARY_NOTIFICATION_TAG)
            && !summary.covered_prs.is_empty()
        {
            summary.covered_prs.remove(pr_key);
            if !summary.covered_prs.is_empty() {
                return;
            }
        }
        self.dismiss_notification_tag(os_tag, cx);
    }

    pub(crate) fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some((Some(os_tag), pr_key)) = self.notifications.dismiss_toast(id) {
            self.release_os_tag(&os_tag, pr_key.as_ref(), cx);
        }
    }

    pub(crate) fn remove_notification(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some((Some(os_tag), pr_key)) = self.notifications.remove_entry(id) {
            self.release_os_tag(&os_tag, pr_key.as_ref(), cx);
        }
    }

    pub(crate) fn clear_all_notifications(&mut self, cx: &mut Context<Self>) {
        if self
            .notifications
            .entries()
            .iter()
            .any(|e| e.tag == UPDATE_NOTIFICATION_TAG)
        {
            self.update_dismissed = true;
        }
        let mut os_tags = self.notifications.clear_all();
        for tag in self.delivered_notifications.keys() {
            if !os_tags.contains(tag) {
                os_tags.push(tag.clone());
            }
        }
        for os_tag in os_tags {
            self.dismiss_notification_tag(&os_tag, cx);
        }
    }

    pub(crate) fn dismiss_agent_notifications_for_pr(
        &mut self,
        pr_key: &PrKey,
        cx: &mut Context<Self>,
    ) {
        let mut tags = self.notifications.mark_agent_pr_viewed(pr_key);
        let agent_tag = desktop_notification_tag_for_agent(pr_key);
        if self.delivered_notifications.contains_key(&agent_tag) && !tags.contains(&agent_tag) {
            tags.push(agent_tag);
        }
        for tag in tags {
            self.dismiss_notification_tag(&tag, cx);
        }
    }

    pub(crate) fn open_notification_pr(
        &mut self,
        id: u64,
        pr_key: PrKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_transient_dialog_for_navigation();
        if self.dialog.is_some() {
            return;
        }
        let is_agent = self.notifications.entry_category(id) == Some(NotificationCategory::Agent);
        if let Some((Some(os_tag), key)) = self.notifications.dismiss_toast(id) {
            self.release_os_tag(&os_tag, key.as_ref(), cx);
        }
        for os_tag in self.notifications.mark_pr_viewed(&pr_key) {
            self.release_os_tag(&os_tag, Some(&pr_key), cx);
        }
        if is_agent {
            self.dismiss_agent_notifications_for_pr(&pr_key, cx);
            self.collapsed = false;
        }
        self.dialog_feedback = None;
        self.expanded = false;
        if self.snapshot.board.items.iter().any(|i| i.key == pr_key) {
            self.act(Intent::Select(pr_key), window, cx);
        } else {
            self.push_app_notification(
                "Pull request closed",
                format!("{} is no longer on the board.", pr_key.slug()),
                NotificationTone::Info,
                None,
                cx,
            );
            self.act(Intent::Board, window, cx);
        }
    }

    pub fn dismiss_selected_pr_notification(&mut self, window: &Window, cx: &mut Context<Self>) {
        if (!window.is_window_active() && !self.window_active.load(Ordering::Acquire))
            || !self.is_inbox_pr_visible()
        {
            return;
        }
        if let Some(selected) = self.selected.clone() {
            let mut tags = self.notifications.mark_pr_viewed(&selected);
            if self.allow_system_notifications {
                let pr_tag = desktop_notification_tag_for_pr(&selected);
                if self.delivered_notifications.contains_key(&pr_tag) && !tags.contains(&pr_tag) {
                    tags.push(pr_tag);
                }
            }
            for tag in tags {
                self.release_os_tag(&tag, Some(&selected), cx);
            }
        }
    }

    pub fn dismiss_notifications_on_focus(&mut self, cx: &mut Context<Self>) {
        if self
            .delivered_notifications
            .remove(DESKTOP_SUMMARY_NOTIFICATION_TAG)
            .is_some()
        {
            // Dismiss the OS summary banner without marking unseen PRs read — only the PR
            // actually visible in active Inbox below becomes read.
            self.notifications
                .clear_os_tag(DESKTOP_SUMMARY_NOTIFICATION_TAG, false);
            if self.allow_system_notifications {
                cx.dismiss_system_notification(DESKTOP_SUMMARY_NOTIFICATION_TAG);
            }
        }
        if self.is_inbox_pr_visible()
            && let Some(selected) = self.selected.clone()
        {
            let mut tags = self.notifications.mark_pr_viewed(&selected);
            if self.allow_system_notifications {
                let pr_tag = desktop_notification_tag_for_pr(&selected);
                if self.delivered_notifications.contains_key(&pr_tag) && !tags.contains(&pr_tag) {
                    tags.push(pr_tag);
                }
            }
            for tag in tags {
                self.release_os_tag(&tag, Some(&selected), cx);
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
                Some(DesktopNotificationTarget::AgentSession(pr_key)) => {
                    // Keep completion notifications visible until the user closes the pane or opens
                    // the PR/terminal — even if the agent process exited right after notifying.
                    let still_attached = self.panes.contains_key(&pr_key)
                        && self.snapshot.board.items.iter().any(|i| i.key == pr_key);
                    if !still_attached {
                        to_dismiss.push(tag.clone());
                    }
                }
                None => to_dismiss.push(tag.clone()),
            }
        }
        for tag in to_dismiss {
            self.dismiss_notification_tag(&tag, cx);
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
                | Dialog::ReleaseNotes(_)
                | Dialog::Report(_),
            ) => true,
            Some(Dialog::Settings) => !self
                .settings
                .as_ref()
                .is_some_and(|editor| editor.saving || editor.is_dirty()),
            Some(
                Dialog::Hold { .. }
                | Dialog::Merge { .. }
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

        if matches!(target, DesktopNotificationTarget::Summary) {
            self.notifications.clear_summary_os_tag_on_open();
        } else {
            self.notifications.clear_os_tag(response.tag.as_ref(), true);
        }
        self.dismiss_notification_tag(response.tag.as_ref(), cx);

        match (target, action) {
            (
                DesktopNotificationTarget::PullRequest(pr_key)
                | DesktopNotificationTarget::AgentSession(pr_key),
                DesktopNotificationActionKind::OpenInRiposte,
            ) => {
                let is_agent = matches!(
                    parse_desktop_notification_tag(response.tag.as_ref()),
                    Some(DesktopNotificationTarget::AgentSession(_))
                );
                cx.activate(true);
                window.activate_window();
                self.dismiss_transient_dialog_for_navigation();
                if self.dialog.is_some() {
                    return;
                }
                self.expanded = false;
                if is_agent {
                    self.collapsed = false;
                }
                if self.snapshot.board.items.iter().any(|i| i.key == pr_key) {
                    self.act(Intent::Select(pr_key), window, cx);
                } else {
                    self.push_app_notification(
                        "Pull request closed",
                        format!("{} is no longer on the board.", pr_key.slug()),
                        NotificationTone::Info,
                        None,
                        cx,
                    );
                    self.act(Intent::Board, window, cx);
                }
            }
            (
                DesktopNotificationTarget::PullRequest(pr_key)
                | DesktopNotificationTarget::AgentSession(pr_key),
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

    fn render_pr_pill(key: &PrKey, c: Palette) -> Div {
        row()
            .min_w_0()
            .max_w(px(136.))
            .overflow_hidden()
            .px(px(6.))
            .py(px(1.))
            .rounded(px(5.))
            .bg(rgb(c.hover))
            .child(mono(key.repo(), 11.5, c.sub).min_w_0().truncate())
            .child(mono(format!("#{}", key.number()), 11.5, c.sub).flex_shrink_0())
    }

    fn notification_close(
        &self,
        id: String,
        action: Intent,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        self.control(
            id,
            row()
                .size(px(22.))
                .flex_shrink_0()
                .rounded(px(5.))
                .justify_center()
                .hover(|e| e.bg(rgb(self.colors.hover)))
                .child(Glyph::Close.draw(13., self.colors.sub)),
            action,
            cx,
        )
    }

    fn notification_actions(
        &self,
        entry: &NotificationEntry,
        prefix: &str,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let actions = row().gap(px(8.)).flex_shrink_0();
        Some(match entry.action.as_ref()? {
            NotificationAction::OpenPr(key) => actions.child(self.control(
                format!("{prefix}-open-{}", entry.id),
                bold("Open PR", 12.5, self.colors.accent).whitespace_nowrap(),
                Intent::OpenNotificationPr(entry.id, key.clone()),
                cx,
            )),
            NotificationAction::OpenRelease(version) => actions
                .child(self.link(
                    "What's new",
                    Intent::Show(Dialog::ReleaseNotes(*version)),
                    cx,
                ))
                .child(self.link("Hide", Intent::DismissUpdate, cx)),
        })
    }

    fn toast_card(
        &self,
        entry: &NotificationEntry,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let c = self.colors;
        let copy = entry.display_text();
        let dismiss = if entry.tag == UPDATE_NOTIFICATION_TAG {
            Intent::DismissUpdate
        } else {
            Intent::DismissToast(entry.id)
        };
        let mut card = col()
            .id(format!("toast-card-{}", entry.id))
            .test_support()
            .px(px(12.))
            .py(px(9.))
            .gap(px(3.))
            .rounded(px(10.))
            .shadow_lg()
            .bg(rgb(c.paper))
            .border_1()
            .border_color(rgb(c.cut))
            .occlude()
            .child(
                row()
                    .gap(px(8.))
                    .child(entry.glyph().draw(16., c.second))
                    .child(
                        bold(preview(copy.headline), 13.5, c.ink)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .child(self.notification_close(
                        format!("toast-dismiss-{}", entry.id),
                        dismiss,
                        cx,
                    )),
            );
        if entry.has_footer(&copy) || !copy.detail.is_empty() {
            card = card.child(
                row()
                    .pl(px(24.))
                    .gap(px(7.))
                    .when_some(entry.pr_key.as_ref(), |e, key| {
                        e.child(Self::render_pr_pill(key, c).flex_shrink_0())
                    })
                    .when_some(copy.provider, |e, name| {
                        e.child(label(name, 12., c.sub).flex_shrink_0())
                    })
                    .when(!copy.detail.is_empty() || entry.action.is_some(), |e| {
                        e.child(
                            label(preview(copy.detail), 12.5, c.second)
                                .flex_1()
                                .min_w_0()
                                .truncate(),
                        )
                    })
                    .children(self.notification_actions(entry, "toast", cx)),
            );
        }
        maybe_enter(card, ("toast-enter", entry.id), 140, -6., cx)
    }

    pub(crate) fn toast_overlay(&self, w: &Window, cx: &Context<Self>) -> Div {
        if !self.snapshot.config.alerts.in_app || self.dialog.is_some() {
            return div();
        }
        // The overlay is relative to the content below the toolbar and critical notices.
        // Leave the agent picker and session controls accessible even for sticky toasts.
        let top = 60.;
        let chrome = 58.
            + if self.has_critical_system_alert() {
                44.
            } else {
                0.
            };
        let available_h = (f32::from(w.viewport_size().height) - chrome - top - 66.).max(0.);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let max_cards =
            ((available_h / ESTIMATED_TOAST_CARD_HEIGHT).floor() as usize).min(MAX_VISIBLE_TOASTS);
        let toasts = self.notifications.visible_toasts_up_to(max_cards);
        if toasts.is_empty() {
            return div();
        }
        div()
            .absolute()
            .right(px(16.))
            .top(px(top))
            .w(px(380.))
            .child(
                col()
                    .id("toast-overlay")
                    .test_support()
                    .gap(px(8.))
                    .children(toasts.into_iter().map(|entry| self.toast_card(entry, cx))),
            )
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn notification_center_popover(&self, w: &Window, cx: &Context<Self>) -> Div {
        let c = self.colors;
        let now = Timestamp::now();
        let total_count = self.notifications.entries().len();
        let filtered = self.notifications.filtered_entries();

        let mut filters = row()
            .px(px(16.))
            .py(px(8.))
            .gap(px(6.))
            .border_b_1()
            .border_color(rgb(c.cut));
        for (filter, name) in NotificationFilter::ALL {
            let active = self.notifications.filter == filter;
            let hidden_unread = if active {
                0
            } else {
                self.notifications.unread_count_for(filter)
            };
            filters = filters.child(
                self.control(
                    format!("notif-filter-{name}"),
                    row()
                        .h(px(26.))
                        .px(px(9.))
                        .gap(px(5.))
                        .rounded(px(6.))
                        .when(active, |e| e.bg(rgb(c.tint)))
                        .hover(|e| e.bg(rgb(c.hover)))
                        .child(bold(name, 12., if active { c.accent } else { c.sub }))
                        .when(hidden_unread > 0, |e| {
                            e.child(
                                row()
                                    .id(format!("notif-filter-unread-{name}"))
                                    .test_support()
                                    .h(px(16.))
                                    .min_w(px(16.))
                                    .px(px(4.))
                                    .rounded_full()
                                    .justify_center()
                                    .bg(rgb(c.accent))
                                    .child(bold(hidden_unread.to_string(), 10., c.on_fill)),
                            )
                        }),
                    Intent::SetNotificationFilter(filter),
                    cx,
                ),
            );
        }

        let mut content = col().flex_shrink_0();
        if filtered.is_empty() {
            content = content.child(
                col()
                    .py(px(36.))
                    .px(px(20.))
                    .items_center()
                    .gap(px(4.))
                    .child(bold("All caught up", 14., c.ink))
                    .child(label(
                        "PR alerts, agent messages, and release updates appear here.",
                        12.5,
                        c.sub,
                    )),
            );
        } else {
            for (idx, entry) in filtered.into_iter().enumerate() {
                let copy = entry.display_text();
                let age = format_notification_age(entry.created_at, now);
                let item_col = col()
                    .flex_1()
                    .gap(px(4.))
                    .child(
                        row()
                            .items_start()
                            .gap(px(6.))
                            .child(bold(copy.headline, 13., c.ink).min_w_0().flex_1())
                            .when(entry.os_tag.is_some(), |e| {
                                e.child(chip("OS", c.good, c.side))
                            })
                            .child(label(age, 11.5, c.sub).flex_shrink_0())
                            .child(self.notification_close(
                                format!("notif-remove-{}", entry.id),
                                Intent::RemoveNotification(entry.id),
                                cx,
                            )),
                    )
                    .when(!copy.detail.is_empty(), |e| {
                        e.child(label(copy.detail, 13., c.second))
                    })
                    .when(entry.has_footer(&copy), |e| {
                        e.child(
                            row()
                                .gap(px(8.))
                                .when_some(entry.pr_key.as_ref(), |e, key| {
                                    e.child(Self::render_pr_pill(key, c))
                                })
                                .when_some(copy.provider, |e, name| {
                                    e.child(label(name, 12., c.sub))
                                })
                                .when_some(
                                    self.notification_actions(entry, "notif", cx),
                                    |e, actions| e.child(space()).child(actions),
                                ),
                        )
                    });

                content = content.child(
                    row()
                        .id(format!("notif-row-{}", entry.id))
                        .test_support()
                        .items_start()
                        .px(px(16.))
                        .py(px(12.))
                        .gap(px(10.))
                        .when(idx > 0, |e| e.border_t_1().border_color(rgb(c.cut)))
                        .hover(|e| e.bg(rgb(c.side)))
                        .child(
                            div()
                                .mt(px(2.))
                                .flex_shrink_0()
                                .child(entry.glyph().draw(16., c.second)),
                        )
                        .child(item_col),
                );
            }
        }

        let card = col()
            .id("notification-center")
            .test_support()
            .w(px(420.))
            .max_h((w.viewport_size().height - px(136.)).max(px(240.)))
            .rounded(px(14.))
            .overflow_hidden()
            .shadow_xl()
            .bg(rgb(c.paper))
            .border_1()
            .border_color(rgb(c.cut))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(
                row()
                    .px(px(16.))
                    .py(px(12.))
                    .gap(px(8.))
                    .bg(rgb(c.chrome))
                    .border_b_1()
                    .border_color(rgb(c.cut))
                    .child(bold("Notifications", 15., c.ink))
                    .when(total_count > 0, |e| {
                        e.child(chip(total_count.to_string(), c.second, c.hover))
                    })
                    .child(space())
                    .child(
                        self.control(
                            "Notification settings",
                            row()
                                .h(px(26.))
                                .px(px(7.))
                                .rounded(px(6.))
                                .hover(|e| e.bg(rgb(c.hover)))
                                .child(label("Settings", 12., c.sub)),
                            Intent::OpenSettingsPage(settings::Page::Notifications),
                            cx,
                        ),
                    )
                    .when(total_count > 0, |e| {
                        e.child(
                            self.control(
                                "Clear all",
                                row()
                                    .h(px(26.))
                                    .px(px(7.))
                                    .rounded(px(6.))
                                    .hover(|e| e.bg(rgb(c.hover)))
                                    .child(bold("Clear all", 12., c.second)),
                                Intent::ClearNotifications,
                                cx,
                            ),
                        )
                    })
                    .child(
                        self.control(
                            "Close notifications",
                            row()
                                .size(px(26.))
                                .rounded(px(6.))
                                .justify_center()
                                .hover(|e| e.bg(rgb(c.hover)))
                                .child(Glyph::Close.draw(15., c.sub)),
                            Intent::Cancel,
                            cx,
                        ),
                    ),
            )
            .when(self.has_critical_system_alert(), |e| {
                e.child(
                    div()
                        .id("auto-notice-content")
                        .max_h(px(180.))
                        .flex_shrink_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.auto_notice_scroll)
                        .bg(rgb(c.side))
                        .border_b_1()
                        .border_color(rgb(c.cut))
                        .child(
                            col()
                                .p(px(12.))
                                .gap(px(8.))
                                .child(self.critical_alert_cards(cx)),
                        ),
                )
            })
            .child(filters)
            .when_some(self.dialog_feedback.as_ref(), |e, msg| {
                e.child(
                    row()
                        .id("notif-inline-feedback")
                        .test_support()
                        .px(px(16.))
                        .py(px(8.))
                        .bg(rgb(c.gold))
                        .border_b_1()
                        .border_color(rgb(c.need))
                        .child(bold(msg, 12.5, c.need).flex_1()),
                )
            })
            .child(
                div()
                    .id("dialog-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.dialog_scroll)
                    .child(content),
            );

        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x0a0c1a38))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, w, cx| {
                    this.act(Intent::Cancel, w, cx);
                }),
            )
            .child(
                div()
                    .absolute()
                    .top(px(8.))
                    .right(px(16.))
                    .child(maybe_enter(
                        card,
                        ("notices-enter", self.dialog_generation),
                        120,
                        -6.,
                        cx,
                    )),
            )
    }
}
