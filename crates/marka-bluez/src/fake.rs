//! A fake `org.bluez` on a test bus: ObjectManager, one adapter, devices and an agent manager.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use zbus::Connection;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

use crate::testbus::TestBus;

const ADAPTER: &str = "/org/bluez/hci0";

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum FakeError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Failed(String),
    AuthenticationFailed(String),
}

#[derive(Default)]
struct Shared {
    calls: Mutex<Vec<String>>,
    agent: Mutex<Option<(String, OwnedObjectPath)>>,
    fail_connect: Arc<AtomicBool>,
    hang_pair: Arc<AtomicBool>,
}

impl Shared {
    fn record(&self, call: impl Into<String>) {
        self.calls.lock().unwrap().push(call.into());
    }
}

struct FakeAgentManager(Arc<Shared>);

#[zbus::interface(name = "org.bluez.AgentManager1")]
impl FakeAgentManager {
    async fn register_agent(
        &self,
        agent: ObjectPath<'_>,
        _capability: &str,
        #[zbus(header)] header: Header<'_>,
    ) {
        self.0.record("RegisterAgent");
        let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
        *self.0.agent.lock().unwrap() = Some((sender, agent.into()));
    }

    async fn request_default_agent(&self, _agent: ObjectPath<'_>) {
        self.0.record("RequestDefaultAgent");
    }
}

struct FakeAdapter(Arc<Shared>);

#[zbus::interface(name = "org.bluez.Adapter1")]
impl FakeAdapter {
    async fn start_discovery(&self) {
        self.0.record("StartDiscovery");
    }

    async fn stop_discovery(&self) {
        self.0.record("StopDiscovery");
    }

    #[zbus(property)]
    fn powered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn power_state(&self) -> String {
        "on".into()
    }

    #[zbus(property)]
    fn alias(&self) -> String {
        "laptop".into()
    }

    #[zbus(property)]
    fn discovering(&self) -> bool {
        false
    }
}

struct FakeDevice {
    path: OwnedObjectPath,
    address: String,
    alias: String,
    name: String,
    paired: AtomicBool,
    connected: AtomicBool,
    shared: Arc<Shared>,
}

#[zbus::interface(name = "org.bluez.Device1")]
impl FakeDevice {
    async fn connect(&self) -> Result<(), FakeError> {
        self.shared
            .record(format!("Connect {}", self.path.as_str()));
        if self.shared.fail_connect.load(Ordering::SeqCst) {
            return Err(FakeError::Failed("connect failed".into()));
        }
        Ok(())
    }

    async fn disconnect(&self) {
        self.shared
            .record(format!("Disconnect {}", self.path.as_str()));
    }

    async fn pair(
        &self,
        #[zbus(connection)] conn: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), FakeError> {
        self.shared.record(format!("Pair {}", self.path.as_str()));
        if self.shared.hang_pair.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        let agent = self.shared.agent.lock().unwrap().clone();
        let confirmed = match agent {
            Some((sender, path)) => {
                let proxy = zbus::Proxy::new(conn, sender, path, "org.bluez.Agent1").await?;
                proxy
                    .call::<_, _, ()>("RequestConfirmation", &(&self.path, 123456u32))
                    .await
                    .is_ok()
            }
            None => false,
        };
        if !confirmed {
            return Err(FakeError::AuthenticationFailed("rejected".into()));
        }
        self.paired.store(true, Ordering::SeqCst);
        self.paired_changed(&emitter).await?;
        Ok(())
    }

    async fn cancel_pairing(&self) {
        self.shared.record("CancelPairing");
    }

    #[zbus(property)]
    fn address(&self) -> String {
        self.address.clone()
    }

    #[zbus(property)]
    fn alias(&self) -> String {
        self.alias.clone()
    }

    #[zbus(property)]
    fn name(&self) -> String {
        self.name.clone()
    }

    #[zbus(property)]
    fn paired(&self) -> bool {
        self.paired.load(Ordering::SeqCst)
    }

    #[zbus(property)]
    fn connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }
}

pub(crate) struct FakeBluez {
    conn: Connection,
    shared: Arc<Shared>,
    pub fail_connect: Arc<AtomicBool>,
    pub hang_pair: Arc<AtomicBool>,
}

impl FakeBluez {
    pub async fn serve(bus: &TestBus) -> FakeBluez {
        let conn = bus.connect().await.expect("fake connection");
        let shared = Arc::new(Shared::default());
        let server = conn.object_server();
        server
            .at("/", zbus::fdo::ObjectManager)
            .await
            .expect("object manager");
        server
            .at("/org/bluez", FakeAgentManager(shared.clone()))
            .await
            .expect("agent manager");
        server
            .at(ADAPTER, FakeAdapter(shared.clone()))
            .await
            .expect("adapter");
        conn.request_name("org.bluez").await.expect("own org.bluez");
        FakeBluez {
            conn,
            fail_connect: shared.fail_connect.clone(),
            hang_pair: shared.hang_pair.clone(),
            shared,
        }
    }

    pub async fn add_device(&self, addr: &str, alias: &str, name: Option<&str>) -> OwnedObjectPath {
        let path =
            OwnedObjectPath::try_from(format!("{ADAPTER}/dev_{}", addr.replace(':', "_"))).unwrap();
        let device = FakeDevice {
            path: path.clone(),
            address: addr.into(),
            alias: alias.into(),
            name: name.unwrap_or_default().into(),
            paired: AtomicBool::new(false),
            connected: AtomicBool::new(false),
            shared: self.shared.clone(),
        };
        self.conn
            .object_server()
            .at(&path, device)
            .await
            .expect("device");
        path
    }

    pub async fn set_connected(&self, path: &OwnedObjectPath, connected: bool) {
        let iface = self
            .conn
            .object_server()
            .interface::<_, FakeDevice>(path)
            .await
            .expect("device interface");
        let device = iface.get().await;
        device.connected.store(connected, Ordering::SeqCst);
        device
            .connected_changed(iface.signal_emitter())
            .await
            .expect("emit");
    }

    pub fn calls(&self) -> Vec<String> {
        self.shared.calls.lock().unwrap().clone()
    }

    pub async fn stop(self) {
        let _ = self.conn.graceful_shutdown().await;
    }
}
