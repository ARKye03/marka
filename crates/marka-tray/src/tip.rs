use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, IntoElement, Pixels, Render,
    SharedString, Size, TextStyle, Window, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, div, point,
    popup::{PopupAnchor, PopupConstraintAdjustment, PopupGravity, PopupOptions},
    prelude::*,
    px, rems, size,
};
use marka_ui::theme::{ActiveTheme, Shape};
use marka_ui::window_slot::{self, WindowSlot};

use crate::Services;

const MAX_W: f32 = 280.;
const LINE: f32 = 20.;
/// Apps choose the text, so its height needs a limit to stay on screen.
const MAX_LINES: usize = 10;
const FONT_REMS: f32 = 0.875;
/// Keeps rounding to device pixels from wrapping text that was measured to fit.
const SLACK: f32 = 1.;

pub(crate) struct Tip {
    pub(crate) text: SharedString,
}

fn slot(cx: &mut App) -> &mut WindowSlot<Tip> {
    &mut cx.global_mut::<Services>().tip
}

pub(crate) fn close(cx: &mut App) {
    window_slot::close(cx, slot);
}

/// Shows `text` under `anchor`, given in the coordinates of `parent`.
pub(crate) fn open(text: SharedString, anchor: Bounds<Pixels>, parent: &Window, cx: &mut App) {
    let size = measure(&text, parent, cx);
    let options = window_options(parent.window_handle(), anchor, size, &cx.theme().shape);
    let opening = cx.open_window(options, move |window, cx| {
        // The tooltip can cover other icons; the pointer has to reach them through it.
        window.set_input_region(Some(&[]));
        cx.new(|_| Tip { text })
    });
    window_slot::open(cx, slot, opening, |e, _| {
        log::error!("open tray tooltip: {e}")
    });
}

fn window_options(
    parent: AnyWindowHandle,
    anchor_rect: Bounds<Pixels>,
    size: Size<Pixels>,
    s: &Shape,
) -> WindowOptions {
    WindowOptions {
        titlebar: None,
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(0.), px(0.)),
            size,
        })),
        app_id: Some("marka".to_string()),
        window_background: WindowBackgroundAppearance::Transparent,
        focus: false,
        kind: WindowKind::AnchoredPopup(PopupOptions {
            parent,
            anchor_rect,
            anchor: PopupAnchor::Bottom,
            gravity: PopupGravity::Bottom,
            constraint_adjustment: PopupConstraintAdjustment::SLIDE_X
                | PopupConstraintAdjustment::FLIP_Y,
            offset: point(px(0.), px(2. * s.gap)),
            grab: false,
        }),
        ..Default::default()
    }
}

/// Size of the whole window. It has to be right up front: a popup ignores resizes
/// until the compositor has configured it.
fn measure(text: &SharedString, window: &Window, cx: &App) -> Size<Pixels> {
    let t = cx.theme();
    let s = &t.shape;
    let chrome_w = 2. * (s.padding + s.border_width) + SLACK;
    let chrome_h = s.padding + 2. * s.border_width;
    let mut style = TextStyle::default();
    if let Some(font) = &t.font {
        style.font_family = font.clone();
    }
    let lines = window
        .text_system()
        .shape_text(
            text.clone(),
            rems(FONT_REMS).to_pixels(window.rem_size()),
            &[style.to_run(text.len())],
            Some(px(MAX_W - chrome_w)),
            Some(MAX_LINES),
        )
        .inspect_err(|e| log::warn!("measure tray tooltip: {e}"))
        .unwrap_or_default();
    let (mut w, mut h) = (0f32, 0f32);
    for line in &lines {
        let line = line.size(px(LINE));
        w = w.max(line.width.into());
        h += f32::from(line.height);
    }
    size(px((w + chrome_w).ceil()), px((h + chrome_h).ceil()))
}

