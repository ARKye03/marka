//! D-Bus front of the daemon. Texts for the user are put into words here.

use crate::accounts::Failure;
use crate::provider::{Client, LoginError, ProviderError, Secret};
use crate::secrets::{Secrets, SecretsError};
use crate::sync::{AccountInfo, Engine, EventInfo, Notice, Trouble};
use chrono::{DateTime, Utc};
use marka_i18n::{Msg, tr, trf};
use smol::channel::Receiver;
use std::sync::Arc;
use zbus::connection::Builder;
use zbus::fdo::{self, RequestNameFlags, RequestNameReply};
use zbus::object_server::SignalEmitter;
use zbus::{Connection, interface};

pub const NAME: &str = "org.marka.Calendar";
const PATH: &str = "/org/marka/Calendar";

/// Id, provider, state (`ok`, `signed-out`, `offline`, `locked` or `error`) and message.
pub type Account = (String, String, String, String);
/// Account, id, name, colour and whether it is shown.
pub type Calendar = (String, String, String, String, bool);
/// Account, calendar, id, start and end in Unix ms, all-day, title, location, join link and
/// page link. Missing links are empty.
pub type Event = (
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
pub trait CalendarClient {
    fn accounts(&self) -> zbus::Result<Vec<Account>>;
    fn calendars(&self) -> zbus::Result<Vec<Calendar>>;
    fn events(&self, from: i64, to: i64) -> zbus::Result<Vec<Event>>;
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

struct Service<S> {
    engine: Arc<Engine<S>>,
    /// Takes up the language from the settings; called before any text is made.
    language: fn(),
}

impl<S> Service<S> {
    fn refuse(&self, failure: Failure) -> fdo::Error {
        (self.language)();
        let text = failure_text(&failure);
        match failure {
            Failure::UnknownProvider | Failure::UnknownAccount | Failure::UnknownCalendar => {
                fdo::Error::InvalidArgs(text)
            }
            _ => fdo::Error::Failed(text),
        }
    }
}

#[interface(name = "org.marka.Calendar")]
impl<S: Secrets + 'static> Service<S> {
    fn accounts(&self) -> Vec<Account> {
        (self.language)();
        self.engine.accounts().into_iter().map(account).collect()
    }

    fn calendars(&self) -> Vec<Calendar> {
        let calendars = self.engine.calendars().into_iter();
        calendars
            .map(|c| {
                let about = c.calendar;
                (c.account, about.id, about.name, about.color, about.shown)
            })
            .collect()
    }

    fn events(&self, from: i64, to: i64) -> Vec<Event> {
        let events = self.engine.events(time(from), time(to));
        events.into_iter().map(event).collect()
    }

    /// `(0, 0)` before the first sync.
    fn loaded(&self) -> (i64, i64) {
        self.engine.loaded().map_or((0, 0), |(from, to)| {
            (from.timestamp_millis(), to.timestamp_millis())
        })
    }

    fn set_shown(&self, account: &str, calendar: &str, shown: bool) -> fdo::Result<()> {
        let result = self.engine.set_shown(account, calendar, shown);
        result.map_err(|e| self.refuse(e))
    }

    /// Only asks for it: `Changed` follows if there is news.
    fn sync(&self) {
        self.engine.request();
    }

    async fn remove_account(&self, account: &str) -> fdo::Result<()> {
        let result = self.engine.remove_account(account).await;
        result.map_err(|e| self.refuse(e))
    }

    async fn has_client(&self, provider: &str) -> fdo::Result<bool> {
        let result = self.engine.has_client(provider).await;
        result.map_err(|e| self.refuse(e))
    }

    async fn set_client(&self, provider: &str, id: &str, secret: String) -> fdo::Result<()> {
        let client = Client {
            id: id.to_owned(),
            secret: (!secret.is_empty()).then(|| Secret::new(secret)),
        };
        let result = self.engine.set_client(provider, client).await;
        result.map_err(|e| self.refuse(e))
    }

    /// Returns the address to open. `LoginFinished` follows, unless another sign-in starts first.
    async fn login(&self, provider: &str) -> fdo::Result<String> {
        // For the page that the browser ends on.
        (self.language)();
        let result = self.engine.login(provider).await;
        result.map_err(|e| self.refuse(e))
    }

    fn cancel_login(&self) {
        self.engine.cancel_login();
    }

    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// The message is the account's id, or what went wrong.
    #[zbus(signal)]
    async fn login_finished(
        emitter: &SignalEmitter<'_>,
        ok: bool,
        message: &str,
    ) -> zbus::Result<()>;
}

fn time(ms: i64) -> DateTime<Utc> {
    let far = if ms < 0 {
        DateTime::<Utc>::MIN_UTC
    } else {
        DateTime::<Utc>::MAX_UTC
    };
    DateTime::from_timestamp_millis(ms).unwrap_or(far)
}

fn event(e: EventInfo) -> Event {
    (
        e.account,
        e.calendar,
        e.id,
        e.start.timestamp_millis(),
        e.end.timestamp_millis(),
        e.all_day,
        e.title,
        e.location,
        e.join_url.unwrap_or_default(),
        e.page_url.unwrap_or_default(),
    )
}

fn account(a: AccountInfo) -> Account {
    let state = match &a.trouble {
        None => "ok",
        Some(Trouble::NoClient | Trouble::Provider(ProviderError::SignedOut)) => "signed-out",
        Some(Trouble::Provider(ProviderError::Offline)) => "offline",
        Some(Trouble::Secrets(SecretsError::Locked | SecretsError::Unavailable)) => "locked",
        Some(Trouble::Provider(_) | Trouble::Secrets(_)) => "error",
    };
    let message = match &a.trouble {
        None => String::new(),
        Some(Trouble::NoClient) => tr(Msg::CalendarNoClient).into(),
        Some(Trouble::Secrets(e)) => secrets_text(e),
        Some(Trouble::Provider(e)) => provider_text(e),
    };
    (a.id, a.provider, state.into(), message)
}

fn provider_text(e: &ProviderError) -> String {
    match e {
        ProviderError::SignedOut => tr(Msg::CalendarSignedOut).into(),
        ProviderError::Offline => tr(Msg::CalendarOffline).into(),
        ProviderError::Limited(_) => tr(Msg::CalendarLimited).into(),
        ProviderError::Other(code) => trf(Msg::CalendarServerFailed, &[("error", code)]),
    }
}

fn secrets_text(e: &SecretsError) -> String {
    match e {
        SecretsError::Unavailable => tr(Msg::CalendarKeyringMissing).into(),
        SecretsError::Locked => tr(Msg::CalendarKeyringLocked).into(),
        SecretsError::Other(why) => trf(Msg::CalendarKeyringFailed, &[("error", why)]),
    }
}

pub(crate) fn failure_text(e: &Failure) -> String {
    let fixed = match e {
        Failure::Secrets(e) => return secrets_text(e),
        Failure::Login(LoginError::Provider(e)) => return provider_text(e),
        Failure::NoPort(e) => return trf(Msg::CalendarNoPort, &[("error", e)]),
        Failure::UnknownProvider => Msg::CalendarUnknownProvider,
        Failure::UnknownAccount => Msg::CalendarUnknownAccount,
        Failure::UnknownCalendar => Msg::CalendarUnknownCalendar,
        Failure::NoClient => Msg::CalendarNoClient,
        Failure::Login(LoginError::Cancelled) => Msg::CalendarLoginCancelled,
        Failure::Login(LoginError::TimedOut) => Msg::CalendarLoginTimedOut,
        Failure::Login(LoginError::Refused) => Msg::CalendarLoginRefused,
        Failure::Login(LoginError::NoRefreshToken) => Msg::CalendarLoginIncomplete,
    };
    tr(fixed).into()
}

pub struct Server {
    conn: Connection,
    notices: Receiver<Notice>,
    language: fn(),
}

/// Connects, serves `PATH` and claims `NAME` without queuing; fails with `zbus::Error::NameTaken`
/// when another daemon owns it.
pub async fn serve<S: Secrets + 'static>(
    bus: Builder<'_>,
    engine: Arc<Engine<S>>,
    notices: Receiver<Notice>,
    language: fn(),
) -> zbus::Result<Server> {
    let service = Service { engine, language };
    // `serve_at` waits for the handler; `ObjectServer::at` could lose a call made right after
    // the name appears.
    let conn = bus.serve_at(PATH, service)?.build().await?;
    let flags = RequestNameFlags::DoNotQueue.into();
    match conn.request_name_with_flags(NAME, flags).await? {
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => Ok(Server {
            conn,
            notices,
            language,
        }),
        _ => Err(zbus::Error::NameTaken),
    }
}

