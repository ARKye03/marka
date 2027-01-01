use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext as _, Bounds, Context, IntoElement, MouseButton, ObjectFit, Render,
    RenderImage, Subscription, Task, Window, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, div, img,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size,
};
use image::{ImageBuffer, Rgba};
use marka_capture::annotate;
use marka_capture::frame::Frame;
use marka_i18n::{Msg, tr};
use marka_ui::pointer::clear_stale_pointer;
use marka_ui::theme::{ActiveTheme, Theme};
use marka_ui::widgets::pill;
use marka_ui::window_slot;

use crate::ocr;
use crate::services::thumbnail_slot;

pub const SHOW_FOR: Duration = Duration::from_secs(5);
const WIDTH: f32 = 200.;
const MIN_HEIGHT: f32 = 40.;
const MAX_HEIGHT: f32 = 300.;

fn height(w: f32, h: f32) -> f32 {
    (WIDTH * h / w).clamp(MIN_HEIGHT, MAX_HEIGHT)
}

/// GPUI renders `RenderImage` as BGRA, so the packed frame bytes go in unswapped.
pub fn render_image(frame: &Frame) -> Option<RenderImage> {
    let buf = ImageBuffer::<Rgba<u8>, _>::from_raw(frame.width, frame.height, frame.bgra_packed())?;
    Some(RenderImage::new(vec![image::Frame::new(buf)]))
}

pub fn show(cx: &mut App, image: Arc<RenderImage>, path: PathBuf) {
    hide(cx);
    let (w, h) = {
        let s = image.size(0);
        (s.width.0.max(1) as f32, s.height.0.max(1) as f32)
    };
    let gap = cx.theme().shape.gap;
    let opening = cx.open_window(
        WindowOptions {
            titlebar: None,
            focus: false,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(WIDTH), px(height(w, h))),
            })),
            app_id: Some("marka".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "marka.capture.thumbnail".into(),
                layer: Layer::Overlay,
                anchor: Anchor::BOTTOM | Anchor::RIGHT,
                margin: Some((px(0.), px(gap), px(gap), px(0.))),
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            inactive_frame_interval: None,
            ..Default::default()
        },
        |window, cx| {
            clear_stale_pointer(window, cx);
            cx.new(|cx| Thumbnail::new(image, path, cx))
        },
    );
    window_slot::open(cx, thumbnail_slot, opening, |e, _| {
        log::warn!("capture: open thumbnail: {e}")
    });
}

/// Returns whether an open or still opening thumbnail was closed.
pub fn hide(cx: &mut App) -> bool {
    let handle = thumbnail_slot(cx).handle();
    let dismissed = handle.is_some_and(|h| {
        h.update(cx, |t, window, _| {
            window.drop_image(t.image.clone()).ok();
            window.remove_window();
        })
        .is_ok()
    });
    window_slot::close(cx, thumbnail_slot) || dismissed
}

pub struct Thumbnail {
    image: Arc<RenderImage>,
    path: PathBuf,
    hovered: bool,
    remaining: Duration,
    started: Option<Instant>,
    timer: Option<Task<()>>,
    _theme: Subscription,
}

impl Thumbnail {
    fn new(image: Arc<RenderImage>, path: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut t = Self {
            image,
            path,
            hovered: false,
            remaining: SHOW_FOR,
            started: None,
            timer: None,
            _theme: cx.observe_global::<Theme>(|_, cx| cx.notify()),
        };
        t.run(cx);
        t
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        self.started = Some(Instant::now());
        let wait = self.remaining;
        self.timer = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(wait).await;
            cx.update(|cx| {
                hide(cx);
            });
        }));
    }

    fn set_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.hovered = hovered;
        cx.notify();
        if hovered {
            if let Some(since) = self.started.take() {
                self.remaining = self.remaining.saturating_sub(since.elapsed());
                self.timer = None;
            }
        } else if self.started.is_none() {
            self.run(cx);
        }
    }
}

impl Thumbnail {
    /// Not `occlude`d: that would end the thumbnail's hover and hide the button under the pointer.
    fn copy_button(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .absolute()
            .bottom(px(4.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                pill(t)
                    .id("copy-text")
                    .debug_selector(|| "copy-text".into())
                    .py(px(2.))
                    .text_sm()
                    .text_color(t.palette.foreground)
                    .cursor_pointer()
                    .hover(|s| {
                        s.bg(t.palette.primary)
                            .text_color(t.palette.primary_foreground)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        ocr::copy_text(cx, this.path.clone());
                        cx.defer(|cx| {
                            hide(cx);
                        });
                    }))
                    .child(tr(Msg::CaptureCopyText)),
            )
    }
}

