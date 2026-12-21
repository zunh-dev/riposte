//! Working-hours calendar, compact duration formatting, and future weekly metrics support.
//!
//! All functions accept explicit timestamps and timezones; this module performs zero wall-clock
//! reads or filesystem I/O.

use std::fmt;

use jiff::Timestamp;
use jiff::civil::{Date, Time, Weekday as JiffWeekday};
use jiff::tz::TimeZone;
use serde::{Deserialize, Deserializer, Serialize, de};
use thiserror::Error;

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
    use super::*;

    fn parse_ts(s: &str) -> Timestamp {
        s.parse::<Timestamp>().expect("valid RFC3339 timestamp")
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

        // Invalid WorkHours inside a full WorkingSchedule also fails cleanly.
        let bad_schedule = r#"{
            "work_days": ["mon"],
            "work_hours": {"start_hour": 25, "start_minute": 0, "end_hour": 17, "end_minute": 0},
            "days_off": []
        }"#;
        assert!(serde_json::from_str::<WorkingSchedule>(bad_schedule).is_err());

        // Fallible time helper returns None rather than panicking on out-of-range components.
        let monday = Date::constant(2026, 12, 21);
        assert_eq!(resolve_local_timestamp(&TimeZone::UTC, monday, 25, 0), None);
        assert_eq!(resolve_local_timestamp(&TimeZone::UTC, monday, 9, 60), None);
    }
}
