//! Working-hours calendar, ISO 8601 week math, compact duration formatting, sparklines,
//! last-working-day report reminders, and pure eight-week personal flow metrics.
//!
//! All functions accept explicit timestamps and timezones; this module performs zero wall-clock
//! reads or filesystem I/O.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use jiff::civil::{Date, ISOWeekDate, Time, Weekday as JiffWeekday};
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use thiserror::Error;

use crate::agent::AgentProvider;
use crate::board::{TeamRule, assign_team};
use crate::clean::clean_single_line;
use crate::pull::{
    Blocker, PrEvent, PrEventKind, PrKey, PrLifecycleState, PullRequest, ReviewRequest,
    ReviewTarget, ReviewVerdict, blockers, first_human_review_at,
};

/// Default stuck-PR threshold in working days (`2` working days of elapsed working hours).
pub const DEFAULT_STUCK_WORKING_DAYS: u32 = 2;

/// Minimum sample size required in the selected week before emitting a trend word (`3`).
pub const TREND_MIN_SAMPLES: usize = 3;

/// Minimum percentage change (`20%`) from recent baseline before emitting `"faster"` or `"slower"`.
pub const TREND_MIN_CHANGE_PERCENT: u64 = 20;

/// Lead time before daily working-hours end when the last-working-day report reminder fires (`3h`).
pub const REPORT_REMINDER_LEAD_MINUTES: u16 = 180;

/// Day of the week matching `[me].work_days` configuration entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Weekday {
    /// Monday (`"mon"`).
    Mon,
    /// Tuesday (`"tue"`).
    Tue,
    /// Wednesday (`"wed"`).
    Wed,
    /// Thursday (`"thu"`).
    Thu,
    /// Friday (`"fri"`).
    Fri,
    /// Saturday (`"sat"`).
    Sat,
    /// Sunday (`"sun"`).
    Sun,
}

impl Weekday {
    /// Standard Monday through Friday working week.
    pub const MON_TO_FRI: [Self; 5] = [Self::Mon, Self::Tue, Self::Wed, Self::Thu, Self::Fri];

    const fn from_jiff(day: JiffWeekday) -> Self {
        match day {
            JiffWeekday::Monday => Self::Mon,
            JiffWeekday::Tuesday => Self::Tue,
            JiffWeekday::Wednesday => Self::Wed,
            JiffWeekday::Thursday => Self::Thu,
            JiffWeekday::Friday => Self::Fri,
            JiffWeekday::Saturday => Self::Sat,
            JiffWeekday::Sunday => Self::Sun,
        }
    }
}

/// Validation error for [`WorkHours`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WorkHoursError {
    /// Hour or minute component out of 24-hour clock bounds.
    #[error("invalid 24-hour clock time {hour:02}:{minute:02}")]
    InvalidClockTime {
        /// Hour value.
        hour: u8,
        /// Minute value.
        minute: u8,
    },
    /// End time was not strictly after start time within one calendar day.
    #[error(
        "working hours end ({end_hour:02}:{end_minute:02}) must be after start ({start_hour:02}:{start_minute:02})"
    )]
    EndNotAfterStart {
        /// Start hour.
        start_hour: u8,
        /// Start minute.
        start_minute: u8,
        /// End hour.
        end_hour: u8,
        /// End minute.
        end_minute: u8,
    },
}

/// Daily local working-hours range within one calendar day (for example, `09:00-17:00`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct WorkHours {
    start_hour: u8,
    start_minute: u8,
    end_hour: u8,
    end_minute: u8,
}

impl<'de> Deserialize<'de> for WorkHours {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RawWorkHours {
            start_hour: u8,
            start_minute: u8,
            end_hour: u8,
            end_minute: u8,
        }

        let raw = RawWorkHours::deserialize(deserializer)?;
        Self::new(
            raw.start_hour,
            raw.start_minute,
            raw.end_hour,
            raw.end_minute,
        )
        .map_err(de::Error::custom)
    }
}

impl WorkHours {
    /// Constructs a validated single-day working-hours window.
    ///
    /// # Errors
    /// Returns [`WorkHoursError`] if any clock component is out of range (`hour <= 23`,
    /// `minute <= 59`) or if the end time is not strictly after the start time.
    pub const fn new(
        start_hour: u8,
        start_minute: u8,
        end_hour: u8,
        end_minute: u8,
    ) -> Result<Self, WorkHoursError> {
        if start_hour > 23 || start_minute > 59 {
            return Err(WorkHoursError::InvalidClockTime {
                hour: start_hour,
                minute: start_minute,
            });
        }
        if end_hour > 23 || end_minute > 59 {
            return Err(WorkHoursError::InvalidClockTime {
                hour: end_hour,
                minute: end_minute,
            });
        }
        let start_total = (start_hour as u16) * 60 + (start_minute as u16);
        let end_total = (end_hour as u16) * 60 + (end_minute as u16);
        if end_total <= start_total {
            return Err(WorkHoursError::EndNotAfterStart {
                start_hour,
                start_minute,
                end_hour,
                end_minute,
            });
        }
        Ok(Self {
            start_hour,
            start_minute,
            end_hour,
            end_minute,
        })
    }

    /// Default `09:00-17:00` working window.
    pub const fn default_window() -> Self {
        Self {
            start_hour: 9,
            start_minute: 0,
            end_hour: 17,
            end_minute: 0,
        }
    }

    /// Start hour (`0..=23`).
    pub const fn start_hour(self) -> u8 {
        self.start_hour
    }

    /// Start minute (`0..=59`).
    pub const fn start_minute(self) -> u8 {
        self.start_minute
    }

    /// End hour (`0..=23`).
    pub const fn end_hour(self) -> u8 {
        self.end_hour
    }

    /// End minute (`0..=59`).
    pub const fn end_minute(self) -> u8 {
        self.end_minute
    }

    /// Nominal length of one configured working day in seconds (ignoring DST adjustments).
    pub const fn duration_secs(self) -> u64 {
        let start_mins = (self.start_hour as u64) * 60 + (self.start_minute as u64);
        let end_mins = (self.end_hour as u64) * 60 + (self.end_minute as u64);
        end_mins.saturating_sub(start_mins) * 60
    }
}

impl Default for WorkHours {
    fn default() -> Self {
        Self::default_window()
    }
}

impl fmt::Display for WorkHours {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02}:{:02}-{:02}:{:02}",
            self.start_hour, self.start_minute, self.end_hour, self.end_minute
        )
    }
}

/// Serializable personal working schedule (`[me]` settings without OS timezone handle).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkingSchedule {
    /// Active working weekdays.
    pub work_days: Vec<Weekday>,
    /// Daily working-hours window.
    pub work_hours: WorkHours,
    /// Local ISO dates (`YYYY-MM-DD`) excluded from working-time calculations.
    pub days_off: Vec<Date>,
}

impl Default for WorkingSchedule {
    fn default() -> Self {
        Self {
            work_days: Weekday::MON_TO_FRI.to_vec(),
            work_hours: WorkHours::default_window(),
            days_off: Vec::new(),
        }
    }
}

/// DST-safe working-hours calendar combining a [`WorkingSchedule`] with an explicit [`TimeZone`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingCalendar {
    schedule: WorkingSchedule,
    time_zone: TimeZone,
}

impl WorkingCalendar {
    /// Creates a working-hours calendar in an explicit timezone.
    pub const fn new(schedule: WorkingSchedule, time_zone: TimeZone) -> Self {
        Self {
            schedule,
            time_zone,
        }
    }

    /// Creates a default Mon–Fri `09:00-17:00` calendar in an explicit timezone.
    pub fn default_in(time_zone: TimeZone) -> Self {
        Self::new(WorkingSchedule::default(), time_zone)
    }

    /// Underlying working schedule.
    pub const fn schedule(&self) -> &WorkingSchedule {
        &self.schedule
    }

    /// Explicit local timezone used for calendar day and DST boundaries.
    pub const fn time_zone(&self) -> &TimeZone {
        &self.time_zone
    }

    /// Returns `true` when `date` is a configured working weekday and not listed in `days_off`.
    pub fn is_working_day(&self, date: Date) -> bool {
        let day = Weekday::from_jiff(date.weekday());
        self.schedule.work_days.contains(&day) && !self.schedule.days_off.contains(&date)
    }

    /// Computes elapsed working seconds between `start` and `end`, respecting `work_days`,
    /// `work_hours`, `days_off`, and DST transitions in `self.time_zone`.
    ///
    /// Returns `0` if `end <= start`.
    pub fn working_seconds_between(&self, start: Timestamp, end: Timestamp) -> u64 {
        if end <= start {
            return 0;
        }

        let start_date = self.time_zone.to_datetime(start).date();
        let end_date = self.time_zone.to_datetime(end).date();
        let hours = self.schedule.work_hours;

        let mut total_secs = 0u64;
        let mut current = Some(start_date);

        while let Some(date) = current {
            if date > end_date {
                break;
            }
            if self.is_working_day(date) {
                let day_start = resolve_local_timestamp(
                    &self.time_zone,
                    date,
                    hours.start_hour(),
                    hours.start_minute(),
                );
                let day_end = resolve_local_timestamp(
                    &self.time_zone,
                    date,
                    hours.end_hour(),
                    hours.end_minute(),
                );
                if let (Some(ws), Some(we)) = (day_start, day_end) {
                    let clipped_start = ws.max(start);
                    let clipped_end = we.min(end);
                    if clipped_end > clipped_start {
                        let delta = clipped_end
                            .as_second()
                            .saturating_sub(clipped_start.as_second());
                        if let Ok(secs) = u64::try_from(delta) {
                            total_secs = total_secs.saturating_add(secs);
                        }
                    }
                }
            }
            current = date.tomorrow().ok();
        }

        total_secs
    }

    /// Sums working seconds across disjoint `(start, end)` active intervals, optionally clamped to
    /// `[clamp_start, clamp_end]`.
    pub fn working_seconds_in_intervals(
        &self,
        intervals: &[(Timestamp, Timestamp)],
        clamp_start: Option<Timestamp>,
        clamp_end: Option<Timestamp>,
    ) -> u64 {
        let mut total = 0u64;
        for &(start, end) in intervals {
            let cs = clamp_start.map_or(start, |c| start.max(c));
            let ce = clamp_end.map_or(end, |c| end.min(c));
            if ce > cs {
                total = total.saturating_add(self.working_seconds_between(cs, ce));
            }
        }
        total
    }

    /// Returns `true` if `instant` falls on the same local calendar date as `now`.
    pub fn is_same_local_day(&self, instant: Timestamp, now: Timestamp) -> bool {
        self.time_zone.to_datetime(instant).date() == self.time_zone.to_datetime(now).date()
    }

    /// Formats `instant` as a 24-hour local `HH:MM` clock string.
    pub fn format_local_hhmm(&self, instant: Timestamp) -> String {
        let dt = self.time_zone.to_datetime(instant);
        format!("{:02}:{:02}", dt.hour(), dt.minute())
    }
}

fn resolve_local_timestamp(tz: &TimeZone, date: Date, hour: u8, minute: u8) -> Option<Timestamp> {
    let time = Time::new(i8::try_from(hour).ok()?, i8::try_from(minute).ok()?, 0, 0).ok()?;
    let dt = date.to_datetime(time);
    tz.to_ambiguous_timestamp(dt).compatible().ok()
}

// ---------------------------------------------------------------------------
// ISO 8601 week arithmetic & date-range formatting
// ---------------------------------------------------------------------------

/// Validation error for [`IsoWeek`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IsoWeekError {
    /// Input string did not match `YYYY-WNN` or referenced a week absent from that ISO year.
    #[error("invalid ISO week {0:?}; expected YYYY-WNN (for example 2026-W51)")]
    InvalidFormat(String),
    /// `(year, week)` is not a valid ISO 8601 week-date (for example week 53 in a 52-week year).
    #[error("ISO week {year:04}-W{week:02} does not exist in the ISO calendar")]
    OutOfRange {
        /// ISO week-numbering year.
        year: i16,
        /// ISO week number.
        week: u8,
    },
}

/// Validated ISO 8601 week identifier (`YYYY-WNN`), accurately supporting 52- and 53-week years
/// such as `2026-W53`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IsoWeek {
    year: i16,
    week: u8,
}

impl IsoWeek {
    /// Constructs a validated ISO 8601 week.
    ///
    /// # Errors
    /// Returns [`IsoWeekError::OutOfRange`] when `year` is outside `1..=9999`, `week` is outside
    /// `1..=53`, or `week == 53` in a 52-week ISO year.
    pub fn new(year: i16, week: u8) -> Result<Self, IsoWeekError> {
        if !(1..=9999).contains(&year) || !(1..=53).contains(&week) {
            return Err(IsoWeekError::OutOfRange { year, week });
        }
        let Ok(week_i8) = i8::try_from(week) else {
            return Err(IsoWeekError::OutOfRange { year, week });
        };
        if ISOWeekDate::new(year, week_i8, JiffWeekday::Monday).is_err() {
            return Err(IsoWeekError::OutOfRange { year, week });
        }
        Ok(Self { year, week })
    }

