//! Pure alert rules: the three interrupt reasons, deterministic deduplication keys,
//! DST-aware quiet hours, focus suppression, coalescing, and safe dynamic terminal titles.
//!
//! Zero I/O, zero async runtime, and zero wall-clock reads live in this module. Every rule takes
//! explicit timestamps, timezones, and configuration values.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Deserializer, Serialize, de};
use thiserror::Error;

use crate::agent::{
    AgentProvider, AgentSessionState, HoldActionKind, Role, SessionSignal, resolve_session_signal,
};
use crate::board::{AttentionGroup, ClassifiedBoard};
use crate::clean::{clean_single_line, truncate_graphemes};
use crate::pull::{PrKey, PrLifecycleState, PullRequest, Viewer};

/// Validation error for [`QuietWindow`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum QuietWindowError {
    /// Quiet window string did not match `"HH:MM-HH:MM"`.
    #[error("invalid quiet window {0:?}; expected \"HH:MM-HH:MM\" (for example \"18:00-08:30\")")]
    InvalidFormat(String),
    /// Hour or minute component was outside 24-hour clock bounds.
    #[error("invalid 24-hour clock time {hour:02}:{minute:02}")]
    InvalidClockTime {
        /// Hour component.
        hour: u8,
        /// Minute component.
        minute: u8,
    },
    /// Start and end times were identical, leaving an ambiguous empty or full-day window.
    #[error("quiet window start and end times cannot be equal ({hour:02}:{minute:02})")]
    EqualBounds {
        /// Hour component.
        hour: u8,
        /// Minute component.
        minute: u8,
    },
}

/// Daily local quiet-hours window that may span midnight (for example, `18:00-08:30`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct QuietWindow {
    /// Start hour (`0..=23`).
    pub start_hour: u8,
    /// Start minute (`0..=59`).
    pub start_minute: u8,
    /// End hour (`0..=23`).
    pub end_hour: u8,
    /// End minute (`0..=59`).
    pub end_minute: u8,
}

impl<'de> Deserialize<'de> for QuietWindow {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RawQuietWindow {
            start_hour: u8,
            start_minute: u8,
            end_hour: u8,
            end_minute: u8,
        }

        let raw = RawQuietWindow::deserialize(deserializer)?;
        Self::new(
            raw.start_hour,
            raw.start_minute,
            raw.end_hour,
            raw.end_minute,
        )
        .map_err(de::Error::custom)
    }
}

impl QuietWindow {
    /// Constructs a validated quiet-hours window supporting both same-day and midnight-spanning
    /// ranges.
    ///
    /// # Errors
    /// Returns [`QuietWindowError`] if any clock component is out of bounds (`hour <= 23`,
    /// `minute <= 59`) or if start and end times are equal.
    pub const fn new(
        start_hour: u8,
        start_minute: u8,
        end_hour: u8,
        end_minute: u8,
    ) -> Result<Self, QuietWindowError> {
        if start_hour > 23 || start_minute > 59 {
            return Err(QuietWindowError::InvalidClockTime {
                hour: start_hour,
                minute: start_minute,
            });
        }
        if end_hour > 23 || end_minute > 59 {
            return Err(QuietWindowError::InvalidClockTime {
                hour: end_hour,
                minute: end_minute,
            });
        }
        if start_hour == end_hour && start_minute == end_minute {
            return Err(QuietWindowError::EqualBounds {
                hour: start_hour,
                minute: start_minute,
            });
        }
        Ok(Self {
            start_hour,
            start_minute,
            end_hour,
            end_minute,
        })
    }

    /// Parses a two-digit 24-hour range of the form `"HH:MM-HH:MM"`.
    ///
    /// # Errors
    /// Returns [`QuietWindowError`] on syntax or clock-bound errors.
    pub fn parse(raw: &str) -> Result<Self, QuietWindowError> {
        let Some((start_s, end_s)) = raw.split_once('-') else {
            return Err(QuietWindowError::InvalidFormat(raw.to_owned()));
        };
        let (Some((sh, sm)), Some((eh, em))) =
            (parse_two_digit_hhmm(start_s), parse_two_digit_hhmm(end_s))
        else {
            return Err(QuietWindowError::InvalidFormat(raw.to_owned()));
        };
        Self::new(sh, sm, eh, em)
    }

    /// Returns `true` if `hour:minute` falls inside `[start, end)`, supporting midnight wrap.
    pub const fn contains_time(self, hour: u8, minute: u8) -> bool {
        let start = (self.start_hour as u16) * 60 + (self.start_minute as u16);
        let end = (self.end_hour as u16) * 60 + (self.end_minute as u16);
        let now = (hour as u16) * 60 + (minute as u16);
        if start < end {
            now >= start && now < end
        } else {
            now >= start || now < end
        }
    }

    /// Evaluates whether `instant` falls inside this quiet window in the explicit local
    /// [`TimeZone`], accurately honoring DST transitions.
    pub fn is_quiet_at(self, instant: Timestamp, tz: &TimeZone) -> bool {
        let dt = tz.to_datetime(instant);
        let Ok(hour) = u8::try_from(dt.hour()) else {
            return false;
        };
        let Ok(minute) = u8::try_from(dt.minute()) else {
            return false;
        };
        self.contains_time(hour, minute)
    }
}

const fn parse_two_digit_hhmm(raw: &str) -> Option<(u8, u8)> {
    let bytes = raw.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return None;
    }
    if !bytes[0].is_ascii_digit()
        || !bytes[1].is_ascii_digit()
        || !bytes[3].is_ascii_digit()
        || !bytes[4].is_ascii_digit()
    {
        return None;
    }
    let hour = (bytes[0] - b'0') * 10 + (bytes[1] - b'0');
    let minute = (bytes[3] - b'0') * 10 + (bytes[4] - b'0');
    if hour > 23 || minute > 59 {
        return None;
    }
    Some((hour, minute))
}

impl fmt::Display for QuietWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02}:{:02}-{:02}:{:02}",
            self.start_hour, self.start_minute, self.end_hour, self.end_minute
        )
    }
}

impl FromStr for QuietWindow {
    type Err = QuietWindowError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// The three exact interrupt reasons permitted by Riposte (`docs/product.md#getting-your-attention`).
///
/// Ordered strictly by coalescing priority: `PersonNeeded` > `New` > `Merged`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertReason {
    /// Linked coding agent asks a question, holds for go-ahead, waits for permission/sign-in,
    /// or stopped unexpectedly.
    PersonNeeded,
    /// Another person's open pull request appeared in your list (never your own PR).
    New,
    /// One of your pull requests or a pull request you reviewed merged.
    Merged,
}

impl AlertReason {
    /// Numeric priority rank (lower number = higher priority).
    pub const fn priority_rank(self) -> u8 {
        match self {
            Self::PersonNeeded => 0,
            Self::New => 1,
            Self::Merged => 2,
        }
    }

    /// Plain-English label for summaries and CLI output.
    pub const fn label(self) -> &'static str {
        match self {
            Self::PersonNeeded => "Person needed",
            Self::New => "New",
            Self::Merged => "Merged",
        }
    }

    /// Canonical `OSC 7501` `kind` value (`needed`, `new`, `merged`).
    pub const fn protocol_kind(self) -> &'static str {
        match self {
            Self::PersonNeeded => "needed",
            Self::New => "new",
            Self::Merged => "merged",
        }
    }

    /// Canonical `OSC 7501` `state` value (`needs_attention` or `done`).
    pub const fn protocol_state(self) -> &'static str {
        match self {
            Self::PersonNeeded | Self::New => "needs_attention",
            Self::Merged => "done",
        }
    }
}

impl fmt::Display for AlertReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Specific sub-condition producing an [`AlertReason::PersonNeeded`] alert.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PersonNeededKind {
    /// Linked agent awaits a terminal permission prompt.
    Permission,
    /// Linked agent requires sign-in.
    SignIn,
    /// Linked agent raised an open question (`riposte ask`).
    Question {
        /// Stable question identifier.
        question_id: String,
        /// Monotonic revision within the session.
        revision: u64,
    },
    /// Linked agent paused on a commit-pinned hold (`riposte hold`).
    Hold {
        /// Stable hold identifier.
        hold_id: String,
        /// Monotonic revision within the session.
        revision: u64,
        /// Planned hold action (`Merge`, `Approve`, or `ApproveAndMerge`).
        action_kind: HoldActionKind,
    },
    /// Linked agent session stopped unexpectedly while the PR remains active.
    Stopped,
}

/// Pure alert settings mirror of `[alerts]` configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertConfig {
    /// Enable interruptions for the three alert reasons.
    pub notify: bool,
    /// Enable sound on non-Rex channels.
    pub sound: bool,
    /// Allow linked agents to also notify while dashboard is open.
    pub phone: bool,
    /// Optional local quiet-hours window (may cross midnight).
    pub quiet: Option<QuietWindow>,
}

impl Default for AlertConfig {
    fn default() -> Self {
        Self {
            notify: true,
            sound: true,
            phone: false,
            quiet: None,
        }
    }
}

/// One deduplicable interruption condition observed on the board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertEvent {
    /// Deterministic deduplication key persisted in SQLite `alerted` across restarts and windows.
    pub dedup_key: String,
    /// One of the three permitted interrupt reasons.
    pub reason: AlertReason,
    /// Affected pull request identifier.
    pub pr_key: PrKey,
    /// Sanitized single-line pull request title.
    pub title: String,
    /// Sanitized plain-English summary describing why attention is requested.
    pub summary: String,
    /// Linked session identifier when `reason == AlertReason::PersonNeeded`.
    pub session_id: Option<String>,
    /// Linked coding agent provider when `reason == AlertReason::PersonNeeded`.
    pub provider: Option<AgentProvider>,
    /// Specific person-needed sub-condition when applicable.
    pub needed_kind: Option<PersonNeededKind>,
    /// Timestamp when this condition began or occurred.
    pub occurred_at: Timestamp,
}

