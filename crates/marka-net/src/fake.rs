//! Fake NetworkManager objects for the private test bus.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use zbus::connection::Builder;
use zbus::object_server::{ObjectServer, SignalEmitter};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, interface};

use crate::nm::{NAME, Settings};
use crate::testbus::TestBus;

pub const PATH: &str = "/org/freedesktop/NetworkManager";
pub const WIFI_PATH: &str = "/org/freedesktop/NetworkManager/Devices/1";
pub const ETH_PATH: &str = "/org/freedesktop/NetworkManager/Devices/2";
pub const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";

#[derive(Clone, Debug)]
pub struct FakeAp {
    pub path: String,
    pub ssid: Vec<u8>,
    pub strength: u8,
    pub flags: u32,
    pub wpa: u32,
    pub rsn: u32,
}

#[derive(Clone, Debug)]
pub struct FakeSaved {
    pub path: String,
    pub ssid: Vec<u8>,
    pub psk: Option<String>,
}

#[derive(Clone, Debug)]
pub struct FakeActive {
    pub path: String,
    pub id: String,
    pub kind: String,
    pub vpn: bool,
    pub state: u32,
}

#[derive(Clone, Debug)]
pub struct FakeWifi {
    pub state: u32,
    pub active_ap: String,
    pub last_scan: i64,
}

#[derive(Clone, Debug)]
pub struct FakeState {
    pub wireless_enabled: bool,
    pub hw_enabled: bool,
    pub wifi: Option<FakeWifi>,
    pub ethernet: Option<(String, u32)>,
    pub aps: Vec<FakeAp>,
    pub saved: Vec<FakeSaved>,
    pub actives: Vec<FakeActive>,
    /// Activation succeeds only with this passphrase; `None` accepts anything.
    pub password: Option<String>,
    /// Activation emits no state change.
    pub silent: bool,
    pub scan_not_allowed: bool,
    pub deny_wireless_set: bool,
    /// Section.key to string value (empty for non-strings) of each `Update` / `AddAndActivate`.
    pub updated: Vec<HashMap<String, String>>,
    pub added: Vec<HashMap<String, String>>,
    pub disconnects: u32,
}

impl Default for FakeState {
    fn default() -> Self {
        FakeState {
            wireless_enabled: true,
            hw_enabled: true,
            wifi: None,
            ethernet: None,
            aps: vec![],
            saved: vec![],
            actives: vec![],
            password: None,
            silent: false,
            scan_not_allowed: false,
            deny_wireless_set: false,
            updated: vec![],
            added: vec![],
            disconnects: 0,
        }
    }
}

impl FakeState {
    pub fn with_wifi(state: u32) -> FakeState {
        FakeState {
            wifi: Some(FakeWifi {
                state,
                active_ap: "/".into(),
                last_scan: 0,
            }),
            ..Default::default()
        }
    }
}

pub fn ap(n: u32, ssid: &str, strength: u8) -> FakeAp {
    FakeAp {
        path: format!("/org/freedesktop/NetworkManager/AccessPoint/{n}"),
        ssid: ssid.as_bytes().to_vec(),
        strength,
        flags: 0,
        wpa: 0,
        rsn: 0,
    }
}

type Shared = Arc<Mutex<FakeState>>;

fn lock(s: &Shared) -> MutexGuard<'_, FakeState> {
    s.lock().unwrap_or_else(|p| p.into_inner())
}

fn op(path: &str) -> OwnedObjectPath {
    ObjectPath::try_from(path.to_owned()).unwrap().into()
}

fn static_path(path: &str) -> ObjectPath<'static> {
    ObjectPath::try_from(path.to_owned()).unwrap()
}

fn ov<'a>(v: impl Into<Value<'a>>) -> OwnedValue {
    OwnedValue::try_from(v.into()).unwrap()
}

static NEXT_CONN: AtomicU32 = AtomicU32::new(100);

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.NetworkManager")]
enum NmError {
    #[zbus(error)]
    ZBus(zbus::Error),
    #[zbus(name = "Device.NotAllowed")]
    NotAllowed(String),
}

fn flat(settings: &Settings) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (section, keys) in settings {
        for (key, value) in keys {
            let text = value.downcast_ref::<&str>().unwrap_or_default();
            out.insert(format!("{section}.{key}"), text.to_owned());
        }
    }
    out
}

fn psk_of(settings: &Settings) -> Option<String> {
    let value = settings.get("802-11-wireless-security")?.get("psk")?;
    value.downcast_ref::<&str>().ok().map(str::to_owned)
}

