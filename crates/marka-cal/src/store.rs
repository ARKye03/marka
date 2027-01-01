use crate::model::{Account, Calendar, Event, When};
use crate::remind;
use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// A reminder of one occurrence of an event, the same in every account that has it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Key {
    pub uid: String,
    pub start: DateTime<Utc>,
    /// Before the start. Files without it count as reminded at the start.
    #[serde(default)]
    pub minutes: u32,
}

#[derive(Deserialize)]
struct Saved {
    accounts: Vec<Account>,
    shown: HashSet<Key>,
    #[serde(default)]
    loaded: Option<(DateTime<Utc>, DateTime<Utc>)>,
    events: Vec<Event>,
}

#[derive(Serialize)]
struct Saving<'a> {
    accounts: &'a [Account],
    shown: &'a HashSet<Key>,
    loaded: Option<(DateTime<Utc>, DateTime<Utc>)>,
    events: &'a [Event],
}

/// Accounts, their events and the reminders already shown. Never holds tokens.
#[derive(Debug, Default)]
pub struct Store {
    path: PathBuf,
    pub accounts: Vec<Account>,
    pub shown: HashSet<Key>,
    /// The range of the last sync that got events.
    pub loaded: Option<(DateTime<Utc>, DateTime<Utc>)>,
    events: Vec<Event>,
}

impl Store {
    pub fn default_path() -> PathBuf {
        marka_settings::state_dir().join("calendar.json")
    }

    /// A damaged file is kept beside the new one as `calendar.json.bad`.
    pub fn load(path: &Path) -> Self {
        let empty = Self {
            path: path.to_owned(),
            ..Self::default()
        };
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    log::warn!("calendar cache {}: {e}; starting empty", path.display());
                }
                return empty;
            }
        };
        match serde_json::from_slice::<Saved>(&bytes) {
            Ok(saved) => Self {
                accounts: saved.accounts,
                shown: saved.shown,
                loaded: saved.loaded,
                events: saved.events,
                ..empty
            },
            Err(e) => {
                // The error's own text can quote event details.
                log::warn!(
                    "calendar cache {} is damaged at line {} column {}; starting empty",
                    path.display(),
                    e.line(),
                    e.column()
                );
                if let Err(e) = fs::rename(path, sibling(path, ".bad")) {
                    log::warn!("keeping the damaged calendar cache: {e}");
                }
                empty
            }
        }
    }

    pub fn save(&self) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_vec(&Saving {
            accounts: &self.accounts,
            shown: &self.shown,
            loaded: self.loaded,
            events: &self.events,
        })?;
        let tmp = sibling(&self.path, ".tmp");
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        // `mode` doesn't apply to a file left over from an interrupted save.
        file.set_permissions(Permissions::from_mode(0o600))?;
        file.write_all(&json)?;
        // Or a power cut could leave an empty file, and with it no accounts.
        file.sync_all()?;
        fs::rename(&tmp, &self.path)
    }

    /// Replaces the events of one calendar. Ignored if the calendar is gone, so a sync that
    /// ends after its account was removed doesn't bring the events back.
    pub fn set_events(&mut self, account: &str, calendar: &str, events: Vec<Event>) {
        let accounts = &self.accounts;
        self.events.retain(|e| {
            (e.account != account || e.calendar != calendar)
                && find(accounts, &e.account, &e.calendar).is_some()
        });
        if find(accounts, account, calendar).is_some() {
            self.events.extend(events.into_iter().map(|e| Event {
                account: account.to_owned(),
                calendar: calendar.to_owned(),
                ..e
            }));
        }
    }

    /// A reminder stays marked as shown while another account has the same event.
    pub fn remove_account(&mut self, account: &str) {
        self.accounts.retain(|a| a.id != account);
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.events)
            .into_iter()
            .partition(|e| e.account == account);
        self.events = kept;
        let mut uids: HashSet<&str> = gone.iter().map(|e| e.uid.as_str()).collect();
        for event in &self.events {
            uids.remove(event.uid.as_str());
        }
        self.shown.retain(|key| !uids.contains(key.uid.as_str()));
    }

    /// Marks the reminders from before the account's sign-in as shown.
    pub fn hush<Z: TimeZone>(&mut self, account: &str, now: DateTime<Utc>, tz: &Z) {
        let found = self.accounts.iter().find(|a| a.id == account);
        if let Some(since) = found.and_then(|a| a.signed_in) {
            let events = self.events.iter().filter(|e| e.account == account);
            self.shown.extend(remind::passed(events, since, now, tz));
        }
    }

    pub fn forget_ended<Z: TimeZone>(&mut self, now: DateTime<Utc>, tz: &Z) {
        remind::forget_ended(&mut self.shown, &self.events, now, tz);
    }

    /// Events of shown calendars that overlap `from..to`, all-day ones first, then by start.
    pub fn events_between<Z: TimeZone>(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        tz: &Z,
    ) -> Vec<Event> {
        let mut found: Vec<_> = self
            .events
            .iter()
            .filter(|e| find(&self.accounts, &e.account, &e.calendar).is_some_and(|c| c.shown))
            .filter_map(|e| {
                let (start, end) = e.when.bounds(tz);
                let overlaps = start < to && (end > from || start >= from);
                overlaps.then_some((matches!(e.when, When::Timed { .. }), start, e))
            })
            .collect();
        // Up to the id, so that the order doesn't depend on which calendar was synced last.
        found.sort_by(|(timed_a, start_a, a), (timed_b, start_b, b)| {
            let key_a = (timed_a, start_a, &a.title, &a.account, &a.calendar, &a.id);
            key_a.cmp(&(timed_b, start_b, &b.title, &b.account, &b.calendar, &b.id))
        });
        found.into_iter().map(|(.., e)| e.clone()).collect()
    }
}

