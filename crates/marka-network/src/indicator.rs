use gpui::{Context, IntoElement, Render, SharedString, Subscription, Window, div, prelude::*, px};
use marka_i18n::{Msg, tr};
use marka_net::{Snapshot, VpnState};
use marka_ui::{
    theme::ActiveTheme,
    widgets::{icon, pill},
};

use crate::state::signal_icon;

const TOOLTIP_MAX_W: f32 = 240.;
const DOT: f32 = 6.;

/// Returns the icon path and whether it is drawn muted.
pub fn indicator_icon(s: &Snapshot) -> (&'static str, bool) {
    if s.airplane == Some(true) {
        ("icons/airplane.svg", false)
    } else if s.wired.as_ref().is_some_and(|w| w.connected) {
        ("icons/ethernet.svg", false)
    } else if let Some(n) = s.connected() {
        (signal_icon(n.strength), false)
    } else if s.wifi.as_ref().is_some_and(|w| w.enabled) {
        ("icons/wifi-4.svg", true)
    } else {
        ("icons/wifi-off.svg", true)
    }
}

pub fn indicator_tip(s: &Snapshot) -> String {
    if let Some(n) = s.connected() {
        n.name.clone()
    } else if let Some(w) = s.wired.as_ref().filter(|w| w.connected) {
        w.iface.clone()
    } else {
        tr(Msg::NetworkDisconnected).into()
    }
}

struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        div()
            .max_w(px(TOOLTIP_MAX_W))
            .px(px(t.shape.padding))
            .py(px(t.shape.padding / 2.))
            .rounded(px(t.shape.inner_radius().max(4.)))
            .border(px(t.shape.border_width))
            .border_color(t.palette.border)
            .bg(t.palette.surface)
            .text_color(t.palette.foreground)
            .text_sm()
            .when_some(t.font.clone(), |d, f| d.font_family(f))
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .child(self.0.clone())
    }
}

pub struct Indicator {
    _sub: Subscription,
}

impl Indicator {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            _sub: cx.observe(&crate::state(cx), |_, _, cx| cx.notify()),
        }
    }
}

impl Render for Indicator {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let s = crate::state(cx).read(cx).snapshot.clone();
        let (path, muted) = indicator_icon(&s);
        let color = if muted {
            t.palette.muted_foreground
        } else {
            t.palette.foreground
        };
        let vpn = s.vpns.iter().any(|v| v.state == VpnState::Connected);
        let tip = SharedString::from(indicator_tip(&s));
        pill(&t)
            .id("network-indicator")
            .relative()
            .justify_center()
            .hover(|d| d.bg(t.palette.foreground.opacity(0.12)))
            .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone())).into())
            .child(icon(path, color))
            .when(vpn, |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom(px(2.))
                        .right(px(2.))
                        .size(px(DOT))
                        .rounded_full()
                        .bg(t.palette.primary),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use marka_net::{ConnState, Network, Wifi, Wired};

    use super::*;

    fn wifi(enabled: bool, connected: Option<u8>) -> Wifi {
        let networks = connected
            .map(|strength| Network {
                name: "Home".into(),
                strength,
                state: ConnState::Connected,
                ..Default::default()
            })
            .into_iter()
            .collect();
        Wifi {
            enabled,
            hw_enabled: true,
            networks,
            ..Default::default()
        }
    }

    fn wired(connected: bool) -> Option<Wired> {
        Some(Wired {
            iface: "enp3s0".into(),
            connected,
        })
    }

    fn snap(wifi: Option<Wifi>, wired: Option<Wired>, airplane: Option<bool>) -> Snapshot {
        Snapshot {
            nm: true,
            wifi,
            wired,
            airplane,
            ..Default::default()
        }
    }

    #[test]
    fn icon_priority() {
        let both = snap(Some(wifi(true, Some(80))), wired(true), None);
        assert_eq!(indicator_icon(&both), ("icons/ethernet.svg", false));

        let plane = snap(Some(wifi(true, Some(80))), wired(true), Some(true));
        assert_eq!(indicator_icon(&plane), ("icons/airplane.svg", false));

        let wifi_only = snap(Some(wifi(true, Some(30))), wired(false), Some(false));
        assert_eq!(indicator_icon(&wifi_only), ("icons/wifi-2.svg", false));

        let idle = snap(Some(wifi(true, None)), None, None);
        assert_eq!(indicator_icon(&idle), ("icons/wifi-4.svg", true));

        let off = snap(Some(wifi(false, None)), None, None);
        assert_eq!(indicator_icon(&off), ("icons/wifi-off.svg", true));
        assert_eq!(
            indicator_icon(&snap(None, None, None)),
            ("icons/wifi-off.svg", true)
        );
        assert_eq!(
            indicator_icon(&Snapshot::default()),
            ("icons/wifi-off.svg", true)
        );
    }

    #[test]
    fn tip_text() {
        let both = snap(Some(wifi(true, Some(80))), wired(true), None);
        assert_eq!(indicator_tip(&both), "Home");
        let wired_only = snap(Some(wifi(true, None)), wired(true), None);
        assert_eq!(indicator_tip(&wired_only), "enp3s0");
        let down = snap(Some(wifi(true, None)), wired(false), None);
        assert_eq!(indicator_tip(&down), "Disconnected");
        assert_eq!(indicator_tip(&Snapshot::default()), "Disconnected");
    }
}