impl Render for Thumbnail {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        div()
            .id("capture-thumbnail")
            .size_full()
            .overflow_hidden()
            .rounded(px(t.shape.radius))
            .border(px(t.shape.border_width))
            .border_color(t.palette.border)
            .bg(t.palette.surface)
            .cursor_pointer()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| this.set_hovered(*hovered, cx)))
            .on_click(cx.listener(|this, _, _, cx| {
                let path = this.path.clone();
                cx.background_spawn(async move {
                    if let Err(e) = annotate::open(&path).await {
                        log::warn!("capture: xdg-open: {e}");
                    }
                })
                .detach();
                cx.defer(|cx| {
                    hide(cx);
                });
            }))
            .child(
                img(self.image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
            .when(self.hovered, |d| d.child(self.copy_button(&t, cx)))
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use marka_capture::frame::Format;

    use super::*;
    use crate::services::{Capture, State};

    fn setup(cx: &mut TestAppContext) {
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
            let capture = cx.new(|_| Capture::new(Default::default(), None));
            cx.set_global(State(capture));
        });
    }

    fn image() -> Arc<RenderImage> {
        let frame = Frame {
            width: 2,
            height: 1,
            stride: 8,
            format: Format::Argb8888,
            bytes: [1, 2, 3, 255].repeat(2).into(),
        };
        Arc::new(render_image(&frame).unwrap())
    }

    fn show_one(cx: &mut TestAppContext) {
        cx.update(|cx| show(cx, image(), PathBuf::from("/s/a.png")));
        cx.run_until_parked();
    }

    fn windows(cx: &mut TestAppContext) -> usize {
        cx.update(|cx| cx.windows().len())
    }

    fn hover(cx: &mut TestAppContext, hovered: bool) {
        cx.update(|cx| {
            let handle = thumbnail_slot(cx).handle().unwrap();
            handle
                .update(cx, |t, _, cx| t.set_hovered(hovered, cx))
                .unwrap();
        });
    }

    #[test]
    fn render_image_keeps_bgra_bytes() {
        let img = image();
        assert_eq!(img.as_bytes(0), Some(&[1, 2, 3, 255, 1, 2, 3, 255][..]));
        assert_eq!(img.size(0).width.0, 2);
    }

    #[test]
    fn thin_shots_keep_a_usable_height() {
        assert_eq!(height(1920., 20.), 40.);
        assert_eq!(height(1920., 1080.), 112.5);
        assert_eq!(height(100., 1000.), 300.);
    }

    fn visual(cx: &mut TestAppContext) -> gpui::VisualTestContext {
        let handle = cx.update(|cx| thumbnail_slot(cx).handle().unwrap());
        gpui::VisualTestContext::from_window(handle.into(), cx)
    }

    fn button(cx: &mut gpui::VisualTestContext) -> Option<Bounds<gpui::Pixels>> {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx);
        });
        cx.debug_bounds("copy-text")
    }

    #[gpui::test]
    fn copy_text_shows_only_while_hovered(cx: &mut TestAppContext) {
        setup(cx);
        show_one(cx);
        let mut vcx = visual(cx);
        assert_eq!(button(&mut vcx), None);
        hover(cx, true);
        assert!(button(&mut vcx).is_some());
        hover(cx, false);
        assert_eq!(button(&mut vcx), None);
    }

    #[gpui::test]
    fn pressing_copy_text_is_not_a_click_on_the_thumbnail(cx: &mut TestAppContext) {
        setup(cx);
        show_one(cx);
        hover(cx, true);
        let mut vcx = visual(cx);
        let at = button(&mut vcx).unwrap();
        vcx.simulate_mouse_down(at.center(), gpui::MouseButton::Left, Default::default());
        vcx.simulate_mouse_up(
            point(at.center().x, at.top() - px(10.)),
            gpui::MouseButton::Left,
            Default::default(),
        );
        vcx.run_until_parked();
        assert_eq!(windows(cx), 1);
    }

    #[gpui::test]
    fn expires_after_five_seconds(cx: &mut TestAppContext) {
        setup(cx);
        show_one(cx);
        assert_eq!(windows(cx), 1);
        cx.advance_clock(SHOW_FOR - Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(windows(cx), 1);
        cx.advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        assert_eq!(windows(cx), 0);
    }

    #[gpui::test]
    fn hover_pauses_the_deadline(cx: &mut TestAppContext) {
        setup(cx);
        show_one(cx);
        hover(cx, true);
        cx.advance_clock(Duration::from_secs(30));
        cx.run_until_parked();
        assert_eq!(windows(cx), 1);
        hover(cx, false);
        cx.advance_clock(SHOW_FOR + Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(windows(cx), 0);
    }

    #[gpui::test]
    fn thumbnail_hidden_while_opening_leaves_no_window(cx: &mut TestAppContext) {
        setup(cx);
        let image = image();
        let weak = Arc::downgrade(&image);
        cx.update(|cx| {
            show(cx, image, PathBuf::from("/s/a.png"));
            assert!(thumbnail_slot(cx).is_pending());
            assert!(hide(cx));
            assert!(!hide(cx));
        });
        cx.run_until_parked();
        assert_eq!(windows(cx), 0);
        assert!(weak.upgrade().is_none());
    }

    #[gpui::test]
    fn thumbnail_cancelled_before_it_reaches_the_slot_frees_the_image(cx: &mut TestAppContext) {
        setup(cx);
        let image = image();
        let weak = Arc::downgrade(&image);
        cx.update(|cx| show(cx, image, PathBuf::from("/s/a.png")));
        while windows(cx) == 0 {
            assert!(cx.tick());
        }
        assert!(cx.update(|cx| thumbnail_slot(cx).is_pending()));
        assert!(cx.update(hide));
        cx.run_until_parked();
        assert_eq!(windows(cx), 0);
        assert!(weak.upgrade().is_none());
    }

    #[gpui::test]
    fn hide_reports_and_replaces(cx: &mut TestAppContext) {
        setup(cx);
        assert!(!cx.update(hide));
        show_one(cx);
        show_one(cx);
        assert_eq!(windows(cx), 1);
        assert!(cx.update(hide));
        cx.run_until_parked();
        assert_eq!(windows(cx), 0);
        assert!(!cx.update(hide));
    }
}
