//! Keeps the cache up to date: who is synced when, and what happens when it fails.

use crate::accounts::{Failure, Pending};
use crate::model::{Calendar, Event, When, day_start};
use crate::provider::{Provider, ProviderError, Secret, Service};
use crate::remind::{self, Due};
use crate::secrets::{Secrets, SecretsError};
use crate::store::{Key, Store};
use chrono::{DateTime, Days, Local, Months, TimeDelta, TimeZone, Utc};
use smol::Timer;
use smol::channel::{Receiver, Sender, bounded, unbounded};
use smol::future::or;
use std::collections::HashMap;
use std::fmt;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

const EVERY: TimeDelta = TimeDelta::minutes(5);
/// The network is often late at login and after waking, so the first retry comes soon.
const FIRST_RETRY: TimeDelta = TimeDelta::minutes(1);
const LAST_RETRY: TimeDelta = TimeDelta::hours(1);
/// Timers stop while the machine sleeps, so longer waits look at the clock in between.
const LONGEST_NAP: Duration = Duration::from_secs(60);
/// Until reminders are looked at again, for the same reason and to retry failed ones.
const REMIND_EVERY: TimeDelta = TimeDelta::minutes(1);

pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;

    /// May return early.
    fn sleep_until(&self, at: DateTime<Utc>) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

pub struct WallClock;

impl Clock for WallClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }

    fn sleep_until(&self, at: DateTime<Utc>) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let left = (at - self.now()).to_std().unwrap_or_default();
        Box::pin(async move {
            Timer::after(left.min(LONGEST_NAP)).await;
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Changed,
    /// A sign-in ended: the account, or why there is none.
    LoginFinished(Result<String, Failure>),
}

/// Why an account isn't up to date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// The OAuth client is missing.
    NoClient,
    Secrets(SecretsError),
    Provider(ProviderError),
}

/// For the log.
impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoClient => f.write_str("no OAuth client is saved"),
            Self::Secrets(e) => e.fmt(f),
            Self::Provider(e) => e.fmt(f),
        }
    }
}

