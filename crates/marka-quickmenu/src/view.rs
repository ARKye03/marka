use std::path::PathBuf;

use gpui::{
    App, AppContext as _, Bounds, Context, Entity, FocusHandle, IntoElement, KeyBinding, Pixels,
    Render, SharedString, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, actions, div,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size,
};
use marka_system::{format_uptime, uptime, uptime::PROC_UPTIME};
use marka_ui::{session::Action, slider::Slider, theme};

use crate::page::Page;
use crate::{Services, sections};

actions!(quickmenu, [Close]);

const CONTEXT: &str = "QuickMenu";
const WIDTH: f32 = 400.;
/// Taller than the main page so the first layout is unconstrained; resized after measuring.
const INITIAL_H: f32 = 700.;

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some(CONTEXT))]);
}

pub(crate) fn open_menu(cx: &mut App) -> gpui::Result<WindowHandle<QuickMenu>> {
    cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(WIDTH), px(INITIAL_H)),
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
        |window, cx| cx.new(|cx| QuickMenu::new(window, cx)),
    )
}

pub(crate) struct QuickMenu {
    pub(crate) page: Page,
    pub(crate) confirming: Option<Action>,
    pub(crate) brightness: Entity<Slider>,
    pub(crate) user: SharedString,
    pub(crate) avatar: Option<PathBuf>,
    pub(crate) uptime: SharedString,
    focus: FocusHandle,
    height: Option<Pixels>,
}

impl QuickMenu {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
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
            focus,
            height: None,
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
        let measured = self.height.is_some();
        let content = div()
            .w_full()
            .map(|s| if measured { s.flex_1() } else { s.flex_none() })
            .flex()
            .flex_col()
            .gap(px(theme::GAP))
            .p(px(theme::GAP))
            .rounded(px(theme::PILL_RADIUS))
            .border_1()
            .border_color(theme::border())
            .bg(theme::bg())
            .text_color(theme::fg())
            .children(body);

        let mut root = div();
        if !measured {
            // One-shot: size the window to the main page's natural height.
            let weak = cx.entity().downgrade();
            root = root.on_children_prepainted(move |bounds, window, cx| {
                let Some(h) = bounds.first().map(|b| b.size.height) else {
                    return;
                };
                let weak = weak.clone();
                window.defer(cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        if this.height.is_none() {
                            this.height = Some(h);
                            window.resize(size(px(WIDTH), h));
                            cx.notify();
                        }
                    });
                });
            });
        }
        root.size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .key_context(CONTEXT)
            .on_action(cx.listener(|_, _: &Close, window, cx| close_window(window, cx)))
            .child(content)
    }
}

fn close_window(window: &mut Window, cx: &mut App) {
    window.remove_window();
    cx.global_mut::<Services>().window = None;
}