    /// Parses a strict `YYYY-WNN` ISO 8601 week string (for example `"2026-W51"` or `"2026-W53"`).
    ///
    /// # Errors
    /// Returns [`IsoWeekError`] if syntax or calendar validation fails.
    pub fn parse(input: &str) -> Result<Self, IsoWeekError> {
        let bytes = input.as_bytes();
        if bytes.len() != 8
            || bytes[4] != b'-'
            || bytes[5] != b'W'
            || !bytes[0..4].iter().all(u8::is_ascii_digit)
            || !bytes[6..8].iter().all(u8::is_ascii_digit)
        {
            return Err(IsoWeekError::InvalidFormat(clean_single_line(input)));
        }
        let year = input[0..4]
            .parse::<i16>()
            .map_err(|_| IsoWeekError::InvalidFormat(clean_single_line(input)))?;
        let week = input[6..8]
            .parse::<u8>()
            .map_err(|_| IsoWeekError::InvalidFormat(clean_single_line(input)))?;
        Self::new(year, week)
    }

    /// Derives the ISO week containing a civil calendar `date`.
    pub fn from_date(date: Date) -> Self {
        let iw = date.iso_week_date();
        let week = u8::try_from(iw.week()).unwrap_or(1);
        Self {
            year: iw.year(),
            week,
        }
    }

    /// Derives the local ISO week of `ts` inside `tz`.
    pub fn from_timestamp_in_tz(ts: Timestamp, tz: &TimeZone) -> Self {
        Self::from_date(tz.to_datetime(ts).date())
    }

    /// ISO week-numbering year (`1..=9999`).
    pub const fn year(self) -> i16 {
        self.year
    }

    /// ISO week number (`1..=53`).
    pub const fn week(self) -> u8 {
        self.week
    }

    /// Monday civil date of this ISO week.
    pub fn monday(self) -> Date {
        let week_i8 = i8::try_from(self.week).unwrap_or(1);
        ISOWeekDate::new(self.year, week_i8, JiffWeekday::Monday)
            .map_or_else(|_| Date::constant(2000, 1, 3), ISOWeekDate::date)
    }

    /// Sunday civil date of this ISO week.
    pub fn sunday(self) -> Date {
        let week_i8 = i8::try_from(self.week).unwrap_or(1);
        ISOWeekDate::new(self.year, week_i8, JiffWeekday::Sunday)
            .map_or_else(|_| Date::constant(2000, 1, 9), ISOWeekDate::date)
    }

    /// Shifts this ISO week by `delta_weeks` (positive = newer, negative = older), accurately
    /// traversing 52- and 53-week ISO years.
    pub fn shift(self, delta_weeks: i32) -> Option<Self> {
        let days = i64::from(delta_weeks).checked_mul(7)?;
        let span = Span::new().try_days(days).ok()?;
        let target = self.monday().checked_add(span).ok()?;
        let shifted = Self::from_date(target);
        (1..=9999).contains(&shifted.year).then_some(shifted)
    }

    /// Builds the ordered 8-week rolling window `[self - 7, self - 6, ..., self]` from oldest to
    /// newest.
    pub fn rolling_eight_weeks(self) -> [Self; 8] {
        [
            self.shift(-7).unwrap_or(self),
            self.shift(-6).unwrap_or(self),
            self.shift(-5).unwrap_or(self),
            self.shift(-4).unwrap_or(self),
            self.shift(-3).unwrap_or(self),
            self.shift(-2).unwrap_or(self),
            self.shift(-1).unwrap_or(self),
            self,
        ]
    }

    /// Formats the Monday–Sunday date range in wide form (`include_year == true`, e.g.
    /// `"14–20 Dec 2026"`, `"30 Nov–6 Dec 2026"`, `"28 Dec 2026–3 Jan 2027"`) or compact phone
    /// form (`include_year == false`, e.g. `"14–20 Dec"`, `"30 Nov–6 Dec"`, `"28 Dec–3 Jan"`).
    pub fn format_date_range(self, include_year: bool) -> String {
        const EN_DASH: char = '\u{2013}';
        let mon = self.monday();
        let sun = self.sunday();
        let mon_m = short_month_name(mon.month());
        let sun_m = short_month_name(sun.month());

        if include_year {
            if mon.year() == sun.year() && mon.month() == sun.month() {
                format!("{}{EN_DASH}{} {sun_m} {}", mon.day(), sun.day(), sun.year())
            } else if mon.year() == sun.year() {
                format!(
                    "{} {mon_m}{EN_DASH}{} {sun_m} {}",
                    mon.day(),
                    sun.day(),
                    sun.year()
                )
            } else {
                format!(
                    "{} {mon_m} {}{EN_DASH}{} {sun_m} {}",
                    mon.day(),
                    mon.year(),
                    sun.day(),
                    sun.year()
                )
            }
        } else if mon.month() == sun.month() {
            format!("{}{EN_DASH}{} {sun_m}", mon.day(), sun.day())
        } else {
            format!("{} {mon_m}{EN_DASH}{} {sun_m}", mon.day(), sun.day())
        }
    }

    /// Inclusive local Monday `00:00` timestamp of this week in `tz`.
    pub fn start_timestamp(self, tz: &TimeZone) -> Timestamp {
        resolve_local_timestamp(tz, self.monday(), 0, 0).unwrap_or(Timestamp::UNIX_EPOCH)
    }

    /// Exclusive local next-Monday `00:00` timestamp of this week in `tz`.
    pub fn end_timestamp(self, tz: &TimeZone) -> Timestamp {
        let next_mon = self.shift(1).map_or_else(|| self.sunday(), Self::monday);
        resolve_local_timestamp(tz, next_mon, 0, 0).unwrap_or(Timestamp::UNIX_EPOCH)
    }
}

const fn short_month_name(month: i8) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        _ => "Dec",
    }
}

impl fmt::Display for IsoWeek {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-W{:02}", self.year, self.week)
    }
}

impl FromStr for IsoWeek {
    type Err = IsoWeekError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for IsoWeek {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for IsoWeek {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(de::Error::custom)
    }
}

/// Convenience helper returning the rolling 8-week window ending at `selected` (oldest to newest).
pub fn rolling_eight_weeks(selected: IsoWeek) -> [IsoWeek; 8] {
    selected.rolling_eight_weeks()
}

/// Returns the anchored 8-week chart window `(weeks, selected_index)` for interactive Week bar
/// charts.
///
/// While `selected` lies within the latest eight weeks ending at `current`
/// (`current.rolling_eight_weeks()`), the window stays anchored to those eight weeks and only
/// `selected_index` moves. Once `selected` moves older than that window, the window shifts left
/// one week at a time with `selected` at index `0` (`[selected, ..., selected + 7]`).
pub fn anchored_chart_window(selected: IsoWeek, current: IsoWeek) -> ([IsoWeek; 8], usize) {
    let latest = current.rolling_eight_weeks();
    if let Some(idx) = latest.iter().position(|w| *w == selected) {
        return (latest, idx);
    }
    if selected < latest[0] {
        let mut weeks = [selected; 8];
        for (i, slot) in weeks.iter_mut().enumerate() {
            if let Ok(offset) = i32::try_from(i)
                && let Some(wk) = selected.shift(offset)
            {
                *slot = wk;
            }
        }
        return (weeks, 0);
    }
    (selected.rolling_eight_weeks(), 7)
}

/// Anchored 8-week chart window for interactive desktop bar charts.
///
/// Keeps all eight bars fixed on the latest eight weeks while browsing recent history so moving
/// to the previous week moves only the highlight bar instead of dropping the current week's bar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeekChartWindow {
    /// Ordered 8 ISO weeks shown by the chart bars, oldest to newest.
    pub weeks: [IsoWeek; 8],
    /// Index (`0..8`) of `selected_week` inside `weeks`.
    pub selected_index: usize,
    /// Merged PR counts for each week in `weeks`.
    pub merged: [Option<u64>; 8],
    /// Median ready-to-merged working seconds for each week in `weeks`.
    pub ready_to_merged: [Option<u64>; 8],
    /// Median first-human-review working seconds for each week in `weeks`.
    pub first_human_review: [Option<u64>; 8],
    /// Median review rounds (in tenths) for each week in `weeks`.
    pub rounds: [Option<u64>; 8],
    /// Reviews given counts for each week in `weeks`.
    pub reviews_given: [Option<u64>; 8],
    /// Median direct review-request response working seconds for each week in `weeks`.
    pub review_response: [Option<u64>; 8],
}

// ---------------------------------------------------------------------------
// Active ready-and-open intervals, rounds, sparklines, trends, and reminder
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LifecycleTransition {
    Ready,
    Draft,
    Closed,
    Reopened,
    Merged,
}

impl LifecycleTransition {
    const fn tie_order(self) -> u8 {
        match self {
            Self::Reopened => 0,
            Self::Ready => 1,
            Self::Draft => 2,
            Self::Closed => 3,
            Self::Merged => 4,
        }
    }
}

/// Computes the disjoint sorted `(start, end)` intervals up to `end_bound` during which `pr` was
/// both open AND ready for review (strictly excluding draft and closed periods).
pub fn active_ready_intervals(
    pr: &PullRequest,
    end_bound: Timestamp,
) -> Vec<(Timestamp, Timestamp)> {
    if end_bound <= pr.created_at {
        return Vec::new();
    }

    let mut transitions: Vec<(Timestamp, usize, LifecycleTransition)> = Vec::new();
    let mut has_draft_transition = false;
    let mut has_merged_event = false;
    let mut has_closed_event = false;

    for (idx, ev) in pr.timeline.iter().enumerate() {
        let kind = match ev.kind {
            PrEventKind::MarkedReadyForReview => {
                has_draft_transition = true;
                Some(LifecycleTransition::Ready)
            }
            PrEventKind::ConvertedToDraft => {
                has_draft_transition = true;
                Some(LifecycleTransition::Draft)
            }
            PrEventKind::Closed => {
                has_closed_event = true;
                Some(LifecycleTransition::Closed)
            }
            PrEventKind::Reopened => Some(LifecycleTransition::Reopened),
            PrEventKind::Merged { .. } => {
                has_merged_event = true;
                Some(LifecycleTransition::Merged)
            }
            _ => None,
        };
        if let Some(t) = kind {
            transitions.push((ev.at, idx, t));
        }
    }

    transitions.sort_by_key(|(at, idx, t)| (*at, t.tie_order(), *idx));

    // Determine initial draft status at `pr.created_at`.
    let first_draft_kind = transitions
        .iter()
        .find(|(_, _, t)| matches!(t, LifecycleTransition::Ready | LifecycleTransition::Draft))
        .map(|(_, _, t)| *t);

    let mut is_draft = match first_draft_kind {
        Some(LifecycleTransition::Ready) => true,
        Some(LifecycleTransition::Draft) => false,
        _ => {
            if pr.state == PrLifecycleState::Draft && pr.ready_at.is_none() {
                true
            } else if let Some(ready_at) = pr.ready_at
                && ready_at > pr.created_at
            {
                if !has_draft_transition {
                    transitions.push((ready_at, usize::MAX / 2, LifecycleTransition::Ready));
                }
                true
            } else {
                false
            }
        }
    };

    if pr.state == PrLifecycleState::Merged
        && !has_merged_event
        && let Some(merged_at) = pr.merged_at
    {
        transitions.push((merged_at, usize::MAX - 1, LifecycleTransition::Merged));
    }
    if pr.state == PrLifecycleState::Closed && !has_closed_event && pr.updated_at >= pr.created_at {
        transitions.push((pr.updated_at, usize::MAX - 1, LifecycleTransition::Closed));
    }

    transitions.sort_by_key(|(at, idx, t)| (*at, t.tie_order(), *idx));

    let mut is_closed = false;
    let mut active_start: Option<Timestamp> = (!is_draft && !is_closed).then_some(pr.created_at);
    let mut intervals = Vec::new();

    for (at, _, kind) in transitions {
        if at > end_bound {
            break;
        }
        let eff_at = at.max(pr.created_at);
        match kind {
            LifecycleTransition::Ready => is_draft = false,
            LifecycleTransition::Draft => is_draft = true,
            LifecycleTransition::Closed | LifecycleTransition::Merged => is_closed = true,
            LifecycleTransition::Reopened => is_closed = false,
        }

        let now_active = !is_draft && !is_closed;
        if now_active {
            if active_start.is_none() {
                active_start = Some(eff_at);
            }
        } else if let Some(start) = active_start.take()
            && eff_at > start
        {
            intervals.push((start, eff_at));
        }
    }

    if let Some(start) = active_start
        && end_bound > start
    {
        intervals.push((start, end_bound));
    }

    intervals
}

/// Computes ready-to-merged working seconds for a merged PR, excluding draft and closed periods.
pub fn ready_to_merged_working_secs(pr: &PullRequest, calendar: &WorkingCalendar) -> Option<u64> {
    if pr.state != PrLifecycleState::Merged {
        return None;
    }
    let merged_at = pr.merged_at?;
    let intervals = active_ready_intervals(pr, merged_at);
    Some(calendar.working_seconds_in_intervals(&intervals, None, Some(merged_at)))
}

/// Computes working seconds spent open and ready for review before the first non-author human
/// review (bots NEVER count as first human review; draft and closed periods are excluded).
pub fn first_human_review_wait_working_secs(
    pr: &PullRequest,
    calendar: &WorkingCalendar,
) -> Option<u64> {
    let first_review = first_human_review_at(pr)?;
    let intervals = active_ready_intervals(pr, first_review);
    Some(calendar.working_seconds_in_intervals(&intervals, None, Some(first_review)))
}

