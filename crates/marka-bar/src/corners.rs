//! Two concave corners under the bar, at the screen edges.

use gpui::{
    App, Bounds, Context, Global, Hsla, IntoElement, PathBuilder, Pixels, Point, Render, Size,
    Task, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, black, canvas,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px,
};
use marka_ui::{
    settings_store::{self, SettingsStore},
    theme::{ActiveTheme, BAR_HEIGHT, Theme},
    window_slot::{self, WindowSlot},
};

use crate::bar::bar_display;

#[derive(Default)]
struct Service {
    window: WindowSlot<Corners>,
    /// Radius the open or opening surface was last sized for.
    applied: Option<f32>,
}

impl Global for Service {}

fn slot(cx: &mut App) -> &mut WindowSlot<Corners> {
    &mut cx.global_mut::<Service>().window
}

/// Shows the corners and keeps them in step with the settings and theme, which must be set first.
pub fn init(cx: &mut App) {
    cx.set_global(Service::default());
    cx.observe_global::<SettingsStore>(sync).detach();
    cx.observe_global::<Theme>(sync).detach();
    sync(cx);
}

/// Opens the corners again on the bar's new display.
pub(crate) fn reopen(cx: &mut App) {
    if cx.has_global::<Service>() {
        window_slot::close(cx, slot);
        cx.global_mut::<Service>().applied = None;
        sync(cx);
    }
}

fn wanted(on: bool, radius: f32) -> Option<f32> {
    (on && radius > 0.).then_some(radius)
}

fn sync(cx: &mut App) {
    let next = wanted(
        settings_store::settings(cx).bar.corners,
        cx.theme().shape.radius,
    );
    let prev = cx.global::<Service>().applied;
    if prev == next {
        return;
    }
    cx.global_mut::<Service>().applied = next;
    match (prev, next) {
        (_, None) => {
            window_slot::close(cx, slot);
        }
        (None, Some(radius)) => {
            let opening = open(radius, cx);
            window_slot::open(cx, slot, opening, |e, cx| {
                log::warn!("open bar corners: {e}");
                cx.global_mut::<Service>().applied = None;
            });
        }
        (Some(_), Some(radius)) => {
            window_slot::when_open(cx, slot, move |_, window, _| {
                window.resize(surface_size(radius));
            });
        }
    }
}

/// Width 0 lets the compositor pick it. The height is sent as whole pixels, and 0 would be a
/// protocol error, so it rounds up.
fn surface_size(radius: f32) -> Size<Pixels> {
    Size::new(px(0.), px(radius.ceil()))
}

/// The bar's surface is opaque, so a translucent background shows there as if over black.
fn fill(background: Hsla) -> Hsla {
    black().blend(background)
}

fn open(radius: f32, cx: &mut App) -> Task<gpui::Result<WindowHandle<Corners>>> {
    // `None` until the bar is mapped, when the compositor picks the same output for both.
    let display_id = bar_display(cx).map(|d| d.id());
    cx.open_window(
        WindowOptions {
            titlebar: None,
            focus: false,
            display_id,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: surface_size(radius),
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.bar.corners".into(),
                layer: Layer::Top,
                anchor: Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
                // -1 ignores every reserved zone, so a side dock cannot push a corner inwards; the
                // margin clears the bar instead.
                exclusive_zone: Some(px(-1.)),
                margin: Some((px(BAR_HEIGHT), px(0.), px(0.), px(0.))),
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            inactive_frame_interval: None,
            ..Default::default()
        },
        |window, cx| {
            window.set_input_region(Some(&[]));
            cx.new(|_| Corners)
        },
    )
}

struct Corners;

impl Render for Corners {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (radius, color) = (px(t.shape.radius), fill(t.palette.background));
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                paint_corner(window, bounds.origin, radius, color);
                paint_corner(window, bounds.top_right(), -radius, color);
            },
        )
        .size_full()
    }
}

