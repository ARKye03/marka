use smol::stream::{Stream, StreamExt};
use std::collections::HashMap;
use std::pin::Pin;
use std::time::Duration;
use zbus::message::Type;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, Value};
use zbus::{Connection, MatchRule, MessageStream};

use crate::error::{call, call_within};
use crate::nm::{
    AccessPointProxy, ActiveProxy, DeviceProxy, NAME, NetworkManagerProxy, NmSettingsProxy,
    Settings, SettingsConnectionProxy, WirelessProxy,
};
use crate::radio::Radio;
use crate::{
    Ap, BUS_TIMEOUT, CONNECT_TIMEOUT, NetError, Outcome, Saved, Secret, Security, Snapshot, Vpn,
    VpnState, Wifi, Wired, airplane, display_name, networks, outcome,
};

const WIFI_DEVICE: u32 = 2;
const ETHERNET_DEVICE: u32 = 1;
const ACTIVATED: u32 = 100;

pub struct Client {
    conn: Connection,
    radio: Option<Radio>,
    connect_timeout: Duration,
}

struct DeviceInfo {
    path: OwnedObjectPath,
    kind: u32,
    state: u32,
    iface: String,
}

impl Client {
    pub async fn system() -> Result<Client, NetError> {
        let conn = call(Connection::system()).await?;
        Ok(Client {
            conn,
            radio: Radio::open(),
            connect_timeout: CONNECT_TIMEOUT,
        })
    }

    pub fn with_connection(conn: Connection, radio_enabled: bool) -> Client {
        Client {
            conn,
            radio: radio_enabled.then(Radio::open).flatten(),
            connect_timeout: CONNECT_TIMEOUT,
        }
    }

    pub async fn snapshot(&self) -> Result<Snapshot, NetError> {
        let airplane = self.radio.as_ref().map(|r| airplane(&r.states()));
        let nm = call(NetworkManagerProxy::new(&self.conn)).await?;
        let paths = match call(nm.get_devices()).await {
            Ok(paths) => paths,
            Err(NetError::NoNm) => {
                return Ok(Snapshot {
                    airplane,
                    ..Default::default()
                });
            }
            Err(e) => return Err(e),
        };

        let mut devices = Vec::new();
        for path in paths {
            devices.push(call(self.read_device(path)).await?);
        }
        let wifi_dev = devices.iter().find(|d| d.kind == WIFI_DEVICE);
        let wired = devices
            .iter()
            .find(|d| d.kind == ETHERNET_DEVICE)
            .map(|d| Wired {
                iface: d.iface.clone(),
                connected: d.state == ACTIVATED,
            });

        let wifi = match wifi_dev {
            Some(dev) => Some(self.read_wifi(&nm, dev).await?),
            None => None,
        };
        let vpns = self.read_vpns(&nm).await?;
        Ok(Snapshot {
            nm: true,
            wifi,
            wired,
            vpns,
            airplane,
        })
    }

    async fn read_device(&self, path: OwnedObjectPath) -> zbus::Result<DeviceInfo> {
        let dev = DeviceProxy::builder(&self.conn)
            .path(&path)?
            .build()
            .await?;
        Ok(DeviceInfo {
            kind: dev.device_type().await?,
            state: dev.state().await?,
            iface: dev.interface().await?,
            path,
        })
    }

    async fn read_wifi(
        &self,
        nm: &NetworkManagerProxy<'_>,
        dev: &DeviceInfo,
    ) -> Result<Wifi, NetError> {
        let enabled = call(nm.wireless_enabled()).await?;
        let hw_enabled = call(nm.wireless_hardware_enabled()).await?;
        let radio = call(async {
            WirelessProxy::builder(&self.conn)
                .path(&dev.path)?
                .build()
                .await
        })
        .await?;
        let last_scan = call(radio.last_scan()).await?;
        let ap_paths = call(radio.access_points()).await?;
        let current = call(radio.active_access_point()).await?;

        let current_ssid = if current.as_str() == "/" {
            None
        } else {
            call(self.read_ap(current.clone()))
                .await
                .ok()
                .map(|ap| ap.ssid)
        };
        let active = current_ssid.as_deref().filter(|_| dev.state == ACTIVATED);
        let pending = current_ssid
            .as_deref()
            .filter(|_| (40..=90).contains(&dev.state));

        let mut aps = Vec::new();
        for path in ap_paths {
            match call(self.read_ap(path)).await {
                Ok(ap) => aps.push(ap),
                Err(NetError::Timeout) => return Err(NetError::Timeout),
                Err(e) => log::debug!("network: skipping access point: {e}"),
            }
        }
        let saved = call(self.read_saved()).await?;
        let networks = networks(&aps, active, pending, &saved);
        Ok(Wifi {
            enabled,
            hw_enabled,
            last_scan,
            networks,
            pending: pending.map(display_name),
        })
    }