/// Returns `(raised_at, push_at)` pairs for every completed review round on `pr`, matching
/// [`crate::pull::count_rounds`] exactly (including bot review remarks).
pub fn completed_rounds(pr: &PullRequest) -> Vec<(Timestamp, Timestamp)> {
    let mut indexed: Vec<(usize, &PrEvent)> = pr.timeline.iter().enumerate().collect();
    indexed.sort_by_key(|(idx, ev)| (ev.at, *idx));

    let mut awaiting_since: Option<Timestamp> = None;
    let mut rounds = Vec::new();

    for (_, event) in indexed {
        match &event.kind {
            PrEventKind::ReviewSubmitted {
                author,
                verdict,
                points_raised,
                ..
            } => {
                if !author.eq_ignore_ascii_case(&pr.author)
                    && (*verdict == ReviewVerdict::ChangesRequested || *points_raised > 0)
                    && awaiting_since.is_none()
                {
                    awaiting_since = Some(event.at);
                }
            }
            PrEventKind::CommentAdded { author, .. } => {
                if !author.eq_ignore_ascii_case(&pr.author) && awaiting_since.is_none() {
                    awaiting_since = Some(event.at);
                }
            }
            PrEventKind::CommitPushed { .. } => {
                if let Some(raised_at) = awaiting_since.take() {
                    rounds.push((raised_at, event.at));
                }
            }
            PrEventKind::ReviewDismissed { .. }
            | PrEventKind::ReviewRequested { .. }
            | PrEventKind::ThreadResolved { .. }
            | PrEventKind::MarkedReadyForReview
            | PrEventKind::ConvertedToDraft
            | PrEventKind::Merged { .. }
            | PrEventKind::Closed
            | PrEventKind::Reopened => {}
        }
    }

    rounds
}

/// Plain-word trend direction paired with weekly flow metrics (`docs/product.md#counting-rules`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrendDirection {
    /// Statistically faster than recent baseline (`>= 3` samples and `>= 20%` improvement).
    Faster,
    /// Within `< 20%` of recent baseline (`>= 3` samples).
    Steady,
    /// Statistically slower than recent baseline (`>= 3` samples and `>= 20%` regression).
    Slower,
}

impl TrendDirection {
    /// Plain-English label rendered in Week and CLI output.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Faster => "faster",
            Self::Steady => "steady",
            Self::Slower => "slower",
        }
    }
}

/// Computes the plain-word trend direction for a lower-is-better metric (working durations or
/// review rounds) against preceding weeks `preceding_samples` in the 8-week window.
///
/// Returns `None` when `selected_sample_size < 3` or when no preceding baseline exists.
/// Uses exact integer arithmetic (`>= 20%` iff `5 * |current - baseline| >= baseline`).
pub fn compute_lower_is_better_trend(
    selected_value: Option<u64>,
    selected_sample_size: usize,
    preceding_samples: &[Option<u64>],
) -> Option<TrendDirection> {
    if selected_sample_size < TREND_MIN_SAMPLES {
        return None;
    }
    let current = selected_value?;
    let mut baseline_vals: Vec<u64> = preceding_samples.iter().flatten().copied().collect();
    if baseline_vals.is_empty() {
        return None;
    }
    baseline_vals.sort_unstable();
    let baseline = median_sorted_u64(&baseline_vals)?;

    if baseline == 0 {
        return Some(if current == 0 {
            TrendDirection::Steady
        } else {
            TrendDirection::Slower
        });
    }

    let cur = u128::from(current);
    let base = u128::from(baseline);
    if cur < base {
        let diff = base - cur;
        if diff.saturating_mul(100) >= base.saturating_mul(u128::from(TREND_MIN_CHANGE_PERCENT)) {
            Some(TrendDirection::Faster)
        } else {
            Some(TrendDirection::Steady)
        }
    } else {
        let diff = cur - base;
        if diff.saturating_mul(100) >= base.saturating_mul(u128::from(TREND_MIN_CHANGE_PERCENT)) {
            Some(TrendDirection::Slower)
        } else {
            Some(TrendDirection::Steady)
        }
    }
}

/// Renders an 8-cell oldest-to-newest sparkline (`docs/design.md#week`).
///
/// Uses half-up integer scaling `round(7 * v / max)` = `(14 * v + max) / (2 * max)`, maps
/// all-zero series to index `0` (`▁` / `1`), and reserves `·` (`.` in ASCII mode) strictly for
/// `None` missing samples.
///
/// ```
/// use riposte_core::week::render_sparkline;
///
/// let vals = [Some(1), Some(3), Some(2), Some(5), Some(2), Some(8), Some(3), Some(6)];
/// assert_eq!(render_sparkline(&vals, false), "▂▄▃▅▃█▄▆");
/// assert_eq!(render_sparkline(&vals, true), "24353846");
/// ```
pub fn render_sparkline(samples: &[Option<u64>; 8], ascii_mode: bool) -> String {
    const UNICODE_LEVELS: [char; 8] = [
        '\u{2581}', '\u{2582}', '\u{2583}', '\u{2584}', '\u{2585}', '\u{2586}', '\u{2587}',
        '\u{2588}',
    ];
    const ASCII_LEVELS: [char; 8] = ['1', '2', '3', '4', '5', '6', '7', '8'];

    let levels = if ascii_mode {
        &ASCII_LEVELS
    } else {
        &UNICODE_LEVELS
    };
    let missing = if ascii_mode { '.' } else { '\u{00B7}' };
    let max_val = samples.iter().flatten().copied().max().unwrap_or(0);

    let mut out = String::with_capacity(if ascii_mode { 8 } else { 24 });
    for sample in samples {
        match sample {
            None => out.push(missing),
            Some(v) => {
                let idx = if max_val == 0 {
                    0usize
                } else {
                    let num = u128::from(*v)
                        .saturating_mul(14)
                        .saturating_add(u128::from(max_val));
                    let den = u128::from(max_val).saturating_mul(2);
                    let raw = num / den;
                    usize::try_from(raw.min(7)).unwrap_or(7)
                };
                out.push(levels[idx]);
            }
        }
    }
    out
}

/// Returns `true` when the weekly report draft reminder is due at `now` (`docs/product.md#weekly-report-draft`).
///
/// Finds the user's **last working day** of the current ISO week from `calendar` (respecting both
/// `[me].work_days` and `[me].days_off`, so a Friday day-off shifts the reminder to Thursday).
/// Fires starting 3 hours before `work_hours.end` on that day (clamped to `work_hours.start` for
/// short work windows), and returns `false` when `cleared_for_week` is `true` (cleared by visiting
/// Week or writing a report for that week).
pub fn is_report_reminder_due(
    now: Timestamp,
    calendar: &WorkingCalendar,
    cleared_for_week: bool,
) -> bool {
    if cleared_for_week {
        return false;
    }
    let tz = calendar.time_zone();
    let local_today = tz.to_datetime(now).date();
    let week = IsoWeek::from_date(local_today);

    let mut last_working_day: Option<Date> = None;
    let mut cur = Some(week.monday());
    let sunday = week.sunday();
    while let Some(date) = cur {
        if date > sunday {
            break;
        }
        if calendar.is_working_day(date) {
            last_working_day = Some(date);
        }
        cur = date.tomorrow().ok();
    }

    let Some(reminder_day) = last_working_day else {
        return false;
    };
    if local_today != reminder_day {
        return false;
    }

    let hours = calendar.schedule().work_hours;
    let start_mins = u16::from(hours.start_hour()) * 60 + u16::from(hours.start_minute());
    let end_mins = u16::from(hours.end_hour()) * 60 + u16::from(hours.end_minute());
    let trigger_mins = end_mins
        .saturating_sub(REPORT_REMINDER_LEAD_MINUTES)
        .max(start_mins);
    let trigger_hour = u8::try_from(trigger_mins / 60).unwrap_or_else(|_| hours.start_hour());
    let trigger_min = u8::try_from(trigger_mins % 60).unwrap_or_else(|_| hours.start_minute());

    let Some(trigger_ts) = resolve_local_timestamp(tz, reminder_day, trigger_hour, trigger_min)
    else {
        return false;
    };
    now >= trigger_ts
}

// ---------------------------------------------------------------------------
// Pure eight-week personal metrics engine
// ---------------------------------------------------------------------------

/// Minimal pure session history record supplied to [`compute_weekly_metrics`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeeklySessionRecord {
    /// Stable local session identifier.
    pub session_id: String,
    /// Linked pull request key.
    pub pr_key: PrKey,
    /// Coding agent provider.
    pub provider: AgentProvider,
    /// Timestamp when the session started.
    pub created_at: Timestamp,
    /// Timestamp when the session was last updated.
    pub updated_at: Timestamp,
    /// Most recent heartbeat timestamp, if any.
    pub heartbeat_at: Option<Timestamp>,
    /// Whether the session has stopped.
    pub stopped: bool,
}

impl WeeklySessionRecord {
    fn active_end(&self, now: Timestamp) -> Timestamp {
        if self.stopped {
            self.heartbeat_at
                .map_or(self.updated_at, |hb| self.updated_at.max(hb))
                .max(self.created_at)
        } else {
            now.max(self.updated_at).max(self.created_at)
        }
    }

    fn overlaps_interval(&self, start: Timestamp, end: Timestamp, now: Timestamp) -> bool {
        let sess_end = self.active_end(now);
        self.created_at <= end && sess_end >= start
    }
}

/// Minimal pure calling-you-in question record supplied to [`compute_weekly_metrics`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeeklyQuestionRecord {
    /// Stable opaque question identifier.
    pub id: String,
    /// Linked pull request key.
    pub pr_key: PrKey,
    /// Timestamp when the agent asked the user.
    pub created_at: Timestamp,
}

/// Pure eight-week metric series output produced by [`compute_weekly_metrics`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeeklyMetricSeries {
    /// Eight ordered weekly samples oldest-to-newest (`None` renders `·`).
    pub samples: [Option<u64>; 8],
    /// Formatted display value for the selected week (`None` renders a dash).
    pub latest_display: Option<String>,
    /// Number of observations contributing to the selected week.
    pub sample_size: usize,
    /// Formatted median display value for median-based metrics (`None` for totals).
    pub median_display: Option<String>,
    /// Optional plain-word trend direction (`faster`, `steady`, `slower`).
    pub trend: Option<TrendDirection>,
}

/// Pure per-provider participation row in canonical picker order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderParticipation {
    /// Coding agent provider.
    pub provider: AgentProvider,
    /// Completed review rounds handled by this provider during the selected week.
    pub rounds: u32,
    /// Distinct pull requests worked by this provider during the selected week.
    pub distinct_prs: u32,
}

/// Pure stuck open pull request entry ordered longest-stuck first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StuckPr {
    /// Validated pull request identifier.
    pub pr_key: PrKey,
    /// Sanitized pull request title.
    pub title: String,
    /// Elapsed working seconds since last meaningful activity (excluding draft/closed periods).
    pub idle_secs: u64,
    /// Sanitized plain-English waiting summary.
    pub waiting_summary: String,
}

/// Explicit pure inputs to [`compute_weekly_metrics`].
#[derive(Debug, Clone)]
pub struct WeeklyMetricsInput<'a> {
    /// ISO week displayed on screen (`selected_week <= current_week`).
    pub selected_week: IsoWeek,
    /// Current local ISO week derived from `now`.
    pub current_week: IsoWeek,
    /// Explicit evaluation timestamp.
    pub now: Timestamp,
    /// Working-hours calendar with local timezone, work days/hours, and days off.
    pub calendar: &'a WorkingCalendar,
    /// Authenticated GitHub login of the user (case-insensitive matching).
    pub viewer_login: &'a str,
    /// Authenticated GitHub team slugs of the user (case-insensitive matching).
    pub viewer_teams: &'a [String],
    /// Configured GitHub owners; when non-empty, PRs outside these owners are ignored.
    pub owners: &'a [String],
    /// Configured team classification rules in display order.
    pub teams: &'a [TeamRule],
    /// Raw sanitized pull requests (each carrying its merged timeline events).
    pub prs: &'a [PullRequest],
    /// Historical and active agent sessions.
    pub sessions: &'a [WeeklySessionRecord],
    /// Historical and active calling-you-in questions (`ask`).
    pub questions: &'a [WeeklyQuestionRecord],
    /// Working-day threshold for Stuck PRs (defaults to [`DEFAULT_STUCK_WORKING_DAYS`]).
    pub stuck_threshold_working_days: u32,
    /// Whether historical backfill has populated the 8-week window (when `false` and no PRs exist
    /// in a count series, empty count weeks render as missing `None` rather than `Some(0)`).
    pub has_historical_data: bool,
}

