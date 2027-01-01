//! Tokens and OAuth clients, kept in the desktop's keyring and nowhere else.

use crate::provider::{Client, Secret};
use oo7::zbus::names::OwnedUniqueName;
use oo7::zbus::{self, Connection, DBusError, fdo};
use serde::{Deserialize, Serialize};
use smol::Timer;
use smol::future::or;
use smol::lock::Mutex;
use smol::stream::StreamExt;
use std::fmt;
use std::time::Duration;
use zeroize::Zeroizing;

const NAME: &str = "org.freedesktop.secrets";
/// KWallet can only be started under this name; it takes `NAME` once it runs.
const KDE_NAME: &str = "org.kde.secretservicecompat";
const START_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretsError {
    /// No keyring is running and none could be started.
    Unavailable,
    /// The user didn't unlock it.
    Locked,
    /// What went wrong, safe to show and log.
    Other(String),
}

impl fmt::Display for SecretsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str(
                "no keyring is available: start KWallet or GNOME Keyring. \
                 With KWallet, also turn on the Secret Service in its settings",
            ),
            Self::Locked => f.write_str("the keyring is locked"),
            Self::Other(why) => write!(f, "the keyring failed: {why}"),
        }
    }
}

impl std::error::Error for SecretsError {}

pub type Result<T> = std::result::Result<T, SecretsError>;

/// Any call may ask the user to unlock the keyring, once. Waiting before the next call after
/// `Locked` is up to the caller.
pub trait Secrets: Send + Sync {
    fn client(&self, provider: &str) -> impl Future<Output = Result<Option<Client>>> + Send;

    fn set_client(
        &self,
        provider: &str,
        client: &Client,
    ) -> impl Future<Output = Result<()>> + Send;

    fn token(
        &self,
        provider: &str,
        account: &str,
    ) -> impl Future<Output = Result<Option<Secret>>> + Send;

    fn set_token(
        &self,
        provider: &str,
        account: &str,
        token: &Secret,
    ) -> impl Future<Output = Result<()>> + Send;

    fn remove_token(
        &self,
        provider: &str,
        account: &str,
    ) -> impl Future<Output = Result<()>> + Send;
}

/// The Secret Service. Finds or starts it again when it was restarted.
pub struct Keyring {
    conn: Connection,
    wait: Duration,
    /// The keyring and the connection that served it. One call at a time, so that two accounts
    /// don't open two prompts.
    open: Mutex<Option<(OwnedUniqueName, oo7::Keyring)>>,
}

impl Keyring {
    /// Starts the keyring if needed. Never prompts.
    pub async fn connect(conn: &Connection) -> Result<Self> {
        Self::connect_within(conn, START_TIMEOUT).await
    }

    async fn connect_within(conn: &Connection, wait: Duration) -> Result<Self> {
        Service::watch(conn).await?.start(wait).await?;
        Ok(Self {
            conn: conn.clone(),
            wait,
            open: Mutex::new(None),
        })
    }

    /// Runs `job` with the keyring unlocked.
    async fn run<T>(&self, job: impl AsyncFnOnce(&oo7::Keyring) -> oo7::Result<T>) -> Result<T> {
        let mut open = self.open.lock().await;
        let mut service = Service::watch(&self.conn).await?;
        let owner = service.start(self.wait).await?;
        let known = open.take().filter(|(known, _)| *known == owner);
        let work = async {
            let keyring = match known {
                Some((_, keyring)) => keyring,
                None => oo7::Keyring::host_with_connection(self.conn.clone()).await?,
            };
            // Always asked, since a locked keyring may look empty and a cached `Locked` may be old.
            let result = match keyring.unlock().await {
                Ok(()) => job(&keyring).await,
                Err(e) => Err(e),
            };
            Ok((keyring, result.map_err(SecretsError::from)))
        };
        // oo7 would wait forever for the prompt of a keyring that is gone.
        let gone = async {
            service.gone(&owner).await;
            Err(SecretsError::Unavailable)
        };
        let (keyring, result) = or(work, gone).await?;
        // After other errors the next call starts afresh: the keyring may have been deleted.
        if matches!(result, Ok(_) | Err(SecretsError::Locked)) {
            *open = Some((owner, keyring));
        }
        result
    }

