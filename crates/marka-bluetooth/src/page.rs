use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, Context, Div, FocusHandle, IntoElement, Render,
    Subscription, Task, Transformation, Window, div, percentage, prelude::*, px,
};
use marka_bluez::{Bt, Device, Discovery};
use marka_ui::{
    popover::{menu_item, popover},
    session::confirm_accepts,
    theme::{ActiveTheme, Theme},
    widgets::{icon, icon_button, icon_button_state, pill},
};
use zbus::zvariant::OwnedObjectPath;

use crate::icons::device_icon;
use crate::state::{Op, PageState, page_state, row_click};
use crate::{cancel_pairing, click_device, forget, set_trusted, start_discovery, toggle_power};

const ROW_H: f32 = 32.;
type OnBack = Rc<dyn Fn(&mut Window, &mut App)>;

const SPIN: Duration = Duration::from_millis(900);

pub struct BluetoothPage {
    discovery: Option<Discovery>,
    starting: Option<Task<()>>,
    scan_adapter: Option<OwnedObjectPath>,
    menu_for: Option<OwnedObjectPath>,
    confirm_forget: Option<OwnedObjectPath>,
    on_back: OnBack,
    focus: FocusHandle,
    _sub: Subscription,
}

impl BluetoothPage {
    /// `focus` is the menu's handle: closing a prompt hands focus back so the next Esc reaches the menu.
    pub fn new(
        on_back: impl Fn(&mut Window, &mut App) + 'static,
        focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = crate::state(cx);
        cx.on_release(|_, cx| {
            let pairing = crate::state(cx)
                .read(cx)
                .busy
                .values()
                .any(|op| *op == Op::Pair);
            if pairing {
                cancel_pairing(cx);
            }
        })
        .detach();
        Self {
            discovery: None,
            starting: None,
            scan_adapter: None,
            menu_for: None,
            confirm_forget: None,
            on_back: Rc::new(on_back),
            focus,
            _sub: cx.observe(&state, |this, _, cx| this.sync(cx)),
        }
    }