async fn set_device_state(server: &ObjectServer, state: &Shared, new: u32, old: u32, reason: u32) {
    lock(state).wifi.as_mut().expect("wifi device").state = new;
    let dev = server.interface::<_, Device>(WIFI_PATH).await.unwrap();
    Device::device_state_changed(dev.signal_emitter(), new, old, reason)
        .await
        .unwrap();
}

async fn activate(server: &ObjectServer, state: &Shared, ap: &str, psk: Option<String>) {
    let (password, silent) = {
        let s = lock(state);
        (s.password.clone(), s.silent)
    };
    if silent {
        return;
    }
    if password.is_none() || password == psk {
        lock(state).wifi.as_mut().expect("wifi device").active_ap = ap.to_owned();
        set_device_state(server, state, 100, 70, 0).await;
    } else {
        set_device_state(server, state, 120, 60, 7).await;
    }
}

struct Root(Shared);

#[interface(name = "org.freedesktop.NetworkManager")]
impl Root {
    fn get_devices(&self) -> Vec<OwnedObjectPath> {
        let s = lock(&self.0);
        let wifi = s.wifi.as_ref().map(|_| op(WIFI_PATH));
        let eth = s.ethernet.as_ref().map(|_| op(ETH_PATH));
        wifi.into_iter().chain(eth).collect()
    }

    async fn activate_connection(
        &self,
        connection: ObjectPath<'_>,
        _device: ObjectPath<'_>,
        specific_object: ObjectPath<'_>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> OwnedObjectPath {
        let psk = lock(&self.0)
            .saved
            .iter()
            .find(|c| c.path == connection.as_str())
            .and_then(|c| c.psk.clone());
        activate(server, &self.0, specific_object.as_str(), psk).await;
        op("/org/freedesktop/NetworkManager/ActiveConnection/99")
    }

    async fn add_and_activate_connection(
        &self,
        connection: Settings,
        _device: ObjectPath<'_>,
        specific_object: ObjectPath<'_>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (OwnedObjectPath, OwnedObjectPath) {
        let ssid: Vec<u8> = connection["802-11-wireless"]["ssid"]
            .try_clone()
            .unwrap()
            .try_into()
            .unwrap();
        let psk = psk_of(&connection);
        let path = format!(
            "{SETTINGS_PATH}/{}",
            NEXT_CONN.fetch_add(1, Ordering::Relaxed)
        );
        {
            let mut s = lock(&self.0);
            s.added.push(flat(&connection));
            s.saved.push(FakeSaved {
                path: path.clone(),
                ssid,
                psk: psk.clone(),
            });
        }
        server
            .at(path.as_str(), SettingsConn(self.0.clone(), path.clone()))
            .await
            .unwrap();
        activate(server, &self.0, specific_object.as_str(), psk).await;
        (
            op(&path),
            op("/org/freedesktop/NetworkManager/ActiveConnection/99"),
        )
    }

    #[zbus(property)]
    fn wireless_enabled(&self) -> bool {
        lock(&self.0).wireless_enabled
    }

    #[zbus(property)]
    fn set_wireless_enabled(&mut self, on: bool) -> zbus::fdo::Result<()> {
        let mut s = lock(&self.0);
        if s.deny_wireless_set {
            return Err(zbus::fdo::Error::AccessDenied("polkit".into()));
        }
        s.wireless_enabled = on;
        Ok(())
    }

    #[zbus(property)]
    fn wireless_hardware_enabled(&self) -> bool {
        lock(&self.0).hw_enabled
    }

    #[zbus(property)]
    fn active_connections(&self) -> Vec<OwnedObjectPath> {
        lock(&self.0).actives.iter().map(|a| op(&a.path)).collect()
    }

    #[zbus(property)]
    fn primary_connection(&self) -> OwnedObjectPath {
        op("/")
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Wifi,
    Ethernet,
}

struct Device(Shared, Kind);

#[interface(name = "org.freedesktop.NetworkManager.Device")]
impl Device {
    fn disconnect(&self) {
        lock(&self.0).disconnects += 1;
    }

    #[zbus(property)]
    fn device_type(&self) -> u32 {
        match self.1 {
            Kind::Wifi => 2,
            Kind::Ethernet => 1,
        }
    }

    #[zbus(property)]
    fn state(&self) -> u32 {
        let s = lock(&self.0);
        match self.1 {
            Kind::Wifi => s.wifi.as_ref().map_or(0, |w| w.state),
            Kind::Ethernet => s.ethernet.as_ref().map_or(0, |e| e.1),
        }
    }

