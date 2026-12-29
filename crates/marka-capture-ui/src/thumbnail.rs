use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext as _, Bounds, Context, IntoElement, ObjectFit, Render, RenderImage,
    Subscription, Task, Window, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, div, img,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size,
};
use image::{ImageBuffer, Rgba};
use marka_capture::desktop::xdg_open;
use marka_capture::frame::Frame;
use marka_ui::pointer::clear_stale_pointer;
use marka_ui::theme::{ActiveTheme, Theme};

use crate::services::state;

pub const SHOW_FOR: Duration = Duration::from_secs(5);
const WIDTH: f32 = 200.;
const MAX_HEIGHT: f32 = 300.;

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
    let height = (WIDTH * h / w).clamp(1., MAX_HEIGHT);
    let gap = cx.theme().shape.gap;
    let opened = cx.open_window(
        WindowOptions {
            titlebar: None,
            focus: false,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(WIDTH), px(height)),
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
    match opened {
        Ok(handle) => state(cx).update(cx, |c, _| c.thumbnail = Some(handle.into())),
        Err(e) => log::warn!("capture: open thumbnail: {e}"),
    }
}

pub fn hide(cx: &mut App) -> bool {
    let handle = state(cx).update(cx, |c, _| c.thumbnail.take());
    let Some(handle) = handle.and_then(|h| h.downcast::<Thumbnail>()) else {
        return false;
    };
    handle
        .update(cx, |t, window, _| {
            window.drop_image(t.image.clone()).ok();
            window.remove_window();
        })
        .is_ok()
}

pub struct Thumbnail {
    image: Arc<RenderImage>,
    path: PathBuf,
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
                if let Err(e) = xdg_open(&this.path) {
                    log::warn!("capture: xdg-open: {e}");
                }
                cx.defer(|cx| {
                    hide(cx);
                });
            }))
            .child(
                img(self.image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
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
            let handle = state(cx).read(cx).thumbnail.unwrap();
            handle
                .downcast::<Thumbnail>()
                .unwrap()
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

    #[gpui::test]
    fn expires_after_five_seconds(cx: &mut TestAppContext) {
        setup(cx);
        show_one(cx);
        assert_eq!(windows(cx), 1);
        cx.executor()
            .advance_clock(SHOW_FOR - Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(windows(cx), 1);
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        assert_eq!(windows(cx), 0);
    }

    #[gpui::test]
    fn hover_pauses_the_deadline(cx: &mut TestAppContext) {
        setup(cx);
        show_one(cx);
        hover(cx, true);
        cx.executor().advance_clock(Duration::from_secs(30));
        cx.run_until_parked();
        assert_eq!(windows(cx), 1);
        hover(cx, false);
        cx.executor()
            .advance_clock(SHOW_FOR + Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(windows(cx), 0);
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
