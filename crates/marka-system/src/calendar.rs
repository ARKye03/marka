use std::fmt;

use smol::stream::{Stream, StreamExt};
use zbus::Connection;

use crate::bounded::{BUS_TIMEOUT, bounded, next_burst};
use crate::clipboard::is_down;

const NAME: &str = "org.marka.Calendar";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalState {
    Ok,
    SignedOut,
    Offline,
    /// The keyring is locked or missing; only the message tells which.
    Locked,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalAccount {
    pub id: String,
    pub provider: String,
    pub state: CalState,
    /// What is wrong, in the user's language. Empty when all is well.
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalInfo {
    pub account: String,
    pub id: String,
    pub name: String,
    pub color: String,
    pub shown: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct CalEvent {
    pub account: String,
    pub calendar: String,
    pub id: String,
    /// Unix ms.
    pub start: i64,
    /// Unix ms, exclusive.
    pub end: i64,
    pub all_day: bool,
    pub title: String,
    pub location: String,
    pub join_url: Option<String>,
    pub page_url: Option<String>,
}

/// Leaves the details out, so that they can't end up in a log.
impl fmt::Debug for CalEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CalEvent")
            .field("start", &self.start)
            .field("end", &self.end)
            .field("all_day", &self.all_day)
            .finish_non_exhaustive()
    }
}

/// All there is to show for a range of time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalAgenda {
    pub accounts: Vec<CalAccount>,
    pub calendars: Vec<CalInfo>,
    pub events: Vec<CalEvent>,
    pub loaded: Option<(i64, i64)>,
}

type WireEvent = (
    String,
    String,
    String,
    i64,
    i64,
    bool,
    String,
    String,
    String,
    String,
);

#[zbus::proxy(
    interface = "org.marka.Calendar",
    default_service = "org.marka.Calendar",
    default_path = "/org/marka/Calendar",
    gen_blocking = false
)]
trait Daemon {
    fn accounts(&self) -> zbus::Result<Vec<(String, String, String, String)>>;
    fn calendars(&self) -> zbus::Result<Vec<(String, String, String, String, bool)>>;
    fn events(&self, from: i64, to: i64) -> zbus::Result<Vec<WireEvent>>;
    fn loaded(&self) -> zbus::Result<(i64, i64)>;
    fn set_shown(&self, account: &str, calendar: &str, shown: bool) -> zbus::Result<()>;
    fn sync(&self) -> zbus::Result<()>;
    fn remove_account(&self, account: &str) -> zbus::Result<()>;
    fn has_client(&self, provider: &str) -> zbus::Result<bool>;
    fn set_client(&self, provider: &str, id: &str, secret: &str) -> zbus::Result<()>;
    fn login(&self, provider: &str) -> zbus::Result<String>;
    fn cancel_login(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    fn changed(&self) -> zbus::Result<()>;
    #[zbus(signal)]
    fn login_finished(&self, ok: bool, message: String) -> zbus::Result<()>;
}

/// Client of the calendar daemon. Every call gives `None` when the daemon isn't running.
pub struct Calendar {
    conn: Connection,
    proxy: DaemonProxy<'static>,
}

impl Calendar {
    pub async fn connect() -> zbus::Result<Calendar> {
        Calendar::with_connection(Connection::session().await?).await
    }

    pub async fn with_connection(conn: Connection) -> zbus::Result<Calendar> {
        let proxy = DaemonProxy::new(&conn).await?;
        Ok(Calendar { conn, proxy })
    }

    pub async fn accounts(&self) -> zbus::Result<Option<Vec<CalAccount>>> {
        let accounts = running(self.proxy.accounts().await)?;
        Ok(accounts.map(|all| all.into_iter().map(account).collect()))
    }

    pub async fn calendars(&self) -> zbus::Result<Option<Vec<CalInfo>>> {
        let calendars = running(self.proxy.calendars().await)?;
        Ok(calendars.map(|all| all.into_iter().map(calendar).collect()))
    }