impl AlertEvent {
    /// Computes the deterministic deduplication key for a newly appeared teammate/bot pull request.
    pub fn dedup_key_new(pr_key: &PrKey) -> String {
        format!("new:{}", pr_key.slug())
    }

    /// Computes the deterministic deduplication key for a person-needed agent condition.
    pub fn dedup_key_needed(pr_key: &PrKey, session_id: &str, kind: &PersonNeededKind) -> String {
        let clean_session = clean_single_line(session_id);
        match kind {
            PersonNeededKind::Permission => {
                format!("needed:{}:{clean_session}:permission", pr_key.slug())
            }
            PersonNeededKind::SignIn => {
                format!("needed:{}:{clean_session}:sign_in", pr_key.slug())
            }
            PersonNeededKind::Question {
                question_id,
                revision,
            } => format!(
                "needed:{}:{clean_session}:ask:{}:{revision}",
                pr_key.slug(),
                clean_single_line(question_id)
            ),
            PersonNeededKind::Hold {
                hold_id, revision, ..
            } => format!(
                "needed:{}:{clean_session}:hold:{}:{revision}",
                pr_key.slug(),
                clean_single_line(hold_id)
            ),
            PersonNeededKind::Stopped => {
                format!("needed:{}:{clean_session}:stopped", pr_key.slug())
            }
        }
    }

    /// Computes the deterministic deduplication key for a merged pull request.
    pub fn dedup_key_merged(
        pr_key: &PrKey,
        merged_at: Option<Timestamp>,
        head_sha: &str,
    ) -> String {
        merged_at.map_or_else(
            || {
                let clean_sha = clean_single_line(head_sha);
                let marker = if clean_sha.is_empty() {
                    "merged"
                } else {
                    clean_sha.as_str()
                };
                format!("merged:{}:{marker}", pr_key.slug())
            },
            |ts| format!("merged:{}:{}", pr_key.slug(), ts.as_second()),
        )
    }

    /// Constructs a sanitized [`AlertEvent`] for `AlertReason::New`.
    pub fn new_pr(pr_key: PrKey, title: &str, summary: &str, occurred_at: Timestamp) -> Self {
        let clean_title = clean_single_line(title);
        let clean_summary = clean_single_line(summary);
        let summary_text = if clean_summary.is_empty() {
            "New pull request".to_owned()
        } else {
            clean_summary
        };
        Self {
            dedup_key: Self::dedup_key_new(&pr_key),
            reason: AlertReason::New,
            pr_key,
            title: clean_title,
            summary: summary_text,
            session_id: None,
            provider: None,
            needed_kind: None,
            occurred_at,
        }
    }

    /// Constructs a sanitized [`AlertEvent`] for `AlertReason::PersonNeeded`.
    pub fn person_needed(
        pr_key: PrKey,
        title: &str,
        summary: &str,
        session_id: &str,
        provider: AgentProvider,
        needed_kind: PersonNeededKind,
        occurred_at: Timestamp,
    ) -> Self {
        let clean_session = clean_single_line(session_id);
        let dedup_key = Self::dedup_key_needed(&pr_key, &clean_session, &needed_kind);
        let clean_title = clean_single_line(title);
        let clean_summary = clean_single_line(summary);
        let summary_text = if clean_summary.is_empty() {
            format!("{} needs your attention", provider.display_name())
        } else {
            clean_summary
        };
        Self {
            dedup_key,
            reason: AlertReason::PersonNeeded,
            pr_key,
            title: clean_title,
            summary: summary_text,
            session_id: Some(clean_session),
            provider: Some(provider),
            needed_kind: Some(needed_kind),
            occurred_at,
        }
    }

    /// Constructs a sanitized [`AlertEvent`] for `AlertReason::Merged`.
    pub fn merged(
        pr_key: PrKey,
        title: &str,
        summary: &str,
        merged_at: Option<Timestamp>,
        head_sha: &str,
        occurred_at: Timestamp,
    ) -> Self {
        let clean_title = clean_single_line(title);
        let clean_summary = clean_single_line(summary);
        let summary_text = if clean_summary.is_empty() {
            "Merged".to_owned()
        } else {
            clean_summary
        };
        Self {
            dedup_key: Self::dedup_key_merged(&pr_key, merged_at, head_sha),
            reason: AlertReason::Merged,
            pr_key,
            title: clean_title,
            summary: summary_text,
            session_id: None,
            provider: None,
            needed_kind: None,
            occurred_at,
        }
    }
}

/// Single sanitized notification payload produced by coalescing one or more [`AlertEvent`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoalescedAlert {
    /// Highest-priority reason among the coalesced events (`PersonNeeded` > `New` > `Merged`).
    pub reason: AlertReason,
    /// Clean single-line notification title.
    pub title: String,
    /// Clean single-line notification body naming affected PRs and plain-English reasons.
    pub message: String,
    /// Total number of coalesced alert conditions (`>= 1`).
    pub count: usize,
    /// Unique affected pull requests in priority order.
    pub pr_keys: Vec<PrKey>,
    /// Underlying coalesced events in priority order.
    pub events: Vec<AlertEvent>,
    /// Stable deduplication keys covered by this alert.
    pub dedup_keys: Vec<String>,
    /// `true` when this alert summarizes deferred events after quiet hours ended.
    pub from_quiet_summary: bool,
    /// Monotonic backend claim batch identifier correlating OS and in-app copies of one claim.
    #[serde(default)]
    pub claim_id: Option<u64>,
}

/// Pure result of evaluating current alert candidates against deduplication, focus, and quiet
/// hours.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertEvaluation {
    /// Every currently active condition key; keys outside this set may be pruned from storage.
    pub active_keys: BTreeSet<String>,
    /// Keys that should be persisted as seen/alerted immediately (on focus suppression, `notify = false`,
    /// or emission).
    pub mark_seen_keys: Vec<String>,
    /// Still-relevant events held in the pending quiet-hours queue.
    pub deferred_events: Vec<AlertEvent>,
    /// Coalesced alert to dispatch now, or `None` when suppressed or nothing new.
    pub emit: Option<CoalescedAlert>,
    /// Whether `now` falls inside the configured quiet window in the local timezone.
    pub quiet_active: bool,
}

/// Extracts every currently active alert candidate from the classified board, raw PR metadata, and
/// active linked coding agent sessions.
///
/// Only the three permitted interrupt reasons are ever returned:
/// - `New`: another person's open/draft PR appearing in the list (never the viewer's own PR).
/// - `PersonNeeded`: linked agent permission prompt, sign-in prompt, open question, open hold
///   with fresh heartbeat, or unexpected stop on an active PR.
/// - `Merged`: a PR in `DoneToday` authored or reviewed by the viewer.
pub fn extract_active_alerts(
    board: &ClassifiedBoard,
    prs: &[PullRequest],
    sessions: &[AgentSessionState],
    viewer: &Viewer,
    now: Timestamp,
) -> Vec<AlertEvent> {
    let pr_by_key: BTreeMap<&PrKey, &PullRequest> = prs.iter().map(|pr| (&pr.key, pr)).collect();
    let mut events_by_key: BTreeMap<String, AlertEvent> = BTreeMap::new();
    let mut active_board_prs: BTreeMap<&PrKey, &str> = BTreeMap::new();

    for item in &board.items {
        let pr = pr_by_key.get(&item.key).copied();
        match item.group {
            AttentionGroup::NeedsYou | AttentionGroup::WithAgent | AttentionGroup::Waiting => {
                active_board_prs.insert(&item.key, item.title.as_str());

                // Reason 1: New — another person's PR appearing in your list (never your own PR).
                let is_own_pr = viewer.is_login(&item.author)
                    || item.role == Role::Author
                    || pr.is_some_and(|p| viewer.is_login(&p.author));
                if !is_own_pr {
                    let ev = AlertEvent::new_pr(
                        item.key.clone(),
                        &item.title,
                        &item.status_sentence,
                        item.wait_started_at,
                    );
                    events_by_key.entry(ev.dedup_key.clone()).or_insert(ev);
                }
            }
            AttentionGroup::DoneToday => {
                // Reason 3: Merged — one of your PRs or a PR you reviewed merged.
                let is_merged = pr.is_none_or(|p| p.state == PrLifecycleState::Merged);
                let viewer_authored_or_reviewed =
                    pr.map_or(matches!(item.role, Role::Author | Role::Reviewer), |p| {
                        viewer.is_login(&p.author)
                            || p.reviews.iter().any(|r| viewer.is_login(&r.author))
                    });
                if is_merged && viewer_authored_or_reviewed {
                    let head_sha = pr.map_or("", |p| p.head_sha.as_str());
                    let merged_at = item.merged_at.or_else(|| pr.and_then(|p| p.merged_at));
                    let ev = AlertEvent::merged(
                        item.key.clone(),
                        &item.title,
                        &item.status_sentence,
                        merged_at,
                        head_sha,
                        merged_at.unwrap_or(now),
                    );
                    events_by_key.entry(ev.dedup_key.clone()).or_insert(ev);
                }
            }
        }
    }

    // Reason 2: PersonNeeded — linked agent asking, holding, needing permission/sign-in, or
    // confirmed unexpected exit (never intentionally ended or unconfirmed sessions).
    for session in sessions {
        if session.stopped && !session.unexpectedly_stopped {
            continue;
        }
        let Some(&title) = active_board_prs.get(&session.pr_key) else {
            continue;
        };
        let signal = resolve_session_signal(session, now);
        let needed_kind = match &signal {
            SessionSignal::PermissionRequired { .. } => Some(PersonNeededKind::Permission),
            SessionSignal::SignInRequired { .. } => Some(PersonNeededKind::SignIn),
            SessionSignal::Question { .. } => session.open_question.as_ref().and_then(|q| {
                (q.is_open() && q.belongs_to(&session.session_id, &session.pr_key)).then(|| {
                    PersonNeededKind::Question {
                        question_id: q.id.clone(),
                        revision: q.revision,
                    }
                })
            }),
            SessionSignal::Hold { action_kind, .. } => session.open_hold.as_ref().and_then(|h| {
                (h.is_open() && h.belongs_to(&session.session_id, &session.pr_key)).then(|| {
                    PersonNeededKind::Hold {
                        hold_id: h.id.clone(),
                        revision: h.revision,
                        action_kind: *action_kind,
                    }
                })
            }),
            SessionSignal::Stopped { .. } => Some(PersonNeededKind::Stopped),
            SessionSignal::Active { .. }
            | SessionSignal::Watching { .. }
            | SessionSignal::Unconfirmed { .. } => None,
        };

        if let Some(kind) = needed_kind {
            let ev = AlertEvent::person_needed(
                session.pr_key.clone(),
                title,
                &signal.status_sentence(),
                &session.session_id,
                signal.provider(),
                kind,
                signal.since(),
            );
            events_by_key.entry(ev.dedup_key.clone()).or_insert(ev);
        }
    }

    let mut out: Vec<AlertEvent> = events_by_key.into_values().collect();
    sort_alert_events(&mut out);
    out
}