    async fn read_ap(&self, path: OwnedObjectPath) -> zbus::Result<Ap> {
        let ap = AccessPointProxy::builder(&self.conn)
            .path(&path)?
            .build()
            .await?;
        Ok(Ap {
            ssid: ap.ssid().await?,
            strength: ap.strength().await?,
            flags: ap.flags().await?,
            wpa: ap.wpa_flags().await?,
            rsn: ap.rsn_flags().await?,
            path: path.to_string(),
        })
    }

    async fn read_saved(&self) -> zbus::Result<Vec<Saved>> {
        let settings = NmSettingsProxy::new(&self.conn).await?;
        let mut saved = Vec::new();
        for path in settings.list_connections().await? {
            let conn = SettingsConnectionProxy::builder(&self.conn)
                .path(&path)?
                .build()
                .await?;
            let Ok(map) = conn.get_settings().await else {
                continue;
            };
            if let Some(ssid) = wifi_ssid(&map) {
                saved.push(Saved {
                    path: path.to_string(),
                    ssid,
                });
            }
        }
        Ok(saved)
    }

    async fn read_vpns(&self, nm: &NetworkManagerProxy<'_>) -> Result<Vec<Vpn>, NetError> {
        let mut vpns = Vec::new();
        for path in call(nm.active_connections()).await? {
            let read = async {
                let active = ActiveProxy::builder(&self.conn)
                    .path(&path)?
                    .build()
                    .await?;
                let vpn = active.vpn().await? || active.kind().await? == "wireguard";
                Ok::<_, zbus::Error>((vpn, active.id().await?, active.state().await?))
            };
            let (vpn, name, state) = call(read).await?;
            let state = match state {
                1 => VpnState::Connecting,
                2 => VpnState::Connected,
                _ => continue,
            };
            if vpn {
                vpns.push(Vpn { name, state });
            }
        }
        Ok(vpns)
    }

    async fn wifi_path(&self, nm: &NetworkManagerProxy<'_>) -> Result<OwnedObjectPath, NetError> {
        for path in call(nm.get_devices()).await? {
            let dev = call(self.read_device(path)).await?;
            if dev.kind == WIFI_DEVICE {
                return Ok(dev.path);
            }
        }
        Err(NetError::NoWifi)
    }

    pub async fn set_wifi(&self, on: bool) -> Result<(), NetError> {
        log::info!("wifi: {}", if on { "on" } else { "off" });
        if on && let Some(radio) = self.radio.as_ref().filter(|r| r.wlan_blocked()) {
            radio
                .unblock_wlan()
                .await
                .map_err(|e| NetError::Failed(e.to_string()))?;
        }
        let nm = call(NetworkManagerProxy::new(&self.conn)).await?;
        call(nm.set_wireless_enabled(on)).await
    }

    pub async fn set_airplane(&self, on: bool) -> Result<(), NetError> {
        log::info!("airplane: {}", if on { "on" } else { "off" });
        let radio = self.radio.as_ref().ok_or(NetError::NoRfkill)?;
        radio
            .set_all(on)
            .await
            .map_err(|e| NetError::Failed(e.to_string()))
    }

    pub async fn scan(&self) -> Result<(), NetError> {
        let nm = call(NetworkManagerProxy::new(&self.conn)).await?;
        let dev = self.wifi_path(&nm).await?;
        let wireless = call(WirelessProxy::builder(&self.conn).path(&dev)?.build()).await?;
        let reply = call_within(BUS_TIMEOUT, async {
            Ok(wireless.request_scan(HashMap::new()).await)
        })
        .await?;
        match reply {
            Err(zbus::Error::MethodError(name, ..)) if name.as_str().ends_with(".NotAllowed") => {
                Ok(())
            }
            other => other.map_err(NetError::from),
        }
    }

