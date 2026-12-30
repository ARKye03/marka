use std::sync::{Arc, Mutex, MutexGuard};

use smol::stream::StreamExt;
use zbus::Connection;
use zbus::fdo::{self, RequestNameFlags, RequestNameReply};
use zbus::message::Header;
use zbus::names::BusName;
use zbus::object_server::SignalEmitter;

use crate::{ItemId, Registry, parse_service};

pub const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";

#[zbus::proxy(
    interface = "org.kde.StatusNotifierWatcher",
    default_service = "org.kde.StatusNotifierWatcher",
    default_path = "/StatusNotifierWatcher",
    gen_blocking = false
)]
pub trait Watcher {
    fn register_status_notifier_item(&self, service: &str) -> zbus::Result<()>;
    fn register_status_notifier_host(&self, service: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn status_notifier_item_registered(&self, service: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn status_notifier_item_unregistered(&self, service: &str) -> zbus::Result<()>;

    #[zbus(property(emits_changed_signal = "false"))]
    fn registered_status_notifier_items(&self) -> zbus::Result<Vec<String>>;
}

/// Items are keyed by the owner's unique name, so one app registering under both its unique
/// and well-known name yields one entry. `None` when the name has no owner.
pub(crate) async fn resolve(dbus: &fdo::DBusProxy<'_>, mut id: ItemId) -> Option<ItemId> {
    if !id.bus.starts_with(':') {
        let name = BusName::try_from(id.bus.as_str()).ok()?;
        id.bus = dbus.get_name_owner(name).await.ok()?.to_string();
    }
    Some(id)
}

#[derive(Clone, Default)]
struct WatcherService {
    registry: Arc<Mutex<Registry>>,
}

impl WatcherService {
    fn lock(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl WatcherService {
    async fn register_status_notifier_item(
        &self,
        service: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let sender = header.sender().map(|s| s.as_str()).unwrap_or_default();
        let id = parse_service(service, sender)
            .ok_or_else(|| fdo::Error::InvalidArgs(format!("bad service {service:?}")))?;
        let dbus = fdo::DBusProxy::new(conn).await?;
        let id = resolve(&dbus, id)
            .await
            .ok_or_else(|| fdo::Error::NameHasNoOwner(format!("{service} has no owner")))?;
        if self.lock().register_item(id.clone()) {
            Self::status_notifier_item_registered(&emitter, &id.to_string()).await?;
            self.registered_status_notifier_items_changed(&emitter)
                .await?;
        }
        Ok(())
    }

    async fn register_status_notifier_host(
        &self,
        service: &str,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        if self.lock().register_host(service) {
            Self::status_notifier_host_registered(&emitter).await?;
            self.is_status_notifier_host_registered_changed(&emitter)
                .await?;
        }
        Ok(())
    }

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.lock().items()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        self.lock().has_host()
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_registered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_unregistered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

impl WatcherService {
    async fn owner_lost(&self, emitter: &SignalEmitter<'_>, bus: &str) -> zbus::Result<()> {
        let gone = self.lock().remove_owner(bus);
        for id in &gone.items {
            Self::status_notifier_item_unregistered(emitter, &id.to_string()).await?;
        }
        if !gone.items.is_empty() {
            self.registered_status_notifier_items_changed(emitter)
                .await?;
        }
        if gone.last_host_gone {
            Self::status_notifier_host_unregistered(emitter).await?;
            self.is_status_notifier_host_registered_changed(emitter)
                .await?;
        }
        Ok(())
    }
}

/// Serves the watcher at `WATCHER_PATH`; the returned task unregisters items and hosts whose
/// owner leaves the bus and stops when dropped. The bus name is taken separately by `claim`.
pub async fn serve_watcher(conn: &Connection) -> zbus::Result<smol::Task<()>> {
    let service = WatcherService::default();
    conn.object_server()
        .at(WATCHER_PATH, service.clone())
        .await?;
    let emitter = SignalEmitter::new(conn, WATCHER_PATH)?.into_owned();
    let dbus = fdo::DBusProxy::new(conn).await?;
    let mut owners = dbus.receive_name_owner_changed().await?;
    Ok(smol::spawn(async move {
        let _dbus = dbus;
        while let Some(signal) = owners.next().await {
            let Ok(args) = signal.args() else { continue };
            if args.new_owner().is_some() {
                continue;
            }
            if let Err(e) = service.owner_lost(&emitter, args.name().as_str()).await {
                log::warn!("watcher: signalling owner loss failed: {e}");
            }
        }
    }))
}

/// `false` when another process already owns the watcher name.
pub async fn claim(conn: &Connection) -> zbus::Result<bool> {
    match conn
        .request_name_with_flags(WATCHER_NAME, RequestNameFlags::DoNotQueue.into())
        .await
    {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => Ok(true),
        Ok(RequestNameReply::InQueue | RequestNameReply::Exists) | Err(zbus::Error::NameTaken) => {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::testbus::{TestBus, within};

    const WAIT: Duration = Duration::from_secs(20);

    async fn watcher(bus: &TestBus) -> (Connection, smol::Task<()>) {
        let conn = bus.connect().await.unwrap();
        let task = serve_watcher(&conn).await.unwrap();
        assert!(claim(&conn).await.unwrap());
        (conn, task)
    }

    fn unique(conn: &Connection) -> String {
        conn.unique_name().unwrap().to_string()
    }

    #[test]
    fn registers_and_signals() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let (_w, _task) = watcher(&bus).await;
            let client = bus.connect().await.unwrap();
            let proxy = WatcherProxy::new(&client).await.unwrap();
            let mut registered = proxy
                .receive_status_notifier_item_registered()
                .await
                .unwrap();
            proxy
                .register_status_notifier_item("/StatusNotifierItem")
                .await
                .unwrap();
            let want = format!("{}/StatusNotifierItem", unique(&client));
            let sig = within(WAIT, registered.next()).await.unwrap().unwrap();
            assert_eq!(sig.args().unwrap().service(), &want);
            assert_eq!(
                proxy.registered_status_notifier_items().await.unwrap(),
                std::slice::from_ref(&want)
            );
            proxy
                .register_status_notifier_item("/StatusNotifierItem")
                .await
                .unwrap();
            assert_eq!(
                proxy.registered_status_notifier_items().await.unwrap(),
                [want]
            );
        });
    }

    #[test]
    fn unique_and_well_known_names_share_one_entry() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let (_w, _task) = watcher(&bus).await;
            let client = bus.connect().await.unwrap();
            client.request_name("org.test.Item").await.unwrap();
            let proxy = WatcherProxy::new(&client).await.unwrap();
            proxy
                .register_status_notifier_item(&unique(&client))
                .await
                .unwrap();
            proxy
                .register_status_notifier_item("org.test.Item")
                .await
                .unwrap();
            proxy
                .register_status_notifier_item("org.test.Item/StatusNotifierItem")
                .await
                .unwrap();
            assert_eq!(
                proxy.registered_status_notifier_items().await.unwrap(),
                [format!("{}/StatusNotifierItem", unique(&client))]
            );
            assert!(
                proxy
                    .register_status_notifier_item("org.test.Nobody")
                    .await
                    .is_err()
            );
        });
    }

    #[test]
    fn owner_loss_unregisters() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let (_w, _task) = watcher(&bus).await;
            let observer = bus.connect().await.unwrap();
            let proxy = WatcherProxy::new(&observer).await.unwrap();
            let mut gone = proxy
                .receive_status_notifier_item_unregistered()
                .await
                .unwrap();
            let app = bus.connect().await.unwrap();
            WatcherProxy::new(&app)
                .await
                .unwrap()
                .register_status_notifier_item("/StatusNotifierItem")
                .await
                .unwrap();
            let want = format!("{}/StatusNotifierItem", unique(&app));
            assert_eq!(
                proxy.registered_status_notifier_items().await.unwrap(),
                std::slice::from_ref(&want)
            );
            drop(app);
            let sig = within(WAIT, gone.next())
                .await
                .expect("unregistered")
                .unwrap();
            assert_eq!(sig.args().unwrap().service(), &want);
            assert!(
                proxy
                    .registered_status_notifier_items()
                    .await
                    .unwrap()
                    .is_empty()
            );
        });
    }

    #[test]
    fn second_claim_fails() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let a = bus.connect().await.unwrap();
            let b = bus.connect().await.unwrap();
            assert!(claim(&a).await.unwrap());
            assert!(!claim(&b).await.unwrap());
        });
    }
}