/// Returns the set of currently active deduplication keys so resolved keys can be pruned cleanly
/// from persistent storage while still-active conditions remain deduplicated.
pub fn active_alert_keys(events: &[AlertEvent]) -> BTreeSet<String> {
    events.iter().map(|ev| ev.dedup_key.clone()).collect()
}

/// Coalesces one or more [`AlertEvent`]s into a single sanitized [`CoalescedAlert`] prioritized
/// strictly as `PersonNeeded` > `New` > `Merged`.
///
/// Returns `None` when `events` is empty.
pub fn coalesce_alerts(events: &[AlertEvent], from_quiet_summary: bool) -> Option<CoalescedAlert> {
    if events.is_empty() {
        return None;
    }

    let mut unique: BTreeMap<String, AlertEvent> = BTreeMap::new();
    for ev in events {
        let mut cleaned = ev.clone();
        cleaned.title = clean_single_line(&cleaned.title);
        cleaned.summary = clean_single_line(&cleaned.summary);
        unique.entry(cleaned.dedup_key.clone()).or_insert(cleaned);
    }

    let mut ordered: Vec<AlertEvent> = unique.into_values().collect();
    sort_alert_events(&mut ordered);

    let first = ordered.first()?;
    let reason = first.reason;
    let count = ordered.len();

    let mut pr_keys = Vec::new();
    for ev in &ordered {
        if !pr_keys.contains(&ev.pr_key) {
            pr_keys.push(ev.pr_key.clone());
        }
    }
    let dedup_keys: Vec<String> = ordered.iter().map(|ev| ev.dedup_key.clone()).collect();

    let (title, message) = if count == 1 {
        let title = if from_quiet_summary {
            "Riposte \u{00B7} Waiting after quiet hours".to_owned()
        } else {
            match reason {
                AlertReason::PersonNeeded => "Riposte \u{00B7} Person needed".to_owned(),
                AlertReason::New => "Riposte \u{00B7} New pull request".to_owned(),
                AlertReason::Merged => "Riposte \u{00B7} Pull request merged".to_owned(),
            }
        };
        let message = format_single_event_message(first);
        (title, message)
    } else {
        let title = if from_quiet_summary {
            format!("Riposte \u{00B7} {count} items waiting after quiet hours")
        } else {
            match reason {
                AlertReason::PersonNeeded => {
                    format!("Riposte \u{00B7} {count} updates (person needed)")
                }
                AlertReason::New => format!("Riposte \u{00B7} {count} new pull requests"),
                AlertReason::Merged => format!("Riposte \u{00B7} {count} pull requests merged"),
            }
        };
        let mut parts: Vec<String> = ordered
            .iter()
            .take(3)
            .map(format_compact_event_clause)
            .collect();
        if count > 3 {
            parts.push(format!("+{} more", count - 3));
        }
        (title, parts.join("; "))
    };

    Some(CoalescedAlert {
        reason,
        title: clean_single_line(&title),
        message: clean_single_line(&message),
        count,
        pr_keys,
        events: ordered,
        dedup_keys,
        from_quiet_summary,
        claim_id: None,
    })
}

fn format_single_event_message(ev: &AlertEvent) -> String {
    let slug = ev.pr_key.slug();
    let title = clean_single_line(&ev.title);
    let summary = clean_single_line(&ev.summary);
    match ev.reason {
        AlertReason::PersonNeeded => {
            if summary.is_empty() {
                format!("{slug}: {title}")
            } else {
                format!("{slug}: {summary}")
            }
        }
        AlertReason::New => {
            if title.is_empty() {
                format!("{slug}: {summary}")
            } else if summary.is_empty() {
                format!("{slug}: {title}")
            } else {
                format!("{slug}: {title} \u{2014} {summary}")
            }
        }
        AlertReason::Merged => {
            if title.is_empty() {
                format!("{slug} merged")
            } else {
                format!("{slug}: {title} merged")
            }
        }
    }
}

fn format_compact_event_clause(ev: &AlertEvent) -> String {
    let slug = ev.pr_key.slug();
    let summary = clean_single_line(&ev.summary);
    let title = clean_single_line(&ev.title);
    match ev.reason {
        AlertReason::PersonNeeded => format!("{slug} ({summary})"),
        AlertReason::New => {
            if title.is_empty() {
                format!("{slug} (new)")
            } else {
                format!("{slug} ({title})")
            }
        }
        AlertReason::Merged => format!("{slug} (merged)"),
    }
}

/// Evaluates active alert candidates against persisted deduplication keys, previously deferred
/// quiet-hour events, focus state, `notify` flag, and DST-aware local quiet hours.
pub fn evaluate_alerts(
    active_events: &[AlertEvent],
    already_alerted: &BTreeSet<String>,
    previously_deferred: &[AlertEvent],
    config: &AlertConfig,
    focused: bool,
    now: Timestamp,
    tz: &TimeZone,
) -> AlertEvaluation {
    let active_by_key: BTreeMap<&str, &AlertEvent> = active_events
        .iter()
        .map(|ev| (ev.dedup_key.as_str(), ev))
        .collect();
    let active_keys: BTreeSet<String> = active_events
        .iter()
        .map(|ev| ev.dedup_key.clone())
        .collect();
    let quiet_active = config.quiet.is_some_and(|w| w.is_quiet_at(now, tz));

    let mut unseen_active: Vec<AlertEvent> = active_events
        .iter()
        .filter(|ev| !already_alerted.contains(&ev.dedup_key))
        .cloned()
        .collect();
    sort_alert_events(&mut unseen_active);

    if focused || !config.notify {
        let mark_seen_keys = unseen_active.into_iter().map(|ev| ev.dedup_key).collect();
        return AlertEvaluation {
            active_keys,
            mark_seen_keys,
            deferred_events: Vec::new(),
            emit: None,
            quiet_active,
        };
    }

    // Retain only previously deferred events that are STILL active and not yet alerted,
    // refreshing each with its latest active payload.
    let mut still_relevant_deferred: BTreeMap<String, AlertEvent> = BTreeMap::new();
    for prev in previously_deferred {
        if !already_alerted.contains(&prev.dedup_key)
            && let Some(latest) = active_by_key.get(prev.dedup_key.as_str())
        {
            still_relevant_deferred.insert(prev.dedup_key.clone(), (*latest).clone());
        }
    }

    if quiet_active {
        for ev in unseen_active {
            still_relevant_deferred
                .entry(ev.dedup_key.clone())
                .or_insert(ev);
        }
        let mut deferred_events: Vec<AlertEvent> = still_relevant_deferred.into_values().collect();
        sort_alert_events(&mut deferred_events);
        return AlertEvaluation {
            active_keys,
            mark_seen_keys: Vec::new(),
            deferred_events,
            emit: None,
            quiet_active: true,
        };
    }

    let from_quiet_summary = !still_relevant_deferred.is_empty();
    let mut to_emit = still_relevant_deferred;
    for ev in unseen_active {
        to_emit.entry(ev.dedup_key.clone()).or_insert(ev);
    }

    let mut emit_list: Vec<AlertEvent> = to_emit.into_values().collect();
    sort_alert_events(&mut emit_list);
    let mark_seen_keys: Vec<String> = emit_list.iter().map(|ev| ev.dedup_key.clone()).collect();
    let emit = coalesce_alerts(&emit_list, from_quiet_summary);

    AlertEvaluation {
        active_keys,
        mark_seen_keys,
        deferred_events: Vec::new(),
        emit,
        quiet_active: false,
    }
}

fn sort_alert_events(events: &mut [AlertEvent]) {
    events.sort_by(|a, b| {
        a.reason
            .cmp(&b.reason)
            .then_with(|| a.pr_key.cmp(&b.pr_key))
            .then_with(|| a.dedup_key.cmp(&b.dedup_key))
    });
}

/// Stable tag used for multi-PR or quiet-hours summary desktop notifications.
pub const DESKTOP_SUMMARY_NOTIFICATION_TAG: &str = "summary:riposte";

const MAX_DESKTOP_NOTIFICATION_TITLE_WIDTH: usize = 80;
const MAX_DESKTOP_NOTIFICATION_BODY_WIDTH: usize = 160;
const MAX_DESKTOP_SUMMARY_CLAUSE_WIDTH: usize = 48;

/// Strictly read-only interactive action identifiers exposed on native desktop notifications.
///
/// Approval, merge, and go-ahead decisions are structurally excluded so OS notifications can
/// never bypass commit-pinned verification inside Riposte (`docs/security.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopNotificationActionKind {
    /// Activate Riposte and reveal the target pull request or Inbox summary.
    OpenInRiposte,
    /// Open the strictly validated canonical GitHub pull request URL in the browser.
    OpenOnGitHub,
}