fn find<'a>(accounts: &'a [Account], account: &str, calendar: &str) -> Option<&'a Calendar> {
    accounts
        .iter()
        .find(|a| a.id == account)?
        .calendars
        .iter()
        .find(|c| c.id == calendar)
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(suffix);
    PathBuf::from(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, NaiveDate, TimeDelta};

    const TZ: FixedOffset = FixedOffset::west_opt(3 * 3600).unwrap();

    fn local(day: u32, hour: u32) -> DateTime<Utc> {
        TZ.with_ymd_and_hms(2026, 1, day, hour, 0, 0)
            .unwrap()
            .to_utc()
    }

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, day).unwrap()
    }

    fn timed(title: &str, start: DateTime<Utc>, end: DateTime<Utc>) -> Event {
        event(title, When::Timed { start, end })
    }

    fn all_day(title: &str, first: u32, end: u32) -> Event {
        event(
            title,
            When::AllDay {
                first: date(first),
                end: date(end),
            },
        )
    }

    fn event(title: &str, when: When) -> Event {
        Event {
            account: "ana@example.org".into(),
            calendar: "work".into(),
            id: format!("id-{title}"),
            uid: format!("uid-{title}"),
            title: title.into(),
            when,
            location: "Room 1".into(),
            join_url: Some("https://zoom.us/j/1".into()),
            page_url: None,
            reminders: vec![10, 1440],
        }
    }

    fn account(id: &str) -> Account {
        let calendar = |id: &str, shown| Calendar {
            id: id.into(),
            name: id.to_uppercase(),
            color: "#123456".into(),
            shown,
        };
        Account {
            id: id.into(),
            provider: "google".into(),
            calendars: vec![calendar("work", true), calendar("hidden", false)],
            signed_in: None,
        }
    }

    fn store_at(path: &Path) -> Store {
        let mut store = Store::load(path);
        store.accounts = vec![account("ana@example.org"), account("ana@example.com")];
        store
    }

    fn store(events: Vec<Event>) -> Store {
        let mut store = store_at(Path::new("/nonexistent/calendar.json"));
        store.set_events("ana@example.org", "work", events);
        store
    }

    fn titles(store: &Store, from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<String> {
        let events = store.events_between(from, to, &TZ);
        events.into_iter().map(|e| e.title).collect()
    }

    fn on(store: &Store, day: u32) -> Vec<String> {
        titles(store, local(day, 0), local(day + 1, 0))
    }

    #[test]
    fn event_over_midnight_is_in_both_days() {
        let s = store(vec![timed("late", local(5, 23), local(6, 1))]);
        assert_eq!(on(&s, 4), [""; 0]);
        assert_eq!(on(&s, 5), ["late"]);
        assert_eq!(on(&s, 6), ["late"]);
        assert_eq!(on(&s, 7), [""; 0]);
    }

    #[test]
    fn event_ending_at_midnight_is_not_in_the_next_day() {
        let s = store(vec![
            timed("evening", local(5, 22), local(6, 0)),
            all_day("holiday", 5, 6),
        ]);
        assert_eq!(on(&s, 5), ["holiday", "evening"]);
        assert_eq!(on(&s, 6), [""; 0]);
    }

    #[test]
    fn event_without_length_is_in_its_day_only() {
        let s = store(vec![timed("ping", local(6, 0), local(6, 0))]);
        assert_eq!(on(&s, 5), [""; 0]);
        assert_eq!(on(&s, 6), ["ping"]);
    }

    #[test]
    fn all_day_events_sort_before_timed_ones() {
        let s = store(vec![
            timed("noon", local(5, 12), local(5, 13)),
            timed("dawn", local(4, 23), local(5, 6)),
            all_day("trip", 5, 7),
        ]);
        assert_eq!(on(&s, 5), ["trip", "dawn", "noon"]);
    }

    #[test]
    fn hidden_calendars_are_left_out() {
        let mut s = store(vec![]);
        let secret = timed("secret", local(5, 9), local(5, 10));
        s.set_events("ana@example.org", "hidden", vec![secret]);
        assert_eq!(on(&s, 5), [""; 0]);
        s.accounts[0].calendars[1].shown = true;
        assert_eq!(on(&s, 5), ["secret"]);
    }

    #[test]
    fn set_events_replaces_only_that_calendar() {
        let mut s = store(vec![timed("old", local(5, 9), local(5, 10))]);
        let other = timed("other", local(5, 11), local(5, 12));
        s.set_events("ana@example.com", "work", vec![other]);
        let new = timed("new", local(5, 8), local(5, 9));
        s.set_events("ana@example.org", "work", vec![new]);
        assert_eq!(on(&s, 5), ["new", "other"]);
    }

    #[test]
    fn set_events_files_them_under_that_calendar() {
        let mut s = store(vec![]);
        let mut unfiled = timed("call", local(5, 9), local(5, 10));
        unfiled.account.clear();
        unfiled.calendar.clear();
        s.set_events("ana@example.org", "work", vec![unfiled]);
        assert_eq!(s.events, [timed("call", local(5, 9), local(5, 10))]);
    }

    #[test]
    fn events_of_an_unknown_calendar_are_not_kept() {
        let mut s = store(vec![]);
        let late = timed("late", local(5, 9), local(5, 10));
        s.set_events("gone@example.org", "work", vec![late.clone()]);
        s.set_events("ana@example.org", "gone", vec![late]);
        assert_eq!(s.events, []);
    }

    #[test]
    fn events_of_a_dropped_calendar_go_at_the_next_sync() {
        let mut s = store(vec![timed("old", local(5, 9), local(5, 10))]);
        s.accounts[0].calendars.remove(0);
        s.set_events("ana@example.org", "hidden", vec![]);
        assert_eq!(s.events, []);
    }

    #[test]
    fn round_trip_keeps_everything() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new/calendar.json");
        let mut s = store_at(&path);
        let events = vec![
            timed("call", local(5, 9), local(5, 10)),
            all_day("trip", 5, 7),
        ];
        s.set_events("ana@example.org", "work", events);
        s.shown.insert(Key {
            uid: "uid-call".into(),
            start: local(5, 9) + TimeDelta::milliseconds(5),
            minutes: 10,
        });
        s.loaded = Some((local(1, 0), local(30, 0)));
        s.save().unwrap();

        let back = Store::load(&path);
        assert_eq!(back.accounts, s.accounts);
        assert_eq!(back.events, s.events);
        assert_eq!(back.events.len(), 2);
        assert_eq!(back.shown, s.shown);
        assert_eq!(back.loaded, s.loaded);
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn a_file_from_before_reminders_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("calendar.json");
        let old = r#"{
            "accounts": [{"id": "ana@example.org", "provider": "google", "calendars": []}],
            "shown": [{"uid": "uid-call", "start": "2026-01-05T12:00:00Z"}],
            "events": []
        }"#;
        fs::write(&path, old).unwrap();
        let s = Store::load(&path);
        assert_eq!(s.accounts.len(), 1);
        let key = Key {
            uid: "uid-call".into(),
            start: local(5, 9),
            minutes: 0,
        };
        assert_eq!(s.shown, [key].into());
    }

    #[test]
    fn file_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("calendar.json");
        let leftover = dir.path().join("calendar.json.tmp");
        fs::write(&leftover, "").unwrap();
        fs::set_permissions(&leftover, fs::Permissions::from_mode(0o644)).unwrap();
        store_at(&path).save().unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn damaged_file_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("calendar.json");
        for damaged in [b"{\"accounts\": [".as_slice(), b"\xff\xfe"] {
            fs::write(&path, damaged).unwrap();
            let s = Store::load(&path);
            assert_eq!(s.accounts, []);
            assert!(!path.exists());
            let kept = fs::read(dir.path().join("calendar.json.bad")).unwrap();
            assert_eq!(kept, damaged);
        }
    }

    #[test]
    fn missing_file_is_an_empty_store() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::load(&dir.path().join("calendar.json"));
        assert_eq!(s.accounts, []);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn removing_an_account_removes_its_events_and_shown_reminders() {
        let mut s = store(vec![
            timed("own", local(5, 9), local(5, 10)),
            timed("both", local(5, 11), local(5, 12)),
        ]);
        let both = timed("both", local(5, 11), local(5, 12));
        s.set_events("ana@example.com", "work", vec![both]);
        let key = |uid: &str, start| Key {
            uid: uid.into(),
            start,
            minutes: 10,
        };
        let kept = key("uid-both", local(5, 11));
        s.shown = [key("uid-own", local(5, 9)), kept.clone()].into();

        s.remove_account("ana@example.org");

        assert_eq!(s.accounts, [account("ana@example.com")]);
        assert_eq!(on(&s, 5), ["both"]);
        assert_eq!(s.shown, [kept].into(), "the other account would repeat it");
    }
}
