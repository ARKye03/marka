use std::time::{Duration, Instant};

use marka_i18n::{Msg, tr};
use marka_net::{ConnState, NetError, Network, Secret, Security, Snapshot, bucket};

pub const SCAN_CAP: Duration = Duration::from_secs(15);

#[derive(Default)]
pub struct NetState {
    pub snapshot: Snapshot,
    pub error: Option<String>,
    pub busy: Option<Vec<u8>>,
    pub prompt: Option<Vec<u8>>,
    pub confirm_forget: Option<Vec<u8>>,
    pub scan: Option<ScanWait>,
}

pub struct ScanWait {
    pub since: Instant,
    pub last_scan: i64,
}

pub enum Action {
    Connect { ssid: Vec<u8>, psk: Option<Secret> },
    Disconnect,
    Forget(Vec<u8>),
    SetWifi(bool),
    SetAirplane(bool),
    Scan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionKind {
    Connect,
    Disconnect,
    Forget,
    SetWifi,
    SetAirplane,
    Scan,
}

impl Action {
    pub fn kind(&self) -> ActionKind {
        match self {
            Action::Connect { .. } => ActionKind::Connect,
            Action::Disconnect => ActionKind::Disconnect,
            Action::Forget(_) => ActionKind::Forget,
            Action::SetWifi(_) => ActionKind::SetWifi,
            Action::SetAirplane(_) => ActionKind::SetAirplane,
            Action::Scan => ActionKind::Scan,
        }
    }
}

impl NetState {
    fn last_scan(&self) -> i64 {
        self.snapshot.wifi.as_ref().map_or(0, |w| w.last_scan)
    }

    /// A connect closes its prompt: a wrong password or a missing one reopens it in `finish`.
    pub fn begin(&mut self, a: &Action) {
        self.error = None;
        match a {
            Action::Connect { ssid, .. } => {
                self.busy = Some(ssid.clone());
                self.prompt = None;
            }
            Action::Forget(_) => self.confirm_forget = None,
            Action::Scan => {
                self.scan = Some(ScanWait {
                    since: Instant::now(),
                    last_scan: self.last_scan(),
                });
            }
            _ => {}
        }
    }

    pub fn finish(&mut self, kind: ActionKind, r: Result<(), NetError>) {
        let busy = (kind == ActionKind::Connect)
            .then(|| self.busy.take())
            .flatten();
        if kind == ActionKind::Scan && r.is_err() {
            self.scan = None;
        }
        match r {
            Ok(()) => {
                if kind == ActionKind::Connect {
                    self.prompt = None;
                }
            }
            Err(e @ NetError::WrongPassword(_)) => {
                self.error = Some(e.to_string());
                self.prompt = busy;
            }
            Err(NetError::NeedsPassword(_)) => self.prompt = busy,
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    pub fn scanning(&self, now: Instant) -> bool {
        self.scan.as_ref().is_some_and(|w| {
            w.last_scan == self.last_scan() && now.saturating_duration_since(w.since) < SCAN_CAP
        })
    }
}

pub enum Click {
    Run(Action),
    Prompt(Vec<u8>),
    Error(String),
    Nothing,
}

pub fn click_action(net: &Network, busy: bool) -> Click {
    if busy || net.state == ConnState::Connecting {
        return Click::Nothing;
    }
    let connect = || Action::Connect {
        ssid: net.ssid.clone(),
        psk: None,
    };
    if net.state == ConnState::Connected {
        Click::Run(Action::Disconnect)
    } else if net.saved.is_some() {
        Click::Run(connect())
    } else {
        match net.security {
            Security::Open | Security::Owe => Click::Run(connect()),
            Security::Psk | Security::Sae => Click::Prompt(net.ssid.clone()),
            Security::Enterprise | Security::Wep => {
                Click::Error(NetError::Unsupported(net.name.clone()).to_string())
            }
        }
    }
}

pub struct TileView {
    pub status: String,
    pub active: bool,
    pub disabled: bool,
    pub icon: &'static str,
}

pub fn signal_icon(strength: u8) -> &'static str {
    match bucket(strength) {
        1 => "icons/wifi-1.svg",
        2 => "icons/wifi-2.svg",
        3 => "icons/wifi-3.svg",
        _ => "icons/wifi-4.svg",
    }
}

pub fn tile_view(s: &Snapshot, busy: bool) -> TileView {
    let view = |status: &str, active, icon| TileView {
        status: status.into(),
        active,
        disabled: false,
        icon,
    };
    let Some(wifi) = s.wifi.as_ref().filter(|_| s.nm) else {
        return TileView {
            disabled: true,
            ..view(tr(Msg::QuickmenuUnavailable), false, "icons/wifi-off.svg")
        };
    };
    let airplane = s.airplane == Some(true);
    let active = wifi.enabled && wifi.hw_enabled && !airplane;
    if airplane {
        view(tr(Msg::NetworkAirplaneMode), active, "icons/airplane.svg")
    } else if !wifi.enabled {
        view(tr(Msg::QuickmenuOff), active, "icons/wifi-off.svg")
    } else if busy || wifi.pending.is_some() {
        view(tr(Msg::NetworkConnecting), active, "icons/wifi.svg")
    } else if let Some(n) = s.connected() {
        view(&n.name, active, signal_icon(n.strength))
    } else {
        view(tr(Msg::QuickmenuOn), active, "icons/wifi.svg")
    }
}

#[cfg(test)]
mod tests {
    use marka_net::Wifi;