    async fn read(&self, attributes: &[(&str, &str)]) -> Result<Option<Secret>> {
        let found = self
            .run(async |keyring| {
                let items = keyring.search_items(&attributes).await?;
                match items.first() {
                    Some(item) => item.secret().await.map(Some),
                    None => Ok(None),
                }
            })
            .await?;
        let text = |secret: oo7::Secret| secret.as_str().map(|s| Secret::new(s.into()));
        found.map(|s| text(s).ok_or_else(damaged)).transpose()
    }

    async fn write(&self, label: &str, attributes: &[(&str, &str)], text: &str) -> Result<()> {
        self.run(async |keyring| {
            let secret = oo7::Secret::text(text);
            keyring.create_item(label, &attributes, secret, true).await
        })
        .await
    }
}

/// Who owns `NAME` on the bus.
struct Service {
    bus: fdo::DBusProxy<'static>,
    changes: fdo::NameOwnerChangedStream,
}

impl Service {
    /// Changes of owner from here on aren't missed.
    async fn watch(conn: &Connection) -> Result<Self> {
        let bus = fdo::DBusProxy::new(conn).await?;
        let changes = bus
            .receive_name_owner_changed_with_args(&[(0, NAME)])
            .await?;
        Ok(Self { bus, changes })
    }

    async fn owner(&self) -> Option<OwnedUniqueName> {
        self.bus.get_name_owner(NAME.try_into().ok()?).await.ok()
    }

    /// The unique name of the running keyring, started first if there is none.
    async fn start(&mut self, wait: Duration) -> Result<OwnedUniqueName> {
        if let Some(owner) = self.owner().await {
            return Ok(owner);
        }
        let mut started = false;
        for name in [NAME, KDE_NAME] {
            let name = name.try_into()?;
            started = self.bus.start_service_by_name(name, 0).await.is_ok();
            if started {
                break;
            }
        }
        if !started {
            return Err(SecretsError::Unavailable);
        }
        let appears = async {
            loop {
                if let Some(owner) = self.owner().await {
                    return Ok(owner);
                }
                if self.changes.next().await.is_none() {
                    return Err(SecretsError::Unavailable);
                }
            }
        };
        let timed_out = async {
            Timer::after(wait).await;
            Err(SecretsError::Unavailable)
        };
        or(appears, timed_out).await
    }

    /// Returns once `owner` no longer serves the keyring.
    async fn gone(&mut self, owner: &OwnedUniqueName) {
        while self.changes.next().await.is_some() {
            // Asked again, since the change may be from before `owner` was read.
            if self.owner().await.as_ref() != Some(owner) {
                return;
            }
        }
    }
}

fn damaged() -> SecretsError {
    SecretsError::Other("a saved item can't be read".into())
}

fn client_attributes(provider: &str) -> [(&'static str, &str); 3] {
    [
        ("application", "marka-cal"),
        ("kind", "client"),
        ("provider", provider),
    ]
}

fn token_attributes<'a>(provider: &'a str, account: &'a str) -> [(&'static str, &'a str); 4] {
    [
        ("application", "marka-cal"),
        ("kind", "token"),
        ("provider", provider),
        ("account", account),
    ]
}

#[derive(Serialize)]
struct ClientToSave<'a> {
    id: &'a str,
    secret: Option<&'a str>,
}

#[derive(Deserialize)]
struct SavedClient {
    id: String,
    secret: Option<Secret>,
}

impl Secrets for Keyring {
    async fn client(&self, provider: &str) -> Result<Option<Client>> {
        let Some(text) = self.read(&client_attributes(provider)).await? else {
            return Ok(None);
        };
        // serde_json's error could quote the secret.
        let SavedClient { id, secret } =
            serde_json::from_str(text.reveal()).map_err(|_| damaged())?;
        Ok(Some(Client { id, secret }))
    }

