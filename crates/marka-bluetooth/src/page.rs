use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, Context, Div, Entity, EntityInputHandler,
    FocusHandle, Focusable, IntoElement, Render, Subscription, Task, Transformation, Window, div,
    prelude::*, px, turns,
};
use marka_bluez::{Bt, Device, Discovery, PromptKind};
use marka_i18n::{Msg, tr, trf};
use marka_ui::{
    input::{Changed, TextInput},
    popover::{menu_item, popover},
    session::confirm_accepts,
    theme::{ActiveTheme, Theme},
    widgets::{icon, icon_button, icon_button_state, pill},
};
use zbus::zvariant::OwnedObjectPath;

use crate::icons::device_icon;
use crate::prompt_card::{
    CONTEXT, Submit, filter_digits, max_digits, prompt_text, reply_for, split_entered,
};
use crate::state::{Op, PageState, page_state, row_click};
use crate::{
    answer_prompt, cancel_pairing, click_device, forget, set_trusted, start_discovery, toggle_power,
};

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
    input: Entity<TextInput>,
    input_sub: Option<Subscription>,
    focused_for: Option<OwnedObjectPath>,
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
            input: cx.new(|cx| TextInput::new(tr(Msg::BluetoothCode), cx)),
            input_sub: None,
            focused_for: None,
            _sub: cx.observe(&state, |this, _, cx| this.sync(cx)),
        }
    }

    /// Closes the innermost open prompt, menu or confirmation; `false` when none is open.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if crate::state(cx).read(cx).prompt.is_some() {
            self.cancel(window, cx);
            return true;
        }
        let closed = self.menu_for.take().is_some() || self.confirm_forget.take().is_some();
        if closed {
            cx.notify();
        }
        closed
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cancel_pairing(cx);
        window.focus(&self.focus, cx);
    }

    /// Back: a prompt must not outlive the page, or its focused input is lost with it.
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::state(cx).read(cx).prompt.is_some() {
            self.cancel(window, cx);
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reply = crate::state(cx)
            .read(cx)
            .prompt
            .as_ref()
            .and_then(|p| reply_for(&p.kind, self.input.read(cx).content()));
        if let Some(reply) = reply {
            answer_prompt(cx, reply);
            window.focus(&self.focus, cx);
        }
    }

    fn filter_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let max = crate::state(cx)
            .read(cx)
            .prompt
            .as_ref()
            .map_or(0, |p| max_digits(&p.kind));
        let text = self.input.read(cx).content().to_owned();
        let wanted = filter_digits(&text, max);
        if max > 0 && wanted != text {
            let len = text.encode_utf16().count();
            self.input.update(cx, |input, cx| {
                input.replace_text_in_range(Some(0..len), &wanted, window, cx)
            });
        }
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
                cx.listener(move |this, _, window, cx| {
                    this.leave(window, cx);
                    back(window, cx);
                }),
            ))
            .child(div().flex_1().text_sm().child(tr(Msg::QuickmenuBluetooth)))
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
                .child(trf(Msg::BluetoothForgetQ, &[("alias", &d.alias)]))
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
                        .child(tr(Msg::BluetoothConnected)),
                );
            }
            if busy.is_some() {
                main = main.child(
                    icon("icons/spinner.svg", p.muted_foreground).with_animation(
                        ("bt-spin", i),
                        Animation::new(SPIN).repeat(),
                        |svg, delta| svg.with_transformation(Transformation::rotate(turns(delta))),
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

    fn card(&self, kind: &PromptKind, alias: &str, t: &Theme, cx: &mut Context<Self>) -> Div {
        let p = t.palette;
        let ready = reply_for(kind, self.input.read(cx).content()).is_some();
        let text = match kind {
            PromptKind::DisplayPasskey { passkey, entered } => {
                let (done, rest) = split_entered(*passkey, *entered);
                let sentence = prompt_text(kind, alias);
                let code = format!("{passkey:06}");
                let (before, after) = sentence.split_once(&code).unwrap_or((&sentence, ""));
                div()
                    .flex()
                    .flex_wrap()
                    .child(before.to_owned())
                    .child(div().text_color(p.primary).child(done))
                    .child(rest)
                    .child(after.to_owned())
            }
            _ => div().child(prompt_text(kind, alias)),
        };
        let mut buttons = div().flex().justify_end().gap(px(t.shape.gap)).child(
            pill(t)
                .id("bt-cancel")
                .text_sm()
                .cursor_pointer()
                .hover(|s| s.bg(p.foreground.opacity(0.12)))
                .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx)))
                .child(tr(Msg::PowermenuCancel)),
        );
        if kind.needs_reply() {
            buttons = buttons.child(
                pill(t)
                    .id("bt-pair")
                    .text_sm()
                    .when(!ready, |s| s.opacity(0.5))
                    .when(ready, |s| {
                        s.cursor_pointer()
                            .hover(|s| s.bg(p.foreground.opacity(0.12)))
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
                    })
                    .child(tr(Msg::BluetoothPair)),
            );
        }
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(t.shape.gap))
            .p(px(t.shape.padding))
            .rounded(px(t.shape.radius))
            .border(px(t.shape.border_width))
            .border_color(p.border)
            .bg(p.surface)
            .text_sm()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &Submit, window, cx| this.submit(window, cx)))
            .child(text)
            .when(max_digits(kind) > 0, |d| {
                d.child(
                    div()
                        .p(px(t.shape.padding))
                        .rounded(px(t.shape.inner_radius()))
                        .border(px(t.shape.border_width))
                        .border_color(p.border)
                        .bg(p.background)
                        .child(self.input.clone()),
                )
            })
            .child(buttons)
    }

    fn menu(&self, i: usize, d: &Device, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (trust_path, forget_path) = (d.path.clone(), d.path.clone());
        let trusted = d.trusted;
        let rows = vec![
            menu_item(
                t,
                ("bt-trust", i),
                tr(if trusted {
                    Msg::BluetoothUntrust
                } else {
                    Msg::BluetoothTrust
                }),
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
                tr(Msg::BluetoothForget),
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.input_sub.is_none() {
            // Needs a window, which `new` does not have.
            self.input_sub = Some(cx.subscribe_in(
                &self.input,
                window,
                |this, _, _: &Changed, window, cx| this.filter_input(window, cx),
            ));
        }
        let t = cx.theme().clone();
        let p = t.palette;
        let (bt, page, busy, errors, agent_ok, prompt) = {
            let s = crate::state(cx).read(cx);
            (
                s.bt(),
                page_state(s),
                s.busy.clone(),
                s.errors.clone(),
                s.model.agent_ok(),
                s.prompt
                    .as_ref()
                    .map(|p| (p.device.clone(), p.kind.clone())),
            )
        };
        let prompt = prompt.filter(|_| page == PageState::On);
        let drawn = prompt
            .as_ref()
            .filter(|(_, kind)| max_digits(kind) > 0)
            .map(|(device, _)| device.clone());
        if drawn != self.focused_for {
            let input_focus = self.input.focus_handle(cx);
            if drawn.is_some() {
                self.input.update(cx, |input, cx| input.reset(window, cx));
                window.focus(&input_focus, cx);
            } else if input_focus.is_focused(window) {
                // A focused but undrawn input would swallow Escape.
                window.focus(&self.focus, cx);
            }
            self.focused_for = drawn;
        }
        let card = prompt.map(|(device, kind)| {
            let alias = bt
                .device(&device)
                .map_or(tr(Msg::BluetoothDevice), |d| d.alias.as_str());
            self.card(&kind, alias, &t, cx)
        });
        let body = match page {
            PageState::Down => message(&t, tr(Msg::BluetoothDown)).into_any_element(),
            PageState::NoAdapter => message(&t, tr(Msg::BluetoothNoAdapter)).into_any_element(),
            PageState::Blocked => message(&t, tr(Msg::BluetoothIsBlocked)).into_any_element(),
            PageState::Off => message(&t, tr(Msg::BluetoothIsOff))
                .flex_col()
                .gap(px(t.shape.gap))
                .child(
                    pill(&t)
                        .id("bt-turn-on")
                        .text_color(p.foreground)
                        .cursor_pointer()
                        .hover(|s| s.bg(p.foreground.opacity(0.12)))
                        .on_click(|_, _, cx| toggle_power(cx))
                        .child(tr(Msg::BluetoothTurnOn)),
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
                for (label, devices) in [
                    (tr(Msg::BluetoothPaired), bt.paired()),
                    (tr(Msg::BluetoothNew), bt.discovered()),
                ] {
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
            .children(card)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use gpui::{Entity, TestAppContext, VisualTestContext};
    use marka_bluez::{Event, Prompt, PromptReply, Props};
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

    fn setup(cx: &mut TestAppContext) -> (Entity<BtState>, Entity<Host>, VisualTestContext) {
        let state = cx.update(|cx| {
            marka_ui::theme::apply(cx, builtin(), Mode::Dark);
            marka_ui::input::bind_keys(cx);
            crate::prompt_card::bind_keys(cx);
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

    fn open_prompt(
        state: &Entity<BtState>,
        kind: PromptKind,
        cx: &mut VisualTestContext,
    ) -> smol::channel::Receiver<PromptReply> {
        let (p, rx) = prompt(kind);
        state.update(cx, |s, cx| {
            s.model.apply(Event::Snapshot(snapshot()));
            s.prompt = Some(p);
            cx.notify();
        });
        draw(cx);
        rx
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx));
    }

    fn type_text(host: &Entity<Host>, text: &str, cx: &mut VisualTestContext) -> Entity<TextInput> {
        let input = host.read_with(cx, |h, cx| h.page.read(cx).input.clone());
        input.update_in(cx, |input, window, cx| {
            input.replace_text_in_range(None, text, window, cx)
        });
        draw(cx);
        input
    }

    #[gpui::test]
    fn enter_submits_valid_code(cx: &mut TestAppContext) {
        let (state, host, mut cx) = setup(cx);
        let cx = &mut cx;
        let rx = open_prompt(&state, PromptKind::EnterPasskey, cx);
        let parent = host.read_with(cx, |h, _| h.parent.clone());
        cx.update(|window, _| assert!(!parent.is_focused(window)));
        type_text(&host, "000042", cx);
        cx.dispatch_action(Submit);
        assert_eq!(rx.try_recv().unwrap(), PromptReply::Passkey(42));
        state.read_with(cx, |s, _| assert!(s.prompt.is_none()));
        cx.update(|window, _| assert!(parent.is_focused(window)));
    }

    #[gpui::test]
    fn enter_ignored_without_reply(cx: &mut TestAppContext) {
        let (state, host, mut cx) = setup(cx);
        let cx = &mut cx;
        let rx = open_prompt(&state, PromptKind::EnterPin, cx);
        cx.dispatch_action(Submit);
        assert!(rx.try_recv().is_err());
        state.read_with(cx, |s, _| assert!(s.prompt.is_some()));
        type_text(&host, "0000", cx);
        cx.dispatch_action(Submit);
        assert_eq!(rx.try_recv().unwrap(), PromptReply::Pin("0000".into()));
    }

    #[gpui::test]
    fn typing_is_filtered(cx: &mut TestAppContext) {
        let (state, host, mut cx) = setup(cx);
        let cx = &mut cx;
        open_prompt(&state, PromptKind::EnterPasskey, cx);
        let input = type_text(&host, "12a3 45678", cx);
        input.read_with(cx, |i, _| assert_eq!(i.content(), "123456"));
    }

    #[gpui::test]
    fn back_cancels_prompt_and_returns_focus(cx: &mut TestAppContext) {
        let (state, host, mut cx) = setup(cx);
        let cx = &mut cx;
        let rx = open_prompt(&state, PromptKind::EnterPin, cx);
        let (parent, page) = host.read_with(cx, |h, _| (h.parent.clone(), h.page.clone()));
        cx.update(|window, _| assert!(!parent.is_focused(window)));
        page.update_in(cx, |p, window, cx| p.leave(window, cx));
        assert_eq!(rx.try_recv().unwrap(), PromptReply::Cancel);
        state.read_with(cx, |s, _| assert!(s.prompt.is_none()));
        cx.update(|window, _| assert!(parent.is_focused(window)));
    }

    #[gpui::test]
    fn prompt_vanishing_returns_focus(cx: &mut TestAppContext) {
        let (state, host, mut cx) = setup(cx);
        let cx = &mut cx;
        open_prompt(&state, PromptKind::EnterPin, cx);
        let parent = host.read_with(cx, |h, _| h.parent.clone());
        cx.update(|window, _| assert!(!parent.is_focused(window)));
        state.update(cx, |s, cx| {
            s.prompt = None;
            cx.notify();
        });
        draw(cx);
        cx.update(|window, _| assert!(parent.is_focused(window)));
    }

    #[gpui::test]
    fn display_prompt_cancel_clears(cx: &mut TestAppContext) {
        let (state, host, mut cx) = setup(cx);
        let cx = &mut cx;
        let kind = PromptKind::DisplayPasskey {
            passkey: 123456,
            entered: 3,
        };
        open_prompt(&state, kind, cx);
        let page = host.read_with(cx, |h, _| h.page.clone());
        assert!(page.update_in(cx, |p, window, cx| p.dismiss(window, cx)));
        state.read_with(cx, |s, _| assert!(s.prompt.is_none()));
    }

    #[gpui::test]
    fn dismiss_order(cx: &mut TestAppContext) {
        let (state, host, mut cx) = setup(cx);
        let cx = &mut cx;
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
        let (state, host, mut cx) = setup(cx);
        let cx = &mut cx;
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
        let (state, host, mut cx) = setup(cx);
        let cx = &mut cx;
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
        let (state, host, mut cx) = setup(cx);
        let cx = &mut cx;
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
        let (state, _, mut cx) = setup(cx);
        let cx = &mut cx;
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