    #[zbus(property)]
    fn interface(&self) -> String {
        match self.1 {
            Kind::Wifi => "wlan0".into(),
            Kind::Ethernet => lock(&self.0)
                .ethernet
                .as_ref()
                .map_or_else(String::new, |e| e.0.clone()),
        }
    }

    #[zbus(property)]
    fn active_connection(&self) -> OwnedObjectPath {
        op("/")
    }

    #[zbus(signal, name = "StateChanged")]
    async fn device_state_changed(
        emitter: &SignalEmitter<'_>,
        new_state: u32,
        old_state: u32,
        reason: u32,
    ) -> zbus::Result<()>;
}

struct Wireless(Shared);

#[interface(name = "org.freedesktop.NetworkManager.Device.Wireless")]
impl Wireless {
    fn request_scan(&self, _options: HashMap<String, OwnedValue>) -> Result<(), NmError> {
        if lock(&self.0).scan_not_allowed {
            return Err(NmError::NotAllowed("scanning not allowed".into()));
        }
        Ok(())
    }

    #[zbus(property)]
    fn access_points(&self) -> Vec<OwnedObjectPath> {
        lock(&self.0).aps.iter().map(|a| op(&a.path)).collect()
    }

    #[zbus(property)]
    fn active_access_point(&self) -> OwnedObjectPath {
        op(lock(&self.0)
            .wifi
            .as_ref()
            .map_or("/", |w| w.active_ap.as_str()))
    }

    #[zbus(property)]
    fn last_scan(&self) -> i64 {
        lock(&self.0).wifi.as_ref().map_or(0, |w| w.last_scan)
    }

    #[zbus(signal)]
    async fn access_point_added(
        emitter: &SignalEmitter<'_>,
        ap: OwnedObjectPath,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn access_point_removed(
        emitter: &SignalEmitter<'_>,
        ap: OwnedObjectPath,
    ) -> zbus::Result<()>;
}

struct Ap(Shared, String);

impl Ap {
    fn read<T>(&self, f: impl FnOnce(&FakeAp) -> T) -> T {
        f(lock(&self.0).aps.iter().find(|a| a.path == self.1).unwrap())
    }
}

#[interface(name = "org.freedesktop.NetworkManager.AccessPoint")]
impl Ap {
    #[zbus(property)]
    fn ssid(&self) -> Vec<u8> {
        self.read(|a| a.ssid.clone())
    }

    #[zbus(property)]
    fn strength(&self) -> u8 {
        self.read(|a| a.strength)
    }

    #[zbus(property)]
    fn flags(&self) -> u32 {
        self.read(|a| a.flags)
    }

    #[zbus(property)]
    fn wpa_flags(&self) -> u32 {
        self.read(|a| a.wpa)
    }

    #[zbus(property)]
    fn rsn_flags(&self) -> u32 {
        self.read(|a| a.rsn)
    }
}

struct SettingsRoot(Shared);

#[interface(name = "org.freedesktop.NetworkManager.Settings")]
impl SettingsRoot {
    fn list_connections(&self) -> Vec<OwnedObjectPath> {
        lock(&self.0).saved.iter().map(|s| op(&s.path)).collect()
    }
}

struct SettingsConn(Shared, String);

#[interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
impl SettingsConn {
    fn get_settings(&self) -> Settings {
        let s = lock(&self.0);
        let saved = s.saved.iter().find(|c| c.path == self.1).unwrap();
        let name = String::from_utf8_lossy(&saved.ssid).into_owned();
        HashMap::from([
            (
                "connection".to_owned(),
                HashMap::from([
                    ("type".to_owned(), ov("802-11-wireless")),
                    ("id".to_owned(), ov(name)),
                ]),
            ),
            (
                "802-11-wireless".to_owned(),
                HashMap::from([("ssid".to_owned(), ov(saved.ssid.clone()))]),
            ),
            (
                "ipv4".to_owned(),
                HashMap::from([
                    ("method".to_owned(), ov("auto")),
                    ("addresses".to_owned(), ov(Vec::<Vec<u32>>::new())),
                    ("routes".to_owned(), ov(Vec::<Vec<u32>>::new())),
                ]),
            ),
        ])
    }

    fn update(&self, properties: Settings) {
        let mut s = lock(&self.0);
        if let Some(psk) = psk_of(&properties)
            && let Some(saved) = s.saved.iter_mut().find(|c| c.path == self.1)
        {
            saved.psk = Some(psk);
        }
        s.updated.push(flat(&properties));
    }