/// Complete pure weekly metrics output produced by [`compute_weekly_metrics`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeeklyMetrics {
    /// Selected ISO week.
    pub selected_week: IsoWeek,
    /// Wide Monday–Sunday date range label (for example `"14–20 Dec 2026"`).
    pub date_range_label: String,
    /// Compact phone date range label (for example `"14–20 Dec"`).
    pub compact_date_range_label: String,
    /// Ordered 8-week rolling window oldest-to-newest.
    pub rolling_weeks: [IsoWeek; 8],
    /// Whether navigating to an older week is available.
    pub has_previous_week: bool,
    /// Whether navigating to a newer week is available (`selected_week < current_week`).
    pub has_next_week: bool,
    /// Merged PR counts for the selected week per configured team in configured order.
    pub team_merged_counts: Vec<(String, u32)>,
    /// Merged PR count series across the 8-week window.
    pub merged_series: WeeklyMetricSeries,
    /// Median ready-to-merged working duration series (samples in working seconds).
    pub ready_to_merged_series: WeeklyMetricSeries,
    /// Median first-human-review wait series (samples in working seconds).
    pub first_human_review_series: WeeklyMetricSeries,
    /// Median review rounds series (samples in tenths of a round so `1.5` stays exact).
    pub rounds_series: WeeklyMetricSeries,
    /// Reviews given count series across the 8-week window.
    pub reviews_given_series: WeeklyMetricSeries,
    /// Median direct review-request response time series (samples in working seconds).
    pub review_response_series: WeeklyMetricSeries,
    /// Anchored 8-week bar chart window for interactive browsing across recent weeks.
    pub chart: WeekChartWindow,
    /// Completed review rounds handled while an agent session was active in the selected week.
    pub handled_rounds: u32,
    /// Total completed review rounds across merged/active viewer PRs in the selected week.
    pub total_rounds: u32,
    /// Distinct PRs worked by any coding agent in the selected week.
    pub handled_prs: u32,
    /// Total distinct merged viewer PRs in the selected week.
    pub total_prs: u32,
    /// Number of calling-you-in (`ask`) interventions during the selected week.
    pub interventions: u32,
    /// Per-provider participation strictly in canonical picker order (`Claude`, `Antigravity`,
    /// `Codex`, `Grok`).
    pub provider_shares: Vec<ProviderParticipation>,
    /// Stuck open ready-for-review PRs ordered longest-stuck first.
    pub stuck: Vec<StuckPr>,
}

/// Computes all eight-week personal flow metrics purely from raw pull requests, sessions, and
/// questions without performing any I/O or reading wall-clock time.
#[allow(clippy::too_many_lines)]
pub fn compute_weekly_metrics(input: &WeeklyMetricsInput<'_>) -> WeeklyMetrics {
    let tz = input.calendar.time_zone();
    let rolling_weeks = input.selected_week.rolling_eight_weeks();
    let mut week_index: BTreeMap<IsoWeek, usize> = BTreeMap::new();
    for (idx, wk) in rolling_weeks.iter().enumerate() {
        week_index.insert(*wk, idx);
    }

    let (chart_weeks, chart_selected_index) =
        anchored_chart_window(input.selected_week, input.current_week);
    let mut chart_week_index: BTreeMap<IsoWeek, usize> = BTreeMap::new();
    for (idx, wk) in chart_weeks.iter().enumerate() {
        chart_week_index.insert(*wk, idx);
    }

    let mut merged_counts = [0u64; 8];
    let mut ready_to_merged_buckets: [Vec<u64>; 8] = std::array::from_fn(|_| Vec::new());
    let mut first_human_review_buckets: [Vec<u64>; 8] = std::array::from_fn(|_| Vec::new());
    let mut rounds_tenths_buckets: [Vec<u64>; 8] = std::array::from_fn(|_| Vec::new());
    let mut reviews_given_counts = [0u64; 8];
    let mut review_response_buckets: [Vec<u64>; 8] = std::array::from_fn(|_| Vec::new());

    let mut chart_merged_counts = [0u64; 8];
    let mut chart_ready_to_merged_buckets: [Vec<u64>; 8] = std::array::from_fn(|_| Vec::new());
    let mut chart_first_human_review_buckets: [Vec<u64>; 8] = std::array::from_fn(|_| Vec::new());
    let mut chart_rounds_tenths_buckets: [Vec<u64>; 8] = std::array::from_fn(|_| Vec::new());
    let mut chart_reviews_given_counts = [0u64; 8];
    let mut chart_review_response_buckets: [Vec<u64>; 8] = std::array::from_fn(|_| Vec::new());

    let mut team_counts: BTreeMap<String, u32> = BTreeMap::new();
    for team in input.teams {
        team_counts.insert(team.key.clone(), 0);
    }

    let mut sessions_by_pr: BTreeMap<&PrKey, Vec<&WeeklySessionRecord>> = BTreeMap::new();
    for sess in input.sessions {
        sessions_by_pr.entry(&sess.pr_key).or_default().push(sess);
    }

    let viewer = clean_single_line(input.viewer_login);
    let viewer_known = !viewer.is_empty();

    let mut selected_merged_viewer_prs: Vec<&PullRequest> = Vec::new();
    let mut stuck: Vec<StuckPr> = Vec::new();
    let mut any_observed_activity = false;

    let work_day_secs = input.calendar.schedule().work_hours.duration_secs();
    let stuck_threshold_secs =
        u64::from(input.stuck_threshold_working_days).saturating_mul(work_day_secs);

    for pr in input.prs {
        if !pr_in_owners(pr, input.owners) {
            continue;
        }
        any_observed_activity = true;

        let is_authored = viewer_known && pr.author.eq_ignore_ascii_case(&viewer);

        // 1. Your PRs: merged PRs authored by viewer belong strictly to the ISO week of merge.
        if is_authored
            && pr.state == PrLifecycleState::Merged
            && let Some(merged_at) = pr.merged_at
        {
            let merge_week = IsoWeek::from_timestamp_in_tz(merged_at, tz);
            let rolling_idx = week_index.get(&merge_week).copied();
            let chart_idx = chart_week_index.get(&merge_week).copied();
            if rolling_idx.is_some() || chart_idx.is_some() {
                let ready_secs = ready_to_merged_working_secs(pr, input.calendar);
                let first_rev_secs = first_human_review_wait_working_secs(pr, input.calendar);
                let round_tenths = u64::try_from(completed_rounds(pr).len())
                    .unwrap_or(u64::MAX)
                    .saturating_mul(10);

                if let Some(idx) = rolling_idx {
                    merged_counts[idx] = merged_counts[idx].saturating_add(1);
                    if let Some(secs) = ready_secs {
                        ready_to_merged_buckets[idx].push(secs);
                    }
                    if let Some(secs) = first_rev_secs {
                        first_human_review_buckets[idx].push(secs);
                    }
                    rounds_tenths_buckets[idx].push(round_tenths);
                }

                if let Some(idx) = chart_idx {
                    chart_merged_counts[idx] = chart_merged_counts[idx].saturating_add(1);
                    if let Some(secs) = ready_secs {
                        chart_ready_to_merged_buckets[idx].push(secs);
                    }
                    if let Some(secs) = first_rev_secs {
                        chart_first_human_review_buckets[idx].push(secs);
                    }
                    chart_rounds_tenths_buckets[idx].push(round_tenths);
                }

                if merge_week == input.selected_week {
                    if let Some(team_key) = assign_team(&pr.key, &pr.title, input.teams)
                        && let Some(entry) = team_counts.get_mut(&team_key)
                    {
                        *entry = entry.saturating_add(1);
                    }
                    selected_merged_viewer_prs.push(pr);
                }
            }
        }

        // 2. Your reviews: non-self reviews submitted by viewer + direct review-request response.
        if viewer_known && !is_authored {
            let viewer_reviews = collect_viewer_reviews(pr, &viewer);
            for (submitted_at, _) in &viewer_reviews {
                let rev_week = IsoWeek::from_timestamp_in_tz(*submitted_at, tz);
                if let Some(&idx) = week_index.get(&rev_week) {
                    reviews_given_counts[idx] = reviews_given_counts[idx].saturating_add(1);
                }
                if let Some(&idx) = chart_week_index.get(&rev_week) {
                    chart_reviews_given_counts[idx] =
                        chart_reviews_given_counts[idx].saturating_add(1);
                }
            }

            for (resp_at, wait_secs) in
                compute_direct_review_response_waits(pr, &viewer, &viewer_reviews, input.calendar)
            {
                let resp_week = IsoWeek::from_timestamp_in_tz(resp_at, tz);
                if let Some(&idx) = week_index.get(&resp_week) {
                    review_response_buckets[idx].push(wait_secs);
                }
                if let Some(&idx) = chart_week_index.get(&resp_week) {
                    chart_review_response_buckets[idx].push(wait_secs);
                }
            }
        }

        // 3. Stuck open ready-for-review PRs where the signed-in viewer is involved (exclude
        //    Draft, Closed, Merged, and unrelated org PRs cached during historical backfill).
        if pr.state == PrLifecycleState::Open
            && stuck_threshold_secs > 0
            && is_viewer_involved_in_pr(
                pr,
                &viewer,
                input.viewer_teams,
                sessions_by_pr.contains_key(&pr.key),
            )
        {
            let last_activity = last_meaningful_activity_at(pr);
            let intervals = active_ready_intervals(pr, input.now);
            let idle_secs = input.calendar.working_seconds_in_intervals(
                &intervals,
                Some(last_activity),
                Some(input.now),
            );
            if idle_secs >= stuck_threshold_secs {
                stuck.push(StuckPr {
                    pr_key: pr.key.clone(),
                    title: clean_single_line(&pr.title),
                    idle_secs,
                    waiting_summary: stuck_waiting_summary(pr),
                });
            }
        }
    }

    // Order stuck PRs longest-stuck first, tie-breaking deterministically by PrKey.
    stuck.sort_by(|a, b| {
        b.idle_secs
            .cmp(&a.idle_secs)
            .then_with(|| a.pr_key.cmp(&b.pr_key))
    });

    // 4. Agents' share for the selected week.
    // Consider merged viewer PRs in the selected week plus any other PRs in configured owners
    // that had completed rounds or active agent sessions during the selected week.
    let selected_start = input.selected_week.start_timestamp(tz);
    let selected_end = input.selected_week.end_timestamp(tz);

    let mut total_rounds = 0u32;
    let mut handled_rounds = 0u32;
    let mut total_pr_keys: BTreeSet<PrKey> = BTreeSet::new();
    let mut handled_pr_keys: BTreeSet<PrKey> = BTreeSet::new();
    let mut provider_rounds: BTreeMap<AgentProvider, u32> = BTreeMap::new();
    let mut provider_prs: BTreeMap<AgentProvider, BTreeSet<PrKey>> = BTreeMap::new();
    for provider in AgentProvider::ALL {
        provider_rounds.insert(provider, 0);
        provider_prs.insert(provider, BTreeSet::new());
    }

    for pr in &selected_merged_viewer_prs {
        total_pr_keys.insert(pr.key.clone());
        let pr_sessions = sessions_by_pr.get(&pr.key).map_or(&[][..], Vec::as_slice);

        // Count every distinct provider that had an active session on this PR up through merge.
        let pr_end = pr.merged_at.unwrap_or(input.now);
        for sess in pr_sessions {
            if sess.overlaps_interval(pr.created_at, pr_end, input.now) {
                handled_pr_keys.insert(pr.key.clone());
                if let Some(set) = provider_prs.get_mut(&sess.provider) {
                    set.insert(pr.key.clone());
                }
            }
        }

        // Attribute each completed round on this merged PR to the active session overlapping it.
        for (raised_at, push_at) in completed_rounds(pr) {
            total_rounds = total_rounds.saturating_add(1);
            if let Some(winning_provider) =
                attributing_provider_for_round(pr_sessions, raised_at, push_at, input.now)
            {
                handled_rounds = handled_rounds.saturating_add(1);
                if let Some(cnt) = provider_rounds.get_mut(&winning_provider) {
                    *cnt = cnt.saturating_add(1);
                }
            }
        }
    }

    // Also include non-authored / still-open PRs that completed rounds during the selected week
    // with an active agent session (e.g., `/attack` or `/fleche` rounds handled in the selected week).
    let counted_merged: BTreeSet<&PrKey> =
        selected_merged_viewer_prs.iter().map(|p| &p.key).collect();
    for pr in input.prs {
        if !pr_in_owners(pr, input.owners) || counted_merged.contains(&pr.key) {
            continue;
        }
        let pr_sessions = sessions_by_pr.get(&pr.key).map_or(&[][..], Vec::as_slice);
        if pr_sessions.is_empty() {
            continue;
        }
        let overlapping_week_sessions: Vec<&WeeklySessionRecord> = pr_sessions
            .iter()
            .copied()
            .filter(|s| s.overlaps_interval(selected_start, selected_end, input.now))
            .collect();
        if overlapping_week_sessions.is_empty() {
            continue;
        }

        // Count distinct PR participation for any PR actively worked by an agent in the selected week.
        total_pr_keys.insert(pr.key.clone());
        handled_pr_keys.insert(pr.key.clone());
        for sess in &overlapping_week_sessions {
            if let Some(set) = provider_prs.get_mut(&sess.provider) {
                set.insert(pr.key.clone());
            }
        }

        for (raised_at, push_at) in completed_rounds(pr) {
            if IsoWeek::from_timestamp_in_tz(push_at, tz) != input.selected_week {
                continue;
            }
            total_rounds = total_rounds.saturating_add(1);
            if let Some(winning_provider) =
                attributing_provider_for_round(pr_sessions, raised_at, push_at, input.now)
            {
                handled_rounds = handled_rounds.saturating_add(1);
                if let Some(cnt) = provider_rounds.get_mut(&winning_provider) {
                    *cnt = cnt.saturating_add(1);
                }
            }
        }
    }

    let handled_prs = u32::try_from(handled_pr_keys.len()).unwrap_or(u32::MAX);
    let total_prs = u32::try_from(total_pr_keys.len()).unwrap_or(u32::MAX);

    let provider_shares = AgentProvider::ALL
        .into_iter()
        .map(|provider| ProviderParticipation {
            provider,
            rounds: provider_rounds.get(&provider).copied().unwrap_or(0),
            distinct_prs: provider_prs
                .get(&provider)
                .map_or(0, |s| u32::try_from(s.len()).unwrap_or(u32::MAX)),
        })
        .collect();

    // 5. Interventions: `ask` questions raised during the selected week (within configured owners).
    let interventions_count = input
        .questions
        .iter()
        .filter(|q| {
            (input.owners.is_empty()
                || input
                    .owners
                    .iter()
                    .any(|o| o.eq_ignore_ascii_case(q.pr_key.owner())))
                && IsoWeek::from_timestamp_in_tz(q.created_at, tz) == input.selected_week
        })
        .count();
    let interventions = u32::try_from(interventions_count).unwrap_or(u32::MAX);

    // 6. Assemble 8-week series, medians, and plain-word trends.
    let show_zero_counts = input.has_historical_data || any_observed_activity;
    let merged_series = build_count_series(merged_counts, show_zero_counts);
    let reviews_given_series = build_count_series(reviews_given_counts, show_zero_counts);
    let ready_to_merged_series =
        build_median_series(&mut ready_to_merged_buckets, format_working_hours_tenths);
    let first_human_review_series =
        build_median_series(&mut first_human_review_buckets, format_working_hours_tenths);
    let rounds_series = build_median_series(&mut rounds_tenths_buckets, format_rounds_tenths);
    let review_response_series =
        build_median_series(&mut review_response_buckets, format_working_hours_tenths);

    let chart = WeekChartWindow {
        weeks: chart_weeks,
        selected_index: chart_selected_index,
        merged: build_count_samples(chart_merged_counts, show_zero_counts),
        ready_to_merged: build_median_samples(&mut chart_ready_to_merged_buckets),
        first_human_review: build_median_samples(&mut chart_first_human_review_buckets),
        rounds: build_median_samples(&mut chart_rounds_tenths_buckets),
        reviews_given: build_count_samples(chart_reviews_given_counts, show_zero_counts),
        review_response: build_median_samples(&mut chart_review_response_buckets),
    };

    let team_merged_counts: Vec<(String, u32)> = input
        .teams
        .iter()
        .map(|t| (t.key.clone(), team_counts.get(&t.key).copied().unwrap_or(0)))
        .collect();

    WeeklyMetrics {
        selected_week: input.selected_week,
        date_range_label: input.selected_week.format_date_range(true),
        compact_date_range_label: input.selected_week.format_date_range(false),
        rolling_weeks,
        has_previous_week: input.selected_week.shift(-1).is_some(),
        has_next_week: input.selected_week < input.current_week,
        team_merged_counts,
        merged_series,
        ready_to_merged_series,
        first_human_review_series,
        rounds_series,
        reviews_given_series,
        review_response_series,
        chart,
        handled_rounds,
        total_rounds,
        handled_prs,
        total_prs,
        interventions,
        provider_shares,
        stuck,
    }
}

