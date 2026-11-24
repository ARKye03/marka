use gpui::{
    App, AppContext as _, Bounds, Context, Entity, IntoElement, Render, SharedString, Size, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, div,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px,
};
use marka_ui::{
    theme::{self, BAR_HEIGHT, GAP, PILL_PAD},
    widgets::{pill, stub_button},
};

use crate::{clock::Clock, store::HyprStore, workspaces::Workspaces};

const TITLE_MAX_W: f32 = 160.;

pub struct Bar {
    store: Entity<HyprStore>,
    workspaces: Entity<Workspaces>,
    clock: Entity<Clock>,
}

impl Bar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let store = cx.new(HyprStore::new);
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        let workspaces = cx.new(|cx| Workspaces::new(store.clone(), cx));
        let clock = cx.new(Clock::new);
        Self {
            store,
            workspaces,
            clock,
        }
    }
}

impl Render for Bar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self
            .store
            .read(cx)
            .state
            .active_title
            .clone()
            .map(SharedString::from);

        div()
            .size_full()
            .flex()
            .items_center()
            .px(px(PILL_PAD))
            .bg(theme::bg())
            .text_color(theme::fg())
            .text_sm()
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_start()
                    .gap(px(GAP))
                    .child(stub_button("apps", "icons/apps.svg"))
                    .children(title.map(|t| {
                        pill().px_2().child(
                            div()
                                .max_w(px(TITLE_MAX_W))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(t),
                        )
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(pill().child(self.workspaces.clone())),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(GAP))
                    .child(stub_button("tray", "icons/tray.svg"))
                    .child(stub_button("volume", "icons/volume.svg"))
                    .child(self.clock.clone())
                    .child(stub_button("power", "icons/power.svg")),
            )
    }
}

pub fn open_bar(cx: &mut App) -> gpui::Result<WindowHandle<Bar>> {
    cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                // Width 0: compositor picks it, since the surface is anchored LEFT | RIGHT.
                size: Size::new(px(0.), px(BAR_HEIGHT)),
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Opaque,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.bar".into(),
                layer: Layer::Top,
                anchor: Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
                exclusive_zone: Some(px(BAR_HEIGHT)),
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        },
        |_, cx| cx.new(Bar::new),
    )
}