impl Trouble {
    /// Nothing but the user can fix it.
    fn needs_login(&self) -> bool {
        matches!(
            self,
            Self::NoClient | Self::Provider(ProviderError::SignedOut)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountInfo {
    pub id: String,
    pub provider: String,
    pub trouble: Option<Trouble>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarInfo {
    pub account: String,
    pub calendar: Calendar,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventInfo {
    pub account: String,
    pub calendar: String,
    pub id: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub all_day: bool,
    pub title: String,
    pub location: String,
    pub join_url: Option<String>,
    pub page_url: Option<String>,
}

pub struct Engine<S> {
    pub(crate) secrets: S,
    services: Vec<Box<dyn Service>>,
    clock: Box<dyn Clock>,
    pub(crate) notices: Sender<Notice>,
    /// Holds one request at most, however many were made.
    requests: (Sender<()>, Receiver<()>),
    /// The same, for looking at the reminders.
    reminders: (Sender<()>, Receiver<()>),
    state: Mutex<State>,
}

pub(crate) struct State {
    pub store: Store,
    /// One for every account in the store.
    pub sessions: HashMap<String, Session>,
    /// Kept because they hold the access tokens.
    pub providers: HashMap<String, Arc<dyn Provider>>,
    pub login: Option<Pending>,
    pub last_ticket: u64,
    /// What listeners last heard of.
    announced: Visible,
    last_epoch: u64,
}

#[derive(Default, PartialEq)]
struct Visible {
    accounts: Vec<AccountInfo>,
    calendars: Vec<CalendarInfo>,
    events: Vec<EventInfo>,
    loaded: Option<(DateTime<Utc>, DateTime<Utc>)>,
}

/// How an account is doing since the daemon started.
pub(crate) struct Session {
    /// Kept so that a keyring locked later doesn't ask for its password at every sync.
    pub token: Option<Secret>,
    pub trouble: Option<Trouble>,
    failures: u32,
    retry: Retry,
    /// Changes with the token or the client: a sync that began before is then ignored.
    epoch: u64,
}

enum Retry {
    Now,
    At {
        from: DateTime<Utc>,
        until: DateTime<Utc>,
        /// Not even when asked.
        strict: bool,
    },
    WhenAsked,
    AfterLogin,
}

impl Retry {
    fn after(from: DateTime<Utc>, wait: TimeDelta) -> Self {
        Self::At {
            from,
            until: from + wait,
            strict: false,
        }
    }

    fn is_due(&self, now: DateTime<Utc>, asked: bool) -> bool {
        match *self {
            Self::Now => true,
            Self::At {
                from,
                until,
                strict,
            } => now >= until || now < from || (asked && !strict),
            Self::WhenAsked => asked,
            Self::AfterLogin => false,
        }
    }
}

impl Session {
    /// `listed`: the calendar list arrived.
    fn finish(
        &mut self,
        trouble: Option<Trouble>,
        listed: bool,
        began: DateTime<Utc>,
        now: DateTime<Utc>,
    ) {
        // Then only some calendars failed, which shouldn't slow the others down.
        let partial = listed && matches!(trouble, Some(Trouble::Provider(ProviderError::Other(_))));
        self.failures = match trouble {
            Some(_) if !partial => self.failures + 1,
            _ => 0,
        };
        let backoff = || (FIRST_RETRY * (1 << (self.failures - 1).min(10))).min(LAST_RETRY);
        self.retry = match &trouble {
            None => Retry::after(began, EVERY),
            Some(_) if partial => Retry::after(began, EVERY),
            Some(t) if t.needs_login() => Retry::AfterLogin,
            Some(Trouble::Secrets(SecretsError::Locked)) => Retry::WhenAsked,
            Some(Trouble::Provider(ProviderError::Limited(wait))) => Retry::At {
                from: now,
                until: now
                    + TimeDelta::from_std(*wait)
                        .unwrap_or(LAST_RETRY)
                        .max(backoff()),
                strict: true,
            },
            Some(_) => Retry::after(now, backoff()),
        };
        self.trouble = match trouble {
            // The time left isn't shown, so another one is no news.
            Some(Trouble::Provider(ProviderError::Limited(_))) => {
                Some(Trouble::Provider(ProviderError::Limited(Duration::ZERO)))
            }
            other => other,
        };
    }
}

#[derive(Default)]
struct Fetched {
    calendars: Option<Vec<Calendar>>,
    events: Vec<(String, Vec<Event>)>,
    trouble: Option<Trouble>,
}

type Window = (DateTime<Utc>, DateTime<Utc>);

/// The range that is kept: from a month back to six months ahead, in whole local days.
pub fn window<Z: TimeZone>(now: DateTime<Utc>, tz: &Z) -> Window {
    let today = now.with_timezone(tz).date_naive();
    let first = today.checked_sub_months(Months::new(1));
    let end = today
        .checked_add_months(Months::new(6))
        .and_then(|last| last.checked_add_days(Days::new(1)));
    (
        day_start(first.unwrap_or(today), tz),
        day_start(end.unwrap_or(today), tz),
    )
}

impl State {
    /// Starts over with `account`, for instance after a login.
    pub fn renew(&mut self, account: &str, token: Option<Secret>) {
        self.last_epoch += 1;
        let session = Session {
            token,
            trouble: None,
            failures: 0,
            retry: Retry::Now,
            epoch: self.last_epoch,
        };
        self.sessions.insert(account.to_owned(), session);
    }

    fn epoch(&self, account: &str) -> Option<u64> {
        self.sessions.get(account).map(|s| s.epoch)
    }

    fn accounts(&self) -> Vec<AccountInfo> {
        let accounts = self.store.accounts.iter();
        accounts
            .map(|a| AccountInfo {
                id: a.id.clone(),
                provider: a.provider.clone(),
                trouble: self.sessions.get(&a.id).and_then(|s| s.trouble.clone()),
            })
            .collect()
    }

    fn calendars(&self) -> Vec<CalendarInfo> {
        let accounts = self.store.accounts.iter();
        accounts
            .flat_map(|a| {
                a.calendars.iter().map(|c| CalendarInfo {
                    account: a.id.clone(),
                    calendar: c.clone(),
                })
            })
            .collect()
    }

    fn events(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<EventInfo> {
        let events = self.store.events_between(from, to, &Local);
        events
            .into_iter()
            .map(|e| {
                let (start, end) = e.when.bounds(&Local);
                EventInfo {
                    account: e.account,
                    calendar: e.calendar,
                    id: e.id,
                    start,
                    end,
                    all_day: matches!(e.when, When::AllDay { .. }),
                    title: e.title,
                    location: e.location,
                    join_url: e.join_url,
                    page_url: e.page_url,
                }
            })
            .collect()
    }

    /// Events of shown calendars that can have reminders due now or later.
    fn coming(&self, now: DateTime<Utc>) -> Vec<Event> {
        let (from, to) = (now - remind::SHORTEST, DateTime::<Utc>::MAX_UTC);
        self.store.events_between(from, to, &Local)
    }

    fn visible(&self) -> Visible {
        Visible {
            accounts: self.accounts(),
            calendars: self.calendars(),
            events: self.events(DateTime::<Utc>::MIN_UTC, DateTime::<Utc>::MAX_UTC),
            loaded: self.store.loaded,
        }
    }

    pub fn save(&self) {
        if let Err(e) = self.store.save() {
            log::error!("cannot save the calendar cache: {e}");
        }
    }
}

/// Keeps which calendars the user chose to see.
pub(crate) fn keep_shown(calendars: &mut [Calendar], before: &[Calendar]) {
    for calendar in calendars {
        if let Some(old) = before.iter().find(|c| c.id == calendar.id) {
            calendar.shown = old.shown;
        }
    }
}

impl<S: Secrets> Engine<S> {
    /// The receiver gets what there is to tell.
    pub fn new(
        store: Store,
        secrets: S,
        services: Vec<Box<dyn Service>>,
        clock: Box<dyn Clock>,
    ) -> (Self, Receiver<Notice>) {
        let (notices, heard) = unbounded();
        let mut state = State {
            store,
            sessions: HashMap::new(),
            providers: HashMap::new(),
            login: None,
            last_ticket: 0,
            announced: Visible::default(),
            last_epoch: 0,
        };
        let accounts: Vec<_> = state.store.accounts.iter().map(|a| a.id.clone()).collect();
        for account in accounts {
            state.renew(&account, None);
        }
        state.announced = state.visible();
        let engine = Self {
            secrets,
            services,
            clock,
            notices,
            requests: bounded(1),
            reminders: bounded(1),
            state: Mutex::new(state),
        };
        (engine, heard)
    }

    /// Never held while waiting for anything.
    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn service(&self, id: &str) -> Option<&dyn Service> {
        self.services.iter().find(|s| s.id() == id).map(|s| &**s)
    }

    pub fn accounts(&self) -> Vec<AccountInfo> {
        self.state().accounts()
    }

    pub fn calendars(&self) -> Vec<CalendarInfo> {
        self.state().calendars()
    }

    /// Events of shown calendars that overlap `from..to`.
    pub fn events(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<EventInfo> {
        self.state().events(from, to)
    }

    /// The range that events are known for.
    pub fn loaded(&self) -> Option<Window> {
        self.state().store.loaded
    }

    /// Syncs as soon as possible, also accounts that wait for the keyring.
    pub fn request(&self) {
        // Full means that one is already waiting.
        let _ = self.requests.0.try_send(());
    }

    /// Catches up after the machine slept. Failures from before don't count, since the network
    /// is often late and the next retry should come soon.
    pub fn wake(&self) {
        for session in self.state().sessions.values_mut() {
            session.failures = 0;
        }
        // First from the cache: the network may take its time.
        self.recheck_reminders();
        self.request();
    }

    /// Looks at the reminders again.
    pub fn recheck_reminders(&self) {
        let _ = self.reminders.0.try_send(());
    }

    pub(crate) fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    /// Reminders of shown calendars that should be on screen by now.
    pub fn due_reminders(&self) -> Vec<Due> {
        let now = self.now();
        let state = self.state();
        remind::due(&state.coming(now), &state.store.shown, now, &Local)
    }

    /// Saves it at once, so that a restart doesn't show them again.
    pub fn mark_shown(&self, keys: Vec<Key>) {
        let now = self.now();
        let mut state = self.state();
        state.store.shown.extend(keys);
        state.store.forget_ended(now, &Local);
        state.save();
    }

    /// Until a reminder may be due.
    pub async fn until_reminder(&self) {
        let now = self.now();
        let next = {
            let state = self.state();
            remind::next(&state.coming(now), &state.store.shown, now, &Local)
        };
        let latest = now + REMIND_EVERY;
        let timer = self.clock.sleep_until(next.unwrap_or(latest).min(latest));
        let changed = async {
            let _ = self.reminders.1.recv().await;
        };
        or(changed, timer).await;
    }

    pub(crate) fn tell(&self, notice: Notice) {
        // Closed only while the daemon stops.
        let _ = self.notices.try_send(notice);
    }

    /// Called after every change. Tells listeners if anything they can see is different.
    pub(crate) fn announce(&self, state: &mut State) {
        // They can't see reminders.
        self.recheck_reminders();
        let visible = state.visible();
        if visible != state.announced {
            state.announced = visible;
            self.tell(Notice::Changed);
        }
    }

    /// Syncs at once, then whenever it is due or asked for. Never returns.
    pub async fn run(&self) {
        let mut asked = true;
        loop {
            asked |= self.requests.1.try_recv().is_ok();
            self.sync(asked).await;
            let request = async {
                let _ = self.requests.1.recv().await;
                true
            };
            let timer = async {
                self.until_due().await;
                false
            };
            asked = or(request, timer).await;
        }
    }

    async fn until_due(&self) {
        loop {
            let now = self.clock.now();
            let next = {
                let state = self.state();
                let waits = state.sessions.values().filter_map(|s| match s.retry {
                    _ if s.retry.is_due(now, false) => Some(now),
                    Retry::At { until, .. } => Some(until),
                    _ => None,
                });
                waits.min()
            };
            match next {
                Some(at) if at <= now => return,
                Some(at) => self.clock.sleep_until(at).await,
                None => std::future::pending().await,
            }
        }
    }

    /// Syncs the accounts that are due. `asked` is for the user's requests and waking up.
    pub(crate) async fn sync(&self, asked: bool) {
        let began = self.clock.now();
        let window = window(began, &Local);
        let due: Vec<(String, String)> = {
            let State {
                store, sessions, ..
            } = &*self.state();
            let is_due = |id: &str| {
                sessions
                    .get(id)
                    .is_some_and(|s| s.retry.is_due(began, asked))
            };
            let accounts = store.accounts.iter().filter(|a| is_due(&a.id));
            accounts
                .map(|a| (a.id.clone(), a.provider.clone()))
                .collect()
        };
        let mut keyring = None;
        for (account, provider) in due {
            let Some(epoch) = self.state().epoch(&account) else {
                continue;
            };
            let fetched = self.fetch(&account, &provider, window, &mut keyring).await;
            if let Some(trouble) = &fetched.trouble {
                log::warn!("calendar sync: {trouble}");
            }
            self.keep(&account, epoch, fetched, window, began);
        }
    }

    async fn fetch(
        &self,
        account: &str,
        provider: &str,
        (from, to): Window,
        keyring: &mut Option<SecretsError>,
    ) -> Fetched {
        let mut fetched = Fetched::default();
        let (provider, token) = match self.credentials(account, provider, keyring).await {
            Ok(found) => found,
            Err(trouble) => {
                fetched.trouble = Some(trouble);
                return fetched;
            }
        };
        let list = {
            let (provider, token) = (provider.clone(), token.clone());
            smol::unblock(move || provider.calendars(&token)).await
        };
        let calendars = match list {
            Ok((_, calendars)) => calendars,
            Err(e) => {
                fetched.trouble = Some(Trouble::Provider(e));
                return fetched;
            }
        };
        for calendar in &calendars {
            let id = calendar.id.clone();
            let (provider, token) = (provider.clone(), token.clone());
            let events = smol::unblock(move || provider.events(&token, &id, from, to)).await;
            match events {
                Ok(events) => fetched.events.push((calendar.id.clone(), events)),
                Err(e) => {
                    // Anything else would hit the other calendars too.
                    let only_this_one = matches!(e, ProviderError::Other(_));
                    fetched.trouble.get_or_insert(Trouble::Provider(e.clone()));
                    if !only_this_one {
                        fetched.trouble = Some(Trouble::Provider(e));
                        break;
                    }
                }
            }
        }
        fetched.calendars = Some(calendars);
        fetched
    }

    /// From memory or from the keyring. The keyring isn't asked again after it failed once,
    /// so that one sync doesn't prompt for each account; `keyring` holds that failure.
    pub(crate) async fn credentials(
        &self,
        account: &str,
        provider: &str,
        keyring: &mut Option<SecretsError>,
    ) -> Result<(Arc<dyn Provider>, Secret), Trouble> {
        let Some(service) = self.service(provider) else {
            let unknown = ProviderError::Other("unknown kind of account".into());
            return Err(Trouble::Provider(unknown));
        };
        let (known, token, epoch) = {
            let state = self.state();
            let session = state.sessions.get(account);
            (
                state.providers.get(provider).cloned(),
                session.and_then(|s| s.token.clone()),
                state.epoch(account),
            )
        };
        if (known.is_none() || token.is_none())
            && let Some(e) = keyring
        {
            return Err(Trouble::Secrets(e.clone()));
        }
        let mut failed = |e: SecretsError| {
            *keyring = Some(e.clone());
            Trouble::Secrets(e)
        };
        let connected = match known {
            Some(connected) => connected,
            None => {
                let client = self.secrets.client(provider).await;
                let client = client.map_err(&mut failed)?.ok_or(Trouble::NoClient)?;
                service.connect(client)
            }
        };
        let token = match token {
            Some(token) => token,
            None => {
                let token = self.secrets.token(provider, account).await;
                let signed_out = Trouble::Provider(ProviderError::SignedOut);
                token.map_err(&mut failed)?.ok_or(signed_out)?
            }
        };
        let mut state = self.state();
        if state.epoch(account) == epoch {
            let providers = &mut state.providers;
            providers.insert(provider.to_owned(), connected.clone());
            if let Some(session) = state.sessions.get_mut(account) {
                session.token = Some(token.clone());
            }
        }
        Ok((connected, token))
    }

    fn keep(
        &self,
        account: &str,
        epoch: u64,
        fetched: Fetched,
        window: Window,
        began: DateTime<Utc>,
    ) {
        let mut state = self.state();
        let State {
            store, sessions, ..
        } = &mut *state;
        let Some(session) = sessions.get_mut(account).filter(|s| s.epoch == epoch) else {
            return;
        };
        let listed = fetched.calendars.is_some();
        let now = self.clock.now();
        session.finish(fetched.trouble, listed, began, now);
        let saved = store.accounts.iter_mut().find(|a| a.id == account);
        if let (Some(mut calendars), Some(saved)) = (fetched.calendars, saved) {
            keep_shown(&mut calendars, &saved.calendars);
            saved.calendars = calendars;
            if !fetched.events.is_empty() {
                store.loaded = Some(window);
            }
            for (calendar, events) in fetched.events {
                store.set_events(account, &calendar, events);
            }
            store.hush(account, now, &Local);
            store.forget_ended(now, &Local);
            state.save();
        }
        self.announce(&mut state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{ANA, BEN, World, calendar, event, settle, until};
    use crate::testzone::MidnightGap;
    use ProviderError::{Limited, Offline, Other, SignedOut};
    use chrono::FixedOffset;
    use smol::block_on;

    const MINUTE: TimeDelta = TimeDelta::minutes(1);

    fn trouble(w: &World, account: &str) -> Option<Trouble> {
        let accounts = w.engine.accounts();
        let account = accounts.into_iter().find(|a| a.id == account);
        account.expect("the account is gone").trouble
    }

    fn sync(w: &World, asked: bool) -> Vec<String> {
        block_on(w.engine.sync(asked));
        w.server.asked()
    }

    fn both(account: &str) -> [String; 2] {
        [
            format!("calendars r-{account}"),
            format!("events {account}"),
        ]
    }

    /// Minutes until the next timed sync of `account`.
    fn wait(w: &World, account: &str) -> u32 {
        for minutes in 1..=24 * 60 {
            w.clock.advance(MINUTE);
            if sync(w, false).iter().any(|a| a.ends_with(account)) {
                return minutes;
            }
        }
        panic!("never synced");
    }

    #[test]
    fn syncs_at_start_every_five_minutes_and_on_request() {
        block_on(async {
            let w = World::new(&[ANA]);
            let engine = w.engine.clone();
            let _run = smol::spawn(async move { engine.run().await });
            let syncs = || w.server.count(&format!("events {ANA}"));
            until(|| syncs() == 1).await;
            settle().await;
            w.clock.advance(EVERY - TimeDelta::seconds(1));
            settle().await;
            assert_eq!(syncs(), 1);
            w.clock.advance(TimeDelta::seconds(1));
            until(|| syncs() == 2).await;
            settle().await;
            w.engine.request();
            until(|| syncs() == 3).await;
            settle().await;
            assert_eq!(syncs(), 3);
            w.clock.advance(EVERY);
            until(|| syncs() == 4).await;
        });
    }

    #[test]
    fn requests_during_a_sync_cause_one_more() {
        block_on(async {
            let w = World::new(&[ANA]);
            w.server.hold(&format!("r-{ANA}"));
            let engine = w.engine.clone();
            let _run = smol::spawn(async move { engine.run().await });
            let syncs = || w.server.count(&format!("calendars r-{ANA}"));
            until(|| syncs() == 1).await;
            for _ in 0..3 {
                w.engine.request();
            }
            w.server.let_go();
            until(|| syncs() == 2).await;
            settle().await;
            assert_eq!(syncs(), 2);
        });
    }

    #[test]
    fn nothing_is_asked_without_accounts() {
        block_on(async {
            let w = World::new(&[]);
            let engine = w.engine.clone();
            let _run = smol::spawn(async move { engine.run().await });
            w.engine.request();
            settle().await;
            w.clock.advance(EVERY);
            settle().await;
            assert_eq!(w.server.asked(), [""; 0]);
            assert_eq!(w.secrets.calls(), 0);
            assert_eq!(w.engine.loaded(), None);
            assert_eq!(w.notices(), []);
        });
    }

    #[test]
    fn a_sync_fills_the_cache_and_saves_it() {
        let w = World::new(&[ANA]);
        sync(&w, true);
        assert_eq!(w.titles(), [ANA]);
        assert_eq!(trouble(&w, ANA), None);
        assert_eq!(w.engine.loaded(), Some(window(crate::fake::now(), &Local)));
        let w = w.restart();
        assert_eq!(w.titles(), [ANA]);
        assert!(w.engine.loaded().is_some());
    }

    #[test]
    fn a_revoked_sign_in_stops_until_a_new_login() {
        let w = World::new(&[ANA, BEN]);
        sync(&w, true);
        w.server.list(&format!("r-{ANA}"), Err(SignedOut));
        w.clock.advance(EVERY);
        sync(&w, false);
        assert_eq!(trouble(&w, ANA), Some(Trouble::Provider(SignedOut)));
        assert_eq!(w.titles(), [ANA, BEN], "cached events stay");
        w.clock.advance(TimeDelta::hours(2));
        assert_eq!(sync(&w, false), both(BEN));
        assert_eq!(sync(&w, true), both(BEN), "not even on request");
        assert_eq!(trouble(&w, ANA), Some(Trouble::Provider(SignedOut)));
    }

    #[test]
    fn a_missing_token_counts_as_signed_out() {
        let w = World::new(&[ANA]);
        block_on(w.secrets.inner.remove_token("google", ANA)).unwrap();
        assert_eq!(sync(&w, true), [""; 0]);
        assert_eq!(trouble(&w, ANA), Some(Trouble::Provider(SignedOut)));
    }

    #[test]
    fn offline_backs_off_up_to_an_hour_and_keeps_events() {
        let w = World::new(&[ANA]);
        sync(&w, true);
        w.server.list(&format!("r-{ANA}"), Err(Offline));
        assert_eq!(sync(&w, true).len(), 1);
        assert_eq!(trouble(&w, ANA), Some(Trouble::Provider(Offline)));
        let waits: Vec<_> = (0..8).map(|_| wait(&w, ANA)).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60]);
        assert_eq!(w.titles(), [ANA]);
        assert_eq!(sync(&w, true).len(), 1, "a request doesn't wait");

        let back = Ok((ANA.into(), vec![calendar(ANA)]));
        w.server.list(&format!("r-{ANA}"), back);
        sync(&w, true);
        assert_eq!(trouble(&w, ANA), None);
        assert_eq!(wait(&w, ANA), 5);
        w.server.list(&format!("r-{ANA}"), Err(Offline));
        sync(&w, true);
        assert_eq!(wait(&w, ANA), 1, "a success starts over");
    }

    #[test]
    fn the_first_retry_after_waking_comes_soon() {
        let w = World::new(&[ANA]);
        w.server.list(&format!("r-{ANA}"), Err(Offline));
        sync(&w, true);
        let waits: Vec<_> = (0..4).map(|_| wait(&w, ANA)).collect();
        assert_eq!(waits, [1, 2, 4, 8]);
        w.engine.wake();
        sync(&w, true);
        assert_eq!(wait(&w, ANA), 1);
    }

    #[test]
    fn a_rate_limit_is_honoured_even_on_request() {
        let w = World::new(&[ANA]);
        let limited = Err(Limited(Duration::from_secs(3 * 60 * 60)));
        w.server.list(&format!("r-{ANA}"), limited);
        sync(&w, true);
        assert_eq!(sync(&w, true), [""; 0]);
        assert_eq!(wait(&w, ANA), 180);
    }

    #[test]
    fn a_clock_set_back_does_not_stop_the_sync() {
        let w = World::new(&[ANA]);
        sync(&w, true);
        w.clock.advance(TimeDelta::days(-30));
        assert_eq!(sync(&w, false), both(ANA));
    }

    #[test]
    fn one_failing_account_does_not_stop_the_others() {
        let w = World::new(&[ANA, BEN]);
        w.server.list(&format!("r-{ANA}"), Err(Offline));
        sync(&w, true);
        assert_eq!(w.titles(), [BEN]);
        assert_eq!(trouble(&w, BEN), None);
    }

    #[test]
    fn one_failing_calendar_does_not_stop_the_others() {
        let w = World::new(&[ANA]);
        let listing = ["a", "b", "c"].map(calendar).to_vec();
        w.server
            .list(&format!("r-{ANA}"), Ok((ANA.into(), listing)));
        for name in ["a", "b", "c"] {
            w.server.fill(name, Ok(vec![event(name)]));
        }
        sync(&w, true);
        w.server.fill("b", Err(Other("backendError".into())));
        w.server.fill("c", Ok(vec![event("new")]));
        sync(&w, true);
        assert_eq!(w.titles(), ["a", "b", "new"]);
        let failed = Trouble::Provider(Other("backendError".into()));
        assert_eq!(trouble(&w, ANA), Some(failed));
    }

    #[test]
    fn a_calendar_that_keeps_failing_does_not_slow_the_others_down() {
        let w = World::new(&[ANA]);
        let listing = ["bad", "good"].map(calendar).to_vec();
        w.server
            .list(&format!("r-{ANA}"), Ok((ANA.into(), listing)));
        let failed = Other("notFound".into());
        w.server.fill("bad", Err(failed.clone()));
        sync(&w, true);
        let waits: Vec<_> = (0..6).map(|_| wait(&w, "good")).collect();
        assert_eq!(waits, [5; 6]);
        assert_eq!(trouble(&w, ANA), Some(Trouble::Provider(failed.clone())));

        w.server.list(&format!("r-{ANA}"), Err(failed));
        sync(&w, true);
        let waits: Vec<_> = (0..3).map(|_| wait(&w, ANA)).collect();
        assert_eq!(waits, [1, 2, 4], "without the list it's the account");
    }

    #[test]
    fn a_lost_connection_skips_the_other_calendars() {
        let w = World::new(&[ANA]);
        let listing = ["a", "b"].map(calendar).to_vec();
        w.server
            .list(&format!("r-{ANA}"), Ok((ANA.into(), listing)));
        w.server.fill("a", Err(Offline));
        assert_eq!(sync(&w, true), [&format!("calendars r-{ANA}"), "events a"]);
    }

    #[test]
    fn a_locked_keyring_is_asked_once_and_only_again_on_request() {
        let w = World::new(&[ANA, BEN]);
        w.secrets.fail(SecretsError::Locked);
        sync(&w, true);
        assert_eq!(w.secrets.calls(), 1, "one prompt for both accounts");
        for account in [ANA, BEN] {
            let locked = Trouble::Secrets(SecretsError::Locked);
            assert_eq!(trouble(&w, account), Some(locked));
        }
        w.clock.advance(TimeDelta::hours(5));
        sync(&w, false);
        assert_eq!(w.secrets.calls(), 1);
        sync(&w, true);
        assert_eq!(w.secrets.calls(), 2);
        w.secrets.fail(None);
        sync(&w, true);
        assert_eq!(w.titles(), [ANA, BEN]);
    }

    #[test]
    fn a_missing_keyring_is_tried_again_later() {
        let w = World::new(&[ANA]);
        w.secrets.fail(SecretsError::Unavailable);
        sync(&w, true);
        let missing = Trouble::Secrets(SecretsError::Unavailable);
        assert_eq!(trouble(&w, ANA), Some(missing));
        w.secrets.fail(None);
        assert_eq!(wait(&w, ANA), 1);
        assert_eq!(trouble(&w, ANA), None);
    }

    #[test]
    fn the_keyring_is_read_once() {
        let w = World::new(&[ANA]);
        sync(&w, true);
        let calls = w.secrets.calls();
        w.secrets.fail(SecretsError::Locked);
        assert_eq!(sync(&w, true), both(ANA));
        assert_eq!(w.secrets.calls(), calls, "locking it later asks nothing");
    }

    #[test]
    fn changed_only_when_something_visible_changed() {
        let w = World::new(&[ANA]);
        sync(&w, true);
        assert_eq!(w.notices(), [Notice::Changed]);
        sync(&w, true);
        assert_eq!(w.notices(), []);
        let mut same = event(ANA);
        same.reminders = vec![5];
        w.server.fill(ANA, Ok(vec![same]));
        sync(&w, true);
        assert_eq!(w.notices(), [], "reminders aren't shown");
        w.server.fill(ANA, Ok(vec![event("moved")]));
        sync(&w, true);
        assert_eq!(w.notices(), [Notice::Changed]);

        let limited = |s| Err(Limited(Duration::from_secs(s)));
        w.server.fill(ANA, limited(60));
        sync(&w, true);
        assert_eq!(w.notices(), [Notice::Changed]);
        w.server.fill(ANA, limited(90));
        w.clock.advance(TimeDelta::minutes(2));
        sync(&w, false);
        assert_eq!(w.notices(), [], "another wait looks the same");
    }

    #[test]
    fn a_meeting_in_two_accounts_keeps_its_order() {
        let w = World::new(&[ANA, BEN]);
        for account in [ANA, BEN] {
            w.server.fill(account, Ok(vec![event("shared")]));
        }
        sync(&w, true);
        w.notices();
        sync(&w, true);
        assert_eq!(w.notices(), []);
    }

    #[test]
    fn the_users_choice_of_calendars_wins() {
        let w = World::new(&[ANA]);
        w.engine.set_shown(ANA, ANA, false).unwrap();
        let mut renamed = calendar(ANA);
        renamed.name = "New name".into();
        let hidden = Calendar {
            shown: false,
            ..calendar("new")
        };
        let listing = vec![renamed, hidden];
        w.server
            .list(&format!("r-{ANA}"), Ok((ANA.into(), listing)));
        sync(&w, true);
        let calendars = w.engine.calendars();
        let seen: Vec<_> = calendars
            .iter()
            .map(|c| (c.calendar.name.as_str(), c.calendar.shown))
            .collect();
        assert_eq!(seen, [("New name", false), ("NEW", false)]);
        assert_eq!(w.titles(), [""; 0]);
    }

    #[test]
    fn an_account_removed_during_a_sync_stays_gone() {
        block_on(async {
            let w = World::new(&[ANA]);
            w.server.hold(&format!("r-{ANA}"));
            let engine = w.engine.clone();
            let run = smol::spawn(async move { engine.sync(true).await });
            until(|| w.server.count(&format!("calendars r-{ANA}")) == 1).await;
            w.engine.remove_account(ANA).await.unwrap();
            w.server.let_go();
            run.await;
            assert_eq!(w.engine.accounts(), []);
            assert_eq!(w.titles(), [""; 0]);
        });
    }

    #[test]
    fn the_window_covers_whole_local_days() {
        let montevideo = FixedOffset::west_opt(3 * 3600).unwrap();
        let at = |s: &str| s.parse::<DateTime<Utc>>().unwrap();
        assert_eq!(
            window(at("2026-03-31T01:00:00Z"), &montevideo),
            (at("2026-02-28T03:00:00Z"), at("2026-10-01T03:00:00Z"))
        );
        let (from, _) = window(at("2026-04-08T12:00:00Z"), &MidnightGap {});
        assert_eq!(from, at("2026-03-08T05:00:00Z"));
    }
}