    /// Closes the innermost open prompt, menu or confirmation; `false` when none is open.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if crate::state(cx).read(cx).prompt.is_some() {
            cancel_pairing(cx);
            window.focus(&self.focus, cx);
            return true;
        }
        let closed = self.menu_for.take().is_some() || self.confirm_forget.take().is_some();
        if closed {
            cx.notify();
        }
        closed
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        let (bt, page) = {
            let s = crate::state(cx).read(cx);
            (s.bt(), page_state(s))
        };
        let adapter = bt.adapter().map(|a| a.path.clone());
        let scanning = self.discovery.is_some() || self.starting.is_some();
        if scanning && (page != PageState::On || adapter != self.scan_adapter) {
            self.discovery = None;
            self.starting = None;
        }
        let gone = |p: &Option<OwnedObjectPath>| p.as_ref().is_some_and(|p| bt.device(p).is_none());
        if gone(&self.menu_for) {
            self.menu_for = None;
        }
        if gone(&self.confirm_forget) {
            self.confirm_forget = None;
        }
        cx.notify();
    }

    fn toggle_scan(&mut self, cx: &mut Context<Self>) {
        if self.starting.is_some() {
            return;
        }
        if self.discovery.take().is_some() {
            cx.notify();
            return;
        }
        let state = crate::state(cx).read(cx);
        self.scan_adapter = state.bt().adapter().map(|a| a.path.clone());
        let start = start_discovery(cx);
        self.starting = Some(cx.spawn(async move |this, cx| {
            let discovery = start.await;
            this.update(cx, |page, cx| {
                page.starting = None;
                page.discovery = discovery;
                cx.notify();
            })
            .ok();
        }));
    }

    fn header(&self, bt: &Bt, page: PageState, t: &Theme, cx: &mut Context<Self>) -> Div {
        let back = self.on_back.clone();
        let usable = page == PageState::On;
        let discovering = bt.adapter().is_some_and(|a| a.discovering);
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(t.shape.gap))
            .child(icon_button(
                t,
                "bt-back",
                "icons/chevron-left.svg",
                move |_, window, cx| back(window, cx),
            ))
            .child(div().flex_1().text_sm().child("Bluetooth"))
            .child(
                icon_button_state(t, "bt-scan", "icons/bt-scan.svg", discovering, !usable)
                    .when(usable, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| this.toggle_scan(cx)))
                    }),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn row(
        &self,
        i: usize,
        d: &Device,
        busy: Option<Op>,
        error: Option<Op>,
        agent_ok: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = t.palette;
        let confirming = self.confirm_forget.as_ref() == Some(&d.path);
        let action = row_click(d, busy.is_some(), agent_ok);
        let title = if confirming {
            div()
                .text_sm()
                .text_color(p.destructive)
                .truncate()
                .child(format!("Forget {}?", d.alias))
        } else {
            div().text_sm().truncate().child(d.alias.clone())
        };
        let failure = error.filter(|_| !confirming).map(|op| {
            div()
                .text_xs()
                .text_color(p.muted_foreground)
                .truncate()
                .child(op.failure_text())
        });
        let mut main = div()
            .id(("bt-row", i))
            .flex_1()
            .min_w_0()
            .min_h(px(ROW_H))
            .flex()
            .items_center()
            .gap(px(t.shape.gap))
            .px(px(t.shape.padding))
            .rounded(px(t.shape.inner_radius()))
            .when(action.is_none() && busy.is_none(), |s| s.opacity(0.5))
            .child(icon(device_icon(d.icon.as_deref()), p.foreground))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(title)
                    .children(failure),
            );
        if !confirming {
            if let Some(pct) = d.battery {
                main = main.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(p.muted_foreground)
                        .child(format!("{pct}%")),
                );
            }
            if d.connected {
                main = main.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(p.primary)
                        .child("Connected"),
                );
            }
            if busy.is_some() {
                main = main.child(
                    icon("icons/spinner.svg", p.muted_foreground).with_animation(
                        ("bt-spin", i),
                        Animation::new(SPIN).repeat(),
                        |svg, delta| {
                            svg.with_transformation(Transformation::rotate(percentage(delta)))
                        },
                    ),
                );
            }
            if action.is_some() {
                let path = d.path.clone();
                main = main
                    .cursor_pointer()
                    .hover(|s| s.bg(p.foreground.opacity(0.12)))
                    .on_click(cx.listener(move |_, _, _, cx| click_device(cx, &path)));
            }
        }
        let tail = if confirming {
            let path = d.path.clone();
            Some(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(t.shape.gap))
                    .child(icon_button(
                        t,
                        ("bt-forget-no", i),
                        "icons/close.svg",
                        cx.listener(|this, _, _, cx| {
                            this.confirm_forget = None;
                            cx.notify();
                        }),
                    ))
                    .child(icon_button(
                        t,
                        ("bt-forget-yes", i),
                        "icons/check.svg",
                        cx.listener(move |this, e: &gpui::ClickEvent, _, cx| {
                            if confirm_accepts(e.click_count()) {
                                this.confirm_forget = None;
                                forget(cx, &path);
                                cx.notify();
                            }
                        }),
                    )),
            )
        } else {
            d.is_paired().then(|| {
                let path = d.path.clone();
                let mut more = icon_button_state(t, ("bt-more", i), "icons/more.svg", false, false)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // The popover's outside-click dismiss runs first, so this sets, not toggles.
                        this.menu_for = Some(path.clone());
                        cx.notify();
                    }));
                if self.menu_for.as_ref() == Some(&d.path) {
                    more = more.child(self.menu(i, d, t, cx));
                }
                div().flex_none().child(more)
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

    fn menu(&self, i: usize, d: &Device, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (trust_path, forget_path) = (d.path.clone(), d.path.clone());
        let trusted = d.trusted;
        let rows = vec![
            menu_item(
                t,
                ("bt-trust", i),
                if trusted { "Untrust" } else { "Trust" },
                false,
                cx.listener(move |this, _, _, cx| {
                    this.menu_for = None;
                    set_trusted(cx, &trust_path, !trusted);
                    cx.notify();
                }),
            )
            .into_any_element(),
            menu_item(
                t,
                ("bt-forget", i),
                "Forget",
                false,
                cx.listener(move |this, _, _, cx| {
                    this.menu_for = None;
                    this.confirm_forget = Some(forget_path.clone());
                    cx.notify();
                }),
            )
            .into_any_element(),
        ];
        let dismiss = cx.listener(|this, _: &(), _, cx| {
            this.menu_for = None;
            cx.notify();
        });
        popover(t, ("bt-menu", i), rows, move |window, cx| {
            dismiss(&(), window, cx)
        })
        .into_any_element()
    }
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

