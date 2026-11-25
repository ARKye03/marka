use std::path::PathBuf;

use gpui::{
    App, AppContext as _, Bounds, Context, Entity, FocusHandle, IntoElement, KeyBinding, Render,
    SharedString, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, actions, div,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size,
};
use marka_system::{format_uptime, uptime, uptime::PROC_UPTIME};
use marka_ui::{session::Action, slider::Slider, theme};

use crate::layout::{BORDER, LINE, Visible, main_height};
use crate::page::Page;
use crate::{Services, sections};

actions!(quickmenu, [Close]);

const CONTEXT: &str = "QuickMenu";
const WIDTH: f32 = 400.;

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some(CONTEXT))]);
}

pub(crate) fn open_menu(cx: &mut App) -> gpui::Result<WindowHandle<QuickMenu>> {
    let visible = Visible::ALL;
    cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(WIDTH), px(main_height(visible))),
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.quickmenu".into(),
                layer: Layer::Top,
                anchor: Anchor::TOP | Anchor::RIGHT,
                margin: Some((px(theme::GAP), px(theme::GAP), px(0.), px(0.))),
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::OnDemand,
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| QuickMenu::new(visible, window, cx)),
    )
}

pub(crate) struct QuickMenu {
    pub(crate) page: Page,
    pub(crate) confirming: Option<Action>,
    pub(crate) brightness: Entity<Slider>,
    pub(crate) user: SharedString,
    pub(crate) avatar: Option<PathBuf>,
    pub(crate) uptime: SharedString,
    pub(crate) visible: Visible,
    focus: FocusHandle,
}

impl QuickMenu {
    fn new(visible: Visible, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let up = std::fs::read_to_string(PROC_UPTIME)
            .ok()
            .and_then(|s| uptime(&s));
        Self {
            page: Page::Main,
            confirming: None,
            brightness: cx.new(|cx| Slider::new(0.5, cx)),
            user: std::env::var("USER").unwrap_or_default().into(),
            avatar: std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(".face.icon"))
                .filter(|p| p.exists()),
            uptime: up.map(format_uptime).unwrap_or_default().into(),
            visible,
            focus,
        }
    }

    pub(crate) fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.confirming = None;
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body: Vec<gpui::AnyElement> = match self.page {
            Page::Main => sections::main_page(self, cx),
            page => sections::sub_page(page, cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(theme::GAP))
            .p(px(theme::GAP))
            .rounded(px(theme::PILL_RADIUS))
            .border(px(BORDER))
            .border_color(theme::border())
            .bg(theme::bg())
            .text_color(theme::fg())
            .line_height(px(LINE))
            .track_focus(&self.focus)
            .key_context(CONTEXT)
            .on_action(cx.listener(|_, _: &Close, window, cx| close_window(window, cx)))
            .children(body)
    }
}

fn close_window(window: &mut Window, cx: &mut App) {
    window.remove_window();
    cx.global_mut::<Services>().window = None;
}
