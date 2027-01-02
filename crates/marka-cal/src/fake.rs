//! Stand-ins for the clock, the keyring and the calendar server.

use crate::model::{Account, Calendar, Event, When};
use crate::provider::{
    Cancel, Client, LoginError, Provider, ProviderError, Secret, Service, SignIn, Tab,
};
use crate::secrets::{MemorySecrets, Result as SecretsResult, Secrets, SecretsError};
use crate::store::Store;
use crate::sync::{Clock, Engine, Notice};
use chrono::{DateTime, TimeDelta, Utc};
use smol::Timer;
use smol::channel::{Receiver, Sender, unbounded};
use smol::future::or;
use std::collections::{HashMap, HashSet};
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;

pub const ANA: &str = "ana@example.com";
pub const BEN: &str = "ben@example.com";

#[derive(Clone)]
pub struct FakeClock(Arc<Mutex<DateTime<Utc>>>);

impl FakeClock {
    pub fn advance(&self, by: TimeDelta) {
        *self.0.lock().unwrap() += by;
    }
}

impl Clock for FakeClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }

    fn sleep_until(&self, at: DateTime<Utc>) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            while self.now() < at {
                Timer::after(Duration::from_millis(1)).await;
            }
        })
    }
}

/// `MemorySecrets` that can fail and counts its calls.
#[derive(Clone, Default)]
pub struct FakeSecrets {
    pub inner: Arc<MemorySecrets>,
    pub failure: Arc<Mutex<Option<SecretsError>>>,
    pub calls: Arc<AtomicUsize>,
}

impl FakeSecrets {
    pub fn fail(&self, with: impl Into<Option<SecretsError>>) {
        *self.failure.lock().unwrap() = with.into();
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn open(&self) -> SecretsResult<&MemorySecrets> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match self.failure.lock().unwrap().clone() {
            Some(e) => Err(e),
            None => Ok(&self.inner),
        }
    }
}

impl Secrets for FakeSecrets {
    async fn client(&self, provider: &str) -> SecretsResult<Option<Client>> {
        self.open()?.client(provider).await
    }

    async fn set_client(&self, provider: &str, client: &Client) -> SecretsResult<()> {
        self.open()?.set_client(provider, client).await
    }

    async fn token(&self, provider: &str, account: &str) -> SecretsResult<Option<Secret>> {
        self.open()?.token(provider, account).await
    }

    async fn set_token(&self, provider: &str, account: &str, token: &Secret) -> SecretsResult<()> {
        self.open()?.set_token(provider, account, token).await
    }

    async fn remove_token(&self, provider: &str, account: &str) -> SecretsResult<()> {
        self.open()?.remove_token(provider, account).await
    }
}

type Answer = Result<Secret, LoginError>;
type Listing = Result<(String, Vec<Calendar>), ProviderError>;

/// Replies by token and by calendar, and keeps what was asked.
#[derive(Default)]
pub struct Server {
    pub asked: Mutex<Vec<String>>,
    pub listings: Mutex<HashMap<String, Listing>>,
    pub events: Mutex<HashMap<String, Result<Vec<Event>, ProviderError>>>,
    pub revoke_failure: Mutex<Option<ProviderError>>,
    sign_ins: Mutex<Vec<Sender<Answer>>>,
    /// For the next sign-in to end.
    tab: Arc<Mutex<Tab>>,
    /// Tokens whose calendar list doesn't arrive until they are let go.
    held: Mutex<HashSet<String>>,
}

impl Server {
    pub fn list(&self, token: &str, listing: Listing) {
        self.listings.lock().unwrap().insert(token.into(), listing);
    }

    pub fn fill(&self, calendar: &str, events: Result<Vec<Event>, ProviderError>) {
        self.events.lock().unwrap().insert(calendar.into(), events);
    }

    pub fn hold(&self, token: &str) {
        self.held.lock().unwrap().insert(token.into());
    }

    pub fn let_go(&self) {
        self.held.lock().unwrap().clear();
    }

    /// What was asked since the last call.
    pub fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }

    pub fn count(&self, what: &str) -> usize {
        let asked = self.asked.lock().unwrap();
        asked.iter().filter(|a| *a == what).count()
    }

    fn note(&self, what: String) {
        self.asked.lock().unwrap().push(what);
    }

    /// The user's answer to the `n`th sign-in.
    pub fn answer(&self, n: usize, answer: Result<&str, LoginError>) {
        let answer = answer.map(|token| Secret::new(token.into()));
        let _ = self.sign_ins.lock().unwrap()[n].try_send(answer);
    }

    pub fn open_tab(&self, tab: Tab) {
        *self.tab.lock().unwrap() = tab;
    }

    pub fn sign_ins(&self) -> usize {
        self.sign_ins.lock().unwrap().len()
    }
}

struct FakeProvider(Arc<Server>);

impl Provider for FakeProvider {
    fn calendars(&self, refresh: &Secret) -> Listing {
        self.0.note(format!("calendars {}", refresh.reveal()));
        while self.0.held.lock().unwrap().contains(refresh.reveal()) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let listings = self.0.listings.lock().unwrap();
        let listing = listings.get(refresh.reveal());
        listing.expect("no listing for this token").clone()
    }

    fn events(
        &self,
        _: &Secret,
        calendar: &str,
        _: DateTime<Utc>,
        _: DateTime<Utc>,
    ) -> Result<Vec<Event>, ProviderError> {
        self.0.note(format!("events {calendar}"));
        let events = self.0.events.lock().unwrap();
        events.get(calendar).cloned().unwrap_or(Ok(vec![]))
    }

