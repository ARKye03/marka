use std::collections::HashMap;

use marka_bluez::{Bt, Device, Model, PowerState, Prompt, PromptReply, is_blocked};
use marka_i18n::{Msg, tr, trf};
use zbus::zvariant::OwnedObjectPath;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    Connect,
    Disconnect,
    Pair,
    Trust,
    Forget,
}

impl Op {
    pub fn failure_text(self) -> &'static str {
        match self {
            Op::Connect => tr(Msg::BluetoothFailConnect),
            Op::Disconnect => tr(Msg::BluetoothFailDisconnect),
            Op::Pair => tr(Msg::BluetoothFailPair),
            Op::Trust => tr(Msg::BluetoothFailTrust),
            Op::Forget => tr(Msg::BluetoothFailForget),
        }
    }
}

#[derive(Default)]
pub struct BtState {
    pub model: Model,
    pub rfkill: Option<bool>,
    pub power_busy: bool,
    pub busy: HashMap<OwnedObjectPath, Op>,
    pub errors: HashMap<OwnedObjectPath, Op>,
    pub prompt: Option<Prompt>,
}

impl BtState {
    pub fn bt(&self) -> Bt {
        self.model.bt()
    }

    pub fn blocked(&self) -> bool {
        let power = self.bt().adapter().map_or(PowerState::Off, |a| a.power);
        is_blocked(self.rfkill, power)
    }

