use std::sync::Arc;

use gpui::{
    App, Bounds, Context, FocusHandle, IntoElement, KeyBinding, MouseButton, MouseDownEvent,
    MouseMoveEvent, ObjectFit, Pixels, Point, Render, RenderImage, Subscription, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, actions,
    div, img,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, rgb, size,
};
use marka_capture::frame::Frame;
use marka_hyprland::MonitorInfo;
use marka_ui::settings_store::settings;
use marka_ui::theme::{ActiveTheme, Theme};

use crate::services::{Picker, copy};
use crate::{format, grid, pixel, to_physical};

actions!(colourpicker, [Cancel]);

const CONTEXT: &str = "ColourPicker";
const CELL: f32 = 12.;
const LOUPE: f32 = CELL * 11.;
const PILL: f32 = 24.;
const GAP: f32 = 4.;
const OFFSET: f32 = 24.;

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Cancel, Some(CONTEXT))]);
}

pub(crate) fn open(
    cx: &mut App,
    frame: Frame,
    image: Arc<RenderImage>,
    monitor: Option<&MonitorInfo>,
) -> gpui::Result<WindowHandle<Overlay>> {
    // All four anchors let the compositor set the real size; this is only the initial request.
    let requested = monitor
        .map(|m| size(px(m.width as f32 / m.scale), px(m.height as f32 / m.scale)))
        .unwrap_or_default();
    cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: requested,
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.colourpicker".into(),
                layer: Layer::Overlay,
                anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                // -1: cover other surfaces' exclusive zones (the bar) so the frozen frame maps 1:1.
                exclusive_zone: Some(px(-1.)),
                keyboard_interactivity: KeyboardInteractivity::Exclusive,
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| Overlay::new(frame, image, window, cx)),
    )
}

pub struct Overlay {
    frame: Frame,
    image: Arc<RenderImage>,
    cursor: Option<Point<Pixels>>,
    focus: FocusHandle,
    _theme: Subscription,
}

impl Overlay {
    fn new(
        frame: Frame,
        image: Arc<RenderImage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            frame,
            image,
            cursor: None,
            focus,
            _theme: cx.observe_global::<Theme>(|_, cx| cx.notify()),
        }
    }

    pub(crate) fn dismiss(&mut self, window: &mut Window) {
        window.drop_image(self.image.clone()).ok();
        window.remove_window();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.global_mut::<Picker>().window = None;
        self.dismiss(window);
    }

    fn sample_at(&self, pos: Point<Pixels>, window: &Window) -> (i32, i32) {
        to_physical(
            (f32::from(pos.x), f32::from(pos.y)),
            self.frame.width,
            f32::from(window.viewport_size().width),
        )
    }

    fn cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
    }

    fn right_click(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
    }

    fn pick(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (x, y) = self.sample_at(ev.position, window);
        let value = format(pixel(&self.frame, x, y), settings(cx).picker.format);
        self.close(window, cx);
        copy(cx, value);
    }

    fn track(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.cursor = Some(ev.position);
        cx.notify();
    }

    fn loupe(&self, pos: Point<Pixels>, window: &Window, cx: &App) -> impl IntoElement {
        let t = cx.theme();
        let (x, y) = self.sample_at(pos, window);
        let cells = grid(&self.frame, x, y);
        let value = format(cells[5][5], settings(cx).picker.format);
        let view = window.viewport_size();
        let (left, top) = place(
            (f32::from(pos.x), f32::from(pos.y)),
            (f32::from(view.width), f32::from(view.height)),
            (LOUPE, LOUPE + GAP + PILL),
        );
        let swatch = |c: [u8; 3]| rgb(u32::from_be_bytes([0, c[0], c[1], c[2]]));
        div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .flex()
            .flex_col()
            .gap(px(GAP))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(px(t.shape.radius.min(8.)))
                    .border(px(t.shape.border_width))
                    .border_color(t.palette.border)
                    .children(cells.iter().enumerate().map(|(r, row)| {
                        div()
                            .flex()
                            .children(row.iter().enumerate().map(|(c, &px_)| {
                                div()
                                    .size(px(CELL))
                                    .bg(swatch(px_))
                                    .when(r == 5 && c == 5, |d| {
                                        d.border(px(1.)).border_color(t.palette.primary)
                                    })
                            }))
                    })),
            )
            .child(
                div()
                    .w(px(LOUPE))
                    .h(px(PILL))
                    .flex()
                    .items_center()
                    .gap(px(GAP))
                    .px(px(t.shape.padding))
                    .rounded(px(t.shape.radius.min(8.)))
                    .bg(t.palette.surface)
                    .text_xs()
                    .text_color(t.palette.foreground)
                    .child(div().size(px(CELL)).rounded(px(2.)).bg(swatch(cells[5][5])))
                    .child(value),
            )
    }
}

/// Offset right/down from the cursor, flipped left/up on an axis where it would leave the view.
fn place(cursor: (f32, f32), view: (f32, f32), size: (f32, f32)) -> (f32, f32) {
    let axis = |c: f32, v: f32, s: f32| {
        if c + OFFSET + s > v {
            (c - OFFSET - s).max(0.)
        } else {
            c + OFFSET
        }
    };
    (
        axis(cursor.0, view.0, size.0),
        axis(cursor.1, view.1, size.1),
    )
}

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let loupe = self.cursor.map(|pos| self.loupe(pos, window, cx));
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::cancel))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::pick))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::right_click))
            .on_mouse_move(cx.listener(Self::track))
            .size_full()
            .relative()
            .cursor_crosshair()
            .child(
                div().absolute().top_0().left_0().size_full().child(
                    img(self.image.clone())
                        .size_full()
                        .object_fit(ObjectFit::Fill),
                ),
            )
            .children(loupe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loupe_sits_right_below_the_cursor() {
        assert_eq!(place((10., 10.), (1000., 800.), (132., 160.)), (34., 34.));
    }

    #[test]
    fn loupe_flips_at_the_edges() {
        assert_eq!(
            place((950., 700.), (1000., 800.), (132., 160.)),
            (794., 516.)
        );
        assert_eq!(place((950., 10.), (1000., 800.), (132., 160.)), (794., 34.));
    }
}