    async fn set_client(&self, provider: &str, client: &Client) -> Result<()> {
        let text = serde_json::to_string(&ClientToSave {
            id: &client.id,
            secret: client.secret.as_ref().map(Secret::reveal),
        });
        let text = Zeroizing::new(text.map_err(|_| damaged())?);
        let label = format!("Marka calendar: {provider} client");
        self.write(&label, &client_attributes(provider), &text)
            .await
    }

    async fn token(&self, provider: &str, account: &str) -> Result<Option<Secret>> {
        self.read(&token_attributes(provider, account)).await
    }

    async fn set_token(&self, provider: &str, account: &str, token: &Secret) -> Result<()> {
        let label = format!("Marka calendar: {provider} sign-in of {account}");
        let attributes = token_attributes(provider, account);
        self.write(&label, &attributes, token.reveal()).await
    }

    async fn remove_token(&self, provider: &str, account: &str) -> Result<()> {
        let attributes = token_attributes(provider, account);
        self.run(async |keyring| keyring.delete(&attributes).await)
            .await
    }
}

/// Keeps only error names: a message from outside could hold anything.
impl From<zbus::Error> for SecretsError {
    fn from(e: zbus::Error) -> Self {
        match e {
            zbus::Error::FDO(e) => (*e).into(),
            zbus::Error::MethodError(name, ..) => Self::Other(name.to_string()),
            zbus::Error::InputOutput(_) => Self::Other("the session bus can't be reached".into()),
            _ => Self::Other("unexpected answer".into()),
        }
    }
}

impl From<fdo::Error> for SecretsError {
    fn from(e: fdo::Error) -> Self {
        match e {
            fdo::Error::ZBus(e) => e.into(),
            fdo::Error::ServiceUnknown(_)
            | fdo::Error::NameHasNoOwner(_)
            | fdo::Error::NoReply(_)
            | fdo::Error::Disconnected(_) => Self::Unavailable,
            e => Self::Other(e.name().to_string()),
        }
    }
}

impl From<oo7::Error> for SecretsError {
    fn from(e: oo7::Error) -> Self {
        use oo7::dbus::{Error, ServiceError};
        match e {
            oo7::Error::DBus(Error::Dismissed | Error::Service(ServiceError::IsLocked(_))) => {
                Self::Locked
            }
            oo7::Error::DBus(Error::ZBus(e) | Error::Service(ServiceError::ZBus(e))) => e.into(),
            oo7::Error::DBus(Error::Service(e)) => Self::Other(e.name().to_string()),
            oo7::Error::DBus(Error::Deleted) => Self::Other("it was deleted".into()),
            _ => Self::Other("unexpected answer".into()),
        }
    }
}

#[cfg(test)]
#[derive(Default)]
pub struct MemorySecrets {
    clients: std::sync::Mutex<std::collections::HashMap<String, Client>>,
    tokens: std::sync::Mutex<std::collections::HashMap<(String, String), Secret>>,
}

#[cfg(test)]
impl MemorySecrets {
    pub fn forget_client(&self, provider: &str) {
        self.clients.lock().unwrap().remove(provider);
    }
}

#[cfg(test)]
impl Secrets for MemorySecrets {
    async fn client(&self, provider: &str) -> Result<Option<Client>> {
        Ok(self.clients.lock().unwrap().get(provider).cloned())
    }

    async fn set_client(&self, provider: &str, client: &Client) -> Result<()> {
        let mut clients = self.clients.lock().unwrap();
        clients.insert(provider.into(), client.clone());
        Ok(())
    }

    async fn token(&self, provider: &str, account: &str) -> Result<Option<Secret>> {
        let key = (provider.into(), account.into());
        Ok(self.tokens.lock().unwrap().get(&key).cloned())
    }

    async fn set_token(&self, provider: &str, account: &str, token: &Secret) -> Result<()> {
        let key = (provider.into(), account.into());
        self.tokens.lock().unwrap().insert(key, token.clone());
        Ok(())
    }

