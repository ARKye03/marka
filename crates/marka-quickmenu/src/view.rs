use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    App, AppContext as _, Bounds, Context, Entity, FocusHandle, IntoElement, KeyBinding, Render,
    SharedString, Subscription, Task, Window, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, actions, div,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size,
};
use marka_bluetooth::BluetoothPage;
use marka_network::NetworkPage;
use marka_system::{format_uptime, uptime, uptime::PROC_UPTIME};
use marka_ui::{
    session::Action,
    slider::{Slider, SliderEvent},
    theme::{ActiveTheme, Shape, Theme, ThemeDef, discover},
};

use crate::layout::{LINE, Visible, main_height};
use crate::page::Page;
use crate::services::{self, Services};
use crate::{night, sections, theme_page};

actions!(quickmenu, [Close]);

const CONTEXT: &str = "QuickMenu";
const WIDTH: f32 = 400.;

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some(CONTEXT))]);
}

pub(crate) fn open_menu(cx: &mut App) -> gpui::Result<WindowHandle<QuickMenu>> {
    let visible = services::visible(cx);
    let shape = cx.theme().shape;
    cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: panel_size(visible, &shape),
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.quickmenu".into(),
                layer: Layer::Top,
                anchor: Anchor::TOP | Anchor::RIGHT,
                margin: Some((px(shape.gap), px(shape.gap), px(0.), px(0.))),
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::OnDemand,
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| QuickMenu::new(visible, window, cx)),
    )
}

fn panel_size(v: Visible, s: &Shape) -> gpui::Size<gpui::Pixels> {
    size(px(WIDTH), px(main_height(v, s)))
}

fn read_uptime() -> Option<Duration> {
    uptime(&std::fs::read_to_string(PROC_UPTIME).ok()?)
}

pub(crate) struct QuickMenu {
    pub(crate) page: Page,
    pub(crate) confirming: Option<Action>,
    pub(crate) caffeine_menu_open: bool,
    pub(crate) brightness: Entity<Slider>,
    pub(crate) night: Entity<Slider>,
    pub(crate) network: Entity<NetworkPage>,
    pub(crate) bluetooth: Option<Entity<BluetoothPage>>,
    pub(crate) user: SharedString,
    pub(crate) avatar: Option<PathBuf>,
    pub(crate) uptime: SharedString,
    pub(crate) themes: Vec<ThemeDef>,
    pub(crate) visible: Visible,
    size: gpui::Size<gpui::Pixels>,
    focus: FocusHandle,
    leaving_network: bool,
    _subscriptions: [Subscription; 6],
    _tick: Task<()>,
}

