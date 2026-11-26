//! A fake `org.bluez` on a test bus: ObjectManager, one adapter, devices and an agent manager.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use std::time::Duration;

use zbus::Connection;
use zbus::message::Header;
use zbus::object_server::{ObjectServer, SignalEmitter};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue};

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
    start_delay_ms: Arc<AtomicU64>,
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

    async fn unregister_agent(&self, _agent: ObjectPath<'_>) {
        self.0.record("UnregisterAgent");
    }
}

struct FakeAdapter(Arc<Shared>, AtomicBool);

#[zbus::interface(name = "org.bluez.Adapter1")]
impl FakeAdapter {
    async fn start_discovery(&self) {
        self.0.record("StartDiscovery");
        let delay = self.0.start_delay_ms.load(Ordering::SeqCst);
        if delay > 0 {
            smol::Timer::after(Duration::from_millis(delay)).await;
        }
    }

    async fn stop_discovery(&self) {
        self.0.record("StopDiscovery");
    }

    async fn remove_device(
        &self,
        device: ObjectPath<'_>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> Result<(), FakeError> {
        self.0.record(format!("RemoveDevice {device}"));
        server.remove::<FakeDevice, _>(&device).await?;
        Ok(())
    }

    #[zbus(property)]
    fn powered(&self) -> bool {
        self.1.load(Ordering::SeqCst)
    }

    #[zbus(property)]
    fn set_powered(&mut self, on: bool) {
        self.0.record(format!("Powered {on}"));
        self.1.store(on, Ordering::SeqCst);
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
    trusted: AtomicBool,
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

    #[zbus(property)]
    fn trusted(&self) -> bool {
        self.trusted.load(Ordering::SeqCst)
    }

    #[zbus(property)]
    fn set_trusted(&mut self, on: bool) {
        self.shared
            .record(format!("Trusted {} {on}", self.path.as_str()));
        self.trusted.store(on, Ordering::SeqCst);
    }
}

struct FakeNotificationsIface {
    answer: Option<&'static str>,
    closed: Arc<Mutex<Vec<u32>>>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl FakeNotificationsIface {
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        _app_name: String,
        _replaces_id: u32,
        _app_icon: String,
        _summary: String,
        _body: String,
        _actions: Vec<String>,
        _hints: HashMap<String, OwnedValue>,
        _expire_timeout: i32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> u32 {
        if let Some(answer) = self.answer {
            let _ = Self::action_invoked(&emitter, 7, answer).await;
        }
        7
    }

    async fn close_notification(&self, id: u32) {
        self.closed.lock().unwrap().push(id);
    }

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

/// A notification daemon that numbers every notification 7 and optionally answers it at once.
pub(crate) struct FakeNotifications {
    _conn: Connection,
    closed: Arc<Mutex<Vec<u32>>>,
}

impl FakeNotifications {
    pub async fn serve(bus: &TestBus, answer: Option<&'static str>) -> FakeNotifications {
        let conn = bus.connect().await.expect("fake connection");
        let closed = Arc::new(Mutex::new(Vec::new()));
        conn.object_server()
            .at(
                "/org/freedesktop/Notifications",
                FakeNotificationsIface {
                    answer,
                    closed: closed.clone(),
                },
            )
            .await
            .expect("notifications");
        conn.request_name("org.freedesktop.Notifications")
            .await
            .expect("own notifications name");
        FakeNotifications {
            _conn: conn,
            closed,
        }
    }

    pub fn closed(&self) -> Vec<u32> {
        self.closed.lock().unwrap().clone()
    }
}

pub(crate) struct FakeBluez {
    conn: Connection,
    shared: Arc<Shared>,
    pub fail_connect: Arc<AtomicBool>,
    pub hang_pair: Arc<AtomicBool>,
    pub start_delay_ms: Arc<AtomicU64>,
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
            .at(ADAPTER, FakeAdapter(shared.clone(), AtomicBool::new(true)))
            .await
            .expect("adapter");
        conn.request_name("org.bluez").await.expect("own org.bluez");
        FakeBluez {
            conn,
            fail_connect: shared.fail_connect.clone(),
            hang_pair: shared.hang_pair.clone(),
            start_delay_ms: shared.start_delay_ms.clone(),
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
            trusted: AtomicBool::new(false),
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

    pub fn adapter(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from(ADAPTER).unwrap()
    }

    pub async fn trusted(&self, path: &OwnedObjectPath) -> bool {
        let iface = self
            .conn
            .object_server()
            .interface::<_, FakeDevice>(path)
            .await
            .expect("device interface");
        iface.get().await.trusted.load(Ordering::SeqCst)
    }

    async fn agent_call(
        &self,
        method: &str,
        device: Option<(&OwnedObjectPath, Option<u32>)>,
    ) -> Result<(), String> {
        let (sender, path) = self
            .shared
            .agent
            .lock()
            .unwrap()
            .clone()
            .expect("agent registered");
        let proxy = zbus::Proxy::new(&self.conn, sender, path, "org.bluez.Agent1")
            .await
            .map_err(|e| e.to_string())?;
        let reply = match device {
            None => proxy.call_method(method, &()).await,
            Some((dev, None)) => proxy.call_method(method, &(dev,)).await,
            Some((dev, Some(passkey))) => proxy.call_method(method, &(dev, passkey)).await,
        };
        reply.map(|_| ()).map_err(|e| match e {
            zbus::Error::MethodError(name, ..) => name.to_string(),
            e => e.to_string(),
        })
    }

    pub async fn agent_cancel(&self) -> Result<(), String> {
        self.agent_call("Cancel", None).await
    }

    pub async fn agent_request_pin_code(&self, dev: &OwnedObjectPath) -> Result<(), String> {
        self.agent_call("RequestPinCode", Some((dev, None))).await
    }

    pub async fn agent_request_confirmation(
        &self,
        dev: &OwnedObjectPath,
        passkey: u32,
    ) -> Result<(), String> {
        self.agent_call("RequestConfirmation", Some((dev, Some(passkey))))
            .await
    }

    pub fn calls(&self) -> Vec<String> {
        self.shared.calls.lock().unwrap().clone()
    }

    pub async fn stop(self) {
        let _ = self.conn.graceful_shutdown().await;
    }
}
