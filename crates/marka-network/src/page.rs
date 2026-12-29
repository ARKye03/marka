use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity,
    FocusHandle, Focusable, IntoElement, KeyBinding, Render, Subscription, Transformation, Window,
    actions, div, prelude::*, px, turns,
};
use marka_i18n::{Msg, tr};
use marka_net::{ConnState, Network, Secret, Security, Snapshot};
use marka_ui::{
    input::TextInput,
    session::confirm_accepts,
    theme::{ActiveTheme, Theme},
    widgets::{icon, icon_button, icon_button_state, pill},
};

use crate::service::run;
use crate::state::{Action, Click, click_action, signal_icon};

actions!(network, [Submit]);

const CONTEXT: &str = "NetworkPrompt";
const ROW_H: f32 = 32.;
const LABEL_W: f32 = 48.;
const SPIN: Duration = Duration::from_millis(900);

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("enter", Submit, Some(CONTEXT))]);
}

#[derive(Debug, PartialEq)]
pub enum Body {
    Message(&'static str),
    WifiOff,
    Searching,
    Empty,
    List,
}

pub fn body_state(s: &Snapshot, scanning: bool) -> Body {
    if !s.nm {
        return Body::Message(tr(Msg::NetNoNm));
    }
    let Some(wifi) = &s.wifi else {
        return Body::Message(tr(Msg::NetNoWifi));
    };
    if s.airplane == Some(true) {
        Body::Message(tr(Msg::NetworkAirplaneOn))
    } else if !wifi.enabled {
        Body::WifiOff
    } else if !wifi.networks.is_empty() {
        Body::List
    } else if scanning {
        Body::Searching
    } else {
        Body::Empty
    }
}

pub fn row_status(n: &Network) -> &'static str {
    match n.state {
        ConnState::Connected => tr(Msg::NetworkConnected),
        ConnState::Connecting => tr(Msg::NetworkConnecting),
        ConnState::Idle if n.saved.is_some() => tr(Msg::NetworkSaved),
        ConnState::Idle => match n.security {
            Security::Enterprise | Security::Wep => tr(Msg::NetworkUnsupported),
            Security::Open | Security::Owe => tr(Msg::NetworkOpen),
            Security::Psk | Security::Sae => tr(Msg::NetworkSecured),
        },
    }
}

pub struct NetworkPage {
    input: Entity<TextInput>,
    parent_focus: FocusHandle,
    focused_for: Option<Vec<u8>>,
    _sub: Subscription,
}

