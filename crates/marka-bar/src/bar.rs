use std::rc::Rc;

use gpui::{
    AnyView, App, AppContext as _, Bounds, Context, Entity, IntoElement, PlatformDisplay, Render,
    Size, StyleRefinement, Task, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, div,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px,
};
use marka_capture_ui::{Chip, chip};
use marka_network::Indicator;
use marka_ui::{
    theme::{ActiveTheme, BAR_HEIGHT},
    widgets::{icon_button, pill},
};

use crate::{
    app::AppName,
    battery::BatteryPill,
    clock::Clock,
    corners,
    store::CompositorStore,
    workspaces::{Workspaces, workspace_pad_x},
};

pub struct Bar {
    groups: Entity<Groups>,
}

impl Bar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            groups: cx.new(Groups::new),
        }
    }
}

impl Render for Bar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        div()
            .size_full()
            .relative()
            .bg(t.palette.background)
            .text_color(t.palette.foreground)
            .text_sm()
            .when_some(t.font.clone(), |d, f| d.font_family(f))
            // Cached, because each frame of the media pill's wave draws this view again.
            .child(
                self.groups
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
            )
            // Laid over the bar, so it is centred on the screen and not between the groups.
            .child(marka_media::pill(cx))
    }
}

/// The left and right sides of the bar. Everything drawn here must notify when it changes.
struct Groups {
    workspaces: Entity<Workspaces>,
    app: Entity<AppName>,
    battery: Entity<BatteryPill>,
    clock: Entity<Clock>,
    network: Entity<Indicator>,
    capture_chip: Entity<Chip>,
}

impl Groups {
    fn new(cx: &mut Context<Self>) -> Self {
        let store = cx.new(CompositorStore::new);
        let workspaces = cx.new(|cx| Workspaces::new(store.clone(), cx));
        let app = cx.new(|cx| AppName::new(store, cx));
        cx.observe(&app, |_, _, cx| cx.notify()).detach();
        let battery = cx.new(BatteryPill::new);
        cx.observe(&battery, |_, _, cx| cx.notify()).detach();
        let clock = cx.new(Clock::new);
        let network = cx.new(Indicator::new);
        let capture_chip = chip(cx);
        cx.observe(&marka_privacy::state(cx), |_, _, cx| cx.notify())
            .detach();
        Self {
            workspaces,
            app,
            battery,
            clock,
            network,
            capture_chip,
        }
    }
}

impl Render for Groups {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        // Left out entirely without an app or a battery: an empty child would still add a gap.
        let app = self
            .app
            .read(cx)
            .name(cx)
            .is_some()
            .then(|| self.app.clone());
        let battery = self
            .battery
            .read(cx)
            .has_battery()
            .then(|| self.battery.clone());

        div()
            .size_full()
            .flex()
            .items_center()
            .justify_between()
            .px(px(t.shape.padding))
            .on_children_prepainted(|children, window, cx| {
                let [left, right, ..] = children[..] else {
                    return;
                };
                let viewport = window.viewport_size().width;
                marka_media::set_sides(left.right().into(), (viewport - right.left()).into(), cx);
            })
            .child(
                div()
                    .flex()
                    .items_center()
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
                    .children(app),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.shape.gap))
                    .child(
                        div()
                            .id("network")
                            .cursor_pointer()
                            .on_click(|_, _, cx| cx.defer(marka_quickmenu::toggle_network))
                            .child(self.network.clone()),
                    )
                    .child(marka_caffeine::button(cx))
                    .children(privacy_button(cx))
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

/// `None` while nothing is in use: an empty child would still add a gap.
fn privacy_button(cx: &App) -> Option<AnyView> {
    marka_privacy::active(cx).then(|| marka_privacy::button(cx))
}

/// The display showing the bar. `None` until the bar is mapped.
pub(crate) fn bar_display(cx: &mut App) -> Option<Rc<dyn PlatformDisplay>> {
    let bar = cx.windows().into_iter().find_map(|w| w.downcast::<Bar>())?;
    bar.update(cx, |_, window, cx| window.display(cx))
        .ok()
        .flatten()
}

/// Opens the bar again after the compositor closed it, which happens when its display goes away.
pub fn keep_open(cx: &mut App) {
    marka_ui::keep_open::<Bar>(cx, |cx| {
        let opening = open_bar(cx);
        cx.spawn(async move |cx| {
            opening.await?;
            cx.update(corners::reopen);
            Ok(())
        })
    });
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

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use marka_privacy::{Device, User, install_with};

    use super::*;

    #[gpui::test]
    fn button_leaves_no_gap(cx: &mut TestAppContext) {
        cx.update(|cx| {
            install_with(cx, vec![]);
            assert!(!marka_privacy::active(cx));
            assert!(privacy_button(cx).is_none());
            let user = User {
                device: Device::Camera,
                app_name: "Brave".into(),
                icon: None,
                pid: Some(1),
            };
            install_with(cx, vec![user]);
            assert!(marka_privacy::active(cx));
            assert!(privacy_button(cx).is_some());
        });
    }
}
