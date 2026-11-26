use smol::stream::{Stream, StreamExt};
use std::pin::Pin;
use zbus::message::Type;
use zbus::zvariant::OwnedObjectPath;
use zbus::{Connection, MatchRule, MessageStream};

use crate::error::call;
use crate::nm::{
    AccessPointProxy, ActiveProxy, DeviceProxy, NAME, NetworkManagerProxy, NmSettingsProxy,
    Settings, SettingsConnectionProxy, WirelessProxy,
};
use crate::radio::Radio;
use crate::{
    Ap, NetError, Saved, Snapshot, Vpn, VpnState, Wifi, Wired, airplane, display_name, networks,
};

const WIFI_DEVICE: u32 = 2;
const ETHERNET_DEVICE: u32 = 1;
const ACTIVATED: u32 = 100;

pub struct Client {
    conn: Connection,
    radio: Option<Radio>,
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
        })
    }

    pub fn with_connection(conn: Connection, radio_enabled: bool) -> Client {
        Client {
            conn,
            radio: radio_enabled.then(Radio::open).flatten(),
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
        Client::with_connection(bus.connect().await.unwrap(), false)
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
