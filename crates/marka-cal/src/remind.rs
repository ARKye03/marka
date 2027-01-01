//! Which reminders are due, and when the next one is.

use crate::model::{Event, When};
use crate::store::Key;
use chrono::{DateTime, NaiveTime, TimeDelta, TimeZone, Utc};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Events without a length count as this long, or a reminder at their start would be too late.
pub(crate) const SHORTEST: TimeDelta = TimeDelta::minutes(1);
/// How long past its start a shown reminder is remembered at least, in case its event comes back
/// or the clock was wrong.
const MEMORY: TimeDelta = TimeDelta::days(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Due {
    pub event: Event,
    /// What to mark as shown: also the earlier reminders that this one stands for.
    pub keys: Vec<Key>,
}

/// The same event in several accounts, with the reminders of all of them.
struct Occurrence<'a> {
    event: &'a Event,
    start: DateTime<Utc>,
    minutes: Vec<u32>,
}

impl Key {
    pub fn new(event: &Event, minutes: u32) -> Self {
        let start = match event.when {
            When::Timed { start, .. } => start,
            // The date itself: local midnight would change, and remind again, while travelling.
            When::AllDay { first, .. } => first.and_time(NaiveTime::MIN).and_utc(),
        };
        Self {
            uid: event.uid.clone(),
            start,
            minutes,
        }
    }

    fn occurrence(&self) -> (DateTime<Utc>, &str) {
        (self.start, &self.uid)
    }
}

fn is_over<Z: TimeZone>(event: &Event, now: DateTime<Utc>, tz: &Z) -> bool {
    let (start, end) = event.when.bounds(tz);
    now >= end.max(start + SHORTEST)
}

fn time(start: DateTime<Utc>, minutes: u32) -> DateTime<Utc> {
    let early = start.checked_sub_signed(TimeDelta::minutes(minutes.into()));
    early.unwrap_or(DateTime::<Utc>::MIN_UTC)
}

/// Events that aren't over, by start, with the reminders that can still be shown.
fn waiting<'a, Z: TimeZone>(
    events: &'a [Event],
    shown: &HashSet<Key>,
    now: DateTime<Utc>,
    tz: &Z,
) -> Vec<Occurrence<'a>> {
    let mut latest = HashMap::new();
    for key in shown {
        let minutes = latest.entry(key.occurrence()).or_insert(key.minutes);
        *minutes = key.minutes.min(*minutes);
    }
    let mut found: BTreeMap<_, Occurrence> = BTreeMap::new();
    for event in events.iter().filter(|e| !is_over(e, now, tz)) {
        let key = Key::new(event, 0);
        // After a reminder was shown, earlier ones have nothing to add.
        let latest = latest.get(&key.occurrence()).copied();
        let left = event.reminders.iter().copied();
        let left = left.filter(|m| latest.is_none_or(|latest| *m < latest));
        let same = found
            .entry((key.start, key.uid))
            .or_insert_with(|| Occurrence {
                event,
                start: event.when.bounds(tz).0,
                minutes: Vec::new(),
            });
        same.minutes.extend(left);
        if same.event.join_url.is_none() && event.join_url.is_some() {
            same.event = event;
        }
    }
    found.into_values().collect()
}

/// At most one for each event, however many of its reminders were missed.
pub fn due<Z: TimeZone>(
    events: &[Event],
    shown: &HashSet<Key>,
    now: DateTime<Utc>,
    tz: &Z,
) -> Vec<Due> {
    let waiting = waiting(events, shown, now, tz).into_iter();
    waiting
        .filter_map(|o| {
            let passed = o.minutes.iter().filter(|m| time(o.start, **m) <= now);
            let keys: Vec<_> = passed.map(|m| Key::new(o.event, *m)).collect();
            (!keys.is_empty()).then(|| Due {
                event: o.event.clone(),
                keys,
            })
        })
        .collect()
}

/// When the next reminder after `now` becomes due.
pub fn next<Z: TimeZone>(
    events: &[Event],
    shown: &HashSet<Key>,
    now: DateTime<Utc>,
    tz: &Z,
) -> Option<DateTime<Utc>> {
    let waiting = waiting(events, shown, now, tz);
    let times = waiting
        .iter()
        .flat_map(|o| o.minutes.iter().map(|m| time(o.start, *m)));
    times.filter(|at| *at > now).min()
}