fn pr_in_owners(pr: &PullRequest, owners: &[String]) -> bool {
    owners.is_empty()
        || owners
            .iter()
            .any(|o| o.eq_ignore_ascii_case(pr.key.owner()))
}

fn attributing_provider_for_round(
    sessions: &[&WeeklySessionRecord],
    raised_at: Timestamp,
    push_at: Timestamp,
    now: Timestamp,
) -> Option<AgentProvider> {
    sessions
        .iter()
        .copied()
        .filter(|s| s.overlaps_interval(raised_at, push_at, now))
        .max_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.session_id.cmp(&b.session_id))
        })
        .map(|s| s.provider)
}

fn collect_viewer_reviews(pr: &PullRequest, viewer: &str) -> Vec<(Timestamp, ReviewVerdict)> {
    let mut seen: BTreeSet<(Timestamp, u8)> = BTreeSet::new();
    let mut out = Vec::new();

    for ev in &pr.timeline {
        if let PrEventKind::ReviewSubmitted {
            author, verdict, ..
        } = &ev.kind
            && author.eq_ignore_ascii_case(viewer)
            && seen.insert((ev.at, verdict_discriminant(*verdict)))
        {
            out.push((ev.at, *verdict));
        }
    }

    for rev in &pr.reviews {
        if rev.author.eq_ignore_ascii_case(viewer)
            && seen.insert((rev.submitted_at, verdict_discriminant(rev.verdict)))
        {
            out.push((rev.submitted_at, rev.verdict));
        }
    }

    out.sort_by_key(|(at, _)| *at);
    out
}

const fn verdict_discriminant(v: ReviewVerdict) -> u8 {
    match v {
        ReviewVerdict::Approved => 0,
        ReviewVerdict::ChangesRequested => 1,
        ReviewVerdict::Commented => 2,
        ReviewVerdict::Dismissed => 3,
    }
}

fn compute_direct_review_response_waits(
    pr: &PullRequest,
    viewer: &str,
    viewer_reviews: &[(Timestamp, ReviewVerdict)],
    calendar: &WorkingCalendar,
) -> Vec<(Timestamp, u64)> {
    enum ReviewStreamItem {
        DirectRequest(Timestamp),
        ViewerReview(Timestamp),
    }

    let mut direct_request_times: Vec<Timestamp> = Vec::new();

    for ev in &pr.timeline {
        if let PrEventKind::ReviewRequested {
            target: ReviewTarget::User { login },
        } = &ev.kind
            && login.eq_ignore_ascii_case(viewer)
        {
            direct_request_times.push(ev.at);
        }
    }

    // Also include direct review requests on `pr.review_requests` if not already captured in timeline.
    for req in &pr.review_requests {
        if let ReviewRequest::Direct {
            login,
            requested_at: Some(at),
        } = req
            && login.eq_ignore_ascii_case(viewer)
            && !direct_request_times.contains(at)
        {
            direct_request_times.push(*at);
        }
    }

    if direct_request_times.is_empty() || viewer_reviews.is_empty() {
        return Vec::new();
    }

    direct_request_times.sort_unstable();
    direct_request_times.dedup();

    // Merge requests and responses chronologically: earliest unanswered direct request is closed by
    // the next review submitted by the viewer at or after that request.
    let mut stream: Vec<(Timestamp, u8, ReviewStreamItem)> = Vec::new();
    for at in direct_request_times {
        stream.push((at, 0, ReviewStreamItem::DirectRequest(at)));
    }
    for &(at, _) in viewer_reviews {
        stream.push((at, 1, ReviewStreamItem::ViewerReview(at)));
    }
    stream.sort_by_key(|(at, prio, _)| (*at, *prio));

    let mut pending_request_at: Option<Timestamp> = None;
    let mut waits = Vec::new();

    for (_, _, item) in stream {
        match item {
            ReviewStreamItem::DirectRequest(at) => {
                if pending_request_at.is_none() {
                    pending_request_at = Some(at);
                }
            }
            ReviewStreamItem::ViewerReview(resp_at) => {
                if let Some(req_at) = pending_request_at.take() {
                    let intervals = active_ready_intervals(pr, resp_at);
                    let wait_secs = calendar.working_seconds_in_intervals(
                        &intervals,
                        Some(req_at),
                        Some(resp_at),
                    );
                    waits.push((resp_at, wait_secs));
                }
            }
        }
    }

    waits
}

fn last_meaningful_activity_at(pr: &PullRequest) -> Timestamp {
    let timeline_max = pr
        .timeline
        .iter()
        .filter(|e| !matches!(e.kind, PrEventKind::ConvertedToDraft))
        .map(|e| e.at)
        .max();
    let review_max = pr.reviews.iter().map(|r| r.submitted_at).max();

    [
        timeline_max,
        review_max,
        pr.head_pushed_at,
        pr.ready_at,
        Some(pr.updated_at),
        Some(pr.created_at),
    ]
    .into_iter()
    .flatten()
    .max()
    .unwrap_or(pr.created_at)
}

fn team_slug_matches_for_owner(viewer_team: &str, request_slug: &str, pr_owner: &str) -> bool {
    let clean_team = clean_single_line(viewer_team);
    let clean_slug = clean_single_line(request_slug);
    if clean_team.is_empty() || clean_slug.is_empty() {
        return false;
    }
    if clean_team.eq_ignore_ascii_case(&clean_slug) {
        return true;
    }
    match (clean_team.rsplit_once('/'), clean_slug.rsplit_once('/')) {
        (Some((team_org, team_tail)), None) => {
            !team_tail.is_empty()
                && team_org.eq_ignore_ascii_case(pr_owner)
                && team_tail.eq_ignore_ascii_case(&clean_slug)
        }
        (None, Some((slug_org, slug_tail))) => {
            !slug_tail.is_empty()
                && slug_org.eq_ignore_ascii_case(pr_owner)
                && slug_tail.eq_ignore_ascii_case(&clean_team)
        }
        _ => false,
    }
}

fn is_viewer_involved_in_pr(
    pr: &PullRequest,
    viewer_login: &str,
    viewer_teams: &[String],
    has_session: bool,
) -> bool {
    if viewer_login.is_empty() {
        return false;
    }
    if pr.author.eq_ignore_ascii_case(viewer_login) || has_session || pr.overview_viewer_involved {
        return true;
    }
    if pr
        .reviews
        .iter()
        .any(|r| r.author.eq_ignore_ascii_case(viewer_login))
    {
        return true;
    }
    if pr.timeline.iter().any(|ev| {
        matches!(
            &ev.kind,
            PrEventKind::ReviewSubmitted { author, .. } if author.eq_ignore_ascii_case(viewer_login)
        )
    }) {
        return true;
    }
    pr.review_requests.iter().any(|req| match req {
        ReviewRequest::Direct { login, .. } => login.eq_ignore_ascii_case(viewer_login),
        ReviewRequest::Team { team_slug, .. } => viewer_teams
            .iter()
            .any(|team| team_slug_matches_for_owner(team, team_slug, pr.key.owner())),
    })
}

fn stuck_waiting_summary(pr: &PullRequest) -> String {
    if let Some(blocker) = blockers(pr).into_iter().next() {
        match blocker {
            Blocker::ChecksFailed { .. } => return "Checks failed".to_owned(),
            Blocker::ChecksUnstable => return "Checks failing".to_owned(),
            Blocker::MergeConflicts => return "Resolve merge conflicts".to_owned(),
            Blocker::BranchBehind { base_branch } => {
                return format!("Branch behind {}", clean_single_line(&base_branch));
            }
            Blocker::BlockedByRules => return "Blocked by repo rules".to_owned(),
            Blocker::ChangesRequested { reviewers } => {
                if let Some(first) = reviewers.first() {
                    return format!("Changes requested by {}", clean_single_line(first));
                }
                return "Changes requested".to_owned();
            }
            Blocker::UnresolvedPoints { count } => {
                return if count == 1 {
                    "1 point to answer".to_owned()
                } else {
                    format!("{count} points to answer")
                };
            }
            Blocker::ChecksRunning { .. } => return "Checks running".to_owned(),
            Blocker::StackedBase { base_branch, .. } => {
                return format!("Waiting on base {}", clean_single_line(&base_branch));
            }
            Blocker::MissingApprovals { .. } => {
                if let Some(req) = pr.review_requests.first() {
                    match req {
                        ReviewRequest::Direct { login, .. } => {
                            let clean = clean_single_line(login);
                            if !clean.is_empty() {
                                return format!("Waiting for {clean} to review");
                            }
                        }
                        ReviewRequest::Team { team_slug, .. } => {
                            let clean = clean_single_line(team_slug);
                            if !clean.is_empty() {
                                return format!("Waiting for {clean} to review");
                            }
                        }
                    }
                }
                return "Waiting for review".to_owned();
            }
            Blocker::Draft => return "Draft".to_owned(),
        }
    }
    "Ready to merge".to_owned()
}

fn build_count_samples(counts: [u64; 8], show_zeros: bool) -> [Option<u64>; 8] {
    if !show_zeros {
        return [None; 8];
    }
    counts.map(Some)
}

fn build_median_samples(buckets: &mut [Vec<u64>; 8]) -> [Option<u64>; 8] {
    let mut samples = [None; 8];
    for (idx, bucket) in buckets.iter_mut().enumerate() {
        if !bucket.is_empty() {
            bucket.sort_unstable();
            samples[idx] = median_sorted_u64(bucket);
        }
    }
    samples
}

fn build_count_series(counts: [u64; 8], show_zeros: bool) -> WeeklyMetricSeries {
    if !show_zeros {
        return WeeklyMetricSeries::default();
    }
    let samples = counts.map(Some);
    let latest = counts[7];
    WeeklyMetricSeries {
        samples,
        latest_display: Some(latest.to_string()),
        sample_size: usize::try_from(latest).unwrap_or(usize::MAX),
        median_display: None,
        trend: None,
    }
}

fn build_median_series(
    buckets: &mut [Vec<u64>; 8],
    formatter: fn(u64) -> String,
) -> WeeklyMetricSeries {
    let samples = build_median_samples(buckets);

    let sample_size = buckets[7].len();
    let latest_val = samples[7];
    let display_val = latest_val.map(formatter);
    let trend = compute_lower_is_better_trend(latest_val, sample_size, &samples[0..7]);

    WeeklyMetricSeries {
        samples,
        latest_display: display_val.clone(),
        sample_size,
        median_display: display_val,
        trend,
    }
}

fn median_sorted_u64(sorted: &[u64]) -> Option<u64> {
    let n = sorted.len();
    if n == 0 {
        return None;
    }
    if n % 2 == 1 {
        Some(sorted[n / 2])
    } else {
        let lo = u128::from(sorted[n / 2 - 1]);
        let hi = u128::from(sorted[n / 2]);
        let avg = u128::midpoint(lo, hi);
        u64::try_from(avg).ok()
    }
}