impl NetworkPage {
    /// The state outlives the menu window, so a reopened page starts clean.
    pub fn new(parent_focus: FocusHandle, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(tr(Msg::NetworkPassword), cx);
            input.set_masked(true, cx);
            input
        });
        let state = crate::state(cx);
        state.update(cx, |s, _| {
            s.prompt = None;
            s.confirm_forget = None;
            s.error = None;
        });
        Self {
            input,
            parent_focus,
            focused_for: None,
            _sub: cx.observe(&state, |_, _, cx| cx.notify()),
        }
    }

    /// Closes the innermost open prompt or confirmation; `false` when none is open.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let state = crate::state(cx);
        let (prompt, confirm) = {
            let s = state.read(cx);
            (s.prompt.is_some(), s.confirm_forget.is_some())
        };
        if prompt {
            state.update(cx, |s, cx| {
                s.prompt = None;
                cx.notify();
            });
            self.input.update(cx, |i, cx| i.reset(window, cx));
            window.focus(&self.parent_focus, cx);
        } else if confirm {
            state.update(cx, |s, cx| {
                s.confirm_forget = None;
                cx.notify();
            });
        }
        prompt || confirm
    }

    fn set_error(&self, e: String, cx: &mut Context<Self>) {
        crate::state(cx).update(cx, |s, cx| {
            s.error = Some(e);
            cx.notify();
        });
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = crate::state(cx);
        let (ssid, busy) = {
            let s = state.read(cx);
            (s.prompt.clone(), s.busy.is_some())
        };
        let Some(ssid) = ssid.filter(|_| !busy) else {
            return;
        };
        match Secret::new(self.input.read(cx).content().to_owned()) {
            Err(e) => self.set_error(e.message(), cx),
            Ok(psk) => {
                self.input.update(cx, |i, cx| i.reset(window, cx));
                window.focus(&self.parent_focus, cx);
                run(
                    Action::Connect {
                        ssid,
                        psk: Some(psk),
                    },
                    cx,
                );
            }
        }
    }

    fn click(&mut self, n: &Network, window: &mut Window, cx: &mut Context<Self>) {
        let state = crate::state(cx);
        let busy = state.read(cx).busy.is_some();
        match click_action(n, busy) {
            Click::Run(a) => run(a, cx),
            Click::Prompt(ssid) => {
                self.input.update(cx, |i, cx| i.reset(window, cx));
                state.update(cx, |s, cx| {
                    s.prompt = Some(ssid);
                    s.error = None;
                    cx.notify();
                });
            }
            Click::Error(e) => self.set_error(e, cx),
            Click::Nothing => {}
        }
    }

    fn row(
        &self,
        i: usize,
        n: &Network,
        t: &Theme,
        confirming: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = t.palette;
        let secured = !matches!(n.security, Security::Open | Security::Owe);
        let status_color = if n.state == ConnState::Connected {
            p.primary
        } else {
            p.muted_foreground
        };
        let mut main = div()
            .id(("net", i))
            .flex_1()
            .min_w_0()
            .h(px(ROW_H))
            .flex()
            .items_center()
            .gap(px(t.shape.gap))
            .px(px(t.shape.padding))
            .rounded(px(t.shape.inner_radius()))
            .child(icon(signal_icon(n.strength), p.foreground))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .truncate()
                    .child(n.name.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(status_color)
                    .child(row_status(n)),
            )
            .when(secured, |d| {
                d.child(icon("icons/lock.svg", p.muted_foreground))
            });
        if !confirming {
            let net = n.clone();
            main = main
                .cursor_pointer()
                .hover(|s| s.bg(p.foreground.opacity(0.12)))
                .on_click(cx.listener(move |this, _, window, cx| this.click(&net, window, cx)));
        }
        let ssid = n.ssid.clone();
        let tail = if confirming {
            Some(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(t.shape.gap))
                    .child(
                        div()
                            .text_sm()
                            .text_color(p.destructive)
                            .child(tr(Msg::NetworkForgetQ)),
                    )
                    .child(icon_button(
                        t,
                        ("forget-no", i),
                        "icons/close.svg",
                        cx.listener(|this, _, window, cx| {
                            this.dismiss(window, cx);
                        }),
                    ))
                    .child(icon_button(
                        t,
                        ("forget-yes", i),
                        "icons/check.svg",
                        cx.listener(move |_, e: &ClickEvent, _, cx| {
                            if confirm_accepts(e.click_count()) {
                                run(Action::Forget(ssid.clone()), cx);
                            }
                        }),
                    )),
            )
        } else {
            n.saved.is_some().then(|| {
                div().flex_none().child(icon_button(
                    t,
                    ("forget", i),
                    "icons/trash.svg",
                    cx.listener(move |_, _, _, cx| {
                        crate::state(cx).update(cx, |s, cx| {
                            s.confirm_forget = Some(ssid.clone());
                            cx.notify();
                        });
                    }),
                ))
            })
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(t.shape.gap))
            .child(main)
            .children(tail)
    }

    fn prompt_row(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let p = t.palette;
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(t.shape.gap))
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &Submit, window, cx| this.submit(window, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .p(px(t.shape.padding))
                    .rounded(px(t.shape.inner_radius()))
                    .border(px(t.shape.border_width))
                    .border_color(p.border)
                    .bg(p.surface)
                    .text_sm()
                    .child(self.input.clone()),
            )
            .child(
                pill(t)
                    .id("connect")
                    .text_sm()
                    .cursor_pointer()
                    .hover(|s| s.bg(p.foreground.opacity(0.12)))
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
                    .child(tr(Msg::NetworkConnect)),
            )
            .child(icon_button(
                t,
                "prompt-cancel",
                "icons/close.svg",
                cx.listener(|this, _, window, cx| {
                    this.dismiss(window, cx);
                }),
            ))
    }
}

fn info_row(t: &Theme, glyph: &'static str, label: &'static str, detail: String) -> Div {
    let p = t.palette;
    div()
        .flex_none()
        .h(px(ROW_H))
        .flex()
        .items_center()
        .gap(px(t.shape.gap))
        .px(px(t.shape.padding))
        .child(icon(glyph, p.foreground))
        .child(div().flex_none().w(px(LABEL_W)).text_sm().child(label))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .text_color(p.muted_foreground)
                .truncate()
                .child(detail),
        )
}

fn message(t: &Theme, text: &'static str) -> Div {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(t.palette.muted_foreground)
        .child(text)
}