    async fn remove_token(&self, provider: &str, account: &str) -> Result<()> {
        let key = (provider.into(), account.into());
        self.tokens.lock().unwrap().remove(&key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testbus::TestBus;
    use oo7::zbus::interface;
    use oo7::zbus::object_server::SignalEmitter;
    use oo7::zbus::wire::{ObjectPath, OwnedObjectPath, OwnedVariant, Variant};
    use smol::block_on;
    use std::collections::{BTreeMap, HashMap};
    use std::process::Command;
    use std::sync::{Arc, Mutex as StdMutex, MutexGuard};

    const COLLECTION: &str = "/org/freedesktop/secrets/collection/wallet";
    const PROMPT: &str = "/org/freedesktop/secrets/prompt/1";

    type Attributes = HashMap<String, String>;
    type Value = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

    fn path(text: &str) -> OwnedObjectPath {
        ObjectPath::try_from(text.to_owned()).unwrap().into()
    }

    #[derive(Default)]
    struct State {
        items: BTreeMap<String, (Attributes, Vec<u8>)>,
        created: usize,
        locked: bool,
        dismiss: bool,
        /// Leaves the prompt open.
        ignore: bool,
        prompts: usize,
    }

    #[derive(Debug, DBusError)]
    #[zbus(prefix = "org.freedesktop.Secret.Error", crate = "oo7::zbus")]
    enum Refusal {
        #[zbus(error)]
        ZBus(zbus::Error),
        IsLocked(String),
        NoSession(String),
    }

    /// Serves every kind of object. Hides items while locked, and says so only when asked to
    /// unlock: it never announces that `Locked` changed.
    #[derive(Clone)]
    struct Wallet {
        state: Arc<StdMutex<State>>,
        session: OwnedObjectPath,
    }

    impl Wallet {
        fn new(session: &str) -> Self {
            Self {
                state: Arc::default(),
                session: path(session),
            }
        }

        fn state(&self) -> MutexGuard<'_, State> {
            self.state.lock().unwrap()
        }

        async fn serve(&self, conn: &Connection) {
            let server = conn.object_server();
            let root = "/org/freedesktop/secrets";
            server.at(root, Service(self.clone())).await.unwrap();
            server
                .at(COLLECTION, Collection(self.clone()))
                .await
                .unwrap();
            server.at(PROMPT, Prompt(self.clone())).await.unwrap();
            let items: Vec<_> = self.state().items.keys().cloned().collect();
            for item in items {
                server.at(item.as_str(), Item(self.clone())).await.unwrap();
            }
            conn.request_name(NAME).await.unwrap();
        }
    }

    struct Service(Wallet);

    #[interface(name = "org.freedesktop.Secret.Service", crate = "oo7::zbus")]
    impl Service {
        fn open_session(
            &self,
            algorithm: &str,
            _input: OwnedVariant,
        ) -> fdo::Result<(OwnedVariant, OwnedObjectPath)> {
            if algorithm != "plain" {
                return Err(fdo::Error::NotSupported(algorithm.into()));
            }
            let output = Variant::from("").try_into().unwrap();
            Ok((output, self.0.session.clone()))
        }

        fn read_alias(&self, _name: &str) -> OwnedObjectPath {
            path(COLLECTION)
        }

        fn unlock(&self, objects: Vec<OwnedObjectPath>) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
            if self.0.state().locked {
                (vec![], path(PROMPT))
            } else {
                (objects, path("/"))
            }
        }
    }

    struct Collection(Wallet);

    #[interface(name = "org.freedesktop.Secret.Collection", crate = "oo7::zbus")]
    impl Collection {
        #[zbus(property)]
        fn locked(&self) -> bool {
            self.0.state().locked
        }

        fn search_items(&self, wanted: Attributes) -> Vec<OwnedObjectPath> {
            let state = self.0.state();
            let matches = |has: &Attributes| wanted.iter().all(|(k, v)| has.get(k) == Some(v));
            let found = state.items.iter().filter(|(_, (has, _))| matches(has));
            match state.locked {
                true => vec![],
                false => found.map(|(at, _)| path(at)).collect(),
            }
        }