impl Render for Tip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        div()
            .size_full()
            .px(px(t.shape.padding))
            .py(px(t.shape.padding / 2.))
            .rounded(px(t.shape.inner_radius().max(4.)))
            .border(px(t.shape.border_width))
            .border_color(t.palette.border)
            .bg(t.palette.surface)
            .text_color(t.palette.foreground)
            .text_size(rems(FONT_REMS))
            .line_height(px(LINE))
            .when_some(t.font.clone(), |d, f| d.font_family(f))
            .child(
                div()
                    .debug_selector(|| "tip-text".into())
                    .line_clamp(MAX_LINES)
                    .text_ellipsis()
                    .child(self.text.clone()),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Empty, TestAppContext, VisualTestContext};

    use super::*;
    use crate::button::TrayButton;
    use crate::model::Tray;

    struct Parent;

    impl Render for Parent {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    /// Opens a tooltip; returns the sizes of its window and of the text laid out in it.
    fn show(cx: &mut TestAppContext, text: &'static str) -> (Size<Pixels>, Size<Pixels>) {
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
            let tray = cx.new(|_| Tray::new());
            let button = cx.new(|cx| TrayButton::new(tray.clone(), cx));
            cx.set_global(Services {
                tray,
                button,
                panel: Default::default(),
                tip: Default::default(),
                anchor: Default::default(),
            });
        });
        let parent = cx.add_window(|_, _| Parent);
        parent
            .update(cx, |_, window, cx| {
                open(text.into(), Bounds::default(), window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        let tip = cx.update(|cx| slot(cx).handle()).unwrap();
        let mut cx = VisualTestContext::from_window(tip.into(), cx);
        let window = cx.update(|window, _| window.bounds().size);
        (window, cx.debug_bounds("tip-text").unwrap().size)
    }

    fn chrome_h(cx: &mut TestAppContext) -> Pixels {
        let s = cx.update(|cx| cx.theme().shape);
        px(s.padding + 2. * s.border_width)
    }

    #[gpui::test]
    fn window_fits_each_line_of_short_text(cx: &mut TestAppContext) {
        let (window, text) = show(cx, "Zellij\nZellij · 1 running");
        assert!(window.width < px(MAX_W));
        assert_eq!(text.height, px(2. * LINE));
        assert_eq!(window.height, (text.height + chrome_h(cx)).ceil());
    }

    #[gpui::test]
    fn long_text_wraps_and_is_not_cut(cx: &mut TestAppContext) {
        let (window, text) = show(
            cx,
            "A long status line that cannot possibly fit on one row of the tooltip\nshort",
        );
        assert!(window.width <= px(MAX_W));
        assert!(text.height > px(2. * LINE));
        assert_eq!(window.height, (text.height + chrome_h(cx)).ceil());
    }

    #[gpui::test]
    fn very_long_text_is_limited_in_height(cx: &mut TestAppContext) {
        let words: &str = "word ".repeat(2000).leak();
        let lines: &str = "line\n".repeat(200).leak();
        for long in [words, lines] {
            let (window, text) = show(cx, long);
            assert_eq!(text.height, px(MAX_LINES as f32 * LINE));
            assert_eq!(window.height, (text.height + chrome_h(cx)).ceil());
        }
    }

    #[gpui::test]
    fn popup_hangs_below_the_icon_without_taking_focus(cx: &mut TestAppContext) {
        let parent = cx.add_window(|_, _| Parent).into();
        let anchor = Bounds::new(point(px(5.), px(6.)), size(px(40.), px(40.)));
        let shape = marka_ui::theme::builtin().shape;
        let options = window_options(parent, anchor, size(px(100.), px(30.)), &shape);
        assert!(!options.focus);
        let WindowKind::AnchoredPopup(popup) = options.kind else {
            panic!("not a popup");
        };
        assert_eq!(popup.parent, parent);
        assert_eq!(popup.anchor_rect, anchor);
        assert_eq!(popup.anchor, PopupAnchor::Bottom);
        assert_eq!(popup.gravity, PopupGravity::Bottom);
        assert_eq!(
            popup.constraint_adjustment,
            PopupConstraintAdjustment::SLIDE_X | PopupConstraintAdjustment::FLIP_Y
        );
        assert!(!popup.grab);
    }
}