impl DesktopNotificationActionKind {
    /// Stable platform action identifier passed to native notification APIs.
    pub const fn id(self) -> &'static str {
        match self {
            Self::OpenInRiposte => "open",
            Self::OpenOnGitHub => "github",
        }
    }

    /// Parses a platform action identifier back into a validated read-only action kind.
    pub fn from_id(raw: &str) -> Option<Self> {
        match raw {
            "open" => Some(Self::OpenInRiposte),
            "github" => Some(Self::OpenOnGitHub),
            _ => None,
        }
    }
}

/// One labeled interactive button attached to a [`DesktopNotification`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopNotificationAction {
    /// Read-only action kind.
    pub kind: DesktopNotificationActionKind,
    /// User-visible button label.
    pub label: String,
}

/// Validated target parsed from a desktop notification's replacement tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopNotificationTarget {
    /// Single pull request notification (`pr:<owner>/<repo>#<number>`).
    PullRequest(PrKey),
    /// Embedded agent terminal notification (`agent:<owner>/<repo>#<number>`).
    AgentSession(PrKey),
    /// Multi-PR or quiet-hours summary notification (`summary:riposte`).
    Summary,
}

/// Sanitized native desktop notification payload derived from a [`CoalescedAlert`] or an
/// embedded agent terminal notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopNotification {
    /// Stable replacement identifier (`pr:<slug>`, `agent:<slug>`, or `summary:riposte`).
    pub tag: String,
    /// Friendly sanitized notification title without redundant app-name prefix.
    pub title: String,
    /// Compact sanitized notification body naming affected PRs.
    pub body: String,
    /// Highest-priority interrupt reason carried by this notification.
    pub reason: AlertReason,
    /// Target pull request when this notification covers a single PR.
    pub pr_key: Option<PrKey>,
    /// All pull requests represented by this notification (one for single-PR/agent, multiple for summary).
    #[serde(default)]
    pub pr_keys: Vec<PrKey>,
    /// Underlying alert deduplication key when this notification represents one PR alert event.
    #[serde(default)]
    pub dedup_key: Option<String>,
    /// Monotonic backend claim batch identifier correlating OS and in-app copies of one claim.
    #[serde(default)]
    pub claim_id: Option<u64>,
    /// Strictly read-only interactive buttons.
    pub actions: Vec<DesktopNotificationAction>,
}

/// Returns the stable replacement tag for a single pull request's desktop notification.
pub fn desktop_notification_tag_for_pr(pr_key: &PrKey) -> String {
    format!("pr:{}", pr_key.slug())
}

/// Returns the stable replacement tag for an embedded agent terminal's OS notification.
pub fn desktop_notification_tag_for_agent(pr_key: &PrKey) -> String {
    format!("agent:{}", pr_key.slug())
}

/// Parses a desktop notification tag strictly into a validated [`DesktopNotificationTarget`].
pub fn parse_desktop_notification_tag(tag: &str) -> Option<DesktopNotificationTarget> {
    if tag == DESKTOP_SUMMARY_NOTIFICATION_TAG {
        return Some(DesktopNotificationTarget::Summary);
    }
    if let Some(slug) = tag.strip_prefix("pr:") {
        return PrKey::parse(slug)
            .ok()
            .map(DesktopNotificationTarget::PullRequest);
    }
    if let Some(slug) = tag.strip_prefix("agent:") {
        return PrKey::parse(slug)
            .ok()
            .map(DesktopNotificationTarget::AgentSession);
    }
    None
}

/// Formats a sanitized, strictly read-only [`DesktopNotification`] for an embedded agent terminal
/// message linked to `pr_key`.
pub fn format_agent_desktop_notification(
    pr_key: &PrKey,
    title: &str,
    body: &str,
) -> DesktopNotification {
    let short_pr = format!("{}#{}", pr_key.repo(), pr_key.number());
    let clean_title = clean_single_line(title);
    let clean_body = clean_single_line(body);
    let rendered_title = if clean_title.is_empty() {
        format!("Agent \u{00B7} {short_pr}")
    } else {
        format!("{clean_title} \u{00B7} {short_pr}")
    };
    let rendered_body = if clean_body.is_empty() {
        short_pr
    } else {
        clean_body
    };
    DesktopNotification {
        tag: desktop_notification_tag_for_agent(pr_key),
        title: truncate_graphemes(
            &rendered_title,
            MAX_DESKTOP_NOTIFICATION_TITLE_WIDTH,
            "\u{2026}",
        ),
        body: truncate_graphemes(
            &rendered_body,
            MAX_DESKTOP_NOTIFICATION_BODY_WIDTH,
            "\u{2026}",
        ),
        reason: AlertReason::PersonNeeded,
        pr_key: Some(pr_key.clone()),
        pr_keys: vec![pr_key.clone()],
        dedup_key: None,
        claim_id: None,
        actions: vec![
            DesktopNotificationAction {
                kind: DesktopNotificationActionKind::OpenInRiposte,
                label: "Open in Riposte".to_owned(),
            },
            DesktopNotificationAction {
                kind: DesktopNotificationActionKind::OpenOnGitHub,
                label: "Open on GitHub".to_owned(),
            },
        ],
    }
}

/// Formats a [`CoalescedAlert`] into a friendly, sanitized [`DesktopNotification`] suitable for
/// native desktop OS notification centers (macOS `UNUserNotificationCenter`, Linux XDG D-Bus,
/// Windows Toasts).
pub fn format_desktop_notification(alert: &CoalescedAlert) -> DesktopNotification {
    if alert.pr_keys.len() == 1
        && let Some(first) = alert.events.first()
    {
        let title = format_single_desktop_title(first);
        let body = format_single_desktop_body(first);
        return DesktopNotification {
            tag: desktop_notification_tag_for_pr(&first.pr_key),
            title: truncate_graphemes(
                &clean_single_line(&title),
                MAX_DESKTOP_NOTIFICATION_TITLE_WIDTH,
                "\u{2026}",
            ),
            body: truncate_graphemes(
                &clean_single_line(&body),
                MAX_DESKTOP_NOTIFICATION_BODY_WIDTH,
                "\u{2026}",
            ),
            reason: alert.reason,
            pr_key: Some(first.pr_key.clone()),
            pr_keys: vec![first.pr_key.clone()],
            dedup_key: Some(first.dedup_key.clone()),
            claim_id: alert.claim_id,
            actions: vec![
                DesktopNotificationAction {
                    kind: DesktopNotificationActionKind::OpenInRiposte,
                    label: "Open in Riposte".to_owned(),
                },
                DesktopNotificationAction {
                    kind: DesktopNotificationActionKind::OpenOnGitHub,
                    label: "Open on GitHub".to_owned(),
                },
            ],
        };
    }

    let pr_count = if alert.pr_keys.is_empty() {
        alert.count
    } else {
        alert.pr_keys.len()
    };
    let title = format_summary_desktop_title(alert.reason, pr_count, alert.from_quiet_summary);

    let mut seen_prs: BTreeSet<PrKey> = BTreeSet::new();
    let mut clauses: Vec<String> = Vec::new();
    for ev in &alert.events {
        if !seen_prs.insert(ev.pr_key.clone()) {
            continue;
        }
        if clauses.len() < 3 {
            clauses.push(truncate_graphemes(
                &format_summary_desktop_clause(ev),
                MAX_DESKTOP_SUMMARY_CLAUSE_WIDTH,
                "\u{2026}",
            ));
        }
    }
    let body = if clauses.is_empty() {
        clean_single_line(&alert.message)
    } else {
        let total_unique = seen_prs.len();
        if total_unique > clauses.len() {
            clauses.push(format!("+{} more", total_unique - clauses.len()));
        }
        clauses.join(" \u{00B7} ")
    };

    DesktopNotification {
        tag: DESKTOP_SUMMARY_NOTIFICATION_TAG.to_owned(),
        title: truncate_graphemes(
            &clean_single_line(&title),
            MAX_DESKTOP_NOTIFICATION_TITLE_WIDTH,
            "\u{2026}",
        ),
        body: truncate_graphemes(
            &clean_single_line(&body),
            MAX_DESKTOP_NOTIFICATION_BODY_WIDTH,
            "\u{2026}",
        ),
        reason: alert.reason,
        pr_key: None,
        pr_keys: alert.pr_keys.clone(),
        dedup_key: None,
        claim_id: alert.claim_id,
        actions: vec![DesktopNotificationAction {
            kind: DesktopNotificationActionKind::OpenInRiposte,
            label: "Open Riposte".to_owned(),
        }],
    }
}

fn format_summary_desktop_title(
    reason: AlertReason,
    pr_count: usize,
    from_quiet_summary: bool,
) -> String {
    if from_quiet_summary {
        return match pr_count {
            0 => "Waiting after quiet hours".to_owned(),
            1 => "1 PR waiting after quiet hours".to_owned(),
            n => format!("{n} PRs waiting after quiet hours"),
        };
    }
    match (reason, pr_count) {
        (AlertReason::PersonNeeded, 0) => "Pull requests need your attention".to_owned(),
        (AlertReason::PersonNeeded, 1) => "1 PR needs your attention".to_owned(),
        (AlertReason::PersonNeeded, n) => format!("{n} PRs need your attention"),
        (AlertReason::New, 0) => "New pull requests".to_owned(),
        (AlertReason::New, 1) => "1 new pull request".to_owned(),
        (AlertReason::New, n) => format!("{n} new pull requests"),
        (AlertReason::Merged, 0) => "Pull requests merged".to_owned(),
        (AlertReason::Merged, 1) => "1 pull request merged".to_owned(),
        (AlertReason::Merged, n) => format!("{n} pull requests merged"),
    }
}