        async fn create_item(
            &self,
            mut properties: HashMap<String, OwnedVariant>,
            secret: Value,
            replace: bool,
            #[zbus(object_server)] server: &zbus::ObjectServer,
        ) -> std::result::Result<(OwnedObjectPath, OwnedObjectPath), Refusal> {
            let attributes = properties
                .remove("org.freedesktop.Secret.Item.Attributes")
                .unwrap();
            let attributes = Attributes::try_from(attributes).unwrap();
            let at = {
                let mut state = self.0.state();
                if state.locked {
                    return Err(Refusal::IsLocked("".into()));
                }
                if secret.0 != self.0.session {
                    return Err(Refusal::NoSession("".into()));
                }
                let mut items = state.items.iter();
                let old = items.find(|(_, (has, _))| replace && *has == attributes);
                let old = old.map(|(at, _)| at.clone());
                let at = old.unwrap_or_else(|| {
                    state.created += 1;
                    format!("{COLLECTION}/{}", state.created)
                });
                state.items.insert(at.clone(), (attributes, secret.2));
                at
            };
            server.at(at.as_str(), Item(self.0.clone())).await?;
            Ok((path(&at), path("/")))
        }
    }

    struct Item(Wallet);

    #[interface(name = "org.freedesktop.Secret.Item", crate = "oo7::zbus")]
    impl Item {
        fn get_secret(
            &self,
            session: OwnedObjectPath,
            #[zbus(header)] header: zbus::message::Header<'_>,
        ) -> std::result::Result<(Value,), Refusal> {
            if session != self.0.session {
                return Err(Refusal::NoSession("".into()));
            }
            let value = self.0.state().items[header.path().unwrap().as_str()]
                .1
                .clone();
            Ok(((session, vec![], value, "text/plain".into()),))
        }

        fn delete(&self, #[zbus(header)] header: zbus::message::Header<'_>) -> OwnedObjectPath {
            let at = header.path().unwrap().as_str();
            self.0.state().items.remove(at);
            path("/")
        }
    }

    struct Prompt(Wallet);

    #[interface(name = "org.freedesktop.Secret.Prompt", crate = "oo7::zbus")]
    impl Prompt {
        async fn prompt(
            &self,
            _window: &str,
            #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        ) -> fdo::Result<()> {
            let dismiss = {
                let mut state = self.0.state();
                state.prompts += 1;
                if state.ignore {
                    return Ok(());
                }
                state.locked = state.dismiss;
                state.dismiss
            };
            let unlocked = match dismiss {
                true => vec![],
                false => vec![path(COLLECTION)],
            };
            Self::completed(&emitter, dismiss, unlocked.into()).await?;
            Ok(())
        }

        #[zbus(signal)]
        async fn completed(
            emitter: &SignalEmitter<'_>,
            dismissed: bool,
            result: Variant<'_>,
        ) -> zbus::Result<()>;
    }

    fn secret(text: &str) -> Secret {
        Secret::new(text.into())
    }

    /// Runs `test` with a keyring on a private bus.
    fn with_wallet(test: impl AsyncFnOnce(&TestBus, &Connection, &Wallet, Keyring)) {
        let Some(bus) = TestBus::start() else { return };
        block_on(async {
            let server = bus.connect().await;
            let wallet = Wallet::new("/session/1");
            wallet.serve(&server).await;
            let keyring = Keyring::connect(&bus.connect().await).await.unwrap();
            test(&bus, &server, &wallet, keyring).await;
        });
    }

    async fn tokens_are_kept(secrets: &impl Secrets) {
        let (one, two) = ("one@example.com", "two@example.com");
        assert_eq!(secrets.token("google", one).await, Ok(None));
        secrets
            .set_token("google", one, &secret("1"))
            .await
            .unwrap();
        secrets
            .set_token("google", two, &secret("2"))
            .await
            .unwrap();
        secrets.set_token("other", one, &secret("3")).await.unwrap();
        secrets
            .set_token("google", one, &secret("1b"))
            .await
            .unwrap();
        let token = async |provider, account| secrets.token(provider, account).await.unwrap();
        assert_eq!(token("google", one).await, Some(secret("1b")));
        assert_eq!(token("google", two).await, Some(secret("2")));
        assert_eq!(token("other", one).await, Some(secret("3")));
        secrets.remove_token("google", one).await.unwrap();
        secrets.remove_token("google", one).await.unwrap();
        assert_eq!(token("google", one).await, None);
        assert_eq!(token("google", two).await, Some(secret("2")));
        assert_eq!(token("other", one).await, Some(secret("3")));
    }

