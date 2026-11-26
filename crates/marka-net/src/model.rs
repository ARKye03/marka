use std::collections::HashMap;

use serde::Serialize;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    #[default]
    Open,
    Psk,
    Sae,
    Owe,
    Enterprise,
    Wep,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnState {
    #[default]
    Idle,
    Connecting,
    Connected,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Network {
    #[serde(skip)]
    pub ssid: Vec<u8>,
    pub name: String,
    pub strength: u8,
    pub security: Security,
    pub saved: Option<String>,
    pub ap: String,
    pub state: ConnState,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Wifi {
    pub enabled: bool,
    pub hw_enabled: bool,
    pub last_scan: i64,
    pub networks: Vec<Network>,
    pub pending: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Wired {
    pub iface: String,
    pub connected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VpnState {
    Connecting,
    Connected,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Vpn {
    pub name: String,
    pub state: VpnState,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Snapshot {
    pub nm: bool,
    pub wifi: Option<Wifi>,
    pub wired: Option<Wired>,
    pub vpns: Vec<Vpn>,
    pub airplane: Option<bool>,
}

impl Snapshot {
    pub fn connected(&self) -> Option<&Network> {
        self.wifi
            .as_ref()?
            .networks
            .iter()
            .find(|n| n.state == ConnState::Connected)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ap {
    pub path: String,
    pub ssid: Vec<u8>,
    pub strength: u8,
    pub flags: u32,
    pub wpa: u32,
    pub rsn: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub path: String,
    pub ssid: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadioKind {
    Wlan,
    Bluetooth,
    Wwan,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RadioState {
    pub kind: RadioKind,
    pub blocked: bool,
}

pub fn security(flags: u32, wpa: u32, rsn: u32) -> Security {
    let sec = wpa | rsn;
    if sec & 0x200 != 0 {
        Security::Enterprise
    } else if sec & 0x400 != 0 {
        Security::Sae
    } else if sec & 0x100 != 0 {
        Security::Psk
    } else if sec & 0x800 != 0 {
        Security::Owe
    } else if flags & 0x1 != 0 && sec == 0 {
        Security::Wep
    } else {
        Security::Open
    }
}

pub fn networks(
    aps: &[Ap],
    active: Option<&[u8]>,
    pending: Option<&[u8]>,
    saved: &[Saved],
) -> Vec<Network> {
    let mut best: HashMap<&[u8], &Ap> = HashMap::new();
    for ap in aps.iter().filter(|a| !a.ssid.is_empty()) {
        let slot = best.entry(ap.ssid.as_slice()).or_insert(ap);
        if ap.strength > slot.strength {
            *slot = ap;
        }
    }
    let mut rows: Vec<Network> = best
        .into_values()
        .map(|ap| Network {
            ssid: ap.ssid.clone(),
            name: display_name(&ap.ssid),
            strength: ap.strength,
            security: security(ap.flags, ap.wpa, ap.rsn),
            saved: saved
                .iter()
                .find(|s| s.ssid == ap.ssid)
                .map(|s| s.path.clone()),
            ap: ap.path.clone(),
            state: if active == Some(ap.ssid.as_slice()) {
                ConnState::Connected
            } else if pending == Some(ap.ssid.as_slice()) {
                ConnState::Connecting
            } else {
                ConnState::Idle
            },
        })
        .collect();
    rows.sort_by_cached_key(|n| {
        (
            n.state == ConnState::Idle,
            std::cmp::Reverse(n.strength),
            n.name.to_lowercase(),
        )
    });
    rows
}

pub fn bucket(strength: u8) -> u8 {
    match strength {
        0..=24 => 1,
        25..=49 => 2,
        50..=74 => 3,
        _ => 4,
    }
}

pub fn airplane(radios: &[RadioState]) -> bool {
    let mut relevant = radios
        .iter()
        .filter(|r| r.kind != RadioKind::Other)
        .peekable();
    relevant.peek().is_some() && relevant.all(|r| r.blocked)
}

/// SSIDs are arbitrary bytes from the air; control characters must not reach a terminal.
pub fn display_name(ssid: &[u8]) -> String {
    String::from_utf8_lossy(ssid)
        .chars()
        .map(|c| if c.is_control() { '·' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ap(path: &str, ssid: &[u8], strength: u8, flags: u32, wpa: u32, rsn: u32) -> Ap {
        Ap {
            path: path.into(),
            ssid: ssid.to_vec(),
            strength,
            flags,
            wpa,
            rsn,
        }
    }

    fn names(rows: &[Network]) -> Vec<&str> {
        rows.iter().map(|n| n.name.as_str()).collect()
    }

    fn sample() -> Vec<Ap> {
        vec![
            ap("/ap/1", b"b", 90, 0, 0, 0),
            ap("/ap/2", b"A", 50, 0, 0, 0),
            ap("/ap/3", b"c", 50, 0, 0, 0),
            ap("/ap/4", b"Home", 10, 0, 0, 0),
        ]
    }

    #[test]
    fn security_from_flags() {
        assert_eq!(security(0, 0, 0x200), Security::Enterprise);
        assert_eq!(security(0, 0, 0x400), Security::Sae);
        assert_eq!(security(0, 0, 0x500), Security::Sae);
        assert_eq!(security(0, 0x100, 0), Security::Psk);
        assert_eq!(security(0, 0, 0x800), Security::Owe);
        assert_eq!(security(1, 0, 0), Security::Wep);
        assert_eq!(security(1, 0, 0x100), Security::Psk);
        assert_eq!(security(0, 0, 0), Security::Open);
    }

    #[test]
    fn dedupes_by_ssid_strongest_wins() {
        let aps = [
            ap("/ap/1", b"Home", 40, 0, 0, 0),
            ap("/ap/2", b"Home", 80, 0, 0, 0),
            ap("/ap/3", b"Cafe", 60, 0, 0, 0),
        ];
        let rows = networks(&aps, None, None, &[]);
        assert_eq!(rows.len(), 2);
        let home = rows.iter().find(|n| n.name == "Home").unwrap();
        assert_eq!(home.strength, 80);
        assert_eq!(home.ap, "/ap/2");
    }

    #[test]
    fn drops_empty_ssid() {
        assert!(networks(&[ap("/ap/1", b"", 90, 0, 0, 0)], None, None, &[]).is_empty());
    }

    #[test]
    fn sorts_active_then_strength_then_name() {
        let rows = networks(&sample(), Some(b"Home"), None, &[]);
        assert_eq!(names(&rows), ["Home", "b", "A", "c"]);
    }

    #[test]
    fn connected_only_from_active_ap() {
        let rows = networks(&sample(), None, None, &[]);
        assert!(rows.iter().all(|n| n.state != ConnState::Connected));

        let mut aps = sample();
        aps.push(ap("/ap/5", b"Cafe", 20, 0, 0, 0));
        let rows = networks(&aps, None, Some(b"Cafe"), &[]);
        assert_eq!(rows[0].name, "Cafe");
        assert_eq!(rows[0].state, ConnState::Connecting);
    }

    #[test]
    fn saved_maps_by_ssid() {
        let aps = [
            ap("/ap/1", b"Home", 40, 0, 0, 0),
            ap("/ap/2", b"Cafe", 60, 0, 0, 0),
        ];
        let saved = [
            Saved {
                path: "/s/1".into(),
                ssid: b"Home".to_vec(),
            },
            Saved {
                path: "/s/2".into(),
                ssid: b"Home".to_vec(),
            },
        ];
        let rows = networks(&aps, None, None, &saved);
        let get = |n: &str| rows.iter().find(|r| r.name == n).unwrap();
        assert_eq!(get("Home").saved.as_deref(), Some("/s/1"));
        assert_eq!(get("Cafe").saved, None);
    }

    #[test]
    fn buckets() {
        let got: Vec<u8> = [0, 24, 25, 49, 50, 74, 75, 100].map(bucket).to_vec();
        assert_eq!(got, [1, 1, 2, 2, 3, 3, 4, 4]);
    }

    #[test]
    fn airplane_derivation() {
        let r = |kind, blocked| RadioState { kind, blocked };
        use RadioKind::*;
        assert!(!airplane(&[]));
        assert!(airplane(&[r(Wlan, true)]));
        assert!(!airplane(&[r(Wlan, true), r(Bluetooth, false)]));
        assert!(airplane(&[r(Wlan, true), r(Wwan, true), r(Other, false)]));
        assert!(!airplane(&[r(Other, true)]));
    }

    #[test]
    fn display_name_sanitizes() {
        assert_eq!(display_name(b"Caf\xc3\xa9"), "Café");
        assert_eq!(display_name(b"\xff"), "\u{FFFD}");
        assert_eq!(display_name(b"a\x1b[31m"), "a·[31m");
    }

    #[test]
    fn snapshot_json_hides_ssid_bytes() {
        let n = Network {
            ssid: b"Home".to_vec(),
            name: "Home".into(),
            security: Security::Psk,
            state: ConnState::Connected,
            ..Default::default()
        };
        let v = serde_json::to_value(&n).unwrap();
        assert_eq!(v["name"], "Home");
        assert_eq!(v["security"], "psk");
        assert_eq!(v["state"], "connected");
        assert!(v.get("ssid").is_none());
    }
}