    use super::*;

    fn net(name: &str, security: Security, saved: bool, state: ConnState) -> Network {
        Network {
            ssid: name.as_bytes().to_vec(),
            name: name.into(),
            strength: 80,
            security,
            saved: saved.then(|| "/s/1".into()),
            state,
            ..Default::default()
        }
    }

    fn wifi(networks: Vec<Network>) -> Wifi {
        Wifi {
            enabled: true,
            hw_enabled: true,
            networks,
            ..Default::default()
        }
    }

    fn snap(wifi: Option<Wifi>) -> Snapshot {
        Snapshot {
            nm: true,
            wifi,
            ..Default::default()
        }
    }

    fn connect(ssid: &str) -> Action {
        Action::Connect {
            ssid: ssid.as_bytes().to_vec(),
            psk: None,
        }
    }

    #[test]
    fn tile_spanish() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(
                tile_view(&Snapshot::default(), false).status,
                "No disponible"
            );
            let airplane = Snapshot {
                airplane: Some(true),
                ..snap(Some(wifi(vec![])))
            };
            assert_eq!(tile_view(&airplane, false).status, "Modo avión");
        });
    }

    #[test]
    fn tile_table() {
        let view = |s: &Snapshot, busy| {
            let v = tile_view(s, busy);
            (v.status, v.active, v.disabled, v.icon)
        };
        let unavailable = ("Unavailable".to_owned(), false, true, "icons/wifi-off.svg");
        assert_eq!(view(&Snapshot::default(), false), unavailable);
        assert_eq!(view(&snap(None), false), unavailable);

        let airplane = Snapshot {
            airplane: Some(true),
            ..snap(Some(wifi(vec![])))
        };
        assert_eq!(
            view(&airplane, false),
            (
                "Airplane mode".to_owned(),
                false,
                false,
                "icons/airplane.svg"
            )
        );

        let off = snap(Some(Wifi {
            enabled: false,
            ..wifi(vec![])
        }));
        assert_eq!(
            view(&off, false),
            ("Off".to_owned(), false, false, "icons/wifi-off.svg")
        );

        let pending = snap(Some(Wifi {
            pending: Some("Cafe".into()),
            ..wifi(vec![])
        }));
        assert_eq!(view(&pending, false).0, "Connecting…");
        assert_eq!(view(&snap(Some(wifi(vec![]))), true).0, "Connecting…");

        let home = snap(Some(wifi(vec![net(
            "Home",
            Security::Psk,
            true,
            ConnState::Connected,
        )])));
        assert_eq!(
            view(&home, false),
            ("Home".to_owned(), true, false, "icons/wifi-4.svg")
        );

        let idle = snap(Some(wifi(vec![net(
            "Home",
            Security::Psk,
            true,
            ConnState::Idle,
        )])));
        assert_eq!(
            view(&idle, false),
            ("On".to_owned(), true, false, "icons/wifi.svg")
        );
    }

    #[test]
    fn click_table() {
        let idle = ConnState::Idle;
        let click = |n: Network| click_action(&n, false);

        assert!(matches!(
            click(net("Home", Security::Psk, true, ConnState::Connected)),
            Click::Run(Action::Disconnect)
        ));
        assert!(matches!(
            click(net("Home", Security::Psk, true, idle)),
            Click::Run(Action::Connect { ssid, psk: None }) if ssid == b"Home"
        ));
        assert!(matches!(
            click(net("Cafe", Security::Open, false, idle)),
            Click::Run(Action::Connect { psk: None, .. })
        ));
        assert!(matches!(
            click(net("Cafe", Security::Owe, false, idle)),
            Click::Run(Action::Connect { psk: None, .. })
        ));
        for sec in [Security::Psk, Security::Sae] {
            assert!(matches!(
                click(net("Cafe", sec, false, idle)),
                Click::Prompt(ssid) if ssid == b"Cafe"
            ));
        }
        for sec in [Security::Enterprise, Security::Wep] {
            assert!(matches!(
                click(net("Corp", sec, false, idle)),
                Click::Error(e) if e == "\"Corp\" uses unsupported security"
            ));
        }
        assert!(matches!(
            click(net("Home", Security::Psk, true, ConnState::Connecting)),
            Click::Nothing
        ));
    }

    #[test]
    fn clicks_ignored_while_busy() {
        use Security::*;
        for sec in [Open, Psk, Sae, Owe, Enterprise, Wep] {
            for saved in [false, true] {
                for state in [ConnState::Idle, ConnState::Connected] {
                    let n = net("x", sec, saved, state);
                    assert!(matches!(click_action(&n, true), Click::Nothing));
                }
            }
        }
    }

    #[test]
    fn wrong_password_opens_prompt() {
        let mut s = NetState::default();
        s.begin(&connect("Home"));
        assert_eq!(s.busy.as_deref(), Some(&b"Home"[..]));
        s.finish(
            ActionKind::Connect,
            Err(NetError::WrongPassword("Home".into())),
        );
        assert_eq!(s.prompt.as_deref(), Some(&b"Home"[..]));
        assert_eq!(s.error.as_deref(), Some("Wrong password for \"Home\""));
        assert_eq!(s.busy, None);
    }

    #[test]
    fn needs_password_opens_prompt_without_error() {
        let mut s = NetState::default();
        s.begin(&connect("Home"));
        s.finish(
            ActionKind::Connect,
            Err(NetError::NeedsPassword("Home".into())),
        );
        assert_eq!(s.prompt.as_deref(), Some(&b"Home"[..]));
        assert_eq!(s.error, None);
    }

    #[test]
    fn timeout_clears_busy() {
        let mut s = NetState::default();
        s.begin(&connect("Home"));
        s.finish(ActionKind::Connect, Err(NetError::Timeout));
        assert_eq!(s.busy, None);
        assert_eq!(s.error.as_deref(), Some("NetworkManager didn't answer"));
    }

    #[test]
    fn next_action_clears_error() {
        let mut s = NetState::default();
        s.finish(ActionKind::SetWifi, Err(NetError::Denied));
        assert_eq!(s.error.as_deref(), Some("Not allowed (polkit)"));
        s.begin(&Action::SetWifi(true));
        assert_eq!(s.error, None);
    }

    #[test]
    fn connect_ok_closes_prompt() {
        let mut s = NetState {
            prompt: Some(b"Home".to_vec()),
            ..Default::default()
        };
        s.begin(&connect("Home"));
        s.finish(ActionKind::Connect, Ok(()));
        assert_eq!(s.prompt, None);
        assert_eq!(s.busy, None);
        assert_eq!(s.error, None);
    }

    #[test]
    fn forget_clears_confirm() {
        let mut s = NetState {
            confirm_forget: Some(b"Home".to_vec()),
            ..Default::default()
        };
        s.begin(&Action::Forget(b"Home".to_vec()));
        assert_eq!(s.confirm_forget, None);
    }

    #[test]
    fn failed_scan_stops_waiting() {
        let mut s = NetState::default();
        s.begin(&Action::Scan);
        assert!(s.scan.is_some());
        s.finish(ActionKind::Scan, Err(NetError::NoWifi));
        assert!(s.scan.is_none());
    }

    #[test]
    fn scanning_until_last_scan_moves_or_cap() {
        let t0 = Instant::now();
        let mut s = NetState {
            snapshot: snap(Some(Wifi {
                last_scan: 7,
                ..wifi(vec![])
            })),
            scan: Some(ScanWait {
                since: t0,
                last_scan: 7,
            }),
            ..Default::default()
        };
        assert!(s.scanning(t0 + Duration::from_secs(1)));
        assert!(!s.scanning(t0 + SCAN_CAP));
        s.snapshot.wifi.as_mut().unwrap().last_scan = 8;
        assert!(!s.scanning(t0 + Duration::from_secs(1)));
        s.scan = None;
        s.snapshot.wifi.as_mut().unwrap().last_scan = 7;
        assert!(!s.scanning(t0));
    }
}
