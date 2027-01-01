use crate::dbus;
use crate::google::GoogleAccounts;
use crate::http::Https;
use crate::logging;
use crate::notify;
use crate::provider::{Client, Secret};
use crate::secrets::{Keyring, Result as SecretsResult, Secrets, SecretsError};
use crate::store::Store;
use crate::sync::{Engine, WallClock};
use marka_system::{BUS_TIMEOUT, Logind, bounded};
use smol::future::or;
use smol::lock::Mutex;
use smol::stream::StreamExt;
use std::convert::Infallible;
use std::pin::pin;
use std::process::ExitCode;
use std::sync::Arc;
use zbus::connection::Builder;

/// The user's keyring, left alone until something needs it.
#[derive(Default)]
struct LazyKeyring(Mutex<Option<Arc<Keyring>>>);

impl LazyKeyring {
    async fn open(&self) -> SecretsResult<Arc<Keyring>> {
        let mut open = self.0.lock().await;
        if let Some(keyring) = &*open {
            return Ok(keyring.clone());
        }
        // Not the daemon's own connection: `oo7` uses another version of `zbus`.
        let connection = async { oo7::zbus::Connection::session().await };
        let connection = bounded(BUS_TIMEOUT, connection).await;
        let connection = connection.map_err(|_| SecretsError::Unavailable)?;
        let keyring = Arc::new(Keyring::connect(&connection).await?);
        *open = Some(keyring.clone());
        Ok(keyring)
    }
}

impl Secrets for LazyKeyring {
    async fn client(&self, provider: &str) -> SecretsResult<Option<Client>> {
        self.open().await?.client(provider).await
    }

    async fn set_client(&self, provider: &str, client: &Client) -> SecretsResult<()> {
        self.open().await?.set_client(provider, client).await
    }

    async fn token(&self, provider: &str, account: &str) -> SecretsResult<Option<Secret>> {
        self.open().await?.token(provider, account).await
    }

    async fn set_token(&self, provider: &str, account: &str, token: &Secret) -> SecretsResult<()> {
        let keyring = self.open().await?;
        keyring.set_token(provider, account, token).await
    }

    async fn remove_token(&self, provider: &str, account: &str) -> SecretsResult<()> {
        self.open().await?.remove_token(provider, account).await
    }
}

pub fn run() -> ExitCode {
    logging::init();
    let Err(e) = smol::block_on(daemon());
    log::error!("{e}");
    ExitCode::FAILURE
}

/// Every way out is a failure, so systemd starts the daemon again.
async fn daemon() -> Result<Infallible, String> {
    let (engine, notices) = Engine::new(
        Store::load(&Store::default_path()),
        LazyKeyring::default(),
        vec![Box::new(GoogleAccounts(Arc::new(Https::new())))],
        Box::new(WallClock),
    );
    let engine = Arc::new(engine);
    let bus = Builder::session().map_err(|e| format!("no session bus: {e}"))?;
    let language = || marka_settings::apply_language(&marka_settings::default_path());
    let server = dbus::serve(bus, engine.clone(), notices, language).await;
    let server = server.map_err(|e| match e {
        zbus::Error::NameTaken => format!("{} is taken: is another daemon running?", dbus::NAME),
        e => format!("cannot serve {}: {e}", dbus::NAME),
    })?;
    let conn = server.connection().clone();
    let reminders = async {
        if let Err(e) = notify::run(&conn, &engine, language, notify::open).await {
            log::error!("cannot show reminders: {e}");
        }
    };
    let syncs = or(engine.run(), sync_after_waking(&engine));
    or(server.run(), or(reminders, syncs)).await;
    Err("lost the session bus".into())
}

/// Never returns. Without logind the next sync after waking is the timed one.
async fn sync_after_waking<S: Secrets>(engine: &Engine<S>) {
    match bounded(BUS_TIMEOUT, Logind::connect()).await {
        Ok(logind) => match bounded(BUS_TIMEOUT, logind.prepare_for_sleep()).await {
            Ok(sleeps) => {
                let mut sleeps = pin!(sleeps);
                while let Some(starts) = sleeps.next().await {
                    if !starts {
                        // First from the cache: the network may take its time.
                        engine.recheck_reminders();
                        engine.request();
                    }
                }
                log::warn!("logind no longer tells about sleep");
            }
            Err(e) => log::warn!("logind doesn't tell about sleep: {e}"),
        },
        Err(e) => log::warn!("logind unavailable: {e}"),
    }
    std::future::pending().await
}