    /// Events of shown calendars that overlap `from..to`, in Unix ms.
    pub async fn events(&self, from: i64, to: i64) -> zbus::Result<Option<Vec<CalEvent>>> {
        let events = running(self.proxy.events(from, to).await)?;
        Ok(events.map(|all| all.into_iter().map(event).collect()))
    }

    /// The range that events are known for, in Unix ms; `Some(None)` before the first sync.
    pub async fn loaded(&self) -> zbus::Result<Option<Option<(i64, i64)>>> {
        let loaded = running(self.proxy.loaded().await)?;
        Ok(loaded.map(|range| (range != (0, 0)).then_some(range)))
    }

    pub async fn agenda(&self, from: i64, to: i64) -> zbus::Result<Option<CalAgenda>> {
        let Some(accounts) = self.accounts().await? else {
            return Ok(None);
        };
        let Some(calendars) = self.calendars().await? else {
            return Ok(None);
        };
        let Some(events) = self.events(from, to).await? else {
            return Ok(None);
        };
        let Some(loaded) = self.loaded().await? else {
            return Ok(None);
        };
        Ok(Some(CalAgenda {
            accounts,
            calendars,
            events,
            loaded,
        }))
    }

    pub async fn set_shown(
        &self,
        account: &str,
        calendar: &str,
        shown: bool,
    ) -> zbus::Result<Option<()>> {
        running(self.proxy.set_shown(account, calendar, shown).await)
    }

    /// Only asks for it; a change is announced if there is news.
    pub async fn sync(&self) -> zbus::Result<Option<()>> {
        running(self.proxy.sync().await)
    }

    pub async fn remove_account(&self, account: &str) -> zbus::Result<Option<()>> {
        running(self.proxy.remove_account(account).await)
    }

    pub async fn has_client(&self, provider: &str) -> zbus::Result<Option<bool>> {
        running(self.proxy.has_client(provider).await)
    }

    pub async fn set_client(
        &self,
        provider: &str,
        id: &str,
        secret: &str,
    ) -> zbus::Result<Option<()>> {
        running(self.proxy.set_client(provider, id, secret).await)
    }

    /// The address to open in the browser. The outcome arrives in `login_results`.
    pub async fn login(&self, provider: &str) -> zbus::Result<Option<String>> {
        running(self.proxy.login(provider).await)
    }

    pub async fn cancel_login(&self) -> zbus::Result<Option<()>> {
        running(self.proxy.cancel_login().await)
    }

    /// Fires when something changes and when the daemon comes or goes.
    pub async fn changes(&self) -> zbus::Result<impl Stream<Item = ()> + Unpin + use<>> {
        let owner = zbus::fdo::DBusProxy::new(&self.conn)
            .await?
            .receive_name_owner_changed_with_args(&[(0, NAME)])
            .await?;
        Ok(self
            .proxy
            .receive_changed()
            .await?
            .map(|_| ())
            .or(owner.map(|_| ())))
    }

    /// How each sign-in ended: the account, or what went wrong in the user's language.
    pub async fn login_results(
        &self,
    ) -> zbus::Result<impl Stream<Item = Result<String, String>> + Unpin + use<>> {
        let finished = self.proxy.receive_login_finished().await?;
        Ok(finished.filter_map(|signal| {
            let args = signal.args().ok()?;
            let message = args.message.clone();
            Some(if args.ok { Ok(message) } else { Err(message) })
        }))
    }