impl Render for NetworkPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let p = t.palette;
        let (snapshot, error, prompt, confirm, scanning) = {
            let s = crate::state(cx).read(cx);
            (
                s.snapshot.clone(),
                s.error.clone(),
                s.prompt.clone(),
                s.confirm_forget.clone(),
                s.scanning(Instant::now()),
            )
        };
        let listed = |ssid: &Vec<u8>| {
            body_state(&snapshot, scanning) == Body::List
                && snapshot
                    .wifi
                    .iter()
                    .flat_map(|w| &w.networks)
                    .any(|n| &n.ssid == ssid)
        };
        let drawn = prompt.clone().filter(listed);
        if drawn != self.focused_for {
            let input_focus = self.input.focus_handle(cx);
            if drawn.is_some() {
                window.focus(&input_focus, cx);
            } else if input_focus.is_focused(window) {
                // The prompt row is gone; a focused-but-undrawn input would swallow Escape.
                window.focus(&self.parent_focus, cx);
            }
            self.focused_for = drawn;
        }

        let body = match body_state(&snapshot, scanning) {
            Body::Message(text) => message(&t, text).into_any_element(),
            Body::Searching => message(&t, tr(Msg::NetworkSearching)).into_any_element(),
            Body::Empty => message(&t, tr(Msg::NetworkNoneFound)).into_any_element(),
            Body::WifiOff => message(&t, tr(Msg::NetworkWifiOff))
                .flex_col()
                .gap(px(t.shape.gap))
                .child(
                    pill(&t)
                        .id("turn-on")
                        .text_color(p.foreground)
                        .cursor_pointer()
                        .hover(|s| s.bg(p.foreground.opacity(0.12)))
                        .on_click(|_, _, cx| run(Action::SetWifi(true), cx))
                        .child(tr(Msg::NetworkTurnOn)),
                )
                .into_any_element(),
            Body::List => {
                let nets = snapshot.wifi.iter().flat_map(|w| &w.networks);
                let mut list = div()
                    .id("networks")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(t.shape.padding));
                for (i, n) in nets.enumerate() {
                    let confirming = confirm.as_deref() == Some(n.ssid.as_slice());
                    list = list.child(self.row(i, n, &t, confirming, cx));
                    if prompt.as_deref() == Some(n.ssid.as_slice()) {
                        list = list.child(self.prompt_row(&t, cx));
                    }
                }
                list.into_any_element()
            }
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(t.shape.gap))
            .children(error.map(|e| {
                div()
                    .flex_none()
                    .text_sm()
                    .text_color(p.destructive)
                    .truncate()
                    .child(e)
            }))
            .children(snapshot.wired.as_ref().map(|w| {
                let state = tr(if w.connected {
                    Msg::NetworkConnected
                } else {
                    Msg::NetworkDisconnected
                });
                info_row(
                    &t,
                    "icons/ethernet.svg",
                    tr(Msg::NetworkWired),
                    format!("{} · {state}", w.iface),
                )
            }))
            .children(snapshot.vpns.iter().map(|v| {
                let state = match v.state {
                    marka_net::VpnState::Connected => tr(Msg::NetworkConnected),
                    marka_net::VpnState::Connecting => tr(Msg::NetworkConnecting),
                };
                info_row(
                    &t,
                    "icons/vpn.svg",
                    tr(Msg::NetworkVpn),
                    format!("{} · {state}", v.name),
                )
            }))
            .child(div().flex_none().h(px(t.shape.border_width)).bg(p.border))
            .child(body)
    }
}

