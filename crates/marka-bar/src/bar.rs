use gpui::{
    App, AppContext as _, Bounds, Context, Entity, IntoElement, Render, Size, Task, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, div,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px,
};
use marka_apps::Matcher;
use marka_capture_ui::{Chip, chip};
use marka_network::Indicator;
use marka_runner::AppIndex;
use marka_ui::{
    theme::{ActiveTheme, BAR_HEIGHT},
    widgets::{icon_button, pill},
};

use crate::{
    app::app_name,
    battery::BatteryPill,
    clock::Clock,
    store::CompositorStore,
    workspaces::{Workspaces, workspace_pad_x},
};

const NAME_MAX_W: f32 = 160.;

pub struct Bar {
    store: Entity<CompositorStore>,
    matcher: Matcher,
    workspaces: Entity<Workspaces>,
    battery: Entity<BatteryPill>,
    clock: Entity<Clock>,
    network: Entity<Indicator>,
    capture_chip: Entity<Chip>,
}

impl Bar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let store = cx.new(CompositorStore::new);
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        // The index is only set after the bar opens, so the first pass may find none.
        cx.observe_global::<AppIndex>(|this, cx| {
            this.matcher = matcher(cx);
            cx.notify();
        })
        .detach();
        let workspaces = cx.new(|cx| Workspaces::new(store.clone(), cx));
        let battery = cx.new(BatteryPill::new);
        cx.observe(&battery, |_, _, cx| cx.notify()).detach();
        let clock = cx.new(Clock::new);
        let network = cx.new(Indicator::new);
        let capture_chip = chip(cx);
        Self {
            store,
            matcher: matcher(cx),
            workspaces,
            battery,
            clock,
            network,
            capture_chip,
        }
    }
}

fn matcher(cx: &App) -> Matcher {
    Matcher::new(cx.try_global::<AppIndex>().map_or(&[], |i| &i.apps))
}

impl Render for Bar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let state = &self.store.read(cx).state;
        let name = state
            .active_id
            .is_some()
            .then(|| app_name(state.active_class.as_deref(), &self.matcher));
        // Left out entirely without a battery: an empty child would still add a gap.
        let battery = self
            .battery
            .read(cx)
            .has_battery()
            .then(|| self.battery.clone());

        div()
            .size_full()
            .flex()
            .items_center()
            .px(px(t.shape.padding))
            .bg(t.palette.background)
            .text_color(t.palette.foreground)
            .text_sm()
            .when_some(t.font.clone(), |d, f| d.font_family(f))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_start()
                    .gap(px(t.shape.gap))
                    .child(icon_button(&t, "apps", "icons/apps.svg", |_, _, cx| {
                        // Deferred: the runner opens/closes a window, which shouldn't happen mid-dispatch of the bar's click.
                        cx.defer(marka_runner::toggle)
                    }))
                    .child(
                        pill(&t)
                            .h(px(t.shape.control_height()))
                            .px(px(workspace_pad_x(&t.shape)))
                            .child(self.workspaces.clone()),
                    )
                    .children(name.map(|name| {
                        pill(&t).h(px(t.shape.control_height())).px_2().child(
                            div()
                                .max_w(px(NAME_MAX_W))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(name),
                        )
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(t.shape.gap))
                    .child(
                        div()
                            .id("network")
                            .cursor_pointer()
                            .on_click(|_, _, cx| cx.defer(marka_quickmenu::toggle_network))
                            .child(self.network.clone()),
                    )
                    .child(marka_caffeine::button(cx))
                    .child(self.capture_chip.clone())
                    .child(marka_tray::button(cx))
                    .children(battery)
                    .child(self.clock.clone())
                    .child(icon_button(&t, "power", "icons/power.svg", |_, _, cx| {
                        cx.defer(marka_quickmenu::toggle)
                    })),
            )
    }
}

pub fn open_bar(cx: &mut App) -> Task<gpui::Result<WindowHandle<Bar>>> {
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
            inactive_frame_interval: None,
            ..Default::default()
        },
        |_, cx| cx.new(Bar::new),
    )
}