/// Fills between the square corner `at` and its quarter circle. A negative `dx` mirrors it for
/// the right edge.
fn paint_corner(window: &mut Window, at: Point<Pixels>, dx: Pixels, color: Hsla) {
    let r = dx.abs();
    let mut b = PathBuilder::fill();
    b.move_to(at);
    b.line_to(point(at.x + dx, at.y));
    b.arc_to(
        point(r, r),
        px(0.),
        false,
        dx < px(0.),
        point(at.x, at.y + r),
    );
    b.close();
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, px};
    use marka_settings::{Mode, Settings};
    use marka_ui::settings_store;
    use marka_ui::theme::{self, ThemeDef, builtin};

    use super::*;

    #[test]
    fn wanted_needs_the_switch_and_a_radius() {
        assert_eq!(wanted(true, 8.), Some(8.));
        assert_eq!(wanted(true, 0.), None);
        assert_eq!(wanted(false, 8.), None);
    }

    #[test]
    fn fill_is_opaque() {
        let bg = builtin().dark.background;
        assert_eq!(fill(bg), bg);
        assert_eq!(fill(gpui::white().opacity(0.5)).a, 1.);
    }

    fn apply_radius(cx: &mut TestAppContext, radius: f32) {
        let mut def: ThemeDef = builtin().clone();
        def.shape.radius = radius;
        cx.update(|cx| theme::apply(cx, &def, Mode::Dark));
        cx.run_until_parked();
    }

    fn set_corners(cx: &mut TestAppContext, on: bool) {
        cx.update(|cx| settings_store::preview(cx, |s| s.bar.corners = on));
        cx.run_until_parked();
    }

    fn heights(cx: &mut TestAppContext) -> Vec<Pixels> {
        cx.windows()
            .into_iter()
            .map(|w| {
                cx.update_window(w, |_, window, _| window.bounds().size.height)
                    .unwrap()
            })
            .collect()
    }

    fn setup(cx: &mut TestAppContext, radius: f32) {
        cx.update(|cx| {
            let store = SettingsStore::in_memory(Settings::default(), "".into(), None, "".into());
            cx.set_global(store);
        });
        apply_radius(cx, radius);
        cx.update(init);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn surface_follows_the_switch(cx: &mut TestAppContext) {
        setup(cx, 8.);
        assert_eq!(heights(cx), [px(8.)]);
        set_corners(cx, false);
        assert_eq!(heights(cx), []);
        set_corners(cx, true);
        assert_eq!(heights(cx), [px(8.)]);
    }

    #[gpui::test]
    fn surface_follows_the_theme_radius(cx: &mut TestAppContext) {
        setup(cx, 8.);
        let first = cx.windows();
        apply_radius(cx, 12.);
        assert_eq!(cx.windows(), first);
        assert_eq!(heights(cx), [px(12.)]);
        apply_radius(cx, 0.);
        assert_eq!(heights(cx), []);
        apply_radius(cx, 6.);
        assert_eq!(heights(cx), [px(6.)]);
    }

    #[gpui::test]
    fn change_while_opening_is_applied(cx: &mut TestAppContext) {
        setup(cx, 0.);
        cx.update(|cx| {
            let mut def: ThemeDef = builtin().clone();
            def.shape.radius = 8.;
            theme::apply(cx, &def, Mode::Dark);
        });
        cx.update(|cx| assert!(slot(cx).is_pending()));
        apply_radius(cx, 12.);
        assert_eq!(heights(cx), [px(12.)]);
    }

    #[gpui::test]
    fn reopening_replaces_the_surface(cx: &mut TestAppContext) {
        setup(cx, 8.);
        let first = cx.windows();
        cx.update(reopen);
        cx.run_until_parked();
        assert_eq!(heights(cx), [px(8.)]);
        assert_ne!(cx.windows(), first);
    }

    #[gpui::test]
    fn fractional_radius_rounds_the_height_up(cx: &mut TestAppContext) {
        setup(cx, 0.5);
        assert_eq!(heights(cx), [px(1.)]);
    }
}