    /// Answers the open prompt. `true` when BlueZ must be told to stop pairing too:
    /// a cancelled prompt without a reply channel leaves the pairing running.
    pub fn answer_prompt(&mut self, reply: PromptReply) -> bool {
        let Some(prompt) = self.prompt.take() else {
            return false;
        };
        let cancel_pairing = reply == PromptReply::Cancel && !prompt.kind.needs_reply();
        prompt.answer(reply);
        cancel_pairing
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileView {
    pub status: String,
    pub active: bool,
    pub disabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageState {
    Down,
    NoAdapter,
    Blocked,
    Off,
    On,
}

pub fn page_state(s: &BtState) -> PageState {
    match s.bt() {
        Bt::Down => PageState::Down,
        Bt::NoAdapter => PageState::NoAdapter,
        Bt::Ready { .. } if s.blocked() => PageState::Blocked,
        Bt::Ready { adapter, .. } if adapter.powered => PageState::On,
        Bt::Ready { .. } => PageState::Off,
    }
}

pub fn tile_view(s: &BtState) -> TileView {
    let view = |status: &str, active, disabled| TileView {
        status: status.into(),
        active,
        disabled,
    };
    let bt = s.bt();
    let Bt::Ready { adapter, .. } = &bt else {
        return view(tr(Msg::QuickmenuUnavailable), false, true);
    };
    if s.blocked() {
        return view(tr(Msg::BluetoothBlocked), false, true);
    }
    let transitioning = matches!(
        adapter.power,
        PowerState::OffEnabling | PowerState::OnDisabling
    );
    if s.power_busy || transitioning {
        return view("…", false, true);
    }
    if !adapter.powered {
        return view(tr(Msg::QuickmenuOff), false, false);
    }
    let connected = bt.connected();
    match connected.as_slice() {
        [] => view(tr(Msg::QuickmenuOn), true, false),
        [one] => view(&one.alias, true, false),
        many => view(
            &trf(Msg::BluetoothDevices, &[("n", &many.len())]),
            true,
            false,
        ),
    }
}

pub fn row_click(dev: &Device, busy: bool, agent_ok: bool) -> Option<Op> {
    if busy {
        return None;
    }
    match (dev.is_paired(), dev.connected) {
        (true, true) => Some(Op::Disconnect),
        (true, false) => Some(Op::Connect),
        (false, _) => agent_ok.then_some(Op::Pair),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use marka_bluez::{Event, PromptKind, Props};
    use smol::channel;
    use zbus::zvariant::{OwnedObjectPath, Value};

    use super::*;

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

    fn ready(powered: bool, power: &str, connected: &[&str]) -> BtState {
        let mut objects = HashMap::from([(
            path("/org/bluez/hci0"),
            HashMap::from([(
                "org.bluez.Adapter1".to_owned(),
                props(&[
                    ("Alias", "laptop".into()),
                    ("Powered", powered.into()),
                    ("PowerState", power.into()),
                    ("Discovering", false.into()),
                ]),
            )]),
        )]);
        for (i, alias) in connected.iter().enumerate() {
            objects.insert(
                path(&format!("/org/bluez/hci0/dev_{i}")),
                HashMap::from([(
                    "org.bluez.Device1".to_owned(),
                    props(&[
                        ("Address", format!("AA:BB:CC:DD:EE:0{i}").as_str().into()),
                        ("Alias", (*alias).into()),
                        ("Name", (*alias).into()),
                        ("Paired", true.into()),
                        ("Connected", true.into()),
                    ]),
                )]),
            );
        }
        let mut s = BtState::default();
        s.model.apply(Event::Snapshot(objects));
        s
    }

    fn view(status: &str, active: bool, disabled: bool) -> TileView {
        TileView {
            status: status.into(),
            active,
            disabled,
        }
    }

    #[test]
    fn tile_table() {
        let mut down = BtState::default();
        assert_eq!(tile_view(&down), view("Unavailable", false, true));
        down.model.apply(Event::Snapshot(HashMap::new()));
        assert_eq!(tile_view(&down), view("Unavailable", false, true));

        let mut blocked = ready(false, "off", &[]);
        blocked.rfkill = Some(true);
        assert_eq!(tile_view(&blocked), view("Blocked", false, true));
        assert_eq!(
            tile_view(&ready(false, "off-blocked", &[])),
            view("Blocked", false, true)
        );
        assert_eq!(
            tile_view(&ready(false, "off-enabling", &[])),
            view("…", false, true)
        );
        assert_eq!(
            tile_view(&ready(true, "on-disabling", &[])),
            view("…", false, true)
        );
        assert_eq!(
            tile_view(&ready(false, "off", &[])),
            view("Off", false, false)
        );
        assert_eq!(tile_view(&ready(true, "on", &[])), view("On", true, false));
        assert_eq!(
            tile_view(&ready(true, "on", &["WH-1000XM4"])),
            view("WH-1000XM4", true, false)
        );
        assert_eq!(
            tile_view(&ready(true, "on", &["a", "b"])),
            view("2 devices", true, false)
        );
    }

    #[test]
    fn tile_busy_shows_ellipsis() {
        let mut s = ready(true, "on", &[]);
        s.power_busy = true;
        assert_eq!(tile_view(&s), view("…", false, true));
    }

    #[test]
    fn page_state_precedence() {
        let s = BtState {
            rfkill: Some(true),
            ..Default::default()
        };
        assert_eq!(page_state(&s), PageState::Down);
        assert_eq!(page_state(&ready(false, "off", &[])), PageState::Off);
        assert_eq!(page_state(&ready(true, "on", &[])), PageState::On);
        let mut blocked = ready(false, "off", &[]);
        blocked.rfkill = Some(true);
        assert_eq!(page_state(&blocked), PageState::Blocked);
        let mut blocked_on = ready(true, "on", &[]);
        blocked_on.rfkill = Some(true);
        assert_eq!(page_state(&blocked_on), PageState::Blocked);
        let mut no_adapter = BtState::default();
        no_adapter.model.apply(Event::Snapshot(HashMap::new()));
        no_adapter.rfkill = Some(true);
        assert_eq!(page_state(&no_adapter), PageState::NoAdapter);
    }

    fn dev(paired: bool, connected: bool) -> Device {
        Device {
            path: path("/org/bluez/hci0/dev_AA"),
            address: "AA".into(),
            alias: "Buds".into(),
            name: Some("Buds".into()),
            icon: None,
            paired,
            bonded: false,
            trusted: false,
            connected,
            rssi: None,
            battery: None,
        }
    }

    #[test]
    fn row_click_table() {
        assert_eq!(
            row_click(&dev(true, true), false, true),
            Some(Op::Disconnect)
        );
        assert_eq!(row_click(&dev(true, false), false, true), Some(Op::Connect));
        assert_eq!(row_click(&dev(false, false), false, true), Some(Op::Pair));
        assert_eq!(row_click(&dev(false, false), false, false), None);
    }

    #[test]
    fn row_click_ignored_while_busy() {
        for d in [dev(true, true), dev(true, false), dev(false, false)] {
            assert_eq!(row_click(&d, true, true), None);
        }
    }

    #[test]
    fn failure_texts_spanish() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(Op::Connect.failure_text(), "No se pudo conectar");
            assert_eq!(Op::Pair.failure_text(), "Error al emparejar");
            let down = BtState::default();
            assert_eq!(tile_view(&down).status, "No disponible");
        });
    }

    #[test]
    fn failure_texts() {
        assert_eq!(Op::Connect.failure_text(), "Couldn't connect");
        assert_eq!(Op::Pair.failure_text(), "Pairing failed");
    }

    fn prompt(kind: PromptKind, reply: bool) -> (Prompt, Option<channel::Receiver<PromptReply>>) {
        let (tx, rx) = channel::bounded(1);
        let p = Prompt::new(path("/org/bluez/hci0/dev_AA"), kind, reply.then_some(tx));
        (p, reply.then_some(rx))
    }

    #[test]
    fn cancel_on_display_prompt_needs_cancel_pairing() {
        let (p, _) = prompt(PromptKind::DisplayPin { pin: "0000".into() }, false);
        let mut s = BtState {
            prompt: Some(p),
            ..Default::default()
        };
        assert!(s.answer_prompt(PromptReply::Cancel));
        assert!(s.prompt.is_none());
    }

    #[test]
    fn cancel_on_reply_prompt_goes_through_channel() {
        let mut s = BtState::default();
        let (p, rx) = prompt(PromptKind::Confirm { passkey: 1 }, true);
        s.prompt = Some(p);
        assert!(!s.answer_prompt(PromptReply::Cancel));
        assert_eq!(rx.unwrap().try_recv().unwrap(), PromptReply::Cancel);
        assert!(!s.answer_prompt(PromptReply::Cancel));
    }

    #[test]
    fn accept_does_not_cancel_pairing() {
        let mut s = BtState::default();
        let (p, rx) = prompt(PromptKind::Confirm { passkey: 1 }, true);
        s.prompt = Some(p);
        assert!(!s.answer_prompt(PromptReply::Accept));
        assert_eq!(rx.unwrap().try_recv().unwrap(), PromptReply::Accept);
    }
}