    async fn clients_are_kept(secrets: &impl Secrets) {
        assert!(secrets.client("google").await.unwrap().is_none());
        for saved in [Some(secret("s\"1")), None] {
            let client = Client {
                id: "id".into(),
                secret: saved.clone(),
            };
            secrets.set_client("google", &client).await.unwrap();
            let read = secrets.client("google").await.unwrap().unwrap();
            assert_eq!((read.id.as_str(), read.secret), ("id", saved));
        }
        assert!(secrets.client("other").await.unwrap().is_none());
    }

    #[test]
    fn tokens() {
        with_wallet(async |_, _, wallet, keyring| {
            tokens_are_kept(&keyring).await;
            assert_eq!(wallet.state().items.len(), 2);
        });
        block_on(tokens_are_kept(&MemorySecrets::default()));
    }

    #[test]
    fn clients() {
        with_wallet(async |_, _, wallet, keyring| {
            clients_are_kept(&keyring).await;
            assert_eq!(wallet.state().items.len(), 1);
        });
        block_on(clients_are_kept(&MemorySecrets::default()));
    }

    #[test]
    fn items_are_labelled_as_ours() {
        with_wallet(async |_, _, wallet, keyring| {
            keyring
                .set_token("google", "me", &secret("t"))
                .await
                .unwrap();
            let state = wallet.state();
            let (attributes, _) = state.items.values().next().unwrap();
            let expected = [
                ("application", "marka-cal"),
                ("kind", "token"),
                ("provider", "google"),
                ("account", "me"),
            ];
            for (key, value) in expected {
                assert_eq!(attributes[key], value);
            }
        });
    }

    #[test]
    fn a_damaged_client_doesnt_leak() {
        with_wallet(async |_, _, wallet, keyring| {
            let client = Client {
                id: "id".into(),
                secret: None,
            };
            keyring.set_client("google", &client).await.unwrap();
            wallet.state().items.values_mut().next().unwrap().1 = b"\"hunter2\"".to_vec();
            let error = keyring.client("google").await.unwrap_err();
            assert!(!format!("{error} {error:?}").contains("hunter2"));
        });
    }

    #[test]
    fn unlocks_before_reading() {
        with_wallet(async |_, _, wallet, keyring| {
            keyring
                .set_token("google", "me", &secret("t"))
                .await
                .unwrap();
            for prompts in 1..3 {
                wallet.state().locked = true;
                let token = keyring.token("google", "me").await;
                assert_eq!(token, Ok(Some(secret("t"))));
                assert_eq!(wallet.state().prompts, prompts);
            }
        });
    }

    #[test]
    fn dismissed_prompt_is_locked() {
        with_wallet(async |_, _, wallet, keyring| {
            keyring
                .set_token("google", "me", &secret("t"))
                .await
                .unwrap();
            {
                let mut state = wallet.state();
                (state.locked, state.dismiss) = (true, true);
            }
            let token = keyring.token("google", "me").await;
            assert_eq!(token, Err(SecretsError::Locked));
            Timer::after(Duration::from_millis(200)).await;
            assert_eq!(wallet.state().prompts, 1);

            wallet.state().dismiss = false;
            let token = keyring.token("google", "me").await;
            assert_eq!(token, Ok(Some(secret("t"))));
            assert_eq!(wallet.state().prompts, 2);
        });
    }

    #[test]
    fn connecting_doesnt_prompt() {
        with_wallet(async |bus, _, wallet, _| {
            wallet.state().locked = true;
            Keyring::connect(&bus.connect().await).await.unwrap();
            assert_eq!(wallet.state().prompts, 0);
        });
    }