    /// Asks for a sync, and calls `report` now and after every change. Returns when the bus
    /// connection is lost.
    pub async fn follow(&self, mut report: impl FnMut()) {
        let changes = bounded(BUS_TIMEOUT, self.changes()).await;
        report();
        if let Err(e) = bounded(BUS_TIMEOUT, self.sync()).await {
            log::warn!("calendar: cannot ask for a sync: {e}");
        }
        match changes {
            Ok(mut changes) => {
                while next_burst(&mut changes).await {
                    report();
                }
            }
            Err(e) => log::warn!("calendar: cannot watch the daemon: {e}"),
        }
    }
}

fn running<T>(answer: zbus::Result<T>) -> zbus::Result<Option<T>> {
    match answer {
        Ok(answer) => Ok(Some(answer)),
        Err(e) if is_down(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

fn account((id, provider, state, message): (String, String, String, String)) -> CalAccount {
    let state = match state.as_str() {
        "ok" => CalState::Ok,
        "signed-out" => CalState::SignedOut,
        "offline" => CalState::Offline,
        "locked" => CalState::Locked,
        _ => CalState::Error,
    };
    CalAccount {
        id,
        provider,
        state,
        message,
    }
}

fn calendar((account, id, name, color, shown): (String, String, String, String, bool)) -> CalInfo {
    CalInfo {
        account,
        id,
        name,
        color,
        shown,
    }
}

fn event(wire: WireEvent) -> CalEvent {
    let (account, calendar, id, start, end, all_day, title, location, join, page) = wire;
    let link = |url: String| (!url.is_empty()).then_some(url);
    CalEvent {
        account,
        calendar,
        id,
        start,
        end,
        all_day,
        title,
        location,
        join_url: link(join),
        page_url: link(page),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use smol::channel::unbounded;
    use zbus::fdo;
    use zbus::object_server::SignalEmitter;

    use super::*;
    use crate::testbus::{PrivateBus, quiet, within};

    const PATH: &str = "/org/marka/Calendar";
    const ANA: &str = "ana@example.com";

    #[derive(Clone, Default)]
    struct Fake {
        loaded: Arc<Mutex<(i64, i64)>>,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl Fake {
        fn called(&self, call: String) {
            self.calls.lock().unwrap().push(call);
        }

        fn calls(&self) -> Vec<String> {
            std::mem::take(&mut self.calls.lock().unwrap())
        }
    }

    #[zbus::interface(name = "org.marka.Calendar")]
    impl Fake {
        async fn accounts(&self) -> Vec<(String, String, String, String)> {
            [
                ("ok", ""),
                ("signed-out", "Sign in again"),
                ("offline", "No network"),
                ("locked", "No keyring"),
                ("error", "Broken"),
                ("new-state", "?"),
            ]
            .map(|(state, message)| (ANA.into(), "google".into(), state.into(), message.into()))
            .into()
        }

        async fn calendars(&self) -> Vec<(String, String, String, String, bool)> {
            let work = (
                ANA.into(),
                "work".into(),
                "Work".into(),
                "#123456".into(),
                true,
            );
            vec![work]
        }

        async fn events(&self, from: i64, to: i64) -> Vec<WireEvent> {
            self.called(format!("events {from} {to}"));
            let event = |id: &str, join: &str, page: &str| {
                (
                    ANA.into(),
                    "work".into(),
                    id.into(),
                    1_000,
                    2_000,
                    id == "b",
                    "Standup".into(),
                    "Room 1".into(),
                    join.into(),
                    page.into(),
                )
            };
            vec![
                event("a", "https://meet.example.com/1", ""),
                event("b", "", "https://calendar.example.com/1"),
            ]
        }

        async fn loaded(&self) -> (i64, i64) {
            *self.loaded.lock().unwrap()
        }

        async fn set_shown(&self, account: &str, calendar: &str, shown: bool) -> fdo::Result<()> {
            self.called(format!("set_shown {account} {calendar} {shown}"));
            match calendar {
                "work" => Ok(()),
                _ => Err(fdo::Error::InvalidArgs("no such calendar".into())),
            }
        }

        async fn sync(&self) {
            self.called("sync".into());
        }

        async fn remove_account(&self, account: &str) {
            self.called(format!("remove {account}"));
        }

        async fn has_client(&self, provider: &str) -> bool {
            provider == "google"
        }

        async fn set_client(&self, provider: &str, id: &str, secret: &str) {
            self.called(format!("set_client {provider} {id} {secret}"));
        }

        async fn login(&self, provider: &str) -> String {
            format!("https://accounts.example.com/{provider}")
        }

        async fn cancel_login(&self) {
            self.called("cancel".into());
        }

        #[zbus(signal)]
        async fn changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

        #[zbus(signal)]
        async fn login_finished(
            emitter: &SignalEmitter<'_>,
            ok: bool,
            message: &str,
        ) -> zbus::Result<()>;
    }

    async fn serve(bus: &PrivateBus, fake: &Fake) -> Connection {
        let builder = bus.builder().unwrap().serve_at(PATH, fake.clone());
        let conn = builder.unwrap().build().await.unwrap();
        conn.request_name(NAME).await.unwrap();
        conn
    }

    async fn client(bus: &PrivateBus) -> Calendar {
        let conn = bus.connect().await.unwrap();
        Calendar::with_connection(conn).await.unwrap()
    }

    #[test]
    fn a_missing_daemon_gives_none() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let c = client(&bus).await;
            assert_eq!(c.accounts().await.unwrap(), None);
            assert_eq!(c.calendars().await.unwrap(), None);
            assert_eq!(c.events(0, 1).await.unwrap(), None);
            assert_eq!(c.loaded().await.unwrap(), None);
            assert_eq!(c.agenda(0, 1).await.unwrap(), None);
            assert_eq!(c.set_shown(ANA, "work", true).await.unwrap(), None);
            assert_eq!(c.sync().await.unwrap(), None);
            assert_eq!(c.remove_account(ANA).await.unwrap(), None);
            assert_eq!(c.has_client("google").await.unwrap(), None);
            assert_eq!(c.set_client("google", "i", "s").await.unwrap(), None);
            assert_eq!(c.login("google").await.unwrap(), None);
            assert_eq!(c.cancel_login().await.unwrap(), None);
        }));
    }

    #[test]
    fn reads_round_trip() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let fake = Fake::default();
            let _service = serve(&bus, &fake).await;
            let c = client(&bus).await;

            let accounts = c.accounts().await.unwrap().unwrap();
            assert_eq!(
                accounts.iter().map(|a| a.state).collect::<Vec<_>>(),
                [
                    CalState::Ok,
                    CalState::SignedOut,
                    CalState::Offline,
                    CalState::Locked,
                    CalState::Error,
                    CalState::Error
                ]
            );
            assert_eq!(accounts[3].id, ANA);
            assert_eq!(accounts[3].provider, "google");
            assert_eq!(accounts[3].message, "No keyring");

            let work = CalInfo {
                account: ANA.into(),
                id: "work".into(),
                name: "Work".into(),
                color: "#123456".into(),
                shown: true,
            };
            assert_eq!(c.calendars().await.unwrap().unwrap(), [work]);

            let events = c.events(-5, 9_000).await.unwrap().unwrap();
            assert_eq!(fake.calls(), ["events -5 9000"]);
            let first = CalEvent {
                account: ANA.into(),
                calendar: "work".into(),
                id: "a".into(),
                start: 1_000,
                end: 2_000,
                all_day: false,
                title: "Standup".into(),
                location: "Room 1".into(),
                join_url: Some("https://meet.example.com/1".into()),
                page_url: None,
            };
            let second = CalEvent {
                id: "b".into(),
                all_day: true,
                join_url: None,
                page_url: Some("https://calendar.example.com/1".into()),
                ..first.clone()
            };
            assert_eq!(events, [first, second]);

            assert_eq!(c.loaded().await.unwrap(), Some(None));
            *fake.loaded.lock().unwrap() = (-7, 7);
            assert_eq!(c.loaded().await.unwrap(), Some(Some((-7, 7))));

            let agenda = c.agenda(1, 2).await.unwrap().unwrap();
            assert_eq!(agenda.accounts, accounts);
            assert_eq!(agenda.calendars.len(), 1);
            assert_eq!(agenda.events, events);
            assert_eq!(agenda.loaded, Some((-7, 7)));
            assert_eq!(fake.calls(), ["events 1 2"]);
        }));
    }

    #[test]
    fn commands_round_trip() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let fake = Fake::default();
            let _service = serve(&bus, &fake).await;
            let c = client(&bus).await;
            assert_eq!(c.set_shown(ANA, "work", false).await.unwrap(), Some(()));
            let refused = c.set_shown(ANA, "x", true).await.unwrap_err();
            assert!(refused.to_string().contains("no such calendar"));
            assert_eq!(c.sync().await.unwrap(), Some(()));
            assert_eq!(c.remove_account(ANA).await.unwrap(), Some(()));
            assert_eq!(c.has_client("google").await.unwrap(), Some(true));
            assert_eq!(c.has_client("other").await.unwrap(), Some(false));
            assert_eq!(c.set_client("google", "i", "s").await.unwrap(), Some(()));
            let url = c.login("google").await.unwrap();
            assert_eq!(url.as_deref(), Some("https://accounts.example.com/google"));
            assert_eq!(c.cancel_login().await.unwrap(), Some(()));
            assert_eq!(
                fake.calls(),
                [
                    "set_shown ana@example.com work false",
                    "set_shown ana@example.com x true",
                    "sync",
                    "remove ana@example.com",
                    "set_client google i s",
                    "cancel"
                ]
            );
        }));
    }

    #[test]
    fn signals_arrive() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let c = client(&bus).await;
            let mut changes = c.changes().await.unwrap();
            let mut results = c.login_results().await.unwrap();
            let service = serve(&bus, &Fake::default()).await;
            assert_eq!(changes.next().await, Some(()));
            assert!(quiet(&mut changes).await);

            let emitter = SignalEmitter::new(&service, PATH).unwrap();
            Fake::changed(&emitter).await.unwrap();
            assert_eq!(changes.next().await, Some(()));
            Fake::login_finished(&emitter, true, ANA).await.unwrap();
            assert_eq!(results.next().await, Some(Ok(ANA.into())));
            Fake::login_finished(&emitter, false, "Cancelled")
                .await
                .unwrap();
            assert_eq!(results.next().await, Some(Err("Cancelled".into())));

            // The emitter holds the connection too.
            drop((emitter, service));
            assert_eq!(changes.next().await, Some(()));
        }));
    }

    #[test]
    fn follow_syncs_once_and_reports_every_change() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let fake = Fake::default();
            let service = serve(&bus, &fake).await;
            let c = client(&bus).await;
            let (tx, reports) = unbounded();
            let follow = smol::spawn(async move {
                c.follow(|| tx.try_send(()).unwrap()).await;
            });
            let mut reports = Box::pin(reports);
            assert_eq!(reports.next().await, Some(()));
            assert!(quiet(&mut reports).await);
            assert_eq!(fake.calls(), ["sync"]);

            let emitter = SignalEmitter::new(&service, PATH).unwrap();
            Fake::changed(&emitter).await.unwrap();
            assert_eq!(reports.next().await, Some(()));
            // The emitter holds the connection too.
            drop((emitter, service));
            assert_eq!(reports.next().await, Some(()));
            assert!(quiet(&mut reports).await);
            assert_eq!(fake.calls(), [""; 0]);

            drop(bus);
            follow.await;
        }));
    }

    #[test]
    fn event_details_stay_out_of_debug_output() {
        let debug = format!(
            "{:?}",
            event((
                ANA.into(),
                "work".into(),
                "id".into(),
                1,
                2,
                false,
                "Secret".into(),
                "Secret".into(),
                "https://secret".into(),
                "https://secret".into(),
            ))
        );
        assert!(!debug.to_lowercase().contains("secret"), "{debug}");
        assert!(!debug.contains(ANA), "{debug}");
    }
}