    pub async fn disconnect(&self) -> Result<(), NetError> {
        log::info!("disconnect");
        let nm = call(NetworkManagerProxy::new(&self.conn)).await?;
        let dev = self.wifi_path(&nm).await?;
        let dev = call(DeviceProxy::builder(&self.conn).path(&dev)?.build()).await?;
        call(dev.disconnect()).await
    }

    pub async fn forget(&self, ssid: &[u8]) -> Result<usize, NetError> {
        log::info!("forget: {}", display_name(ssid));
        let saved = call(self.read_saved()).await?;
        let mut deleted = 0;
        for s in saved.iter().filter(|s| s.ssid == ssid) {
            self.delete_profile(&s.path).await?;
            deleted += 1;
        }
        Ok(deleted)
    }

    async fn delete_profile(&self, path: &str) -> Result<(), NetError> {
        let conn = call(
            SettingsConnectionProxy::builder(&self.conn)
                .path(path)?
                .build(),
        )
        .await?;
        call(conn.delete()).await
    }

    /// Updating a saved profile with a new passphrase; secrets are never returned by
    /// `GetSettings`, so the `psk` section is merged in.
    async fn rekey(&self, saved: &str, psk: &Secret, security: Security) -> Result<(), NetError> {
        let conn = call(
            SettingsConnectionProxy::builder(&self.conn)
                .path(saved)?
                .build(),
        )
        .await?;
        let mut map: HashMap<String, HashMap<String, Value<'_>>> = call(conn.get_settings())
            .await?
            .into_iter()
            .map(|(section, keys)| {
                let keys = keys.into_iter().map(|(k, v)| (k, Value::from(v)));
                (section, keys.collect())
            })
            .collect();
        for section in ["ipv4", "ipv6"] {
            if let Some(keys) = map.get_mut(section) {
                keys.remove("addresses");
                keys.remove("routes");
            }
        }
        let keys = map.entry("802-11-wireless-security".into()).or_default();
        keys.entry("key-mgmt".into())
            .or_insert_with(|| Value::from(key_mgmt(security)));
        keys.insert("psk".into(), Value::from(psk.expose()));
        keys.insert("psk-flags".into(), Value::from(0u32));
        call(conn.update(map)).await
    }

    pub async fn connect(&self, ssid: &[u8], psk: Option<Secret>) -> Result<(), NetError> {
        let name = display_name(ssid);
        log::info!("connect: {name}");
        let snap = self.snapshot().await?;
        if !snap.nm {
            return Err(NetError::NoNm);
        }
        let wifi = snap.wifi.ok_or(NetError::NoWifi)?;
        let net = wifi
            .networks
            .iter()
            .find(|n| n.ssid == ssid)
            .ok_or_else(|| NetError::NotFound(name.clone()))?;
        let secured = matches!(net.security, Security::Psk | Security::Sae);
        if net.saved.is_none() {
            if matches!(net.security, Security::Enterprise | Security::Wep) {
                return Err(NetError::Unsupported(name));
            }
            if secured && psk.is_none() {
                return Err(NetError::NeedsPassword(name));
            }
        }

        let nm = call(NetworkManagerProxy::new(&self.conn)).await?;
        let dev = self.wifi_path(&nm).await?;
        let device = call(DeviceProxy::builder(&self.conn).path(&dev)?.build()).await?;
        let mut states = call(device.receive_device_state_changed()).await?;
        let ap = object_path(&net.ap)?;

        let added = match (&net.saved, &psk) {
            (Some(saved), psk) => {
                if let (true, Some(psk)) = (secured, psk) {
                    self.rekey(saved, psk, net.security).await?;
                }
                call(nm.activate_connection(&object_path(saved)?, &dev, &ap)).await?;
                None
            }
            (None, psk) => {
                let mut settings = HashMap::from([(
                    "802-11-wireless",
                    HashMap::from([("ssid", Value::from(ssid.to_vec()))]),
                )]);
                if let (true, Some(psk)) = (secured, psk) {
                    settings.insert(
                        "802-11-wireless-security",
                        HashMap::from([
                            ("key-mgmt", Value::from(key_mgmt(net.security))),
                            ("psk", Value::from(psk.expose())),
                        ]),
                    );
                }
                let (added, _active) =
                    call(nm.add_and_activate_connection(settings, &dev, &ap)).await?;
                Some(added)
            }
        };

        let wait = async {
            while let Some(signal) = states.next().await {
                let Ok(args) = signal.args() else { continue };
                let reason = *args.reason();
                if let Some(done) = outcome(*args.new_state(), reason) {
                    return Ok((done, reason));
                }
            }
            Err(NetError::NoNm)
        };
        let timeout = async {
            smol::Timer::after(self.connect_timeout).await;
            Err(NetError::Timeout)
        };
        let result = smol::future::or(wait, timeout).await;

        if !matches!(result, Ok((Outcome::Connected, _)))
            && let Some(added) = added
            && let Err(e) = self.delete_profile(added.as_str()).await
        {
            log::warn!("couldn't remove the profile for {name}: {e}");
        }
        let (outcome, reason) = result?;
        match outcome {
            Outcome::Connected => Ok(()),
            Outcome::WrongPassword => Err(NetError::WrongPassword(name)),
            Outcome::Failed(_) => Err(NetError::ConnectFailed(reason)),
        }
    }