/// Formats working seconds into one-decimal hours (half-up) such as `"4.2h"`, `"1.1h"`, `"0.5h"`.
pub fn format_working_hours_tenths(seconds: u64) -> String {
    let tenths = (u128::from(seconds).saturating_mul(10).saturating_add(1_800)) / 3_600;
    format!("{}.{}h", tenths / 10, tenths % 10)
}

/// Formats tenths of review rounds (`15` -> `"1.5"`, `20` -> `"2.0"` or `"2"`).
pub fn format_rounds_tenths(tenths: u64) -> String {
    if tenths.is_multiple_of(10) {
        format!("{}", tenths / 10)
    } else {
        format!("{}.{}", tenths / 10, tenths % 10)
    }
}

/// Formats a non-negative duration in seconds into Riposte's compact age label:
/// `<1m`, `{N}m`, `{N}h`, or `{N}d` (`docs/design.md#words-and-symbols`).
///
/// ```
/// use riposte_core::week::format_compact_age;
///
/// assert_eq!(format_compact_age(30), "<1m");
/// assert_eq!(format_compact_age(45 * 60), "45m");
/// assert_eq!(format_compact_age(9 * 3_600), "9h");
/// assert_eq!(format_compact_age(2 * 86_400), "2d");
/// ```
pub fn format_compact_age(seconds: u64) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 3_600;
    const DAY: u64 = 86_400;

    if seconds < MINUTE {
        "<1m".to_owned()
    } else if seconds < HOUR {
        format!("{}m", seconds / MINUTE)
    } else if seconds < DAY {
        format!("{}h", seconds / HOUR)
    } else {
        format!("{}d", seconds / DAY)
    }
}