fn format_single_desktop_title(ev: &AlertEvent) -> String {
    match ev.reason {
        AlertReason::PersonNeeded => {
            let agent = ev.provider.map_or("Agent", AgentProvider::display_name);
            match ev.needed_kind.as_ref() {
                Some(PersonNeededKind::Hold {
                    action_kind: HoldActionKind::Approve,
                    ..
                }) => format!("{agent} asks to approve"),
                Some(PersonNeededKind::Hold {
                    action_kind: HoldActionKind::Merge,
                    ..
                }) => format!("{agent} asks to merge"),
                Some(PersonNeededKind::Hold {
                    action_kind: HoldActionKind::ApproveAndMerge,
                    ..
                }) => format!("{agent} asks to approve and merge"),
                Some(PersonNeededKind::Question { .. }) => format!("{agent} needs your input"),
                Some(PersonNeededKind::Permission) => format!("{agent} needs permission"),
                Some(PersonNeededKind::SignIn) => format!("{agent} needs sign-in"),
                Some(PersonNeededKind::Stopped) => format!("{agent} stopped"),
                None => {
                    let summary = clean_single_line(&ev.summary);
                    if summary.is_empty() {
                        format!("{agent} needs your attention")
                    } else {
                        summary
                    }
                }
            }
        }
        AlertReason::New => "New pull request".to_owned(),
        AlertReason::Merged => "Pull request merged".to_owned(),
    }
}

fn format_single_desktop_body(ev: &AlertEvent) -> String {
    let short_pr = format!("{}#{}", ev.pr_key.repo(), ev.pr_key.number());
    let title = clean_single_line(&ev.title);
    if !title.is_empty() {
        return format!("{short_pr} \u{00B7} {title}");
    }
    let summary = clean_single_line(&ev.summary);
    if !summary.is_empty() {
        return format!("{short_pr} \u{00B7} {summary}");
    }
    short_pr
}

fn format_summary_desktop_clause(ev: &AlertEvent) -> String {
    let short_pr = format!("{}#{}", ev.pr_key.repo(), ev.pr_key.number());
    match ev.reason {
        AlertReason::PersonNeeded => {
            let summary = format_single_desktop_title(ev);
            format!("{short_pr} ({summary})")
        }
        AlertReason::New => format!("{short_pr} (new)"),
        AlertReason::Merged => format!("{short_pr} (merged)"),
    }
}

