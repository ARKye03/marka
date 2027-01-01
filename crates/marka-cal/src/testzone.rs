use chrono::{FixedOffset, MappedLocalTime, NaiveDate, NaiveDateTime, TimeDelta, TimeZone};

/// A zone with one clock change, at Unix time `AT`, between two UTC offsets in hours.
/// Answers like `chrono::Local`: the change itself belongs to both sides, and an ambiguous
/// time lists the smaller offset first.
#[derive(Clone, Copy, Debug)]
pub struct Zone<const AT: i64, const BEFORE: i32, const AFTER: i32>;

/// 2026-03-08 00:00 jumps to 01:00.
pub type MidnightGap = Zone<1_772_946_000, -5, -4>;
/// 2026-11-01 01:00 goes back to 00:00.
pub type MidnightTwice = Zone<1_793_509_200, -4, -5>;
/// 2026-02-22 00:00 goes back to 2026-02-21 23:00.
pub type BackToYesterday = Zone<1_771_725_600, -2, -3>;
/// 2011-12-30 is skipped.
pub type NoFriday = Zone<1_325_239_200, -10, 14>;

fn hours(h: i32) -> FixedOffset {
    FixedOffset::east_opt(h * 3600).unwrap()
}

impl<const AT: i64, const BEFORE: i32, const AFTER: i32> TimeZone for Zone<AT, BEFORE, AFTER> {
    type Offset = FixedOffset;

    fn from_offset(_: &FixedOffset) -> Self {
        Self
    }

    fn offset_from_local_date(&self, date: &NaiveDate) -> MappedLocalTime<FixedOffset> {
        self.offset_from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
    }

    fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> MappedLocalTime<FixedOffset> {
        let (before, after) = (hours(BEFORE), hours(AFTER));
        let change = chrono::DateTime::from_timestamp(AT, 0).unwrap().naive_utc();
        let old = change + TimeDelta::hours(BEFORE.into());
        let new = change + TimeDelta::hours(AFTER.into());
        match (*local <= old, *local >= new) {
            (true, true) => MappedLocalTime::Ambiguous(after, before),
            (true, false) => MappedLocalTime::Single(before),
            (false, true) => MappedLocalTime::Single(after),
            (false, false) => MappedLocalTime::None,
        }
    }

    fn offset_from_utc_date(&self, date: &NaiveDate) -> FixedOffset {
        self.offset_from_utc_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
    }

    fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> FixedOffset {
        hours(if utc.and_utc().timestamp() < AT {
            BEFORE
        } else {
            AFTER
        })
    }
}