/// Reminders of events that aren't over whose time had come at `since`.
pub fn passed<'a, Z: TimeZone>(
    events: impl IntoIterator<Item = &'a Event>,
    since: DateTime<Utc>,
    now: DateTime<Utc>,
    tz: &Z,
) -> Vec<Key> {
    let events = events.into_iter().filter(|e| !is_over(e, now, tz));
    events
        .flat_map(|e| {
            let start = e.when.bounds(tz).0;
            let minutes = e.reminders.iter().copied();
            let passed = minutes.filter(move |m| time(start, *m) <= since);
            passed.map(|m| Key::new(e, m))
        })
        .collect()
}

/// Drops the shown reminders that no event needs any more.
pub fn forget_ended<Z: TimeZone>(
    shown: &mut HashSet<Key>,
    events: &[Event],
    now: DateTime<Utc>,
    tz: &Z,
) {
    let going_on: HashSet<Key> = events
        .iter()
        .filter(|e| !is_over(e, now, tz))
        .map(|e| Key::new(e, 0))
        .collect();
    shown.retain(|key| {
        let any = Key {
            minutes: 0,
            ..key.clone()
        };
        now - key.start < MEMORY || going_on.contains(&any)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, NaiveDate};

    const TZ: FixedOffset = FixedOffset::west_opt(3 * 3600).unwrap();

    fn at(day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
        let local = TZ.with_ymd_and_hms(2026, 1, day, hour, minute, 0);
        local.unwrap().to_utc()
    }

    /// On the 5th, 10:00 to 11:00.
    fn call(reminders: &[u32]) -> Event {
        Event {
            when: When::Timed {
                start: at(5, 10, 0),
                end: at(5, 11, 0),
            },
            reminders: reminders.to_vec(),
            ..crate::fake::event("call")
        }
    }

    /// The whole 5th.
    fn holiday(reminders: &[u32]) -> Event {
        let first = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
        Event {
            when: When::AllDay {
                first,
                end: first.succ_opt().unwrap(),
            },
            ..call(reminders)
        }
    }

    /// Shows what is due at `now`; returns how many that were.
    fn show(events: &[Event], shown: &mut HashSet<Key>, now: DateTime<Utc>) -> usize {
        let due = due(events, shown, now, &TZ);
        let count = due.len();
        shown.extend(due.into_iter().flat_map(|d| d.keys));
        count
    }

    fn is_due(event: &Event, now: DateTime<Utc>) -> bool {
        show(std::slice::from_ref(event), &mut HashSet::new(), now) == 1
    }

    #[test]
    fn due_at_its_minute_and_not_before() {
        let event = call(&[10]);
        assert!(!is_due(&event, at(5, 9, 49)));
        assert!(is_due(&event, at(5, 9, 50)));
        assert!(!is_due(&call(&[]), at(5, 9, 59)));
    }

    #[test]
    fn each_reminder_shows_once_at_its_own_time() {
        let events = [call(&[10, 1440])];
        let mut shown = HashSet::new();
        let mut times = vec![];
        let mut now = at(4, 9, 0);
        while now < at(5, 12, 0) {
            if show(&events, &mut shown, now) > 0 {
                times.push(now);
            }
            now += TimeDelta::minutes(1);
        }
        assert_eq!(times, [at(4, 10, 0), at(5, 9, 50)]);
    }

    #[test]
    fn of_several_missed_reminders_only_one_shows() {
        let events = [call(&[1440, 10])];
        let mut shown = HashSet::new();
        assert_eq!(show(&events, &mut shown, at(5, 9, 55)), 1);
        assert_eq!(show(&events, &mut shown, at(5, 9, 55)), 0);
        assert_eq!(shown.len(), 2);
    }

    #[test]
    fn missed_reminders_show_until_the_event_ends() {
        assert!(is_due(&call(&[10]), at(5, 10, 59)));
        assert!(!is_due(&call(&[10]), at(5, 11, 0)));
        assert!(!is_due(&call(&[10]), at(6, 9, 0)));
    }

    #[test]
    fn an_event_without_length_reminds_at_its_start() {
        let mut ping = call(&[0]);
        let start = at(5, 10, 0);
        ping.when = When::Timed { start, end: start };
        assert!(is_due(&ping, start + TimeDelta::milliseconds(5)));
        assert!(!is_due(&ping, at(5, 10, 1)));
    }

    #[test]
    fn a_meeting_in_two_accounts_reminds_once() {
        let mine = Event {
            join_url: None,
            ..call(&[10])
        };
        let other = Event {
            account: "ben@example.com".into(),
            ..call(&[10, 30])
        };
        let events = [mine, other.clone()];
        let found = due(&events, &HashSet::new(), at(5, 9, 50), &TZ);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].event, other, "the one with a link");
        let mut shown = HashSet::new();
        assert_eq!(show(&events, &mut shown, at(5, 9, 30)), 1);
        assert_eq!(show(&events, &mut shown, at(5, 9, 50)), 1);
        assert_eq!(show(&events, &mut shown, at(5, 9, 51)), 0);
    }

    #[test]
    fn a_moved_event_is_due_again() {
        let mut shown = HashSet::new();
        assert_eq!(show(&[call(&[10])], &mut shown, at(5, 9, 50)), 1);
        let mut moved = call(&[10]);
        moved.when = When::Timed {
            start: at(5, 15, 0),
            end: at(5, 16, 0),
        };
        assert_eq!(show(&[moved.clone()], &mut shown, at(5, 9, 55)), 0);
        assert_eq!(show(&[moved], &mut shown, at(5, 14, 50)), 1);
    }

    #[test]
    fn an_earlier_reminder_added_later_stays_quiet() {
        let mut shown = HashSet::new();
        assert_eq!(show(&[call(&[10])], &mut shown, at(5, 9, 50)), 1);
        assert_eq!(show(&[call(&[15])], &mut shown, at(5, 9, 52)), 0);
        assert_eq!(show(&[call(&[15, 5])], &mut shown, at(5, 9, 55)), 1);
    }

    #[test]
    fn all_day_events_count_from_local_midnight() {
        let event = holiday(&[60]);
        assert!(!is_due(&event, at(4, 22, 59)));
        assert!(is_due(&event, at(4, 23, 0)));
        assert!(is_due(&event, at(5, 23, 59)));
        assert!(!is_due(&event, at(6, 0, 0)));
    }

    #[test]
    fn an_all_day_event_does_not_remind_again_in_another_zone() {
        let events = [holiday(&[60])];
        let mut shown = HashSet::new();
        assert_eq!(show(&events, &mut shown, at(4, 23, 0)), 1);
        let west = FixedOffset::west_opt(8 * 3600).unwrap();
        assert_eq!(due(&events, &shown, at(5, 12, 0), &west), []);
    }

    #[test]
    fn next_is_the_earliest_one_left() {
        let events = [call(&[10, 1440]), holiday(&[60])];
        let next = |shown: &HashSet<Key>, now| next(&events, shown, now, &TZ);
        let none = HashSet::new();
        assert_eq!(next(&none, at(3, 0, 0)), Some(at(4, 10, 0)));
        assert_eq!(next(&none, at(4, 10, 0)), Some(at(4, 23, 0)));
        assert_eq!(next(&none, at(4, 23, 0)), Some(at(5, 9, 50)));
        assert_eq!(next(&none, at(5, 9, 50)), None);
        let shown = [Key::new(&events[0], 10)].into();
        assert_eq!(next(&shown, at(3, 0, 0)), Some(at(4, 23, 0)));
    }

    #[test]
    fn absurd_reminders_do_no_harm() {
        let mut event = call(&[u32::MAX]);
        assert!(is_due(&event, at(5, 9, 0)));
        event.when = When::Timed {
            start: DateTime::<Utc>::MIN_UTC,
            end: at(5, 11, 0),
        };
        assert!(is_due(&event, at(5, 9, 0)));
    }

    #[test]
    fn passed_lists_what_was_due_by_then() {
        let events = [call(&[10, 30])];
        let passed = |since, now| passed(&events, since, now, &TZ);
        let half = Key::new(&events[0], 30);
        assert_eq!(passed(at(5, 9, 40), at(5, 9, 55)), [half]);
        assert_eq!(passed(at(5, 9, 50), at(5, 11, 0)), []);
    }

    #[test]
    fn shown_reminders_go_after_their_events() {
        let mut long = call(&[10]);
        long.uid = "long".into();
        long.when = When::Timed {
            start: at(5, 10, 0),
            end: at(9, 10, 0),
        };
        let events = [call(&[10]), long.clone()];
        let gone = Event {
            uid: "gone".into(),
            ..call(&[10])
        };
        let all = [&events[0], &events[1], &gone].map(|e| Key::new(e, 10));
        let mut shown = HashSet::from(all.clone());
        forget_ended(&mut shown, &events, at(5, 10, 30), &TZ);
        assert_eq!(shown, all.into());
        forget_ended(&mut shown, &events, at(7, 0, 0), &TZ);
        assert_eq!(shown, [Key::new(&long, 10)].into());
        forget_ended(&mut shown, &events, at(9, 10, 0), &TZ);
        assert_eq!(shown, [].into());
    }
}