    async fn delete(&self, #[zbus(object_server)] server: &ObjectServer) {
        lock(&self.0).saved.retain(|c| c.path != self.1);
        server
            .remove::<SettingsConn, _>(self.1.as_str())
            .await
            .unwrap();
    }
}

struct ActiveConn(Shared, String);

impl ActiveConn {
    fn read<T>(&self, f: impl FnOnce(&FakeActive) -> T) -> T {
        f(lock(&self.0)
            .actives
            .iter()
            .find(|a| a.path == self.1)
            .unwrap())
    }
}

#[interface(name = "org.freedesktop.NetworkManager.Connection.Active")]
impl ActiveConn {
    #[zbus(property)]
    fn id(&self) -> String {
        self.read(|a| a.id.clone())
    }

    #[zbus(property, name = "Type")]
    fn kind(&self) -> String {
        self.read(|a| a.kind.clone())
    }

    #[zbus(property)]
    fn vpn(&self) -> bool {
        self.read(|a| a.vpn)
    }

    #[zbus(property)]
    fn state(&self) -> u32 {
        self.read(|a| a.state)
    }
}

/// Claims `org.freedesktop.NetworkManager` with the given state; dropping the returned connection
/// is NetworkManager leaving.
pub async fn serve(bus: &TestBus, state: FakeState) -> Connection {
    let shared: Shared = Arc::new(Mutex::new(state));
    let build = {
        let s = lock(&shared);
        let mut b = Builder::address(bus.address())
            .unwrap()
            .name(NAME)
            .unwrap()
            .serve_at(PATH, Root(shared.clone()))
            .unwrap()
            .serve_at(SETTINGS_PATH, SettingsRoot(shared.clone()))
            .unwrap();
        if s.wifi.is_some() {
            b = b
                .serve_at(WIFI_PATH, Device(shared.clone(), Kind::Wifi))
                .unwrap()
                .serve_at(WIFI_PATH, Wireless(shared.clone()))
                .unwrap();
        }
        if s.ethernet.is_some() {
            b = b
                .serve_at(ETH_PATH, Device(shared.clone(), Kind::Ethernet))
                .unwrap();
        }
        for a in &s.aps {
            b = b
                .serve_at(static_path(&a.path), Ap(shared.clone(), a.path.clone()))
                .unwrap();
        }
        for c in &s.saved {
            b = b
                .serve_at(
                    static_path(&c.path),
                    SettingsConn(shared.clone(), c.path.clone()),
                )
                .unwrap();
        }
        for a in &s.actives {
            b = b
                .serve_at(
                    static_path(&a.path),
                    ActiveConn(shared.clone(), a.path.clone()),
                )
                .unwrap();
        }
        b
    };
    build.build().await.expect("serve fake NetworkManager")
}

async fn shared(conn: &Connection) -> Shared {
    let root = conn
        .object_server()
        .interface::<_, Root>(PATH)
        .await
        .expect("fake root");
    root.get().await.0.clone()
}

pub async fn set_active_ap(conn: &Connection, path: &str) {
    lock(&shared(conn).await)
        .wifi
        .as_mut()
        .expect("wifi device")
        .active_ap = path.to_owned();
    let wifi = conn
        .object_server()
        .interface::<_, Wireless>(WIFI_PATH)
        .await
        .unwrap();
    let emitter = wifi.signal_emitter();
    wifi.get()
        .await
        .active_access_point_changed(emitter)
        .await
        .unwrap();
}

pub async fn add_ap(conn: &Connection, new: FakeAp) {
    let state = shared(conn).await;
    let path = new.path.clone();
    lock(&state).aps.push(new);
    conn.object_server()
        .at(path.as_str(), Ap(state, path.clone()))
        .await
        .unwrap();
    let wifi = conn
        .object_server()
        .interface::<_, Wireless>(WIFI_PATH)
        .await
        .unwrap();
    Wireless::access_point_added(wifi.signal_emitter(), op(&path))
        .await
        .unwrap();
}

pub async fn set_wireless_enabled(conn: &Connection, on: bool) {
    lock(&shared(conn).await).wireless_enabled = on;
    let root = conn
        .object_server()
        .interface::<_, Root>(PATH)
        .await
        .unwrap();
    let emitter = root.signal_emitter();
    root.get()
        .await
        .wireless_enabled_changed(emitter)
        .await
        .unwrap();
}

pub async fn emit_state(conn: &Connection, new: u32, old: u32, reason: u32) {
    set_device_state(conn.object_server(), &shared(conn).await, new, old, reason).await;
}

pub async fn state(conn: &Connection) -> FakeState {
    lock(&shared(conn).await).clone()
}