    fn revoke(&self, refresh: &Secret) -> Result<(), ProviderError> {
        self.0.note(format!("revoke {}", refresh.reveal()));
        match self.0.revoke_failure.lock().unwrap().clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

pub struct FakeService(pub Arc<Server>);

impl Service for FakeService {
    fn id(&self) -> &'static str {
        "google"
    }

    fn connect(&self, _: Client) -> Arc<dyn Provider> {
        Arc::new(FakeProvider(self.0.clone()))
    }

    fn sign_in(&self, _: Client) -> io::Result<Box<dyn SignIn>> {
        let (tx, rx) = unbounded();
        let mut sign_ins = self.0.sign_ins.lock().unwrap();
        sign_ins.push(tx);
        Ok(Box::new(FakeSignIn {
            url: format!("https://accounts.example.com/{}", sign_ins.len()),
            answer: rx,
            tab: self.0.tab.clone(),
        }))
    }
}

struct FakeSignIn {
    url: String,
    answer: Receiver<Answer>,
    tab: Arc<Mutex<Tab>>,
}

impl SignIn for FakeSignIn {
    fn url(&self) -> &str {
        &self.url
    }

    fn finish(self: Box<Self>, cancel: Cancel) -> (Answer, Tab) {
        let cancelled = async {
            cancel.await;
            Err(LoginError::Cancelled)
        };
        let answer = smol::block_on(or(cancelled, async { self.answer.recv().await.unwrap() }));
        (answer, std::mem::take(&mut *self.tab.lock().unwrap()))
    }
}

pub fn now() -> DateTime<Utc> {
    "2026-01-05T12:00:00Z".parse().unwrap()
}

pub fn calendar(id: &str) -> Calendar {
    Calendar {
        id: id.into(),
        name: id.to_uppercase(),
        color: "#123456".into(),
        shown: true,
    }
}

pub fn event(title: &str) -> Event {
    Event {
        account: String::new(),
        calendar: String::new(),
        id: format!("id-{title}"),
        uid: format!("uid-{title}"),
        title: title.into(),
        when: When::Timed {
            start: now(),
            end: now() + TimeDelta::hours(1),
        },
        location: "Room 1".into(),
        join_url: Some("https://meet.example.com/1".into()),
        page_url: None,
        reminders: vec![10],
    }
}

/// An engine with everything around it faked.
pub struct World {
    pub engine: Arc<Engine<FakeSecrets>>,
    pub notices: Receiver<Notice>,
    pub clock: FakeClock,
    pub secrets: FakeSecrets,
    pub server: Arc<Server>,
    dir: TempDir,
}

impl World {
    /// Signed in to `accounts`, each with one calendar of the same name.
    pub fn new(accounts: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(&dir.path().join("calendar.json"));
        let secrets = FakeSecrets::default();
        let server = Arc::new(Server::default());
        smol::block_on(async {
            let client = Client {
                id: "id-1".into(),
                secret: None,
            };
            secrets.inner.set_client("google", &client).await.unwrap();
            for id in accounts {
                let token = Secret::new(format!("r-{id}"));
                secrets.inner.set_token("google", id, &token).await.unwrap();
            }
        });
        for id in accounts {
            store.accounts.push(Account {
                id: (*id).into(),
                provider: "google".into(),
                calendars: vec![calendar(id)],
                signed_in: None,
            });
            let listing = Ok(((*id).into(), vec![calendar(id)]));
            server.list(&format!("r-{id}"), listing);
            server.fill(id, Ok(vec![event(id)]));
        }
        store.save().unwrap();
        Self::start(dir, secrets, server, FakeClock(Arc::new(Mutex::new(now()))))
    }

    fn start(dir: TempDir, secrets: FakeSecrets, server: Arc<Server>, clock: FakeClock) -> Self {
        let (engine, notices) = Engine::new(
            Store::load(&dir.path().join("calendar.json")),
            secrets.clone(),
            vec![Box::new(FakeService(server.clone()))],
            Box::new(clock.clone()),
        );
        Self {
            engine: Arc::new(engine),
            notices,
            clock,
            secrets,
            server,
            dir,
        }
    }

    /// The daemon after a restart.
    pub fn restart(self) -> Self {
        Self::start(self.dir, self.secrets, self.server, self.clock)
    }

    /// Notices since the last call.
    pub fn notices(&self) -> Vec<Notice> {
        std::iter::from_fn(|| self.notices.try_recv().ok()).collect()
    }

    pub fn titles(&self) -> Vec<String> {
        let (from, to) = (now() - TimeDelta::days(1), now() + TimeDelta::days(1));
        let events = self.engine.events(from, to);
        events.into_iter().map(|e| e.title).collect()
    }

    /// What a restart would find.
    pub fn saved(&self) -> Store {
        Store::load(&self.dir.path().join("calendar.json"))
    }
}

pub async fn within<T>(f: impl Future<Output = T>) -> T {
    or(async { Some(f.await) }, async {
        Timer::after(Duration::from_secs(10)).await;
        None
    })
    .await
    .expect("timed out")
}

pub async fn until(mut done: impl FnMut() -> bool) {
    within(async {
        while !done() {
            Timer::after(Duration::from_millis(2)).await;
        }
    })
    .await;
}

/// Long enough for anything wrongly started to show up.
pub async fn settle() {
    Timer::after(Duration::from_millis(80)).await;
}