/// Formats a positive duration in seconds into inflected plain words (`1 day`, `2 days`, `4 hours`,
/// `15 min`, `<1 min`) for merged completion sentences.
pub fn format_duration_words(seconds: u64) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 3_600;
    const DAY: u64 = 86_400;

    if seconds < MINUTE {
        "<1 min".to_owned()
    } else if seconds < HOUR {
        format!("{} min", seconds / MINUTE)
    } else if seconds < DAY {
        let hours = seconds / HOUR;
        if hours == 1 {
            "1 hour".to_owned()
        } else {
            format!("{hours} hours")
        }
    } else {
        let days = seconds / DAY;
        if days == 1 {
            "1 day".to_owned()
        } else {
            format!("{days} days")
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::agent::FinishMode;
    use crate::pull::{CheckConclusion, CheckStatus, Mergeability, count_rounds};

    fn parse_ts(s: &str) -> Timestamp {
        s.parse::<Timestamp>().expect("valid RFC3339 timestamp")
    }

    fn key(slug: &str) -> PrKey {
        PrKey::parse(slug).expect("valid pr key")
    }

    fn base_pr(slug: &str, title: &str, author: &str, created_at: Timestamp) -> PullRequest {
        PullRequest {
            key: key(slug),
            title: title.to_owned(),
            author: author.to_owned(),
            author_is_bot: false,
            overview_viewer_involved: false,
            detail_loaded: true,
            state: PrLifecycleState::Open,
            created_at,
            updated_at: created_at,
            ready_at: Some(created_at),
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
            head_pushed_at: Some(created_at),
            checks: Some(vec![CheckStatus::required(
                "ci/test",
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

    #[test]
    fn friday_afternoon_to_monday_morning_counts_two_working_hours() {
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        // 2026-12-18 is Friday, 2026-12-21 is Monday.
        let fri = parse_ts("2026-12-18T16:00:00Z");
        let mon = parse_ts("2026-12-21T10:00:00Z");
        assert_eq!(cal.working_seconds_between(fri, mon), 2 * 3_600);
    }

    #[test]
    fn days_off_are_excluded_from_working_hours() {
        let schedule = WorkingSchedule {
            work_days: Weekday::MON_TO_FRI.to_vec(),
            work_hours: WorkHours::default_window(),
            days_off: vec![Date::constant(2026, 12, 21)],
        };
        let cal = WorkingCalendar::new(schedule, TimeZone::UTC);
        let fri = parse_ts("2026-12-18T16:00:00Z");
        let tue = parse_ts("2026-12-22T10:00:00Z");
        assert_eq!(cal.working_seconds_between(fri, tue), 2 * 3_600);
    }

    #[test]
    fn dst_transitions_count_exact_real_elapsed_working_hours() {
        let ny = TimeZone::get("America/New_York").expect("bundled IANA tzdb");
        let schedule = WorkingSchedule {
            work_days: vec![Weekday::Sun],
            work_hours: WorkHours::new(0, 0, 5, 0).expect("valid window"),
            days_off: vec![],
        };
        let cal = WorkingCalendar::new(schedule, ny);

        // 2026-03-08: spring-forward in America/New_York (02:00 -> 03:00), so 00:00-05:00 is 4h.
        let spring_start = parse_ts("2026-03-08T05:00:00Z"); // 00:00 EST
        let spring_end = parse_ts("2026-03-08T09:00:00Z"); // 05:00 EDT
        assert_eq!(
            cal.working_seconds_between(spring_start, spring_end),
            4 * 3_600
        );

        // 2026-11-01: fall-back in America/New_York (02:00 -> 01:00), so 00:00-05:00 is 6h.
        let fall_start = parse_ts("2026-11-01T04:00:00Z"); // 00:00 EDT
        let fall_end = parse_ts("2026-11-01T10:00:00Z"); // 05:00 EST
        assert_eq!(cal.working_seconds_between(fall_start, fall_end), 6 * 3_600);
    }

    #[test]
    fn compact_age_and_duration_words_match_exact_boundaries() {
        assert_eq!(format_compact_age(0), "<1m");
        assert_eq!(format_compact_age(59), "<1m");
        assert_eq!(format_compact_age(60), "1m");
        assert_eq!(format_compact_age(45 * 60), "45m");
        assert_eq!(format_compact_age(3_599), "59m");
        assert_eq!(format_compact_age(3_600), "1h");
        assert_eq!(format_compact_age(9 * 3_600), "9h");
        assert_eq!(format_compact_age(86_399), "23h");
        assert_eq!(format_compact_age(86_400), "1d");
        assert_eq!(format_compact_age(2 * 86_400), "2d");

        assert_eq!(format_duration_words(30), "<1 min");
        assert_eq!(format_duration_words(120), "2 min");
        assert_eq!(format_duration_words(3_600), "1 hour");
        assert_eq!(format_duration_words(7_200), "2 hours");
        assert_eq!(format_duration_words(86_400), "1 day");
        assert_eq!(format_duration_words(2 * 86_400), "2 days");
    }

    #[test]
    fn work_hours_rejects_invalid_ranges() {
        assert!(WorkHours::new(24, 0, 17, 0).is_err());
        assert!(WorkHours::new(9, 60, 17, 0).is_err());
        assert!(WorkHours::new(17, 0, 17, 0).is_err());
        assert!(WorkHours::new(18, 0, 9, 0).is_err());
        assert_eq!(WorkHours::default_window().to_string(), "09:00-17:00");
        assert_eq!(WorkHours::default_window().duration_secs(), 8 * 3_600);
    }

    #[test]
    fn outside_hours_and_reversed_intervals_return_zero_working_seconds() {
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let mon_evening = parse_ts("2026-12-21T17:30:00Z");
        let mon_night = parse_ts("2026-12-21T22:00:00Z");
        assert_eq!(cal.working_seconds_between(mon_evening, mon_night), 0);
        assert_eq!(cal.working_seconds_between(mon_night, mon_evening), 0);

        let schedule = WorkingSchedule::default();
        let json = serde_json::to_string(&schedule).expect("serialize schedule");
        let parsed: WorkingSchedule = serde_json::from_str(&json).expect("deserialize schedule");
        assert_eq!(parsed, schedule);
    }

    #[test]
    fn deserializing_invalid_work_hours_returns_err_and_never_panics() {
        let invalid_payloads = [
            r#"{"start_hour":25,"start_minute":0,"end_hour":17,"end_minute":0}"#,
            r#"{"start_hour":9,"start_minute":60,"end_hour":17,"end_minute":0}"#,
            r#"{"start_hour":9,"start_minute":0,"end_hour":24,"end_minute":0}"#,
            r#"{"start_hour":9,"start_minute":0,"end_hour":24,"end_minute":30}"#,
            r#"{"start_hour":9,"start_minute":0,"end_hour":17,"end_minute":60}"#,
            r#"{"start_hour":17,"start_minute":0,"end_hour":17,"end_minute":0}"#,
            r#"{"start_hour":18,"start_minute":0,"end_hour":9,"end_minute":0}"#,
        ];

        for payload in invalid_payloads {
            assert!(
                serde_json::from_str::<WorkHours>(payload).is_err(),
                "invalid WorkHours payload {payload} should fail deserialization"
            );
        }

        let bad_schedule = r#"{
            "work_days": ["mon"],
            "work_hours": {"start_hour": 25, "start_minute": 0, "end_hour": 17, "end_minute": 0},
            "days_off": []
        }"#;
        assert!(serde_json::from_str::<WorkingSchedule>(bad_schedule).is_err());

        let monday = Date::constant(2026, 12, 21);
        assert_eq!(resolve_local_timestamp(&TimeZone::UTC, monday, 25, 0), None);
        assert_eq!(resolve_local_timestamp(&TimeZone::UTC, monday, 9, 60), None);
    }

    #[test]
    fn iso_week_handles_53_week_years_and_formats_wide_and_compact_ranges() {
        let w52 = IsoWeek::parse("2026-W52").expect("valid");
        let w53 = w52.shift(1).expect("2026-W53");
        assert_eq!(w53.to_string(), "2026-W53");
        let w01 = w53.shift(1).expect("2027-W01");
        assert_eq!(w01.to_string(), "2027-W01");
        assert_eq!(w01.shift(-1), Some(w53));
        assert_eq!(w53.shift(-1), Some(w52));

        // 2025 only has 52 ISO weeks.
        assert!(IsoWeek::parse("2025-W53").is_err());
        assert!(IsoWeek::parse("2026-W00").is_err());
        assert!(IsoWeek::parse("2026-W54").is_err());
        assert!(IsoWeek::parse("2026-w51").is_err());
        assert!(IsoWeek::parse("bad").is_err());

        // Same month & year: 2026-W51 -> 14–20 Dec 2026 / 14–20 Dec
        let w51 = IsoWeek::parse("2026-W51").expect("valid");
        assert_eq!(w51.format_date_range(true), "14\u{2013}20 Dec 2026");
        assert_eq!(w51.format_date_range(false), "14\u{2013}20 Dec");

        // Cross-month same year: 2026-W49 -> 30 Nov–6 Dec 2026 / 30 Nov–6 Dec
        let w49 = IsoWeek::parse("2026-W49").expect("valid");
        assert_eq!(w49.format_date_range(true), "30 Nov\u{2013}6 Dec 2026");
        assert_eq!(w49.format_date_range(false), "30 Nov\u{2013}6 Dec");

        // Cross-year: 2026-W53 -> 28 Dec 2026–3 Jan 2027 / 28 Dec–3 Jan
        assert_eq!(w53.format_date_range(true), "28 Dec 2026\u{2013}3 Jan 2027");
        assert_eq!(w53.format_date_range(false), "28 Dec\u{2013}3 Jan");

        // Rolling 8 weeks ends at selected week.
        let win = rolling_eight_weeks(w53);
        assert_eq!(win[0].to_string(), "2026-W46");
        assert_eq!(win[7].to_string(), "2026-W53");
    }

    #[test]
    fn active_intervals_exclude_draft_and_closed_periods_completely() {
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        // Mon 2026-12-14 09:00 opened as draft -> marked ready 11:00 -> converted to draft 12:00
        // (1h active) -> marked ready 14:00 -> closed 15:00 (1h active) -> reopened Tue 09:00 ->
        // merged Tue 11:00 (2h active). Total active working time = 4h!
        let mut pr = base_pr(
            "acme/web-app#95",
            "WEB-311 Draft and closed periods",
            "jonas",
            parse_ts("2026-12-14T09:00:00Z"),
        );
        pr.state = PrLifecycleState::Merged;
        pr.ready_at = Some(parse_ts("2026-12-14T11:00:00Z"));
        pr.merged_at = Some(parse_ts("2026-12-15T11:00:00Z"));
        pr.timeline = vec![
            PrEvent {
                id: "e1".to_owned(),
                at: parse_ts("2026-12-14T11:00:00Z"),
                kind: PrEventKind::MarkedReadyForReview,
            },
            PrEvent {
                id: "e2".to_owned(),
                at: parse_ts("2026-12-14T12:00:00Z"),
                kind: PrEventKind::ConvertedToDraft,
            },
            PrEvent {
                id: "e3".to_owned(),
                at: parse_ts("2026-12-14T14:00:00Z"),
                kind: PrEventKind::MarkedReadyForReview,
            },
            PrEvent {
                id: "e4".to_owned(),
                at: parse_ts("2026-12-14T15:00:00Z"),
                kind: PrEventKind::Closed,
            },
            PrEvent {
                id: "e5".to_owned(),
                at: parse_ts("2026-12-15T09:00:00Z"),
                kind: PrEventKind::Reopened,
            },
            PrEvent {
                id: "e6".to_owned(),
                at: parse_ts("2026-12-15T10:00:00Z"),
                kind: PrEventKind::ReviewSubmitted {
                    author: "mina".to_owned(),
                    verdict: ReviewVerdict::Approved,
                    is_bot: false,
                    points_raised: 0,
                },
            },
            PrEvent {
                id: "e7".to_owned(),
                at: parse_ts("2026-12-15T11:00:00Z"),
                kind: PrEventKind::Merged {
                    by: Some("jonas".to_owned()),
                },
            },
        ];

        assert_eq!(ready_to_merged_working_secs(&pr, &cal), Some(4 * 3_600));
        // First human review at Tue 10:00 -> 1h + 1h + 1h = 3h working time (draft & closed excluded!).
        assert_eq!(
            first_human_review_wait_working_secs(&pr, &cal),
            Some(3 * 3_600)
        );
    }

    #[test]
    fn bot_review_counts_as_round_but_never_as_first_human_review() {
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let mut pr = base_pr(
            "acme/api#101",
            "API-400 Bot vs human",
            "jonas",
            parse_ts("2026-12-14T09:00:00Z"),
        );
        pr.state = PrLifecycleState::Merged;
        pr.merged_at = Some(parse_ts("2026-12-14T15:00:00Z"));
        pr.timeline = vec![
            PrEvent {
                id: "b1".to_owned(),
                at: parse_ts("2026-12-14T10:00:00Z"),
                kind: PrEventKind::ReviewSubmitted {
                    author: "acme-renovate".to_owned(),
                    verdict: ReviewVerdict::ChangesRequested,
                    is_bot: true,
                    points_raised: 2,
                },
            },
            PrEvent {
                id: "p1".to_owned(),
                at: parse_ts("2026-12-14T11:00:00Z"),
                kind: PrEventKind::CommitPushed {
                    sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                    author: "jonas".to_owned(),
                },
            },
            PrEvent {
                id: "h1".to_owned(),
                at: parse_ts("2026-12-14T13:00:00Z"),
                kind: PrEventKind::ReviewSubmitted {
                    author: "mina".to_owned(),
                    verdict: ReviewVerdict::Approved,
                    is_bot: false,
                    points_raised: 0,
                },
            },
        ];

        // Bot round counted.
        assert_eq!(completed_rounds(&pr).len(), 1);
        assert_eq!(count_rounds(&pr), 1);
        // First human review wait runs to 13:00 (4h), NOT bot review at 10:00 (1h)!
        assert_eq!(
            first_human_review_wait_working_secs(&pr, &cal),
            Some(4 * 3_600)
        );
    }

    #[test]
    fn direct_review_request_counts_while_team_request_is_excluded() {
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let w51 = IsoWeek::parse("2026-W51").expect("w51");
        let now = parse_ts("2026-12-18T16:00:00Z");

        // PR 1: direct request to jonas at 09:00, jonas reviews at 11:00 -> 2h response.
        let mut pr_direct = base_pr(
            "acme/api#201",
            "API-401 Direct request",
            "mina",
            parse_ts("2026-12-14T08:30:00Z"),
        );
        pr_direct.timeline = vec![
            PrEvent {
                id: "dr1".to_owned(),
                at: parse_ts("2026-12-14T09:00:00Z"),
                kind: PrEventKind::ReviewRequested {
                    target: ReviewTarget::User {
                        login: "jonas".to_owned(),
                    },
                },
            },
            PrEvent {
                id: "rv1".to_owned(),
                at: parse_ts("2026-12-14T11:00:00Z"),
                kind: PrEventKind::ReviewSubmitted {
                    author: "jonas".to_owned(),
                    verdict: ReviewVerdict::Approved,
                    is_bot: false,
                    points_raised: 0,
                },
            },
        ];

        // PR 2: team-only request at 09:00, jonas reviews at 16:00 (7h) -> counts in reviews_given
        // (total 2), MUST NOT enter direct response median (stays 2.0h)!
        let mut pr_team = base_pr(
            "acme/api#202",
            "API-402 Team request",
            "aiko",
            parse_ts("2026-12-14T08:30:00Z"),
        );
        pr_team.timeline = vec![
            PrEvent {
                id: "tr1".to_owned(),
                at: parse_ts("2026-12-14T09:00:00Z"),
                kind: PrEventKind::ReviewRequested {
                    target: ReviewTarget::Team {
                        team_slug: "api-team".to_owned(),
                    },
                },
            },
            PrEvent {
                id: "rv2".to_owned(),
                at: parse_ts("2026-12-14T16:00:00Z"),
                kind: PrEventKind::ReviewSubmitted {
                    author: "jonas".to_owned(),
                    verdict: ReviewVerdict::Approved,
                    is_bot: false,
                    points_raised: 0,
                },
            },
        ];

        let metrics = compute_weekly_metrics(&WeeklyMetricsInput {
            selected_week: w51,
            current_week: w51,
            now,
            calendar: &cal,
            viewer_login: "jonas",
            viewer_teams: &[],
            owners: &["acme".to_owned()],
            teams: &[],
            prs: &[pr_direct, pr_team],
            sessions: &[],
            questions: &[],
            stuck_threshold_working_days: DEFAULT_STUCK_WORKING_DAYS,
            has_historical_data: true,
        });

        assert_eq!(metrics.reviews_given_series.samples[7], Some(2));
        assert_eq!(metrics.review_response_series.sample_size, 1);
        assert_eq!(metrics.review_response_series.samples[7], Some(2 * 3_600));
        assert_eq!(
            metrics.review_response_series.latest_display.as_deref(),
            Some("2.0h")
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn multi_provider_pr_counts_once_in_total_and_preserves_canonical_order() {
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let w51 = IsoWeek::parse("2026-W51").expect("w51");
        let now = parse_ts("2026-12-18T16:00:00Z");

        let mut pr = base_pr(
            "acme/web-app#95",
            "WEB-311 Multi-agent PR",
            "jonas",
            parse_ts("2026-12-14T09:00:00Z"),
        );
        pr.state = PrLifecycleState::Merged;
        pr.merged_at = Some(parse_ts("2026-12-14T15:00:00Z"));
        pr.timeline = vec![
            PrEvent {
                id: "r1".to_owned(),
                at: parse_ts("2026-12-14T10:00:00Z"),
                kind: PrEventKind::ReviewSubmitted {
                    author: "mina".to_owned(),
                    verdict: ReviewVerdict::ChangesRequested,
                    is_bot: false,
                    points_raised: 1,
                },
            },
            PrEvent {
                id: "p1".to_owned(),
                at: parse_ts("2026-12-14T11:00:00Z"),
                kind: PrEventKind::CommitPushed {
                    sha: "1111111111111111111111111111111111111111".to_owned(),
                    author: "jonas".to_owned(),
                },
            },
            PrEvent {
                id: "r2".to_owned(),
                at: parse_ts("2026-12-14T12:00:00Z"),
                kind: PrEventKind::ReviewSubmitted {
                    author: "aiko".to_owned(),
                    verdict: ReviewVerdict::ChangesRequested,
                    is_bot: false,
                    points_raised: 1,
                },
            },
            PrEvent {
                id: "p2".to_owned(),
                at: parse_ts("2026-12-14T13:00:00Z"),
                kind: PrEventKind::CommitPushed {
                    sha: "2222222222222222222222222222222222222222".to_owned(),
                    author: "jonas".to_owned(),
                },
            },
        ];

        // Claude ran 09:30-11:30 (round 1), Codex ran 11:45-14:00 (round 2) on the SAME PR!
        let sessions = vec![
            WeeklySessionRecord {
                session_id: "s-claude".to_owned(),
                pr_key: pr.key.clone(),
                provider: AgentProvider::Claude,
                created_at: parse_ts("2026-12-14T09:30:00Z"),
                updated_at: parse_ts("2026-12-14T11:30:00Z"),
                heartbeat_at: None,
                stopped: true,
            },
            WeeklySessionRecord {
                session_id: "s-codex".to_owned(),
                pr_key: pr.key.clone(),
                provider: AgentProvider::Codex,
                created_at: parse_ts("2026-12-14T11:45:00Z"),
                updated_at: parse_ts("2026-12-14T14:00:00Z"),
                heartbeat_at: None,
                stopped: true,
            },
        ];

        let questions = vec![
            WeeklyQuestionRecord {
                id: "q1".to_owned(),
                pr_key: pr.key.clone(),
                created_at: parse_ts("2026-12-14T10:30:00Z"),
            },
            WeeklyQuestionRecord {
                id: "q2".to_owned(),
                pr_key: pr.key.clone(),
                created_at: parse_ts("2026-12-14T12:30:00Z"),
            },
        ];

        let teams = vec![
            TeamRule {
                key: "WEB".to_owned(),
                repos: vec!["acme/web-app".to_owned()],
                finish: FinishMode::Hold,
                agent: None,
            },
            TeamRule {
                key: "API".to_owned(),
                repos: vec!["acme/api".to_owned()],
                finish: FinishMode::Hold,
                agent: None,
            },
        ];

        let metrics = compute_weekly_metrics(&WeeklyMetricsInput {
            selected_week: w51,
            current_week: w51,
            now,
            calendar: &cal,
            viewer_login: "jonas",
            viewer_teams: &[],
            owners: &["acme".to_owned()],
            teams: &teams,
            prs: &[pr],
            sessions: &sessions,
            questions: &questions,
            stuck_threshold_working_days: DEFAULT_STUCK_WORKING_DAYS,
            has_historical_data: true,
        });

        assert_eq!(metrics.handled_prs, 1, "distinct PR must count ONCE");
        assert_eq!(metrics.total_prs, 1);
        assert_eq!(metrics.handled_rounds, 2);
        assert_eq!(metrics.total_rounds, 2);
        assert_eq!(metrics.interventions, 2);
        assert_eq!(
            metrics
                .provider_shares
                .iter()
                .map(|p| p.provider)
                .collect::<Vec<_>>(),
            AgentProvider::ALL
        );
        assert_eq!(metrics.provider_shares[0].rounds, 1); // Claude
        assert_eq!(metrics.provider_shares[0].distinct_prs, 1);
        assert_eq!(metrics.provider_shares[1].rounds, 0); // Antigravity
        assert_eq!(metrics.provider_shares[2].rounds, 1); // Codex
        assert_eq!(metrics.provider_shares[2].distinct_prs, 1);
        assert_eq!(metrics.provider_shares[3].rounds, 0); // Grok
        assert_eq!(
            metrics.team_merged_counts,
            vec![("WEB".to_owned(), 1), ("API".to_owned(), 0)]
        );
    }

    #[test]
    fn trend_boundaries_enforce_three_samples_and_twenty_percent_delta() {
        let base = [Some(100), Some(100), Some(100), None, None, None, None];

        // < 3 samples -> None even with huge difference.
        assert_eq!(compute_lower_is_better_trend(Some(10), 2, &base), None);
        assert_eq!(compute_lower_is_better_trend(Some(300), 1, &base), None);

        // >= 3 samples, 19% faster -> Steady.
        assert_eq!(
            compute_lower_is_better_trend(Some(81), 3, &base),
            Some(TrendDirection::Steady)
        );
        // >= 3 samples, exact 20% faster -> Faster.
        assert_eq!(
            compute_lower_is_better_trend(Some(80), 3, &base),
            Some(TrendDirection::Faster)
        );
        // >= 3 samples, 19% slower -> Steady.
        assert_eq!(
            compute_lower_is_better_trend(Some(119), 3, &base),
            Some(TrendDirection::Steady)
        );
        // >= 3 samples, exact 20% slower -> Slower.
        assert_eq!(
            compute_lower_is_better_trend(Some(120), 3, &base),
            Some(TrendDirection::Slower)
        );

        // No baseline -> None.
        assert_eq!(compute_lower_is_better_trend(Some(50), 5, &[None; 7]), None);
    }

    #[test]
    fn sparklines_handle_ties_half_up_all_zero_missing_and_ascii_mode() {
        // All missing.
        assert_eq!(render_sparkline(&[None; 8], false), "········");
        assert_eq!(render_sparkline(&[None; 8], true), "........");

        // All zero -> index 0 (`▁` / `1`).
        assert_eq!(render_sparkline(&[Some(0); 8], false), "▁▁▁▁▁▁▁▁");
        assert_eq!(render_sparkline(&[Some(0); 8], true), "11111111");

        // Exact half-up tie: max = 14, v = 1 -> 7 * 1 / 14 = 0.5 -> rounds UP to index 1 (`▂` / `2`).
        let ties = [
            Some(0),
            Some(1),
            Some(3),
            Some(5),
            Some(7),
            None,
            Some(13),
            Some(14),
        ];
        // v=0 -> 0 (▁), v=1 -> 0.5->1 (▂), v=3 -> 1.5->2 (▃), v=5 -> 2.5->3 (▄),
        // v=7 -> 3.5->4 (▅), None -> ·, v=13 -> 6.5->7 (█), v=14 -> 7 (█).
        assert_eq!(render_sparkline(&ties, false), "▁▂▃▄▅·██");
        assert_eq!(render_sparkline(&ties, true), "12345.88");
    }

    #[test]
    fn report_reminder_fires_three_hours_before_end_of_last_working_day_and_shifts_for_holidays() {
        // Standard Mon–Fri 09:00–17:00 (2026-12-18 is Friday).
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        assert!(!is_report_reminder_due(
            parse_ts("2026-12-17T16:00:00Z"),
            &cal,
            false
        ));
        assert!(!is_report_reminder_due(
            parse_ts("2026-12-18T13:59:59Z"),
            &cal,
            false
        ));
        assert!(is_report_reminder_due(
            parse_ts("2026-12-18T14:00:00Z"),
            &cal,
            false
        ));
        // Cleared once user visits Week or writes report.
        assert!(!is_report_reminder_due(
            parse_ts("2026-12-18T15:00:00Z"),
            &cal,
            true
        ));

        // Friday 2026-12-18 is in days_off -> Thursday 2026-12-17 becomes last working day!
        let holiday_cal = WorkingCalendar::new(
            WorkingSchedule {
                work_days: Weekday::MON_TO_FRI.to_vec(),
                work_hours: WorkHours::default_window(),
                days_off: vec![Date::constant(2026, 12, 18)],
            },
            TimeZone::UTC,
        );
        assert!(!is_report_reminder_due(
            parse_ts("2026-12-17T13:59:59Z"),
            &holiday_cal,
            false
        ));
        assert!(is_report_reminder_due(
            parse_ts("2026-12-17T14:00:00Z"),
            &holiday_cal,
            false
        ));
        assert!(!is_report_reminder_due(
            parse_ts("2026-12-18T15:00:00Z"),
            &holiday_cal,
            false
        ));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn stuck_prs_exclude_drafts_and_sort_longest_stuck_first() {
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let w51 = IsoWeek::parse("2026-W51").expect("w51");
        let now = parse_ts("2026-12-18T17:00:00Z"); // Fri end of day

        // Quiet since Mon 09:00 -> 5 working days (40h).
        let mut pr_old = base_pr(
            "acme/api#110",
            "API-390 Backfill ledger",
            "jonas",
            parse_ts("2026-12-14T09:00:00Z"),
        );
        pr_old.review_requests = vec![ReviewRequest::Direct {
            login: "Jonas".to_owned(),
            requested_at: Some(parse_ts("2026-12-14T09:00:00Z")),
        }];

        // Quiet since Wed 09:00 -> 3 working days (24h).
        let mut pr_mid = base_pr(
            "acme/web-app#88",
            "WEB-303 Search filters",
            "jonas",
            parse_ts("2026-12-16T09:00:00Z"),
        );
        pr_mid.checks = Some(vec![CheckStatus::required(
            "ci/test",
            CheckConclusion::Pending,
        )]);

        // Draft quiet since Mon 09:00 -> MUST be excluded from Stuck.
        let mut pr_draft = base_pr(
            "acme/web-app#89",
            "WEB-304 Draft work",
            "jonas",
            parse_ts("2026-12-14T09:00:00Z"),
        );
        pr_draft.state = PrLifecycleState::Draft;
        pr_draft.ready_at = None;

        // Recent PR quiet 1 working day -> below 2-working-day threshold.
        let pr_fresh = base_pr(
            "acme/web-app#90",
            "WEB-305 Fresh PR",
            "jonas",
            parse_ts("2026-12-18T09:00:00Z"),
        );

        // Unrelated bot PR in the same org quiet for 5 working days -> MUST be excluded.
        let mut pr_unrelated_bot = base_pr(
            "acme/other-repo#2",
            "ci: bump actions/checkout from 4 to 5",
            "dependabot[bot]",
            parse_ts("2026-12-14T09:00:00Z"),
        );
        pr_unrelated_bot.author_is_bot = true;

        // Teammate PR requesting viewer's team quiet for 4 working days -> MUST be included.
        let mut pr_team_requested = base_pr(
            "acme/api#115",
            "API-400 Team review",
            "mina",
            parse_ts("2026-12-15T09:00:00Z"),
        );
        pr_team_requested.review_requests = vec![ReviewRequest::Team {
            team_slug: "acme/platform".to_owned(),
            requested_at: Some(parse_ts("2026-12-15T09:00:00Z")),
        }];

        // Different org with same unqualified team slug `platform` MUST NOT match `other/platform`,
        // and trailing-slash `acme/` MUST NOT match an empty team entry.
        let mut pr_cross_org_team = base_pr(
            "beta/service#9",
            "Cross-org PR",
            "mina",
            parse_ts("2026-12-14T09:00:00Z"),
        );
        pr_cross_org_team.review_requests = vec![
            ReviewRequest::Team {
                team_slug: "platform".to_owned(),
                requested_at: Some(parse_ts("2026-12-14T09:00:00Z")),
            },
            ReviewRequest::Team {
                team_slug: "beta/".to_owned(),
                requested_at: Some(parse_ts("2026-12-14T09:00:00Z")),
            },
        ];

        // Timeline-only viewer review (e.g., when `reviews` was truncated) MUST still be included.
        let mut pr_timeline_reviewed = base_pr(
            "acme/design-kit#77",
            "KIT-77 Timeline review",
            "mina",
            parse_ts("2026-12-15T12:00:00Z"),
        );
        pr_timeline_reviewed.timeline = vec![PrEvent {
            id: "rev-1".to_owned(),
            at: parse_ts("2026-12-15T12:00:00Z"),
            kind: PrEventKind::ReviewSubmitted {
                author: "jonas".to_owned(),
                verdict: ReviewVerdict::Commented,
                is_bot: false,
                points_raised: 1,
            },
        }];

        let metrics = compute_weekly_metrics(&WeeklyMetricsInput {
            selected_week: w51,
            current_week: w51,
            now,
            calendar: &cal,
            viewer_login: "jonas",
            viewer_teams: &["acme/platform".to_owned(), String::new()],
            owners: &["acme".to_owned(), "beta".to_owned()],
            teams: &[],
            prs: &[
                pr_mid,
                pr_old,
                pr_draft,
                pr_fresh,
                pr_unrelated_bot,
                pr_team_requested,
                pr_cross_org_team,
                pr_timeline_reviewed,
            ],
            sessions: &[],
            questions: &[],
            stuck_threshold_working_days: DEFAULT_STUCK_WORKING_DAYS,
            has_historical_data: true,
        });

        assert_eq!(metrics.stuck.len(), 4);
        assert_eq!(metrics.stuck[0].pr_key.slug(), "acme/api#110");
        assert_eq!(
            metrics.stuck[0].waiting_summary,
            "Waiting for Jonas to review"
        );
        assert_eq!(metrics.stuck[1].pr_key.slug(), "acme/api#115");
        assert_eq!(metrics.stuck[2].pr_key.slug(), "acme/design-kit#77");
        assert_eq!(metrics.stuck[3].pr_key.slug(), "acme/web-app#88");
        assert_eq!(metrics.stuck[3].waiting_summary, "Checks running");
        assert!(metrics.stuck[0].idle_secs > metrics.stuck[1].idle_secs);
        assert!(metrics.stuck[1].idle_secs > metrics.stuck[2].idle_secs);
        assert!(metrics.stuck[2].idle_secs > metrics.stuck[3].idle_secs);
        assert!(
            metrics
                .stuck
                .iter()
                .all(|s| s.pr_key.slug() != "acme/other-repo#2"
                    && s.pr_key.slug() != "beta/service#9")
        );
    }

    proptest! {
        #[test]
        fn proptest_sparkline_always_produces_eight_chars_in_valid_alphabet(
            samples in proptest::array::uniform8(proptest::option::of(0u64..100_000u64)),
            ascii in any::<bool>()
        ) {
            let rendered = render_sparkline(&samples, ascii);
            prop_assert_eq!(rendered.chars().count(), 8);
            for (ch, sample) in rendered.chars().zip(samples.iter()) {
                if sample.is_none() {
                    prop_assert_eq!(ch, if ascii { '.' } else { '·' });
                } else if ascii {
                    let is_digit = ('1'..='8').contains(&ch);
                    prop_assert!(is_digit);
                } else {
                    let is_block = ('\u{2581}'..='\u{2588}').contains(&ch);
                    prop_assert!(is_block);
                }
            }
        }

        #[test]
        fn proptest_iso_week_shift_roundtrips(
            year in 2000i16..=2050i16,
            week in 1u8..=52u8,
            delta in -200i32..=200i32,
        ) {
            let start = IsoWeek::new(year, week).expect("valid week");
            let shifted = start.shift(delta).expect("shift in bounds");
            let back = shifted.shift(-delta).expect("reverse shift in bounds");
            prop_assert_eq!(back, start);
            let parsed = IsoWeek::parse(&shifted.to_string()).expect("parse Display output");
            prop_assert_eq!(parsed, shifted);
        }

        #[test]
        fn proptest_working_seconds_is_monotonic_and_bounded_by_wall_seconds(
            start_off in 0i64..1_000_000i64,
            delta_secs in 0i64..2_000_000i64,
        ) {
            let cal = WorkingCalendar::default_in(TimeZone::UTC);
            let base = parse_ts("2026-01-01T00:00:00Z");
            let start = Timestamp::from_second(base.as_second() + start_off).expect("ts");
            let end = Timestamp::from_second(start.as_second() + delta_secs).expect("ts");
            let mid = Timestamp::from_second(start.as_second() + delta_secs / 2).expect("ts");

            let full = cal.working_seconds_between(start, end);
            let first = cal.working_seconds_between(start, mid);
            let second = cal.working_seconds_between(mid, end);

            prop_assert!(full <= u64::try_from(delta_secs).expect("non-negative"));
            prop_assert_eq!(first + second, full);
        }

        #[test]
        fn proptest_completed_rounds_matches_count_rounds_exactly(
            ops in proptest::collection::vec(0u8..4u8, 0..30)
        ) {
            let base = parse_ts("2026-12-14T09:00:00Z");
            let mut pr = base_pr("acme/web-app#77", "WEB-77 Rounds", "jonas", base);
            for (idx, op) in ops.into_iter().enumerate() {
                let at = Timestamp::from_second(base.as_second() + i64::try_from(idx * 60).expect("i64")).expect("ts");
                let kind = match op {
                    0 => PrEventKind::ReviewSubmitted {
                        author: "mina".to_owned(),
                        verdict: ReviewVerdict::ChangesRequested,
                        is_bot: false,
                        points_raised: 1,
                    },
                    1 => PrEventKind::ReviewSubmitted {
                        author: "renovate[bot]".to_owned(),
                        verdict: ReviewVerdict::Commented,
                        is_bot: true,
                        points_raised: 1,
                    },
                    2 => PrEventKind::CommitPushed {
                        sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
                        author: "jonas".to_owned(),
                    },
                    _ => PrEventKind::CommentAdded {
                        author: "aiko".to_owned(),
                        is_bot: false,
                    },
                };
                pr.timeline.push(PrEvent {
                    id: format!("ev-{idx}"),
                    at,
                    kind,
                });
            }
            prop_assert_eq!(completed_rounds(&pr).len(), count_rounds(&pr) as usize);
        }
    }

    #[test]
    fn anchored_chart_window_keeps_latest_eight_weeks_fixed_and_slides_when_older() {
        let current = IsoWeek::parse("2026-W53").expect("current");
        let latest = current.rolling_eight_weeks();

        // Within the latest eight weeks, the window stays fixed and only selected_index moves.
        for (expected_idx, &wk) in latest.iter().enumerate() {
            let (weeks, idx) = anchored_chart_window(wk, current);
            assert_eq!(weeks, latest);
            assert_eq!(idx, expected_idx);
        }

        // Navigating older than eight weeks ago shifts left one week at a time with index 0.
        let older_one = latest[0].shift(-1).expect("older 1");
        let (weeks_1, idx_1) = anchored_chart_window(older_one, current);
        assert_eq!(idx_1, 0);
        assert_eq!(weeks_1[0], older_one);
        assert_eq!(weeks_1[7], latest[6]);

        // compute_weekly_metrics populates chart with all 8 anchored bars when viewing W52
        // while keeping rolling_weeks anchored to selected_week for TUI/CLI golden stability.
        let cal = WorkingCalendar::default_in(TimeZone::UTC);
        let w52 = latest[6];
        let now = parse_ts("2026-12-30T14:00:00Z");
        let mut pr_w53 = base_pr(
            "acme/web-app#53",
            "WEB-53 Current week merge",
            "jonas",
            parse_ts("2026-12-29T09:00:00Z"),
        );
        pr_w53.state = PrLifecycleState::Merged;
        pr_w53.merged_at = Some(parse_ts("2026-12-29T12:00:00Z"));
        let mut pr_w52 = base_pr(
            "acme/web-app#52",
            "WEB-52 Prior week merge",
            "jonas",
            parse_ts("2026-12-22T09:00:00Z"),
        );
        pr_w52.state = PrLifecycleState::Merged;
        pr_w52.merged_at = Some(parse_ts("2026-12-22T12:00:00Z"));
        let prs = [pr_w53, pr_w52];
        let owners = vec!["acme".to_owned()];
        let metrics = compute_weekly_metrics(&WeeklyMetricsInput {
            selected_week: w52,
            current_week: current,
            now,
            calendar: &cal,
            viewer_login: "jonas",
            viewer_teams: &[],
            owners: &owners,
            teams: &[],
            prs: &prs,
            sessions: &[],
            questions: &[],
            stuck_threshold_working_days: DEFAULT_STUCK_WORKING_DAYS,
            has_historical_data: true,
        });
        assert_eq!(metrics.rolling_weeks[7], w52);
        assert_eq!(metrics.chart.weeks, latest);
        assert_eq!(metrics.chart.selected_index, 6);
        assert_eq!(metrics.chart.merged[6], Some(1));
        assert_eq!(metrics.chart.merged[7], Some(1));
    }
}