pub fn page_actions(cx: &mut App) -> AnyElement {
    let t = cx.theme().clone();
    let (wifi_on, airplane, scanning) = {
        let s = crate::state(cx).read(cx);
        let wifi_on = s.snapshot.wifi.as_ref().is_some_and(|w| w.enabled);
        (
            wifi_on && s.snapshot.airplane != Some(true),
            s.snapshot.airplane,
            s.scanning(Instant::now()),
        )
    };
    let spinner = icon("icons/refresh.svg", t.palette.foreground);
    let glyph = if scanning {
        spinner
            .with_animation("scan-spin", Animation::new(SPIN).repeat(), |svg, delta| {
                svg.with_transformation(Transformation::rotate(turns(delta)))
            })
            .into_any_element()
    } else {
        spinner.into_any_element()
    };
    let refresh = pill(&t)
        .id("refresh")
        .justify_center()
        .when(!wifi_on, |d| d.opacity(0.5))
        .when(wifi_on, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
                .on_click(|_, _, cx| crate::scan(cx))
        })
        .child(glyph);
    let on = airplane == Some(true);
    let plane = icon_button_state(&t, "airplane", "icons/airplane.svg", on, airplane.is_none())
        .when(airplane.is_some(), |d| {
            d.on_click(move |_, _, cx| run(Action::SetAirplane(!on), cx))
        });
    div()
        .flex()
        .items_center()
        .gap(px(t.shape.gap))
        .child(refresh)
        .child(plane)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::{EntityInputHandler, TestAppContext, VisualTestContext};
    use marka_net::{ConnState, Security, Wifi, Wired};
    use marka_settings::Mode;
    use marka_ui::theme::builtin;

    use super::*;
    use crate::set_test_global;
    use crate::state::NetState;

    fn snap(wifi: Option<Wifi>) -> Snapshot {
        Snapshot {
            nm: true,
            wifi,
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

    fn net(name: &str, security: Security, saved: bool, state: ConnState) -> Network {
        Network {
            ssid: name.as_bytes().to_vec(),
            name: name.into(),
            strength: 60,
            security,
            saved: saved.then(|| "/s/1".into()),
            state,
            ..Default::default()
        }
    }

    #[test]
    fn body_states() {
        let on = wifi(vec![]);
        let off = Wifi {
            enabled: false,
            ..wifi(vec![])
        };
        let listed = wifi(vec![net("Home", Security::Psk, false, ConnState::Idle)]);
        let airplane = Snapshot {
            airplane: Some(true),
            ..snap(Some(on.clone()))
        };
        let cases = [
            (
                Snapshot::default(),
                false,
                Body::Message("NetworkManager isn't running"),
            ),
            (snap(None), false, Body::Message("No Wi-Fi adapter")),
            (airplane, false, Body::Message("Airplane mode is on")),
            (snap(Some(off)), false, Body::WifiOff),
            (snap(Some(on.clone())), true, Body::Searching),
            (snap(Some(on)), false, Body::Empty),
            (snap(Some(listed)), true, Body::List),
        ];
        for (s, scanning, want) in cases {
            assert_eq!(body_state(&s, scanning), want);
        }
    }

    #[test]
    fn no_wifi_device_shows_message() {
        let s = Snapshot {
            wired: Some(Wired {
                iface: "enp3s0".into(),
                connected: true,
            }),
            ..snap(None)
        };
        assert_eq!(body_state(&s, false), Body::Message("No Wi-Fi adapter"));
    }

    #[test]
    fn spanish() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            let n = net("x", Security::Psk, true, ConnState::Connected);
            assert_eq!(row_status(&n), "Conectada");
            assert_eq!(
                body_state(&snap(None), false),
                Body::Message("No hay adaptador Wi-Fi")
            );
        });
    }

    #[test]
    fn row_statuses() {
        use ConnState::*;
        use Security::*;
        let status = |sec, saved, state| row_status(&net("x", sec, saved, state));
        assert_eq!(status(Psk, true, Connected), "Connected");
        assert_eq!(status(Psk, false, Connecting), "Connecting…");
        assert_eq!(status(Psk, true, Idle), "Saved");
        assert_eq!(status(Enterprise, false, Idle), "Unsupported");
        assert_eq!(status(Wep, false, Idle), "Unsupported");
        assert_eq!(status(Enterprise, true, Idle), "Saved");
        assert_eq!(status(Open, false, Idle), "Open");
        assert_eq!(status(Owe, false, Idle), "Open");
        assert_eq!(status(Psk, false, Idle), "Secured");
        assert_eq!(status(Sae, false, Idle), "Secured");
    }

    struct Host {
        parent: FocusHandle,
        page: Entity<NetworkPage>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .flex_col()
                .track_focus(&self.parent)
                .child(self.page.clone())
        }
    }

    fn setup(
        snapshot: Snapshot,
        cx: &mut TestAppContext,
    ) -> (Entity<NetState>, Entity<Host>, VisualTestContext) {
        let state = cx.update(|cx| {
            marka_ui::theme::apply(cx, builtin(), Mode::Dark);
            bind_keys(cx);
            marka_ui::input::bind_keys(cx);
            let state = cx.new(|_| NetState {
                snapshot,
                ..Default::default()
            });
            set_test_global(state.clone(), cx);
            state
        });
        let (host, vcx) = cx.add_window_view(|window, cx| {
            let parent = cx.focus_handle();
            window.focus(&parent, cx);
            let page = cx.new(|cx| NetworkPage::new(parent.clone(), cx));
            Host { parent, page }
        });
        (state, host, vcx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx));
    }

    fn open_prompt(state: &Entity<NetState>, cx: &mut VisualTestContext) {
        state.update(cx, |s, cx| {
            s.prompt = Some(b"Home".to_vec());
            cx.notify();
        });
        cx.run_until_parked();
        draw(cx);
    }

    fn home() -> Snapshot {
        snap(Some(wifi(vec![net(
            "Home",
            Security::Psk,
            false,
            ConnState::Idle,
        )])))
    }

    #[gpui::test]
    fn dismiss_order(cx: &mut TestAppContext) {
        let (state, host, mut cx) = setup(home(), cx);
        let cx = &mut cx;
        state.update(cx, |s, _| {
            s.prompt = Some(b"Home".to_vec());
            s.confirm_forget = Some(b"Home".to_vec());
        });
        let page = host.read_with(cx, |h, _| h.page.clone());
        let dismiss =
            |cx: &mut VisualTestContext| page.update_in(cx, |p, window, cx| p.dismiss(window, cx));
        assert!(dismiss(cx));
        state.read_with(cx, |s, _| {
            assert!(s.prompt.is_none());
            assert!(s.confirm_forget.is_some());
        });
        assert!(dismiss(cx));
        state.read_with(cx, |s, _| assert!(s.confirm_forget.is_none()));
        assert!(!dismiss(cx));
    }

    #[gpui::test]
    fn dismiss_returns_focus(cx: &mut TestAppContext) {
        let (state, host, mut cx) = setup(home(), cx);
        let cx = &mut cx;
        open_prompt(&state, cx);
        let (parent, page) = host.read_with(cx, |h, _| (h.parent.clone(), h.page.clone()));
        cx.update(|window, _| assert!(!parent.is_focused(window)));
        assert!(page.update_in(cx, |p, window, cx| p.dismiss(window, cx)));
        cx.update(|window, _| assert!(parent.is_focused(window)));
    }

    #[gpui::test]
    fn prompt_vanishing_returns_focus(cx: &mut TestAppContext) {
        let (state, host, mut cx) = setup(home(), cx);
        let cx = &mut cx;
        open_prompt(&state, cx);
        let parent = host.read_with(cx, |h, _| h.parent.clone());
        cx.update(|window, _| assert!(!parent.is_focused(window)));
        state.update(cx, |s, cx| {
            s.prompt = None;
            cx.notify();
        });
        cx.run_until_parked();
        draw(cx);
        cx.update(|window, _| assert!(parent.is_focused(window)));
    }

    #[gpui::test]
    fn row_leaving_list_returns_focus(cx: &mut TestAppContext) {
        let (state, host, mut cx) = setup(home(), cx);
        let cx = &mut cx;
        open_prompt(&state, cx);
        let parent = host.read_with(cx, |h, _| h.parent.clone());
        state.update(cx, |s, cx| {
            s.snapshot = snap(Some(wifi(vec![])));
            cx.notify();
        });
        cx.run_until_parked();
        draw(cx);
        cx.update(|window, _| assert!(parent.is_focused(window)));
    }

    #[gpui::test]
    fn renders_no_wifi_message(cx: &mut TestAppContext) {
        let wired = Wired {
            iface: "enp3s0".into(),
            connected: true,
        };
        let (_, _, mut cx) = setup(
            Snapshot {
                wired: Some(wired),
                ..snap(None)
            },
            cx,
        );
        cx.run_until_parked();
        draw(&mut cx);
    }

    #[gpui::test]
    fn invalid_password_keeps_prompt(cx: &mut TestAppContext) {
        let (state, host, mut cx) = setup(home(), cx);
        let cx = &mut cx;
        open_prompt(&state, cx);
        let input = host.read_with(cx, |h, cx| h.page.read(cx).input.clone());
        input.update_in(cx, |input, window, cx| {
            input.replace_text_in_range(None, "short", window, cx)
        });
        draw(cx);
        cx.dispatch_action(Submit);
        state.read_with(cx, |s, _| {
            assert_eq!(s.prompt.as_deref(), Some(&b"Home"[..]));
            assert_eq!(
                s.error.as_deref(),
                Some("Password must be 8–63 characters or 64 hex digits")
            );
            assert_eq!(s.busy, None);
        });
    }

    #[gpui::test]
    fn reopen_clears_prompt(cx: &mut TestAppContext) {
        let (state, _, mut cx) = setup(home(), cx);
        let cx = &mut cx;
        state.update(cx, |s, _| {
            s.prompt = Some(b"Home".to_vec());
            s.confirm_forget = Some(b"Home".to_vec());
            s.error = Some("old".into());
        });
        let parent = cx.update(|window, cx| {
            let handle = cx.focus_handle();
            window.focus(&handle, cx);
            handle
        });
        cx.update(|_, cx| {
            cx.new(|cx| NetworkPage::new(parent, cx));
        });
        state.read_with(cx, |s, _| {
            assert!(s.prompt.is_none());
            assert!(s.confirm_forget.is_none());
            assert!(s.error.is_none());
        });
    }
}