impl QuickMenu {
    fn new(visible: Visible, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let up = read_uptime();
        let level = services::read_brightness(cx).unwrap_or(0.5);
        let brightness = cx.new(|cx| Slider::new(level, cx));
        let night_frac = services::night_frac(&services::settings(cx));
        let night = cx.new(|cx| Slider::new(night_frac, cx));
        let network = cx.new(|cx| NetworkPage::new(focus.clone(), cx));
        let live = cx.global::<Services>().live.clone();
        let subscriptions = [
            cx.observe(&marka_network::state(cx), |_, _, cx| cx.notify()),
            cx.observe(&marka_bluetooth::state(cx), |_, _, cx| cx.notify()),
            cx.subscribe(&brightness, |_, slider, e: &SliderEvent, cx| match *e {
                SliderEvent::Changed(f) => services::set_brightness(f, cx),
                SliderEvent::Released(f) => {
                    if let Some(min) = services::brightness_floor(cx)
                        && f < min
                    {
                        slider.update(cx, |s, cx| s.set_value(min, cx));
                    }
                }
            }),
            cx.subscribe(&night, |_, night, e: &SliderEvent, cx| match *e {
                SliderEvent::Changed(f) => {
                    if services::preview_night_temp(f, cx) {
                        cx.notify();
                    }
                }
                SliderEvent::Released(_) => {
                    services::save_settings(cx);
                    let f = services::night_frac(&services::settings(cx));
                    night.update(cx, |s, cx| s.set_value(f, cx));
                }
            }),
            cx.observe_in(&live, window, |this, _, window, cx| {
                let v = services::visible(cx);
                if v != this.visible {
                    this.visible = v;
                    // Unverified live: layer-shell resize after the first configure.
                    this.refit(window, cx);
                }
                // Ignored mid-drag by the slider.
                if let Some(f) = services::read_brightness(cx) {
                    this.brightness.update(cx, |s, cx| s.set_value(f, cx));
                }
                cx.notify();
            }),
            cx.observe_global_in::<Theme>(window, |this, window, cx| {
                this.refit(window, cx);
                cx.notify();
            }),
        ];
        // Wakes on each uptime minute boundary, re-reading /proc/uptime.
        let tick = cx.spawn(async move |this, cx| {
            let mut last = up;
            loop {
                let wait = last.map_or(60, |d| 60 - d.as_secs() % 60);
                cx.background_executor()
                    .timer(Duration::from_secs(wait))
                    .await;
                last = read_uptime();
                let text: SharedString = last.map(format_uptime).unwrap_or_default().into();
                let updated = this.update(cx, |menu, cx| {
                    menu.uptime = text;
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        services::clipboard_refresh(cx);
        Self {
            page: Page::Main,
            confirming: None,
            caffeine_menu_open: false,
            brightness,
            night,
            network,
            bluetooth: None,
            user: std::env::var("USER").unwrap_or_default().into(),
            avatar: std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(".face.icon"))
                .filter(|p| p.exists()),
            uptime: up.map(format_uptime).unwrap_or_default().into(),
            themes: Vec::new(),
            visible,
            size: panel_size(visible, &cx.theme().shape),
            focus,
            leaving_network: false,
            _subscriptions: subscriptions,
            _tick: tick,
        }
    }

    fn refit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = panel_size(self.visible, &cx.theme().shape);
        if s != self.size {
            self.size = s;
            window.resize(s);
        }
    }

    pub(crate) fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.leaving_network |= self.page == Page::Network && page != Page::Network;
        self.page = page;
        self.bluetooth = (page == Page::Bluetooth).then(|| {
            let menu = cx.weak_entity();
            let focus = self.focus.clone();
            cx.new(|cx| {
                let back = move |_: &mut Window, cx: &mut App| {
                    menu.update(cx, |menu, cx| menu.set_page(Page::Main, cx))
                        .ok();
                };
                BluetoothPage::new(back, focus, cx)
            })
        });
        if page == Page::Theme {
            self.themes = discover();
        }
        self.confirming = None;
        self.caffeine_menu_open = false;
        cx.notify();
    }

    pub(crate) fn close_caffeine_menu(&mut self, cx: &mut Context<Self>) {
        self.caffeine_menu_open = false;
        cx.notify();
    }

    pub(crate) fn session_click(&mut self, a: Action, window: &mut Window, cx: &mut Context<Self>) {
        if a.needs_confirm() {
            self.confirming = Some(a);
            cx.notify();
        } else {
            self.run(a, window, cx);
        }
    }

    pub(crate) fn cancel_confirm(&mut self, cx: &mut Context<Self>) {
        self.confirming = None;
        cx.notify();
    }

    pub(crate) fn run(&mut self, a: Action, window: &mut Window, cx: &mut Context<Self>) {
        close_window(window, cx);
        cx.defer(move |cx| marka_powermenu::run_action(a, cx));
    }
}

impl Render for QuickMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.leaving_network) {
            // An open password prompt must not outlive its page, or its input keeps focus unseen.
            self.network
                .update(cx, |p, cx| while p.dismiss(window, cx) {});
        }
        let body: Vec<gpui::AnyElement> = match self.page {
            Page::Main => sections::main_page(self, cx),
            Page::NightLight => night::page(self, cx),
            Page::Theme => theme_page::page(self, cx),
            Page::Network => vec![
                sections::page_header(Page::Network, cx)
                    .child(div().flex_1())
                    .child(marka_network::page_actions(cx))
                    .into_any_element(),
                self.network.clone().into_any_element(),
            ],
            Page::Bluetooth => self
                .bluetooth
                .iter()
                .map(|page| page.clone().into_any_element())
                .collect(),
            Page::Audio => vec![
                sections::page_header(Page::Audio, cx).into_any_element(),
                marka_volume::page(cx).into_any_element(),
            ],
            page => sections::sub_page(page, cx),
        };
        let t = cx.theme();
        let (p, s) = (t.palette, t.shape);
        let font = t.font.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(s.gap))
            .p(px(s.gap))
            .rounded(px(s.radius))
            .border(px(s.border_width))
            .border_color(p.border)
            .bg(p.background)
            .text_color(p.foreground)
            .line_height(px(LINE))
            .when_some(font, |d, f| d.font_family(f))
            .track_focus(&self.focus)
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &Close, window, cx| {
                if let Some(bt) = this.bluetooth.clone()
                    && bt.update(cx, |p, cx| p.dismiss(window, cx))
                {
                    return;
                }
                if this.page == Page::Network
                    && this.network.update(cx, |p, cx| p.dismiss(window, cx))
                {
                    return;
                }
                if this.caffeine_menu_open {
                    this.close_caffeine_menu(cx);
                } else if this.confirming.is_some() {
                    this.cancel_confirm(cx);
                } else {
                    close_window(window, cx);
                }
            }))
            .children(body)
    }
}

pub(crate) fn close_window(window: &mut Window, cx: &mut App) {
    window.remove_window();
    cx.global_mut::<Services>().window = None;
}