    /// Subscribes once; the match rules survive NetworkManager restarts.
    pub async fn changes(&self) -> Result<impl Stream<Item = ()> + Unpin + use<>, NetError> {
        type Changes = Pin<Box<dyn Stream<Item = ()>>>;
        const RULES: [(&str, &str); 4] = [
            ("org.freedesktop.DBus.Properties", "PropertiesChanged"),
            (
                "org.freedesktop.NetworkManager.Device.Wireless",
                "AccessPointAdded",
            ),
            (
                "org.freedesktop.NetworkManager.Device.Wireless",
                "AccessPointRemoved",
            ),
            ("org.freedesktop.NetworkManager.Device", "StateChanged"),
        ];
        let mut streams: Vec<Changes> = Vec::new();
        for (interface, member) in RULES {
            let rule = MatchRule::builder()
                .msg_type(Type::Signal)
                .sender(NAME)
                .and_then(|b| b.interface(interface))
                .and_then(|b| b.member(member))
                .map(|b| b.build());
            let rule = call(async { rule }).await?;
            let signals = call(MessageStream::for_match_rule(rule, &self.conn, None)).await?;
            streams.push(Box::pin(signals.map(|_| ())));
        }
        let owner = call(async {
            zbus::fdo::DBusProxy::new(&self.conn)
                .await?
                .receive_name_owner_changed_with_args(&[(0, NAME)])
                .await
        })
        .await?;
        streams.push(Box::pin(owner.map(|_| ())));
        if let Some(radio) = &self.radio {
            match radio.changes() {
                Ok(changes) => streams.push(Box::pin(changes)),
                Err(e) => log::warn!("rfkill changes unavailable: {e}"),
            }
        }
        let merged = streams
            .into_iter()
            .reduce(|a, b| Box::pin(a.race(b)))
            .expect("at least one change source");
        Ok(merged)
    }
}

fn key_mgmt(security: Security) -> &'static str {
    if security == Security::Sae {
        "sae"
    } else {
        "wpa-psk"
    }
}

fn object_path(path: &str) -> Result<ObjectPath<'_>, NetError> {
    ObjectPath::try_from(path).map_err(|e| NetError::Failed(e.to_string()))
}