fn section_label(t: &Theme, text: &'static str) -> Div {
    div()
        .flex_none()
        .px(px(t.shape.padding))
        .text_xs()
        .text_color(t.palette.muted_foreground)
        .child(text)
}

impl Render for BluetoothPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let p = t.palette;
        let (bt, page, busy, errors, agent_ok) = {
            let s = crate::state(cx).read(cx);
            (
                s.bt(),
                page_state(s),
                s.busy.clone(),
                s.errors.clone(),
                s.model.agent_ok(),
            )
        };
        let body = match page {
            PageState::Down => message(&t, "Bluetooth service not running").into_any_element(),
            PageState::NoAdapter => message(&t, "No Bluetooth adapter").into_any_element(),
            PageState::Blocked => message(&t, "Bluetooth is blocked").into_any_element(),
            PageState::Off => message(&t, "Bluetooth is off")
                .flex_col()
                .gap(px(t.shape.gap))
                .child(
                    pill(&t)
                        .id("bt-turn-on")
                        .text_color(p.foreground)
                        .cursor_pointer()
                        .hover(|s| s.bg(p.foreground.opacity(0.12)))
                        .on_click(|_, _, cx| toggle_power(cx))
                        .child("Turn on"),
                )
                .into_any_element(),
            PageState::On => {
                let mut list = div()
                    .id("bt-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(t.shape.padding));
                let mut i = 0;
                for (label, devices) in [("Paired", bt.paired()), ("New", bt.discovered())] {
                    if devices.is_empty() {
                        continue;
                    }
                    list = list.child(section_label(&t, label));
                    for d in devices {
                        let row = self.row(
                            i,
                            d,
                            busy.get(&d.path).copied(),
                            errors.get(&d.path).copied(),
                            agent_ok,
                            &t,
                            cx,
                        );
                        list = list.child(row);
                        i += 1;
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
            .child(self.header(&bt, page, &t, cx))
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use gpui::{Entity, TestAppContext, VisualTestContext};
    use marka_bluez::{Event, Prompt, PromptKind, PromptReply, Props};
    use marka_settings::Mode;
    use marka_ui::theme::builtin;
    use zbus::zvariant::Value;

    use super::*;
    use crate::Bluetooth;
    use crate::state::BtState;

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

    fn snapshot() -> HashMap<OwnedObjectPath, HashMap<String, Props>> {
        let device = |addr: &str, paired: bool| {
            HashMap::from([(
                "org.bluez.Device1".to_owned(),
                props(&[
                    ("Address", addr.into()),
                    ("Alias", addr.into()),
                    ("Name", addr.into()),
                    ("Icon", "audio-headset".into()),
                    ("Paired", paired.into()),
                    ("Connected", paired.into()),
                ]),
            )])
        };
        HashMap::from([
            (
                path("/org/bluez/hci0"),
                HashMap::from([(
                    "org.bluez.Adapter1".to_owned(),
                    props(&[
                        ("Alias", "laptop".into()),
                        ("Powered", true.into()),
                        ("PowerState", "on".into()),
                        ("Discovering", true.into()),
                    ]),
                )]),
            ),
            (path("/org/bluez/hci0/dev_AA"), device("AA", true)),
            (path("/org/bluez/hci0/dev_BB"), device("BB", false)),
        ])
    }

    struct Host {
        parent: FocusHandle,
        page: Entity<BluetoothPage>,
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

    fn setup(cx: &mut TestAppContext) -> (Entity<BtState>, Entity<Host>, &mut VisualTestContext) {
        let state = cx.update(|cx| {
            marka_ui::theme::apply(cx, builtin(), Mode::Dark);
            let state = cx.new(|_| BtState::default());
            cx.set_global(Bluetooth {
                state: state.clone(),
                client: None,
            });
            state
        });
        let (host, vcx) = cx.add_window_view(|window, cx| {
            let parent = cx.focus_handle();
            window.focus(&parent, cx);
            let page = cx.new(|cx| BluetoothPage::new(|_, _| {}, parent.clone(), cx));
            Host { parent, page }
        });
        (state, host, vcx)
    }

    fn prompt(kind: PromptKind) -> (Prompt, smol::channel::Receiver<PromptReply>) {
        let (tx, rx) = smol::channel::bounded(1);
        (
            Prompt::new(path("/org/bluez/hci0/dev_BB"), kind, Some(tx)),
            rx,
        )
    }

    #[gpui::test]
    fn dismiss_order(cx: &mut TestAppContext) {
        let (state, host, cx) = setup(cx);
        let page = host.read_with(cx, |h, _| h.page.clone());
        let (p, rx) = prompt(PromptKind::Confirm { passkey: 1 });
        state.update(cx, |s, _| {
            s.model.apply(Event::Snapshot(snapshot()));
            s.prompt = Some(p);
        });
        page.update(cx, |p, _| p.menu_for = Some(path("/org/bluez/hci0/dev_AA")));
        let dismiss =
            |cx: &mut VisualTestContext| page.update_in(cx, |p, window, cx| p.dismiss(window, cx));
        assert!(dismiss(cx));
        state.read_with(cx, |s, _| assert!(s.prompt.is_none()));
        assert_eq!(rx.try_recv().unwrap(), PromptReply::Cancel);
        page.read_with(cx, |p, _| assert!(p.menu_for.is_some()));
        assert!(dismiss(cx));
        page.read_with(cx, |p, _| assert!(p.menu_for.is_none()));
        assert!(!dismiss(cx));
    }

    #[gpui::test]
    fn dismiss_returns_focus(cx: &mut TestAppContext) {
        let (state, host, cx) = setup(cx);
        let (parent, page) = host.read_with(cx, |h, _| (h.parent.clone(), h.page.clone()));
        let elsewhere = cx.update(|window, cx| {
            let handle = cx.focus_handle();
            window.focus(&handle, cx);
            assert!(!parent.is_focused(window));
            handle
        });
        let (p, _rx) = prompt(PromptKind::EnterPin);
        state.update(cx, |s, _| s.prompt = Some(p));
        assert!(page.update_in(cx, |p, window, cx| p.dismiss(window, cx)));
        cx.update(|window, _| {
            assert!(parent.is_focused(window));
            assert!(!elsewhere.is_focused(window));
        });
    }

    #[gpui::test]
    fn release_cancels_pairing(cx: &mut TestAppContext) {
        let (state, host, cx) = setup(cx);
        let (p, rx) = prompt(PromptKind::Confirm { passkey: 1 });
        state.update(cx, |s, _| {
            s.busy.insert(path("/org/bluez/hci0/dev_BB"), Op::Pair);
            s.prompt = Some(p);
        });
        let parent = host.read_with(cx, |h, _| h.parent.clone());
        cx.update(|_, cx| {
            cx.new(|cx| BluetoothPage::new(|_, _| {}, parent, cx));
        });
        cx.run_until_parked();
        assert_eq!(rx.try_recv().unwrap(), PromptReply::Cancel);
        state.read_with(cx, |s, _| assert!(s.prompt.is_none()));
    }

    #[gpui::test]
    fn release_without_pairing_leaves_prompt(cx: &mut TestAppContext) {
        let (state, host, cx) = setup(cx);
        let (p, rx) = prompt(PromptKind::Confirm { passkey: 1 });
        state.update(cx, |s, _| s.prompt = Some(p));
        let parent = host.read_with(cx, |h, _| h.parent.clone());
        cx.update(|_, cx| {
            cx.new(|cx| BluetoothPage::new(|_, _| {}, parent, cx));
        });
        cx.run_until_parked();
        assert!(rx.try_recv().is_err());
        state.read_with(cx, |s, _| assert!(s.prompt.is_some()));
    }

    #[gpui::test]
    fn renders_every_state(cx: &mut TestAppContext) {
        let (state, _, cx) = setup(cx);
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        draw(cx);
        state.update(cx, |s, cx| {
            s.model.apply(Event::Snapshot(HashMap::new()));
            cx.notify();
        });
        draw(cx);
        state.update(cx, |s, cx| {
            s.model.apply(Event::Snapshot(snapshot()));
            s.busy.insert(path("/org/bluez/hci0/dev_AA"), Op::Connect);
            s.errors.insert(path("/org/bluez/hci0/dev_BB"), Op::Pair);
            cx.notify();
        });
        draw(cx);
        state.update(cx, |s, cx| {
            s.rfkill = Some(true);
            cx.notify();
        });
        draw(cx);
    }
}