    #[test]
    fn survives_a_keyring_restart() {
        with_wallet(async |bus, server, wallet, keyring| {
            keyring
                .set_token("google", "me", &secret("t"))
                .await
                .unwrap();
            server.release_name(NAME).await.unwrap();
            let token = keyring.token("google", "me").await;
            assert_eq!(token, Err(SecretsError::Unavailable));

            let restarted = Wallet {
                state: wallet.state.clone(),
                session: path("/session/2"),
            };
            let server = bus.connect().await;
            restarted.serve(&server).await;
            let token = keyring.token("google", "me").await;
            assert_eq!(token, Ok(Some(secret("t"))));
        });
    }

    #[test]
    fn survives_a_keyring_crash_while_prompting() {
        with_wallet(async |bus, server, wallet, keyring| {
            keyring
                .set_token("google", "me", &secret("t"))
                .await
                .unwrap();
            {
                let mut state = wallet.state();
                (state.locked, state.ignore) = (true, true);
            }
            let crash = async {
                while wallet.state().prompts == 0 {
                    Timer::after(Duration::from_millis(10)).await;
                }
                server.clone().close().await.unwrap();
                Timer::after(Duration::from_secs(5)).await;
                panic!("still waiting for the prompt");
            };
            let token = or(keyring.token("google", "me"), crash).await;
            assert_eq!(token, Err(SecretsError::Unavailable));

            wallet.state().ignore = false;
            let restarted = Wallet {
                state: wallet.state.clone(),
                session: path("/session/2"),
            };
            let server = bus.connect().await;
            restarted.serve(&server).await;
            let token = keyring.token("google", "me").await;
            assert_eq!(token, Ok(Some(secret("t"))));
        });
    }

    /// Plays KWallet: once the bus starts it, it takes its own name, then maybe the real one.
    fn kde(serves: bool, wait: Duration) -> Option<Result<Option<Secret>>> {
        let dir = tempfile::tempdir().unwrap();
        let started = dir.path().join("started");
        let exec = format!("/usr/bin/env touch {}", started.display());
        let bus = TestBus::with_service(KDE_NAME, &exec)?;
        block_on(async {
            let server = bus.connect().await;
            let conn = bus.connect().await;
            let service = async {
                while !started.exists() {
                    Timer::after(Duration::from_millis(10)).await;
                }
                server.request_name(KDE_NAME).await.unwrap();
                Timer::after(Duration::from_millis(200)).await;
                if serves {
                    Wallet::new("/session/1").serve(&server).await;
                }
                smol::future::pending().await
            };
            let client = async {
                let keyring = Keyring::connect_within(&conn, wait).await?;
                keyring.set_token("google", "me", &secret("t")).await?;
                keyring.token("google", "me").await
            };
            Some(or(client, service).await)
        })
    }

    #[test]
    fn starts_the_kde_service() {
        if let Some(result) = kde(true, START_TIMEOUT) {
            assert_eq!(result, Ok(Some(secret("t"))));
        }
    }

    #[test]
    fn kwallet_without_secret_service_is_unavailable() {
        if let Some(result) = kde(false, Duration::from_millis(400)) {
            assert_eq!(result, Err(SecretsError::Unavailable));
        }
        assert!(SecretsError::Unavailable.to_string().contains("KWallet"));
    }

    /// Runs itself again with an empty home, to see that nothing is written there.
    #[test]
    fn no_keyring_is_unavailable() {
        const CHILD: &str = "MARKA_CAL_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let Some(bus) = TestBus::start() else { return };
            let keyring = block_on(async { Keyring::connect(&bus.connect().await).await });
            assert_eq!(keyring.err(), Some(SecretsError::Unavailable));
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", "secrets::tests::no_keyring_is_unavailable"])
            .env(CHILD, "1")
            .current_dir(home.path());
        for var in [
            "HOME",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "XDG_STATE_HOME",
            "XDG_RUNTIME_DIR",
        ] {
            child.env(var, home.path());
        }
        let output = child.output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}"
        );
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
    }
}