fn wifi_ssid(map: &Settings) -> Option<Vec<u8>> {
    let kind: &str = map.get("connection")?.get("type")?.downcast_ref().ok()?;
    if kind != "802-11-wireless" {
        return None;
    }
    map.get("802-11-wireless")?
        .get("ssid")?
        .try_clone()
        .ok()?
        .try_into()
        .ok()
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::time::Duration;

    use crate::fake::{self, FakeActive, FakeSaved, FakeState, ap};
    use crate::testbus::TestBus;
    use crate::watch::next_burst;

    use super::*;
    use crate::ConnState;

    const HOME_80: &str = "/org/freedesktop/NetworkManager/AccessPoint/2";

    async fn within<T>(f: impl Future<Output = T>) -> T {
        smol::future::or(async { Some(f.await) }, async {
            smol::Timer::after(Duration::from_secs(10)).await;
            None
        })
        .await
        .expect("timed out")
    }

    fn full_state() -> FakeState {
        let mut s = FakeState::with_wifi(100);
        s.aps = vec![ap(1, "Home", 40), ap(2, "Home", 80), ap(3, "Cafe", 60)];
        s.wifi.as_mut().unwrap().active_ap = HOME_80.into();
        s.saved = vec![FakeSaved {
            path: format!("{}/1", fake::SETTINGS_PATH),
            ssid: b"Cafe".to_vec(),
            psk: None,
        }];
        s.ethernet = Some(("enp3s0".into(), 100));
        s.actives = vec![FakeActive {
            path: "/org/freedesktop/NetworkManager/ActiveConnection/1".into(),
            id: "work-wg".into(),
            kind: "wireguard".into(),
            vpn: false,
            state: 2,
        }];
        s
    }

    async fn client(bus: &TestBus) -> Client {
        let mut client = Client::with_connection(bus.connect().await.unwrap(), false);
        client.connect_timeout = Duration::from_millis(300);
        client
    }

    fn secret(s: &str) -> Secret {
        Secret::new(s.into()).unwrap()
    }

    fn secured(n: u32, ssid: &str, rsn: u32) -> fake::FakeAp {
        fake::FakeAp {
            rsn,
            ..ap(n, ssid, 70)
        }
    }

    fn saved(n: u32, ssid: &str) -> FakeSaved {
        FakeSaved {
            path: format!("{}/{n}", fake::SETTINGS_PATH),
            ssid: ssid.as_bytes().to_vec(),
            psk: None,
        }
    }

    fn home_state(password: &str) -> FakeState {
        let mut s = FakeState::with_wifi(30);
        s.aps = vec![secured(1, "Home", 0x100)];
        s.password = Some(password.into());
        s
    }

    async fn profiles(client: &Client) -> usize {
        client.read_saved().await.unwrap().len()
    }

    #[test]
    fn connect_new_psk_succeeds() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let nm = fake::serve(&bus, home_state("hunter22")).await;
            let client = client(&bus).await;
            let result = client.connect(b"Home", Some(secret("hunter22"))).await;
            assert_eq!(result, Ok(()));
            assert_eq!(profiles(&client).await, 1);
            let added = &fake::state(&nm).await.added;
            assert_eq!(added.len(), 1);
            assert_eq!(added[0]["802-11-wireless-security.key-mgmt"], "wpa-psk");
            assert_eq!(added[0]["802-11-wireless-security.psk"], "hunter22");
        }));
    }

    #[test]
    fn wrong_password_deletes_new_profile() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let _nm = fake::serve(&bus, home_state("hunter22")).await;
            let client = client(&bus).await;
            let result = client.connect(b"Home", Some(secret("letmein99"))).await;
            assert_eq!(result, Err(NetError::WrongPassword("Home".into())));
            assert_eq!(profiles(&client).await, 0);
        }));
    }

    #[test]
    fn connect_times_out_and_deletes_new_profile() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let mut state = home_state("hunter22");
            state.silent = true;
            let _nm = fake::serve(&bus, state).await;
            let client = client(&bus).await;
            let started = std::time::Instant::now();
            let result = client.connect(b"Home", Some(secret("hunter22"))).await;
            assert_eq!(result, Err(NetError::Timeout));
            assert!(started.elapsed() < Duration::from_secs(2));
            assert_eq!(profiles(&client).await, 0);
        }));
    }

    #[test]
    fn wrong_password_on_saved_keeps_profile() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let mut state = home_state("hunter22");
            state.saved = vec![saved(1, "Home")];
            let _nm = fake::serve(&bus, state).await;
            let client = client(&bus).await;
            let result = client.connect(b"Home", Some(secret("letmein99"))).await;
            assert_eq!(result, Err(NetError::WrongPassword("Home".into())));
            assert_eq!(profiles(&client).await, 1);
        }));
    }

    #[test]
    fn rekey_saved_updates_psk() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let mut state = home_state("hunter22");
            state.saved = vec![saved(1, "Home")];
            let nm = fake::serve(&bus, state).await;
            let client = client(&bus).await;
            let result = client.connect(b"Home", Some(secret("hunter22"))).await;
            assert_eq!(result, Ok(()));
            let updated = &fake::state(&nm).await.updated;
            assert_eq!(updated.len(), 1);
            assert_eq!(updated[0]["802-11-wireless-security.psk"], "hunter22");
            assert!(updated[0].contains_key("ipv4.method"));
            assert!(!updated[0].contains_key("ipv4.addresses"));
            assert!(!updated[0].contains_key("ipv4.routes"));
            assert!(fake::state(&nm).await.added.is_empty());
        }));
    }

    #[test]
    fn saved_open_network_ignores_password() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let mut state = FakeState::with_wifi(30);
            state.aps = vec![ap(1, "Cafe", 60)];
            state.saved = vec![saved(1, "Cafe")];
            let nm = fake::serve(&bus, state).await;
            let client = client(&bus).await;
            assert_eq!(
                client.connect(b"Cafe", Some(secret("hunter22"))).await,
                Ok(())
            );
            assert!(fake::state(&nm).await.updated.is_empty());
        }));
    }

    #[test]
    fn saved_without_psk_just_activates() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let mut state = home_state("hunter22");
            state.saved = vec![FakeSaved {
                psk: Some("hunter22".into()),
                ..saved(1, "Home")
            }];
            let nm = fake::serve(&bus, state).await;
            let client = client(&bus).await;
            assert_eq!(client.connect(b"Home", None).await, Ok(()));
            assert!(fake::state(&nm).await.updated.is_empty());
        }));
    }

    #[test]
    fn new_secured_needs_password() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let mut state = home_state("hunter22");
            state.aps.push(secured(2, "Corp", 0x200));
            let _nm = fake::serve(&bus, state).await;
            let client = client(&bus).await;
            assert_eq!(
                client.connect(b"Home", None).await,
                Err(NetError::NeedsPassword("Home".into()))
            );
            assert_eq!(
                client.connect(b"Corp", Some(secret("hunter22"))).await,
                Err(NetError::Unsupported("Corp".into()))
            );
            assert_eq!(
                client.connect(b"Nowhere", None).await,
                Err(NetError::NotFound("Nowhere".into()))
            );
            assert_eq!(profiles(&client).await, 0);
        }));
    }

    #[test]
    fn connect_open_network() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let mut state = FakeState::with_wifi(30);
            state.aps = vec![ap(1, "Cafe", 60)];
            let nm = fake::serve(&bus, state).await;
            let client = client(&bus).await;
            assert_eq!(client.connect(b"Cafe", None).await, Ok(()));
            let added = &fake::state(&nm).await.added;
            assert!(!added[0].contains_key("802-11-wireless-security.psk"));
        }));
    }

    #[test]
    fn forget_deletes_all_matching() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let mut state = FakeState::with_wifi(30);
            state.saved = vec![saved(1, "Home"), saved(2, "Home"), saved(3, "Cafe")];
            let nm = fake::serve(&bus, state).await;
            let client = client(&bus).await;
            assert_eq!(client.forget(b"Home").await, Ok(2));
            let left = fake::state(&nm).await.saved;
            assert_eq!(left.len(), 1);
            assert_eq!(left[0].ssid, b"Cafe");
            assert_eq!(client.forget(b"Home").await, Ok(0));
        }));
    }

    #[test]
    fn disconnect_calls_device() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let nm = fake::serve(&bus, FakeState::with_wifi(100)).await;
            client(&bus).await.disconnect().await.unwrap();
            assert_eq!(fake::state(&nm).await.disconnects, 1);
        }));
    }

    #[test]
    fn set_wifi_and_errors() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let nm = fake::serve(&bus, FakeState::with_wifi(100)).await;
            let client = client(&bus).await;
            client.set_wifi(false).await.unwrap();
            assert!(!fake::state(&nm).await.wireless_enabled);
            client.set_wifi(true).await.unwrap();
            assert!(fake::state(&nm).await.wireless_enabled);
            drop(nm);

            let mut state = FakeState::with_wifi(100);
            state.deny_wireless_set = true;
            let _nm = fake::serve(&bus, state).await;
            assert_eq!(client.set_wifi(false).await, Err(NetError::Denied));
        }));
    }

    #[test]
    fn scan_not_allowed_is_ok() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let mut state = FakeState::with_wifi(100);
            state.scan_not_allowed = true;
            let nm = fake::serve(&bus, state).await;
            let client = client(&bus).await;
            assert_eq!(client.scan().await, Ok(()));
            drop(nm);

            let _nm = fake::serve(&bus, FakeState::with_wifi(100)).await;
            assert_eq!(client.scan().await, Ok(()));
        }));
    }

    #[test]
    fn scan_without_wifi_device() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let _nm = fake::serve(&bus, FakeState::default()).await;
            assert_eq!(client(&bus).await.scan().await, Err(NetError::NoWifi));
        }));
    }

    #[test]
    fn airplane_without_radio() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let _nm = fake::serve(&bus, FakeState::with_wifi(100)).await;
            let client = client(&bus).await;
            assert_eq!(client.set_airplane(true).await, Err(NetError::NoRfkill));
        }));
    }

    #[test]
    fn snapshot_reads_fake() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let _nm = fake::serve(&bus, full_state()).await;
            let snap = client(&bus).await.snapshot().await.unwrap();
            assert!(snap.nm);
            let wifi = snap.wifi.unwrap();
            assert!(wifi.enabled && wifi.hw_enabled);
            assert_eq!(wifi.networks.len(), 2);
            let home = &wifi.networks[0];
            assert_eq!(
                (home.name.as_str(), home.state),
                ("Home", ConnState::Connected)
            );
            assert_eq!((home.strength, home.ap.as_str()), (80, HOME_80));
            assert!(wifi.networks[1].saved.is_some());
            assert!(home.saved.is_none());
            let wired = snap.wired.unwrap();
            assert_eq!(wired.iface, "enp3s0");
            assert!(wired.connected);
            assert_eq!(
                snap.vpns,
                [Vpn {
                    name: "work-wg".into(),
                    state: VpnState::Connected
                }]
            );
            assert_eq!(snap.airplane, None);
        }));
    }

    #[test]
    fn snapshot_no_active_ap() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let mut state = full_state();
            state.wifi.as_mut().unwrap().active_ap = "/".into();
            let _nm = fake::serve(&bus, state).await;
            let snap = client(&bus).await.snapshot().await.unwrap();
            let wifi = snap.wifi.as_ref().unwrap();
            assert_eq!(wifi.networks.len(), 2);
            assert!(
                wifi.networks
                    .iter()
                    .all(|n| n.state != ConnState::Connected)
            );
            assert!(snap.connected().is_none());
        }));
    }

    #[test]
    fn snapshot_without_wifi_device() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let state = FakeState {
                ethernet: Some(("enp3s0".into(), 100)),
                ..Default::default()
            };
            let _nm = fake::serve(&bus, state).await;
            let snap = client(&bus).await.snapshot().await.unwrap();
            assert!(snap.nm);
            assert!(snap.wifi.is_none());
            assert!(snap.wired.is_some());
        }));
    }

    #[test]
    fn snapshot_without_nm() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let snap = client(&bus).await.snapshot().await.unwrap();
            assert!(!snap.nm);
            assert!(snap.wifi.is_none());
        }));
    }

    #[test]
    fn changes_fire_on_properties_and_owner() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let nm = fake::serve(&bus, full_state()).await;
            let client = client(&bus).await;
            let mut changes = client.changes().await.unwrap();
            let settle = Duration::from_millis(50);
            let quiet = smol::future::or(
                async { Some(next_burst(&mut changes, settle).await) },
                async {
                    smol::Timer::after(Duration::from_millis(300)).await;
                    None
                },
            )
            .await;
            assert_eq!(quiet, None);

            fake::set_wireless_enabled(&nm, false).await;
            assert!(next_burst(&mut changes, settle).await);
            assert!(!client.snapshot().await.unwrap().wifi.unwrap().enabled);

            fake::set_active_ap(&nm, "/").await;
            assert!(next_burst(&mut changes, settle).await);
            assert!(client.snapshot().await.unwrap().connected().is_none());

            fake::emit_state(&nm, 120, 100, 7).await;
            assert!(next_burst(&mut changes, settle).await);

            fake::add_ap(&nm, ap(4, "Guest", 30)).await;
            assert!(next_burst(&mut changes, settle).await);
            assert_eq!(
                client
                    .snapshot()
                    .await
                    .unwrap()
                    .wifi
                    .unwrap()
                    .networks
                    .len(),
                3
            );

            drop(nm);
            assert!(next_burst(&mut changes, settle).await);
            assert!(!client.snapshot().await.unwrap().nm);

            let _nm = fake::serve(&bus, full_state()).await;
            assert!(next_burst(&mut changes, settle).await);
            assert!(client.snapshot().await.unwrap().nm);
        }));
    }
}