impl Server {
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Sends the signals. Returns when the bus connection is lost.
    pub async fn run(self) {
        smol::future::or(self.conn.closed(), async {
            while let Ok(notice) = self.notices.recv().await {
                if let Err(e) = self.send(notice).await {
                    log::debug!("cannot emit a signal: {e}");
                }
            }
        })
        .await;
    }

    async fn send(&self, notice: Notice) -> zbus::Result<()> {
        let emit = |name, body: Option<(bool, String)>| async move {
            let to = None::<&str>;
            match body {
                Some(body) => self.conn.emit_signal(to, PATH, NAME, name, &body).await,
                None => self.conn.emit_signal(to, PATH, NAME, name, &()).await,
            }
        };
        match notice {
            Notice::Changed => emit("Changed", None).await,
            Notice::LoginFinished(result) => {
                (self.language)();
                let (ok, message) = match result {
                    Ok(account) => (true, account),
                    Err(e) => (false, failure_text(&e)),
                };
                emit("LoginFinished", Some((ok, message))).await
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::fake::{ANA, BEN, World, now, settle, until, within};
    use crate::testbus::TestBus;
    use chrono::TimeDelta;
    use marka_i18n::{Lang, with_lang};
    use smol::stream::StreamExt;
    use smol::{Task, block_on};

    pub(crate) fn builder(bus: &TestBus) -> Builder<'_> {
        Builder::address(bus.address.as_str()).unwrap()
    }

    /// The whole daemon on a private bus.
    pub(crate) async fn start(bus: &TestBus, world: &World) -> (Task<()>, Connection) {
        let (engine, notices) = (world.engine.clone(), world.notices.clone());
        let server = serve(builder(bus), engine.clone(), notices, || ());
        let server = server.await.unwrap();
        let task = smol::spawn(async move {
            smol::future::or(server.run(), engine.run()).await;
        });
        (task, builder(bus).build().await.unwrap())
    }

    #[test]
    fn answers_about_accounts_calendars_and_events() {
        let Some(bus) = TestBus::start() else { return };
        block_on(within(async {
            let w = World::new(&[ANA]);
            let conn = builder(&bus).build().await.unwrap();
            let client = CalendarClientProxy::new(&conn).await.unwrap();
            let mut changed = client.receive_changed().await.unwrap();
            let (_run, _) = start(&bus, &w).await;
            changed.next().await.unwrap();

            let account = (ANA.into(), "google".into(), "ok".into(), String::new());
            assert_eq!(client.accounts().await.unwrap(), [account]);
            let calendar = (
                ANA.into(),
                ANA.into(),
                ANA.to_uppercase(),
                "#123456".into(),
                true,
            );
            assert_eq!(client.calendars().await.unwrap(), [calendar]);

            let start = now().timestamp_millis();
            let end = start + TimeDelta::hours(1).num_milliseconds();
            let event = (
                ANA.into(),
                ANA.into(),
                format!("id-{ANA}"),
                start,
                end,
                false,
                ANA.into(),
                "Room 1".into(),
                "https://meet.example.com/1".into(),
                String::new(),
            );
            assert_eq!(client.events(start, end).await.unwrap(), [event]);
            assert_eq!(client.events(end, end + 1).await.unwrap(), []);
            assert_eq!(client.events(i64::MIN, i64::MAX).await.unwrap().len(), 1);
            let (from, to) = client.loaded().await.unwrap();
            assert!(from < start && end < to);

            client.set_shown(ANA, ANA, false).await.unwrap();
            changed.next().await.unwrap();
            assert_eq!(client.events(start, end).await.unwrap(), []);
            assert!(!client.calendars().await.unwrap()[0].4);
            let unknown = client.set_shown(BEN, "x", true).await.unwrap_err();
            assert!(unknown.to_string().contains("no such account"), "{unknown}");

            w.server.asked();
            client.sync().await.unwrap();
            until(|| w.server.count(&format!("events {ANA}")) == 1).await;

            client.remove_account(ANA).await.unwrap();
            changed.next().await.unwrap();
            assert_eq!(client.accounts().await.unwrap(), []);
        }));
    }

    #[test]
    fn a_login_over_the_bus() {
        let Some(bus) = TestBus::start() else { return };
        block_on(within(async {
            let w = World::new(&[]);
            w.server.list("r-1", Ok((ANA.into(), vec![])));
            let (_run, conn) = start(&bus, &w).await;
            let client = CalendarClientProxy::new(&conn).await.unwrap();
            assert_eq!(client.loaded().await.unwrap(), (0, 0));
            let mut finished = client.receive_login_finished().await.unwrap();
            let mut result = async || {
                let signal = finished.next().await.unwrap();
                let args = signal.args().unwrap();
                (args.ok, args.message.clone())
            };

            w.secrets.inner.forget_client("google");
            assert!(!client.has_client("google").await.unwrap());
            client.set_client("google", "id-1", "").await.unwrap();
            assert!(client.has_client("google").await.unwrap());

            let url = client.login("google").await.unwrap();
            assert_eq!(url, "https://accounts.example.com/1");
            client.cancel_login().await.unwrap();
            assert_eq!(result().await, (false, "The sign-in was cancelled".into()));
            client.login("google").await.unwrap();
            w.server.answer(1, Ok("r-1"));
            assert_eq!(result().await, (true, ANA.into()));
            assert_eq!(client.accounts().await.unwrap()[0].0, ANA);

            w.secrets.fail(SecretsError::Unavailable);
            let e = client.login("google").await.unwrap_err();
            assert!(e.to_string().contains("No keyring is available"), "{e}");
        }));
    }

    #[test]
    fn taken_name_fails() {
        let Some(bus) = TestBus::start() else { return };
        block_on(within(async {
            let w = World::new(&[]);
            let (_run, _) = start(&bus, &w).await;
            let second = serve(builder(&bus), w.engine.clone(), w.notices.clone(), || ());
            assert!(matches!(second.await, Err(zbus::Error::NameTaken)));
        }));
    }

    #[test]
    fn run_ends_when_the_bus_goes_away() {
        let Some(bus) = TestBus::start() else { return };
        block_on(within(async {
            let w = World::new(&[]);
            let (run, _) = start(&bus, &w).await;
            settle().await;
            assert!(!run.is_finished());
            drop(bus);
            run.await;
        }));
    }

    #[test]
    fn states_and_messages_of_an_account() {
        let of = |trouble| {
            let info = AccountInfo {
                id: ANA.into(),
                provider: "google".into(),
                trouble: Some(trouble),
            };
            let (_, _, state, message) = account(info);
            (state, message)
        };
        let provider = |e| of(Trouble::Provider(e));
        let other = || ProviderError::Other("backendError".into());
        with_lang(Lang::En, || {
            assert_eq!(provider(ProviderError::SignedOut).0, "signed-out");
            assert_eq!(of(Trouble::NoClient).0, "signed-out");
            assert_eq!(provider(ProviderError::Offline).0, "offline");
            assert_eq!(of(Trouble::Secrets(SecretsError::Locked)).0, "locked");
            assert_eq!(of(Trouble::Secrets(SecretsError::Unavailable)).0, "locked");
            let (state, message) = provider(other());
            assert_eq!(state, "error");
            assert_eq!(message, "The server reported an error: backendError");
        });
        with_lang(Lang::Es, || {
            assert_eq!(
                provider(other()).1,
                "El servidor informó un error: backendError"
            );
        });
    }
}
