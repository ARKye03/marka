use std::collections::HashMap;

use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue};

pub type Props = HashMap<String, OwnedValue>;
// shortcut: OwnedObjectPath is not Ord, so a hash map; adapter and device order are sorted on read.
pub type Objects = HashMap<OwnedObjectPath, HashMap<String, Props>>;

const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerState {
    On,
    Off,
    OffEnabling,
    OnDisabling,
    OffBlocked,
}

impl PowerState {
    pub fn parse(s: &str) -> Option<PowerState> {
        Some(match s {
            "on" => PowerState::On,
            "off" => PowerState::Off,
            "off-enabling" => PowerState::OffEnabling,
            "on-disabling" => PowerState::OnDisabling,
            "off-blocked" => PowerState::OffBlocked,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Adapter {
    pub path: OwnedObjectPath,
    pub alias: String,
    pub powered: bool,
    pub power: PowerState,
    pub discovering: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub path: OwnedObjectPath,
    pub address: String,
    pub alias: String,
    pub name: Option<String>,
    pub icon: Option<String>,
    pub paired: bool,
    pub bonded: bool,
    pub trusted: bool,
    pub connected: bool,
    pub rssi: Option<i16>,
    pub battery: Option<u8>,
}

impl Device {
    pub fn is_paired(&self) -> bool {
        self.paired || self.bonded
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Bt {
    Down,
    NoAdapter,
    Ready {
        adapter: Adapter,
        devices: HashMap<OwnedObjectPath, Device>,
    },
}

impl Bt {
    pub fn adapter(&self) -> Option<&Adapter> {
        match self {
            Bt::Ready { adapter, .. } => Some(adapter),
            _ => None,
        }
    }

    fn all(&self) -> impl Iterator<Item = &Device> {
        match self {
            Bt::Ready { devices, .. } => Some(devices.values()),
            _ => None,
        }
        .into_iter()
        .flatten()
    }

    pub fn device(&self, path: &ObjectPath<'_>) -> Option<&Device> {
        self.all().find(|d| d.path.as_str() == path.as_str())
    }

    pub fn find(&self, address: &str) -> Option<&Device> {
        self.all().find(|d| d.address.eq_ignore_ascii_case(address))
    }

    pub fn paired(&self) -> Vec<&Device> {
        let mut v: Vec<_> = self.all().filter(|d| d.is_paired()).collect();
        v.sort_by_cached_key(|d| (!d.connected, d.alias.to_lowercase()));
        v
    }

    pub fn discovered(&self) -> Vec<&Device> {
        let mut v: Vec<_> = self
            .all()
            .filter(|d| !d.is_paired() && d.name.is_some())
            .collect();
        v.sort_by_cached_key(|d| (std::cmp::Reverse(d.rssi), d.alias.to_lowercase()));
        v
    }

    pub fn connected(&self) -> Vec<&Device> {
        self.all().filter(|d| d.connected).collect()
    }
}

pub enum Event {
    Snapshot(Objects),
    Added(OwnedObjectPath, HashMap<String, Props>),
    Removed(OwnedObjectPath, Vec<String>),
    Changed {
        path: OwnedObjectPath,
        iface: String,
        changed: Props,
        invalidated: Vec<String>,
    },
    Down,
    Agent(bool),
}

#[derive(Default)]
pub struct Model {
    objects: Objects,
    up: bool,
    agent: bool,
}

impl Model {
    pub fn apply(&mut self, e: Event) {
        match e {
            Event::Snapshot(objects) => {
                self.objects = objects;
                self.up = true;
            }
            Event::Added(path, ifaces) => self.objects.entry(path).or_default().extend(ifaces),
            Event::Removed(path, ifaces) => {
                if let Some(have) = self.objects.get_mut(&path) {
                    for i in &ifaces {
                        have.remove(i);
                    }
                    if have.is_empty() {
                        self.objects.remove(&path);
                    }
                }
            }
            Event::Changed {
                path,
                iface,
                changed,
                invalidated,
            } => {
                let Some(props) = self
                    .objects
                    .get_mut(&path)
                    .and_then(|ifaces| ifaces.get_mut(&iface))
                else {
                    return;
                };
                props.extend(changed);
                for k in &invalidated {
                    props.remove(k);
                }
            }
            Event::Down => {
                self.objects.clear();
                self.up = false;
            }
            Event::Agent(ok) => self.agent = ok,
        }
    }

    pub fn agent_ok(&self) -> bool {
        self.agent
    }

    pub fn bt(&self) -> Bt {
        if !self.up {
            return Bt::Down;
        }
        let Some((path, props)) = self
            .objects
            .iter()
            .filter_map(|(p, i)| i.get(ADAPTER).map(|props| (p, props)))
            .min_by_key(|(p, _)| p.as_str())
        else {
            return Bt::NoAdapter;
        };
        let powered = flag(props, "Powered");
        let power = string(props, "PowerState")
            .and_then(|s| PowerState::parse(&s))
            .unwrap_or(if powered {
                PowerState::On
            } else {
                PowerState::Off
            });
        let adapter = Adapter {
            path: path.clone(),
            alias: string(props, "Alias").unwrap_or_default(),
            powered,
            power,
            discovering: flag(props, "Discovering"),
        };
        let prefix = format!("{}/", path.as_str());
        let devices = self
            .objects
            .iter()
            .filter(|(p, _)| p.as_str().starts_with(&prefix))
            .filter_map(|(p, ifaces)| {
                let props = ifaces.get(DEVICE)?;
                let name = string(props, "Name").filter(|n| !n.is_empty());
                let address = string(props, "Address").unwrap_or_default();
                let alias = string(props, "Alias")
                    .or_else(|| name.clone())
                    .unwrap_or_else(|| address.clone());
                let device = Device {
                    path: p.clone(),
                    alias,
                    name,
                    icon: string(props, "Icon"),
                    paired: flag(props, "Paired"),
                    bonded: flag(props, "Bonded"),
                    trusted: flag(props, "Trusted"),
                    connected: flag(props, "Connected"),
                    rssi: props.get("RSSI").and_then(|v| v.downcast_ref::<i16>().ok()),
                    battery: ifaces
                        .get(BATTERY)
                        .and_then(|b| b.get("Percentage"))
                        .and_then(|v| v.downcast_ref::<u8>().ok()),
                    address,
                };
                Some((p.clone(), device))
            })
            .collect();
        Bt::Ready { adapter, devices }
    }
}

fn flag(p: &Props, key: &str) -> bool {
    p.get(key)
        .and_then(|v| v.downcast_ref::<bool>().ok())
        .unwrap_or(false)
}

fn string(p: &Props, key: &str) -> Option<String> {
    p.get(key)
        .and_then(|v| v.downcast_ref::<&str>().ok())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::Value;

    fn path(s: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(s).unwrap()
    }

    fn props(items: &[(&str, Value<'_>)]) -> Props {
        items
            .iter()
            .map(|(k, v)| {
                (
                    (*k).to_owned(),
                    v.try_clone().unwrap().try_to_owned().unwrap(),
                )
            })
            .collect()
    }

    fn adapter_ifaces(powered: bool) -> HashMap<String, Props> {
        HashMap::from([(
            ADAPTER.to_owned(),
            props(&[
                ("Alias", "laptop".into()),
                ("Powered", powered.into()),
                ("PowerState", if powered { "on" } else { "off" }.into()),
                ("Discovering", false.into()),
            ]),
        )])
    }

    fn device_ifaces(
        addr: &str,
        alias: &str,
        name: Option<&str>,
        paired: bool,
        connected: bool,
        rssi: Option<i16>,
    ) -> HashMap<String, Props> {
        let mut p = props(&[
            ("Address", addr.into()),
            ("Alias", alias.into()),
            ("Paired", paired.into()),
            ("Connected", connected.into()),
        ]);
        if let Some(n) = name {
            p.extend(props(&[("Name", n.into())]));
        }
        if let Some(r) = rssi {
            p.extend(props(&[("RSSI", r.into())]));
        }
        HashMap::from([(DEVICE.to_owned(), p)])
    }

    fn model(items: Vec<(&str, HashMap<String, Props>)>) -> Model {
        let mut m = Model::default();
        m.apply(Event::Snapshot(
            items.into_iter().map(|(p, i)| (path(p), i)).collect(),
        ));
        m
    }

    const HCI0: &str = "/org/bluez/hci0";
    const DEV1: &str = "/org/bluez/hci0/dev_AA";
    const DEV2: &str = "/org/bluez/hci0/dev_BB";

    fn devices(m: &Model) -> HashMap<OwnedObjectPath, Device> {
        match m.bt() {
            Bt::Ready { devices, .. } => devices,
            other => panic!("not ready: {other:?}"),
        }
    }

    #[test]
    fn default_is_down() {
        assert_eq!(Model::default().bt(), Bt::Down);
    }

    #[test]
    fn snapshot_without_adapter_is_no_adapter() {
        assert_eq!(model(vec![]).bt(), Bt::NoAdapter);
    }

    #[test]
    fn snapshot_parses_adapter_and_devices() {
        let m = model(vec![
            (HCI0, adapter_ifaces(true)),
            (
                DEV1,
                device_ifaces("AA:AA", "Buds", Some("Buds Pro"), true, true, Some(-50)),
            ),
            (
                DEV2,
                device_ifaces("BB:BB", "Mouse", None, false, false, None),
            ),
        ]);
        let Bt::Ready { adapter, devices } = m.bt() else {
            panic!("not ready")
        };
        assert_eq!(adapter.path.as_str(), HCI0);
        assert_eq!(adapter.alias, "laptop");
        assert!(adapter.powered && !adapter.discovering);
        assert_eq!(adapter.power, PowerState::On);
        assert_eq!(devices.len(), 2);
        let buds = &devices[&path(DEV1)];
        assert_eq!(buds.address, "AA:AA");
        assert_eq!(buds.alias, "Buds");
        assert_eq!(buds.name.as_deref(), Some("Buds Pro"));
        assert!(buds.paired && buds.connected && !buds.trusted);
        assert_eq!(buds.rssi, Some(-50));
        assert_eq!(buds.battery, None);
        assert_eq!(devices[&path(DEV2)].name, None);
    }

    #[test]
    fn first_adapter_by_path() {
        let mut m = Model::default();
        m.apply(Event::Snapshot(Objects::new()));
        m.apply(Event::Added(path("/org/bluez/hci1"), adapter_ifaces(true)));
        m.apply(Event::Added(
            path("/org/bluez/hci1/dev_CC"),
            device_ifaces("CC:CC", "Other", Some("Other"), true, false, None),
        ));
        m.apply(Event::Added(path(HCI0), adapter_ifaces(true)));
        m.apply(Event::Added(
            path(DEV1),
            device_ifaces("AA:AA", "Buds", Some("Buds"), true, false, None),
        ));
        let bt = m.bt();
        assert_eq!(bt.adapter().unwrap().path.as_str(), HCI0);
        assert_eq!(
            devices(&m).keys().map(|k| k.as_str()).collect::<Vec<_>>(),
            [DEV1]
        );

        m.apply(Event::Removed(path(HCI0), vec![ADAPTER.into()]));
        assert_eq!(m.bt().adapter().unwrap().path.as_str(), "/org/bluez/hci1");
        assert_eq!(
            devices(&m).keys().map(|k| k.as_str()).collect::<Vec<_>>(),
            ["/org/bluez/hci1/dev_CC"]
        );
    }

    #[test]
    fn changed_updates_and_invalidates() {
        let mut m = model(vec![
            (HCI0, adapter_ifaces(true)),
            (
                DEV1,
                device_ifaces("AA:AA", "Buds", Some("Buds"), true, false, Some(-60)),
            ),
        ]);
        m.apply(Event::Changed {
            path: path(DEV1),
            iface: DEVICE.into(),
            changed: props(&[("Connected", true.into())]),
            invalidated: vec![],
        });
        assert!(devices(&m)[&path(DEV1)].connected);
        m.apply(Event::Changed {
            path: path(DEV1),
            iface: DEVICE.into(),
            changed: Props::new(),
            invalidated: vec!["RSSI".into()],
        });
        assert_eq!(devices(&m)[&path(DEV1)].rssi, None);
    }

    #[test]
    fn changed_for_unknown_path_ignored() {
        let mut m = model(vec![(HCI0, adapter_ifaces(true))]);
        m.apply(Event::Changed {
            path: path(DEV1),
            iface: DEVICE.into(),
            changed: props(&[("Connected", true.into())]),
            invalidated: vec![],
        });
        m.apply(Event::Changed {
            path: path(HCI0),
            iface: DEVICE.into(),
            changed: props(&[("Connected", true.into())]),
            invalidated: vec![],
        });
        m.apply(Event::Removed(path(DEV1), vec![DEVICE.into()]));
        assert!(devices(&m).is_empty());
        assert_eq!(m.objects.len(), 1);
        assert_eq!(m.objects[&path(HCI0)].len(), 1);
    }

    #[test]
    fn battery_merged_and_removed() {
        let mut m = model(vec![
            (HCI0, adapter_ifaces(true)),
            (
                DEV1,
                device_ifaces("AA:AA", "Buds", Some("Buds"), true, true, None),
            ),
        ]);
        m.apply(Event::Added(
            path(DEV1),
            HashMap::from([(BATTERY.to_owned(), props(&[("Percentage", 80u8.into())]))]),
        ));
        assert_eq!(devices(&m)[&path(DEV1)].battery, Some(80));
        m.apply(Event::Removed(path(DEV1), vec![BATTERY.into()]));
        assert_eq!(devices(&m)[&path(DEV1)].battery, None);
    }

    #[test]
    fn removed_device_disappears() {
        let mut m = model(vec![
            (HCI0, adapter_ifaces(true)),
            (
                DEV1,
                device_ifaces("AA:AA", "Buds", Some("Buds"), true, false, None),
            ),
        ]);
        m.apply(Event::Removed(path(DEV1), vec![DEVICE.into()]));
        assert!(devices(&m).is_empty());
    }

    #[test]
    fn bonded_counts_as_paired() {
        let mut ifaces = device_ifaces("AA:AA", "Buds", Some("Buds"), false, false, None);
        ifaces
            .get_mut(DEVICE)
            .unwrap()
            .extend(props(&[("Bonded", true.into())]));
        let m = model(vec![(HCI0, adapter_ifaces(true)), (DEV1, ifaces)]);
        let bt = m.bt();
        assert_eq!(bt.paired().len(), 1);
        assert!(bt.discovered().is_empty());
    }

    #[test]
    fn paired_sorted_connected_then_alias() {
        let m = model(vec![
            (HCI0, adapter_ifaces(true)),
            (
                "/org/bluez/hci0/dev_01",
                device_ifaces("01", "A", None, true, false, None),
            ),
            (
                "/org/bluez/hci0/dev_02",
                device_ifaces("02", "b", None, true, true, None),
            ),
            (
                "/org/bluez/hci0/dev_03",
                device_ifaces("03", "c", None, true, false, None),
            ),
        ]);
        let bt = m.bt();
        let aliases: Vec<_> = bt.paired().iter().map(|d| d.alias.clone()).collect();
        assert_eq!(aliases, ["b", "A", "c"]);
    }

    #[test]
    fn discovered_hides_nameless_and_sorts_by_rssi() {
        let m = model(vec![
            (HCI0, adapter_ifaces(true)),
            (
                "/org/bluez/hci0/dev_01",
                device_ifaces("01", "weak", Some("weak"), false, false, Some(-70)),
            ),
            (
                "/org/bluez/hci0/dev_02",
                device_ifaces("02", "none", Some("none"), false, false, None),
            ),
            (
                "/org/bluez/hci0/dev_03",
                device_ifaces("03", "strong", Some("strong"), false, false, Some(-40)),
            ),
            (
                "/org/bluez/hci0/dev_04",
                device_ifaces("04", "04", None, false, false, Some(-10)),
            ),
        ]);
        let bt = m.bt();
        let aliases: Vec<_> = bt.discovered().iter().map(|d| d.alias.clone()).collect();
        assert_eq!(aliases, ["strong", "weak", "none"]);
    }

    #[test]
    fn down_then_snapshot_is_ready() {
        let mut m = model(vec![(HCI0, adapter_ifaces(true))]);
        m.apply(Event::Down);
        assert_eq!(m.bt(), Bt::Down);
        m.apply(Event::Snapshot(
            [(path(HCI0), adapter_ifaces(true))].into_iter().collect(),
        ));
        assert!(matches!(m.bt(), Bt::Ready { .. }));
    }

    #[test]
    fn power_state_parse() {
        for (s, p) in [
            ("on", PowerState::On),
            ("off", PowerState::Off),
            ("off-enabling", PowerState::OffEnabling),
            ("on-disabling", PowerState::OnDisabling),
            ("off-blocked", PowerState::OffBlocked),
        ] {
            assert_eq!(PowerState::parse(s), Some(p));
        }
        assert_eq!(PowerState::parse("bogus"), None);

        let ifaces = HashMap::from([(ADAPTER.to_owned(), props(&[("Powered", true.into())]))]);
        let m = model(vec![(HCI0, ifaces)]);
        assert_eq!(m.bt().adapter().unwrap().power, PowerState::On);
    }

    #[test]
    fn agent_flag() {
        let mut m = Model::default();
        assert!(!m.agent_ok());
        m.apply(Event::Agent(true));
        assert!(m.agent_ok());
    }

    #[test]
    fn find_is_case_insensitive() {
        let m = model(vec![
            (HCI0, adapter_ifaces(true)),
            (
                DEV1,
                device_ifaces("aa:bb", "Buds", None, true, false, None),
            ),
        ]);
        let bt = m.bt();
        assert!(bt.find("AA:BB").is_some());
        assert!(bt.device(&ObjectPath::try_from(DEV1).unwrap()).is_some());
    }
}