/// Formats the dynamic terminal tab title strictly from the unfiltered `Needs you` count and the
/// `[look].emoji` flag (`docs/design.md#motion-and-feedback`).
///
/// Untrusted PR titles or external strings are structurally excluded from the terminal title.
///
/// ```
/// use riposte_core::alert::format_tab_title;
///
/// assert_eq!(format_tab_title(3, true), "🤺 (3) Riposte");
/// assert_eq!(format_tab_title(0, true), "🤺 Riposte");
/// assert_eq!(format_tab_title(3, false), "(3) Riposte");
/// assert_eq!(format_tab_title(0, false), "Riposte");
/// ```
pub fn format_tab_title(needs_you_count: usize, emoji: bool) -> String {
    match (needs_you_count, emoji) {
        (0, true) => "\u{1F93A} Riposte".to_owned(),
        (n, true) => format!("\u{1F93A} ({n}) Riposte"),
        (0, false) => "Riposte".to_owned(),
        (n, false) => format!("({n}) Riposte"),
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::agent::{
        AgentActivity, FinishMode, HoldReadinessEvidence, HoldRecord, HoldState, HoldVerification,
        MergeMethod, MergePlan, QuestionOption, QuestionRecord, QuestionState, TerminalPrompt,
    };
    use crate::board::{BoardContext, TeamRule, classify_board};
    use crate::pull::{
        CheckConclusion, CheckStatus, Mergeability, Review, ReviewRequest, ReviewVerdict,
    };
    use crate::week::WorkingCalendar;

    fn ts(s: &str) -> Timestamp {
        s.parse::<Timestamp>().expect("valid test timestamp")
    }

    fn key(slug: &str) -> PrKey {
        PrKey::parse(slug).expect("valid test PrKey")
    }

    fn sample_pr(
        slug: &str,
        title: &str,
        author: &str,
        state: PrLifecycleState,
        now: Timestamp,
    ) -> PullRequest {
        PullRequest {
            key: key(slug),
            title: title.to_owned(),
            author: author.to_owned(),
            author_is_bot: false,
            overview_viewer_involved: false,
            detail_loaded: true,
            state,
            created_at: Timestamp::from_second(now.as_second() - 7_200).expect("valid ts"),
            updated_at: Timestamp::from_second(now.as_second() - 1_800).expect("valid ts"),
            ready_at: Some(Timestamp::from_second(now.as_second() - 7_200).expect("valid ts")),
            merged_at: (state == PrLifecycleState::Merged)
                .then_some(Timestamp::from_second(now.as_second() - 600).expect("valid ts")),
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
            head_pushed_at: Some(
                Timestamp::from_second(now.as_second() - 1_800).expect("valid ts"),
            ),
            checks: Some(vec![CheckStatus::required(
                "ci/build",
                CheckConclusion::Passing,
            )]),
            mergeability: Mergeability::Mergeable,
            review_decision: None,
            required_approvals: 1,
            reviews: Vec::new(),
            review_requests: Vec::new(),
            review_requests_total: None,
            review_requests_truncated: false,
            resolved_threads: 0,
            total_threads: 0,
            review_threads: Vec::new(),
            threads_truncated: false,
            reviews_truncated: false,
            repo_merge_methods: None,
            merge_queue_enabled: false,
            in_merge_queue: false,
            viewer_permission: None,
            author_association: None,
            is_cross_repository: false,
            timeline: Vec::new(),
        }
    }

    fn sample_session(
        slug: &str,
        session_id: &str,
        provider: AgentProvider,
        now: Timestamp,
    ) -> AgentSessionState {
        AgentSessionState {
            provider,
            session_id: session_id.to_owned(),
            pr_key: key(slug),
            role: Role::Reviewer,
            finish_mode: FinishMode::Hold,
            activity: None,
            heartbeat_at: Some(now),
            watching: true,
            terminal_prompt: None,
            stopped: false,
            unexpectedly_stopped: false,
            open_question: None,
            open_hold: None,
            state_changed_at: Timestamp::from_second(now.as_second() - 300).expect("valid ts"),
        }
    }

    #[test]
    fn quiet_window_handles_same_day_midnight_wrap_and_dst() {
        let overnight = QuietWindow::parse("18:00-08:30").expect("valid overnight window");
        assert_eq!(overnight.to_string(), "18:00-08:30");
        assert!(!overnight.contains_time(17, 59));
        assert!(overnight.contains_time(18, 0));
        assert!(overnight.contains_time(23, 59));
        assert!(overnight.contains_time(0, 0));
        assert!(overnight.contains_time(8, 29));
        assert!(!overnight.contains_time(8, 30));

        let daytime = QuietWindow::parse("12:00-13:30").expect("valid daytime window");
        assert!(!daytime.contains_time(11, 59));
        assert!(daytime.contains_time(12, 0));
        assert!(daytime.contains_time(13, 29));
        assert!(!daytime.contains_time(13, 30));

        assert!(QuietWindow::parse("18:00-18:00").is_err());
        assert!(QuietWindow::parse("24:00-08:00").is_err());
        assert!(QuietWindow::parse("9:00-17:00").is_err());

        // DST spring-forward in America/New_York on 2026-03-08 (02:00 EST -> 03:00 EDT).
        let ny = TimeZone::get("America/New_York").expect("bundled tz");
        assert!(overnight.is_quiet_at(ts("2026-03-08T06:59:00Z"), &ny)); // 01:59 EST
        assert!(overnight.is_quiet_at(ts("2026-03-08T07:01:00Z"), &ny)); // 03:01 EDT
        assert!(overnight.is_quiet_at(ts("2026-03-08T12:29:00Z"), &ny)); // 08:29 EDT
        assert!(!overnight.is_quiet_at(ts("2026-03-08T12:30:00Z"), &ny)); // 08:30 EDT

        // DST fall-back in America/New_York on 2026-11-01 (02:00 EDT -> 01:00 EST).
        assert!(overnight.is_quiet_at(ts("2026-11-01T05:30:00Z"), &ny)); // 01:30 EDT
        assert!(overnight.is_quiet_at(ts("2026-11-01T06:30:00Z"), &ny)); // 01:30 EST
        assert!(overnight.is_quiet_at(ts("2026-11-01T13:29:00Z"), &ny)); // 08:29 EST
        assert!(!overnight.is_quiet_at(ts("2026-11-01T13:30:00Z"), &ny)); // 08:30 EST
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn only_the_three_interrupt_reasons_produce_alerts() {
        let now = ts("2026-03-18T14:30:00Z");
        let viewer = Viewer::new("jonas");
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let teams = vec![TeamRule {
            key: "WEB".to_owned(),
            repos: vec!["acme/web-app".to_owned()],
            finish: FinishMode::Hold,
            agent: None,
        }];

        // 1. Own PR with CI failure -> MUST NOT alert (neither New nor PersonNeeded).
        let mut own_ci_fail = sample_pr(
            "acme/web-app#91",
            "WEB-301 Fix timeout",
            "jonas",
            PrLifecycleState::Open,
            now,
        );
        own_ci_fail.checks = Some(vec![CheckStatus::required(
            "ci/unit",
            CheckConclusion::Failing,
        )]);

        // 2. Teammate PR with review request -> New alert.
        let mut teammate_pr = sample_pr(
            "acme/api#121",
            "API-408 Export history",
            "mina",
            PrLifecycleState::Open,
            now,
        );
        teammate_pr.review_requests = vec![ReviewRequest::Direct {
            login: "jonas".to_owned(),
            requested_at: Some(Timestamp::from_second(now.as_second() - 2_700).expect("ts")),
        }];

        // 3. Own PR with open hold -> PersonNeeded (NOT New!).
        let own_held = sample_pr(
            "acme/web-app#95",
            "WEB-311 Mark months held",
            "jonas",
            PrLifecycleState::Open,
            now,
        );
        let mut hold_session =
            sample_session("acme/web-app#95", "sess-hold", AgentProvider::Claude, now);
        hold_session.role = Role::Author;
        hold_session.watching = false;
        hold_session.open_hold = Some(HoldRecord {
            id: "hold-95".to_owned(),
            revision: 1,
            session_id: "sess-hold".to_owned(),
            pr_key: key("acme/web-app#95"),
            head_sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
            action_kind: HoldActionKind::Merge,
            review_lines: Vec::new(),
            merge_plan: Some(MergePlan {
                method: MergeMethod::Squash,
                base_branch: "main".to_owned(),
                summary: Some("Squash into main".to_owned()),
            }),
            impact: Some("Deploys web-app after merge".to_owned()),
            readiness_evidence: Some(HoldReadinessEvidence {
                head_sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
                checks_summary: "Required checks passing".to_owned(),
                checks_passing: true,
                checks_pending: false,
                approvers: vec!["mina".to_owned()],
                unresolved_points: 0,
                mergeable_clean: true,
                mergeability: Some(Mergeability::Mergeable),
            }),
            state: HoldState::Open,
            verification: HoldVerification::Verified,
            created_at: Timestamp::from_second(now.as_second() - 300).expect("ts"),
            heartbeat_at: Some(now),
        });

        // 4. Own PR that is actively worked on by an agent -> NO alert.
        let own_active = sample_pr(
            "acme/web-app#98",
            "WEB-319 Date picker",
            "jonas",
            PrLifecycleState::Open,
            now,
        );
        let mut active_session =
            sample_session("acme/web-app#98", "sess-act", AgentProvider::Grok, now);
        active_session.role = Role::Author;
        active_session.activity = Some(AgentActivity::Reviewing);

        // 5. Own PR merged today -> Merged alert.
        let own_merged = sample_pr(
            "acme/web-app#94",
            "WEB-307 Save filters",
            "jonas",
            PrLifecycleState::Merged,
            now,
        );

        // 6. Teammate PR reviewed by viewer merged today -> Merged alert.
        let mut reviewed_merged = sample_pr(
            "acme/design-kit#61",
            "KIT-88 Focus rings",
            "aiko",
            PrLifecycleState::Merged,
            now,
        );
        reviewed_merged.reviews = vec![Review {
            author: "jonas".to_owned(),
            verdict: ReviewVerdict::Approved,
            submitted_at: Timestamp::from_second(now.as_second() - 3_600).expect("ts"),
            is_bot: false,
            commit_sha: None,
        }];

        // 7. Unreviewed bot PR merged today -> MUST NOT alert.
        let mut unreviewed_bot_merged = sample_pr(
            "acme/design-kit#60",
            "Update deps",
            "renovate[bot]",
            PrLifecycleState::Merged,
            now,
        );
        unreviewed_bot_merged.author_is_bot = true;

        let prs = vec![
            own_ci_fail,
            teammate_pr,
            own_held,
            own_active,
            own_merged,
            reviewed_merged,
            unreviewed_bot_merged,
        ];
        let sessions = vec![hold_session, active_session];
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &teams,
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: 8 * 3_600,
            now,
        };
        let board = classify_board(&prs, &sessions, &ctx);
        let alerts = extract_active_alerts(&board, &prs, &sessions, &viewer, now);

        let keys: Vec<&str> = alerts.iter().map(|a| a.dedup_key.as_str()).collect();
        assert_eq!(alerts.len(), 4, "unexpected alerts: {keys:?}");
        assert_eq!(alerts[0].reason, AlertReason::PersonNeeded);
        assert_eq!(
            alerts[0].dedup_key,
            "needed:acme/web-app#95:sess-hold:hold:hold-95:1"
        );
        assert_eq!(alerts[1].reason, AlertReason::New);
        assert_eq!(alerts[1].dedup_key, "new:acme/api#121");
        assert_eq!(alerts[2].reason, AlertReason::Merged);
        assert!(
            alerts[2]
                .dedup_key
                .starts_with("merged:acme/design-kit#61:")
        );
        assert_eq!(alerts[3].reason, AlertReason::Merged);
        assert!(alerts[3].dedup_key.starts_with("merged:acme/web-app#94:"));
    }

    #[test]
    fn authored_no_reviewer_requested_pr_emits_no_alerts() {
        let now = ts("2026-03-18T14:30:00Z");
        let viewer = Viewer::new("jonas");
        let teams = vec![TeamRule {
            key: "WEB".to_owned(),
            repos: vec!["acme/web-app".to_owned()],
            finish: FinishMode::Hold,
            agent: None,
        }];
        let cal = WorkingCalendar::default_in(TimeZone::UTC);

        let own_no_reviewer = sample_pr(
            "acme/web-app#101",
            "WEB-401 New PR without reviewer",
            "jonas",
            PrLifecycleState::Open,
            now,
        );
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &teams,
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: 8 * 3_600,
            now,
        };
        let board = classify_board(std::slice::from_ref(&own_no_reviewer), &[], &ctx);
        assert_eq!(board.items.len(), 1);
        assert_eq!(board.items[0].group, AttentionGroup::NeedsYou);
        assert_eq!(
            board.items[0].reason,
            crate::board::AttentionReason::NoReviewerRequested
        );

        let alerts = extract_active_alerts(&board, &[own_no_reviewer], &[], &viewer, now);
        assert!(alerts.is_empty(), "expected no alerts, got {alerts:?}");
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn person_needed_covers_question_permission_signin_and_unexpected_stop() {
        let now = ts("2026-03-18T14:30:00Z");
        let viewer = Viewer::new("jonas");
        let cal = WorkingCalendar::default_in(TimeZone::UTC);

        let pr_question = sample_pr(
            "acme/api#121",
            "API-408 Export",
            "jonas",
            PrLifecycleState::Open,
            now,
        );
        let pr_permission = sample_pr(
            "acme/api#122",
            "API-409 Auth",
            "jonas",
            PrLifecycleState::Open,
            now,
        );
        let pr_signin = sample_pr(
            "acme/api#123",
            "API-410 Billing",
            "jonas",
            PrLifecycleState::Open,
            now,
        );
        let pr_stopped = sample_pr(
            "acme/api#124",
            "API-411 Metrics",
            "jonas",
            PrLifecycleState::Open,
            now,
        );

        let mut s_q = sample_session("acme/api#121", "s-q", AgentProvider::Antigravity, now);
        s_q.open_question = Some(QuestionRecord {
            id: "q-1".to_owned(),
            revision: 2,
            session_id: "s-q".to_owned(),
            pr_key: key("acme/api#121"),
            state: QuestionState::Open,
            prompt: "Include archives?".to_owned(),
            context: None,
            options: vec![
                QuestionOption {
                    id: "opt-1".to_owned(),
                    label: "Leave them out".to_owned(),
                    explanation: None,
                    recommended: true,
                },
                QuestionOption {
                    id: "opt-2".to_owned(),
                    label: "Include them".to_owned(),
                    explanation: None,
                    recommended: false,
                },
            ],
            independent_work: None,
            answer: None,
            created_at: now,
        });

        let mut s_p = sample_session("acme/api#122", "s-p", AgentProvider::Claude, now);
        s_p.terminal_prompt = Some(TerminalPrompt::Permission);

        let mut s_s = sample_session("acme/api#123", "s-s", AgentProvider::Codex, now);
        s_s.terminal_prompt = Some(TerminalPrompt::SignIn);

        let mut s_x = sample_session("acme/api#124", "s-x", AgentProvider::Grok, now);
        s_x.watching = false;
        s_x.stopped = true;
        s_x.unexpectedly_stopped = true;
        s_x.heartbeat_at = Some(Timestamp::from_second(now.as_second() - 120).expect("ts"));

        // Unconfirmed stale session and intentionally stopped session MUST NOT emit alerts.
        let pr_unconfirmed = sample_pr(
            "acme/api#125",
            "API-412 Cache",
            "jonas",
            PrLifecycleState::Open,
            now,
        );
        let mut s_unconfirmed = sample_session("acme/api#125", "s-unc", AgentProvider::Claude, now);
        s_unconfirmed.watching = true;
        s_unconfirmed.heartbeat_at =
            Some(Timestamp::from_second(now.as_second() - 120).expect("ts"));

        let pr_intentional = sample_pr(
            "acme/api#126",
            "API-413 Cleanup",
            "jonas",
            PrLifecycleState::Open,
            now,
        );
        let mut s_intentional = sample_session("acme/api#126", "s-int", AgentProvider::Codex, now);
        s_intentional.watching = false;
        s_intentional.stopped = true;
        s_intentional.unexpectedly_stopped = false;

        let prs = vec![
            pr_question,
            pr_permission,
            pr_signin,
            pr_stopped,
            pr_unconfirmed,
            pr_intentional,
        ];
        let sessions = vec![s_q, s_p, s_s, s_x, s_unconfirmed, s_intentional];
        let ctx = BoardContext {
            viewer: &viewer,
            teams: &[],
            configured_repos: &[],
            maintainer_repos: &[],
            update_bots: &[],
            calendar: &cal,
            respond_within_secs: 8 * 3_600,
            now,
        };
        let board = classify_board(&prs, &sessions, &ctx);
        let alerts = extract_active_alerts(&board, &prs, &sessions, &viewer, now);

        let keys: BTreeSet<String> = alerts.into_iter().map(|a| a.dedup_key).collect();
        assert!(keys.contains("needed:acme/api#121:s-q:ask:q-1:2"));
        assert!(keys.contains("needed:acme/api#122:s-p:permission"));
        assert!(keys.contains("needed:acme/api#123:s-s:sign_in"));
        assert!(!keys.contains("needed:acme/api#125:s-unc:stopped"));
        assert!(!keys.contains("needed:acme/api#126:s-int:stopped"));
        assert!(keys.contains("needed:acme/api#124:s-x:stopped"));
    }

    #[test]
    fn quiet_hours_defer_and_emit_only_still_relevant_items_after_quiet_ends() {
        let tz = TimeZone::UTC;
        let cfg = AlertConfig {
            notify: true,
            sound: true,
            phone: false,
            quiet: Some(QuietWindow::parse("18:00-08:30").expect("quiet")),
        };

        let ev_hold = AlertEvent::person_needed(
            key("acme/web-app#95"),
            "WEB-311 Mark months held",
            "Claude asks to merge",
            "sess-1",
            AgentProvider::Claude,
            PersonNeededKind::Hold {
                hold_id: "h-1".to_owned(),
                revision: 1,
                action_kind: HoldActionKind::Merge,
            },
            ts("2026-03-18T20:00:00Z"),
        );
        let ev_new = AlertEvent::new_pr(
            key("acme/api#121"),
            "API-408 Export history",
            "Review requested",
            ts("2026-03-18T21:00:00Z"),
        );

        let alerted = BTreeSet::new();
        // During quiet hours (22:00 UTC): both defer silently.
        let during = evaluate_alerts(
            &[ev_hold.clone(), ev_new],
            &alerted,
            &[],
            &cfg,
            false,
            ts("2026-03-18T22:00:00Z"),
            &tz,
        );
        assert!(during.quiet_active);
        assert!(during.emit.is_none());
        assert_eq!(during.mark_seen_keys, Vec::<String>::new());
        assert_eq!(during.deferred_events.len(), 2);

        // Next morning at 08:30 UTC (quiet ended): ev_new resolved overnight, only ev_hold remains.
        let after = evaluate_alerts(
            std::slice::from_ref(&ev_hold),
            &alerted,
            &during.deferred_events,
            &cfg,
            false,
            ts("2026-03-19T08:30:00Z"),
            &tz,
        );
        assert!(!after.quiet_active);
        assert_eq!(after.deferred_events, Vec::<AlertEvent>::new());
        let emitted = after.emit.expect("post-quiet summary emitted");
        assert!(emitted.from_quiet_summary);
        assert_eq!(emitted.count, 1);
        assert_eq!(emitted.reason, AlertReason::PersonNeeded);
        assert_eq!(emitted.pr_keys, vec![key("acme/web-app#95")]);
        assert_eq!(after.mark_seen_keys, vec![ev_hold.dedup_key]);
    }

    #[test]
    fn focus_and_notify_false_suppress_without_emitting() {
        let tz = TimeZone::UTC;
        let cfg = AlertConfig::default();
        let ev = AlertEvent::new_pr(
            key("acme/api#121"),
            "API-408 Export history",
            "Review requested",
            ts("2026-03-18T14:00:00Z"),
        );
        let alerted = BTreeSet::new();

        // Focused suppresses emit and marks key seen.
        let focused_eval = evaluate_alerts(
            std::slice::from_ref(&ev),
            &alerted,
            &[],
            &cfg,
            true,
            ts("2026-03-18T14:00:00Z"),
            &tz,
        );
        assert!(focused_eval.emit.is_none());
        assert_eq!(focused_eval.mark_seen_keys, vec![ev.dedup_key.clone()]);

        // Unfocusing afterwards with key marked alerted does NOT retroactively fire.
        let seen: BTreeSet<String> = focused_eval.mark_seen_keys.into_iter().collect();
        let unfocused_eval = evaluate_alerts(
            std::slice::from_ref(&ev),
            &seen,
            &[],
            &cfg,
            false,
            ts("2026-03-18T14:05:00Z"),
            &tz,
        );
        assert!(unfocused_eval.emit.is_none());

        // notify = false suppresses emission even when unfocused.
        let muted = AlertConfig {
            notify: false,
            ..AlertConfig::default()
        };
        let muted_eval = evaluate_alerts(
            &[ev],
            &alerted,
            &[],
            &muted,
            false,
            ts("2026-03-18T14:05:00Z"),
            &tz,
        );
        assert!(muted_eval.emit.is_none());
    }

    #[test]
    fn coalescing_prioritizes_person_needed_over_new_over_merged_and_sanitizes() {
        let now = ts("2026-03-18T14:30:00Z");
        let ev_merged = AlertEvent::merged(
            key("acme/web-app#94"),
            "\x1b[31mWEB-307\x1b[0m Save filters",
            "Merged",
            Some(now),
            "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10",
            now,
        );
        let ev_new = AlertEvent::new_pr(
            key("acme/api#121"),
            "API-408 \u{202E}Spoofed",
            "Review requested",
            now,
        );
        let ev_needed = AlertEvent::person_needed(
            key("acme/web-app#95"),
            "WEB-311 Hold",
            "Claude asks to merge\x1b]0;bad\x07",
            "sess-1",
            AgentProvider::Claude,
            PersonNeededKind::Stopped,
            now,
        );

        let coalesced = coalesce_alerts(&[ev_merged, ev_new, ev_needed], false).expect("coalesced");
        assert_eq!(coalesced.reason, AlertReason::PersonNeeded);
        assert_eq!(coalesced.count, 3);
        assert_eq!(
            coalesced.pr_keys,
            vec![
                key("acme/web-app#95"),
                key("acme/api#121"),
                key("acme/web-app#94"),
            ]
        );
        assert!(!coalesced.title.contains('\x1b'));
        assert!(!coalesced.message.contains('\x1b'));
        assert!(!coalesced.message.contains('\u{202E}'));
    }

    #[test]
    fn tab_title_exact_formatting() {
        assert_eq!(format_tab_title(0, true), "🤺 Riposte");
        assert_eq!(format_tab_title(1, true), "🤺 (1) Riposte");
        assert_eq!(format_tab_title(12, true), "🤺 (12) Riposte");
        assert_eq!(format_tab_title(0, false), "Riposte");
        assert_eq!(format_tab_title(1, false), "(1) Riposte");
        assert_eq!(format_tab_title(12, false), "(12) Riposte");
    }

    #[test]
    fn desktop_notification_formats_friendly_sanitized_single_pr_payloads() {
        let now = ts("2026-03-18T14:30:00Z");
        let hold_ev = AlertEvent::person_needed(
            key("acme/api#118"),
            "API-402 Retry \x1b[31mwebhook\x1b[0m\u{202E} backoff",
            "Claude asks to approve",
            "sess-1",
            AgentProvider::Claude,
            PersonNeededKind::Hold {
                hold_id: "hold-1".to_owned(),
                revision: 1,
                action_kind: HoldActionKind::Approve,
            },
            now,
        );
        let coalesced = coalesce_alerts(&[hold_ev], false).expect("single alert");
        let notif = format_desktop_notification(&coalesced);
        assert_eq!(notif.tag, "pr:acme/api#118");
        assert_eq!(notif.title, "Claude asks to approve");
        assert!(!notif.title.starts_with("Riposte"));
        assert_eq!(notif.body, "api#118 · API-402 Retry webhook backoff");
        assert!(!notif.body.contains('\x1b'));
        assert!(!notif.body.contains('\u{202E}'));
        assert_eq!(notif.pr_key, Some(key("acme/api#118")));
        assert_eq!(
            notif.actions.iter().map(|a| a.kind).collect::<Vec<_>>(),
            vec![
                DesktopNotificationActionKind::OpenInRiposte,
                DesktopNotificationActionKind::OpenOnGitHub,
            ]
        );
        assert_eq!(
            parse_desktop_notification_tag(&notif.tag),
            Some(DesktopNotificationTarget::PullRequest(key("acme/api#118")))
        );

        let ask_ev = AlertEvent::person_needed(
            key("acme/web-app#95"),
            "WEB-311 Mark months held",
            "Codex asks",
            "sess-2",
            AgentProvider::Codex,
            PersonNeededKind::Question {
                question_id: "q-1".to_owned(),
                revision: 2,
            },
            now,
        );
        let ask_notif = format_desktop_notification(
            &coalesce_alerts(std::slice::from_ref(&ask_ev), false).expect("ask"),
        );
        assert_eq!(ask_notif.title, "Codex needs your input");
        assert_eq!(ask_notif.body, "web-app#95 · WEB-311 Mark months held");

        let new_ev = AlertEvent::new_pr(
            key("acme/design-kit#42"),
            "KIT-12 Focus ring contrast",
            "Needs your review",
            now,
        );
        let new_notif = format_desktop_notification(
            &coalesce_alerts(std::slice::from_ref(&new_ev), false).expect("new"),
        );
        assert_eq!(new_notif.title, "New pull request");
        assert_eq!(new_notif.body, "design-kit#42 · KIT-12 Focus ring contrast");

        let merged_ev = AlertEvent::merged(
            key("acme/api#110"),
            "API-390 Add idempotency key",
            "Merged",
            Some(now),
            "abc",
            now,
        );
        let merged_notif = format_desktop_notification(
            &coalesce_alerts(std::slice::from_ref(&merged_ev), false).expect("merged"),
        );
        assert_eq!(merged_notif.title, "Pull request merged");
        assert_eq!(merged_notif.body, "api#110 · API-390 Add idempotency key");
    }

    #[test]
    fn desktop_notification_summary_and_strict_tag_and_action_parsing() {
        let now = ts("2026-03-18T14:30:00Z");
        let ask_ev = AlertEvent::person_needed(
            key("acme/web-app#95"),
            "WEB-311 Mark months held",
            "Codex asks",
            "sess-2",
            AgentProvider::Codex,
            PersonNeededKind::Question {
                question_id: "q-1".to_owned(),
                revision: 2,
            },
            now,
        );
        let new_ev = AlertEvent::new_pr(
            key("acme/design-kit#42"),
            "KIT-12 Focus ring contrast",
            "Needs your review",
            now,
        );
        let merged_ev = AlertEvent::merged(
            key("acme/api#110"),
            "API-390 Add idempotency key",
            "Merged",
            Some(now),
            "abc",
            now,
        );
        // Multi-PR coalesced quiet summary uses summary:riposte tag and Open Riposte action only.
        let summary_coalesced = coalesce_alerts(&[ask_ev, new_ev, merged_ev], true).expect("multi");
        let summary = format_desktop_notification(&summary_coalesced);
        assert_eq!(summary.tag, DESKTOP_SUMMARY_NOTIFICATION_TAG);
        assert_eq!(summary.title, "3 PRs waiting after quiet hours");
        assert!(summary.body.contains("web-app#95 (Codex needs your input)"));
        assert!(summary.body.contains("design-kit#42 (new)"));
        assert!(summary.body.contains("api#110 (merged)"));
        assert_eq!(summary.pr_key, None);
        assert_eq!(summary.actions.len(), 1);
        assert_eq!(
            summary.actions[0].kind,
            DesktopNotificationActionKind::OpenInRiposte
        );
        assert_eq!(
            parse_desktop_notification_tag(&summary.tag),
            Some(DesktopNotificationTarget::Summary)
        );
        assert_eq!(parse_desktop_notification_tag("pr:invalid"), None);
        assert_eq!(parse_desktop_notification_tag("unknown:tag"), None);
        assert_eq!(DesktopNotificationActionKind::from_id("approve"), None);
        assert_eq!(DesktopNotificationActionKind::from_id("merge"), None);
        assert_eq!(
            DesktopNotificationActionKind::from_id("open"),
            Some(DesktopNotificationActionKind::OpenInRiposte)
        );
        assert_eq!(
            DesktopNotificationActionKind::from_id("github"),
            Some(DesktopNotificationActionKind::OpenOnGitHub)
        );
        assert_eq!(parse_desktop_notification_tag("pr:acme/api#0"), None);
        assert_eq!(parse_desktop_notification_tag("pr:acme/api#01"), None);
        assert_eq!(parse_desktop_notification_tag("pr:acme/../api#1"), None);
        assert_eq!(parse_desktop_notification_tag("pr:acme/api#1\n"), None);
    }

    #[test]
    fn desktop_notification_handles_all_person_needed_kinds() {
        let now = ts("2026-03-18T14:30:00Z");
        let cases = [
            (
                PersonNeededKind::Hold {
                    hold_id: "h-m".to_owned(),
                    revision: 1,
                    action_kind: HoldActionKind::Merge,
                },
                "Claude asks to merge",
            ),
            (
                PersonNeededKind::Hold {
                    hold_id: "h-am".to_owned(),
                    revision: 1,
                    action_kind: HoldActionKind::ApproveAndMerge,
                },
                "Claude asks to approve and merge",
            ),
            (PersonNeededKind::Permission, "Claude needs permission"),
            (PersonNeededKind::SignIn, "Claude needs sign-in"),
            (PersonNeededKind::Stopped, "Claude stopped"),
        ];
        for (kind, expected_title) in cases {
            let ev = AlertEvent::person_needed(
                key("acme/api#118"),
                "API-402",
                "summary",
                "sess-1",
                AgentProvider::Claude,
                kind,
                now,
            );
            let notif = format_desktop_notification(&coalesce_alerts(&[ev], false).expect("one"));
            assert_eq!(notif.title, expected_title);
        }
    }

    #[test]
    fn desktop_notification_dedupes_pr_counts_pluralizes_and_truncates() {
        let now = ts("2026-03-18T14:30:00Z");

        // 2 unique PRs producing 3 events must say "2 PRs" (not "3 PRs").
        let api_needed = AlertEvent::person_needed(
            key("acme/api#118"),
            "API-402",
            "Claude asks to approve",
            "sess-1",
            AgentProvider::Claude,
            PersonNeededKind::Stopped,
            now,
        );
        let api_new = AlertEvent::new_pr(key("acme/api#118"), "API-402", "Needs review", now);
        let web_new = AlertEvent::new_pr(key("acme/web-app#95"), "WEB-311", "Needs review", now);
        let two_pr_alert = coalesce_alerts(&[api_needed, api_new, web_new], false).expect("two");
        assert_eq!(two_pr_alert.count, 3);
        assert_eq!(two_pr_alert.pr_keys.len(), 2);
        let two_pr_notif = format_desktop_notification(&two_pr_alert);
        assert_eq!(two_pr_notif.title, "2 PRs need your attention");

        // >3 PRs with verbose summaries preserve "+1 more" thanks to per-clause bounding.
        let mut verbose =
            AlertEvent::new_pr(key("acme/api#1"), "T1", &"very long ".repeat(25), now);
        verbose.reason = AlertReason::PersonNeeded;
        verbose.needed_kind = None;
        let four = coalesce_alerts(
            &[
                verbose,
                AlertEvent::new_pr(key("acme/api#2"), "T2", "New", now),
                AlertEvent::new_pr(key("acme/api#3"), "T3", "New", now),
                AlertEvent::new_pr(key("acme/api#4"), "T4", "New", now),
            ],
            false,
        )
        .expect("four");
        let four_notif = format_desktop_notification(&four);
        assert_eq!(four_notif.title, "4 PRs need your attention");
        assert!(
            four_notif.body.ends_with("+1 more"),
            "body: {}",
            four_notif.body
        );

        // Singular / zero summary fallback titles avoid broken pluralization ("1 PRs").
        let empty_events_single = CoalescedAlert {
            reason: AlertReason::New,
            title: String::new(),
            message: "acme/api#1".to_owned(),
            count: 1,
            pr_keys: vec![key("acme/api#1")],
            events: Vec::new(),
            dedup_keys: Vec::new(),
            from_quiet_summary: false,
            claim_id: None,
        };
        assert_eq!(
            format_desktop_notification(&empty_events_single).title,
            "1 new pull request"
        );
        let zero_events = CoalescedAlert {
            count: 0,
            pr_keys: Vec::new(),
            ..empty_events_single
        };
        assert_eq!(
            format_desktop_notification(&zero_events).title,
            "New pull requests"
        );

        // Long CJK + emoji title truncates safely within width budget.
        let long_cjk = AlertEvent::new_pr(
            key("acme/web-app#99"),
            &"日本語のテスト🚀".repeat(30),
            "New",
            now,
        );
        let long_notif =
            format_desktop_notification(&coalesce_alerts(&[long_cjk], false).expect("cjk"));
        assert!(
            crate::clean::display_width(&long_notif.body) <= MAX_DESKTOP_NOTIFICATION_BODY_WIDTH
        );
    }

    #[test]
    fn agent_desktop_notification_tags_round_trip_and_stay_read_only() {
        let pr = key("acme/api#378");
        let notif = format_agent_desktop_notification(
            &pr,
            "Claude\x1b[31m",
            "Checks passed\u{202E} and ready to merge.",
        );
        assert_eq!(notif.tag, "agent:acme/api#378");
        assert_eq!(
            parse_desktop_notification_tag(&notif.tag),
            Some(DesktopNotificationTarget::AgentSession(pr.clone()))
        );
        assert_eq!(notif.title, "Claude \u{00B7} api#378");
        assert_eq!(notif.body, "Checks passed and ready to merge.");
        assert_eq!(notif.pr_key, Some(pr));
        assert_eq!(notif.actions.len(), 2);
        assert_eq!(
            notif.actions[0].kind,
            DesktopNotificationActionKind::OpenInRiposte
        );
        assert_eq!(
            notif.actions[1].kind,
            DesktopNotificationActionKind::OpenOnGitHub
        );
        assert_eq!(parse_desktop_notification_tag("agent:not-a-pr"), None);
        assert_eq!(parse_desktop_notification_tag("agent:acme/api#0"), None);
    }

    proptest! {
        #[test]
        fn tab_title_never_contains_control_or_escape_bytes(count in 0usize..10_000, emoji in any::<bool>()) {
            let title = format_tab_title(count, emoji);
            prop_assert!(!title.chars().any(char::is_control));
            prop_assert!(title.ends_with("Riposte"));
            if count == 0 {
                prop_assert!(!title.contains('('));
            } else {
                let expected_badge = format!("({count})");
                prop_assert!(title.contains(&expected_badge));
            }
            if emoji {
                prop_assert!(title.starts_with("🤺 "));
            } else {
                prop_assert!(!title.contains('🤺'));
            }
        }

        #[test]
        fn quiet_window_partition_covers_complement_exactly(
            sh in 0u8..24,
            sm in 0u8..60,
            eh in 0u8..24,
            em in 0u8..60,
            h in 0u8..24,
            m in 0u8..60,
        ) {
            prop_assume!((sh, sm) != (eh, em));
            let forward = QuietWindow::new(sh, sm, eh, em).expect("valid");
            let reverse = QuietWindow::new(eh, em, sh, sm).expect("valid");
            // Every minute in a 24h day belongs to exactly one of [start, end) or [end, start).
            prop_assert_ne!(forward.contains_time(h, m), reverse.contains_time(h, m));
        }

        #[test]
        fn coalesced_alert_strips_hostile_escape_and_bidi_text(
            hostile_title in ".*",
            hostile_summary in ".*",
        ) {
            let ev = AlertEvent::new_pr(
                PrKey::parse("acme/web-app#95").expect("key"),
                &hostile_title,
                &hostile_summary,
                Timestamp::UNIX_EPOCH,
            );
            let coalesced = coalesce_alerts(&[ev], false).expect("one event");
            prop_assert!(!coalesced.title.chars().any(|c| c.is_control() || crate::clean::is_bidi_control(c)));
            prop_assert!(!coalesced.message.chars().any(|c| c.is_control() || crate::clean::is_bidi_control(c)));
            let desktop = format_desktop_notification(&coalesced);
            prop_assert!(!desktop.title.chars().any(|c| c.is_control() || crate::clean::is_bidi_control(c)));
            prop_assert!(!desktop.body.chars().any(|c| c.is_control() || crate::clean::is_bidi_control(c)));
            prop_assert!(crate::clean::display_width(&desktop.title) <= MAX_DESKTOP_NOTIFICATION_TITLE_WIDTH);
            prop_assert!(crate::clean::display_width(&desktop.body) <= MAX_DESKTOP_NOTIFICATION_BODY_WIDTH);
        }
    }
}
