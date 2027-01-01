use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Offset, TimeDelta, TimeZone, Utc};
use serde::{Deserialize, Serialize};

/// When an event happens. `end` is exclusive in both forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    Timed {
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    },
    AllDay {
        first: NaiveDate,
        end: NaiveDate,
    },
}

impl When {
    /// Start and end as instants; all-day events follow the days of `tz`.
    pub fn bounds<Z: TimeZone>(&self, tz: &Z) -> (DateTime<Utc>, DateTime<Utc>) {
        match *self {
            Self::Timed { start, end } => (start, end),
            Self::AllDay { first, end } => (day_start(first, tz), day_start(end, tz)),
        }
    }
}

/// Local midnight, or the first time after it that exists. Zones have skipped up to a whole day.
pub fn day_start<Z: TimeZone>(date: NaiveDate, tz: &Z) -> DateTime<Utc> {
    let midnight = date.and_time(NaiveTime::MIN);
    (0..=24 * 60)
        .find_map(|m| first_instant(midnight + TimeDelta::minutes(m), tz))
        .unwrap_or_else(|| midnight.and_utc())
}

/// `chrono::Local` counts the moment of a clock change on both sides and doesn't order
/// ambiguous times, so each answer is converted back and the earliest match wins.
fn first_instant<Z: TimeZone>(local: NaiveDateTime, tz: &Z) -> Option<DateTime<Utc>> {
    let offsets = tz.offset_from_local_datetime(&local);
    [offsets.clone().earliest(), offsets.latest()]
        .into_iter()
        .flatten()
        .map(|offset| (local - offset.fix()).and_utc())
        .filter(|t| t.with_timezone(tz).naive_local() == local)
        .min()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub account: String,
    pub calendar: String,
    pub id: String,
    /// The same in every account that has the event, unlike `id`.
    pub uid: String,
    pub title: String,
    pub when: When,
    pub location: String,
    pub join_url: Option<String>,
    pub page_url: Option<String>,
    /// Minutes before the start.
    pub reminders: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Calendar {
    pub id: String,
    pub name: String,
    pub color: String,
    pub shown: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// The address shown to the user.
    pub id: String,
    pub provider: String,
    pub calendars: Vec<Calendar>,
    /// The last sign-in. Reminders from before it stay quiet.
    #[serde(default)]
    pub signed_in: Option<DateTime<Utc>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testzone::{BackToYesterday, MidnightGap, MidnightTwice, NoFriday};
    use chrono::{FixedOffset, TimeDelta};

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn utc(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }

    fn one_day<Z: TimeZone>(date: NaiveDate, tz: &Z) -> (DateTime<Utc>, DateTime<Utc>) {
        When::AllDay {
            first: date,
            end: date.succ_opt().unwrap(),
        }
        .bounds(tz)
    }

    #[test]
    fn timed_bounds_ignore_the_zone() {
        let (start, end) = (utc("2026-01-05T12:00:00Z"), utc("2026-01-05T13:00:00Z"));
        let tz = FixedOffset::east_opt(9 * 3600).unwrap();
        assert_eq!(When::Timed { start, end }.bounds(&tz), (start, end));
    }

    #[test]
    fn all_day_runs_between_local_midnights() {
        let montevideo = FixedOffset::west_opt(3 * 3600).unwrap();
        assert_eq!(
            one_day(day(2026, 1, 5), &montevideo),
            (utc("2026-01-05T03:00:00Z"), utc("2026-01-06T03:00:00Z"))
        );
    }

    #[test]
    fn missing_midnight_starts_at_the_first_valid_time() {
        let (start, end) = one_day(day(2026, 3, 8), &MidnightGap {});
        assert_eq!(start, utc("2026-03-08T05:00:00Z"));
        assert_eq!(end - start, TimeDelta::hours(23));
    }

    #[test]
    fn repeated_midnight_starts_at_the_first_one() {
        let (start, end) = one_day(day(2026, 11, 1), &MidnightTwice {});
        assert_eq!(start, utc("2026-11-01T04:00:00Z"));
        assert_eq!(end - start, TimeDelta::hours(25));
    }

    #[test]
    fn clock_going_back_at_midnight_lengthens_the_day_before() {
        let (start, end) = one_day(day(2026, 2, 21), &BackToYesterday {});
        assert_eq!(end, utc("2026-02-22T03:00:00Z"));
        assert_eq!(end - start, TimeDelta::hours(25));
    }

    #[test]
    fn a_skipped_day_is_empty() {
        let (start, end) = one_day(day(2011, 12, 30), &NoFriday {});
        assert_eq!(start, utc("2011-12-30T10:00:00Z"));
        assert_eq!(end, start);
    }
}
