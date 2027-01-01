use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext as _, Bounds, Context, Empty, ExternalDragPayload, FileDragPaths,
    FileDropEvent, IntoElement, MouseButton, MouseDownEvent, MouseExitEvent, MouseUpEvent,
    ObjectFit, Pixels, Point, Render, RenderImage, Subscription, Task, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, canvas, div, img,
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
use marka_ui::window_slot;

use crate::services::thumbnail_slot;

pub const SHOW_FOR: Duration = Duration::from_secs(5);
const WIDTH: f32 = 200.;
const MAX_HEIGHT: f32 = 300.;
/// GPUI turns a press into a drag after 2px, which an ordinary click can exceed.
const CLICK_SLOP: f64 = 8.;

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
    let opening = cx.open_window(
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
    window_slot::open(cx, thumbnail_slot, opening, |e, _| {
        log::warn!("capture: open thumbnail: {e}")
    });
}

/// Returns whether an open or still opening thumbnail was closed.
pub fn hide(cx: &mut App) -> bool {
    let handle = thumbnail_slot(cx).handle();
    let dismissed = handle.is_some_and(|h| {
        h.update(cx, |t, window, cx| {
            // GPUI keeps the drag for the whole app, where it would block hover in other windows.
            if t.held.is_some() {
                cx.stop_active_drag(window);
            }
            window.drop_image(t.image.clone()).ok();
            window.remove_window();
        })
        .is_ok()
    });
    window_slot::close(cx, thumbnail_slot) || dismissed
}

#[derive(Clone, Copy)]
enum Hold {
    Press,
    Drag,
}

pub struct Thumbnail {
    image: Arc<RenderImage>,
    path: PathBuf,
    remaining: Duration,
    started: Option<Instant>,
    timer: Option<Task<()>>,
    hovered: bool,
    held: Option<Hold>,
    /// Where the press began; cleared once its drag leaves the window.
    pressed_at: Option<Point<Pixels>>,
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
            hovered: false,
            held: None,
            pressed_at: None,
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

    fn pause(&mut self) {
        if let Some(since) = self.started.take() {
            self.remaining = self.remaining.saturating_sub(since.elapsed());
            self.timer = None;
        }
    }

    fn resume(&mut self, cx: &mut Context<Self>) {
        if !self.hovered && self.held.is_none() && self.started.is_none() {
            self.run(cx);
        }
    }

    fn set_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.hovered = hovered;
        if hovered {
            self.pause();
        } else {
            self.resume(cx);
        }
    }

    /// Closing the window mid-drag would take the drag's source away. The press counts too: GPUI
    /// ends the hover on the first move, before the drag threshold.
    fn hold(&mut self, hold: Hold) {
        self.held = Some(hold);
        self.pause();
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if self.held.take().is_some() {
            self.resume(cx);
        }
    }

    /// Whether a release at `up` ends a drag too short to be meant as one.
    fn is_click(&self, up: Point<Pixels>) -> bool {
        matches!(self.held, Some(Hold::Drag))
            && self
                .pressed_at
                .is_some_and(|from| (up - from).magnitude() <= CLICK_SLOP)
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = xdg_open(&self.path) {
            log::warn!("capture: xdg-open: {e}");
        }
        cx.defer(|cx| {
            hide(cx);
        });
    }

    /// GPUI has no element hook for the end of a drag. A native drag ends with `Ended`; one the
    /// compositor declined, or that never left the window, ends with the button's release,
    /// or with the pointer leaving if the compositor takes it away first.
    fn drag_end_listener(cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let ended = this.clone();
                window.on_mouse_event(move |e: &FileDropEvent, phase, _, cx| {
                    if phase.capture() && matches!(e, FileDropEvent::Ended) {
                        ended.update(cx, |t, cx| t.release(cx));
                    }
                });
                let released = this.clone();
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() {
                        released.update(cx, |t, cx| {
                            let click = e.button == MouseButton::Left && t.is_click(e.position);
                            t.release(cx);
                            if click {
                                t.open(cx);
                            }
                        });
                    }
                });
                window.on_mouse_event(move |_: &MouseExitEvent, phase, window, cx| {
                    if !phase.capture() {
                        return;
                    }
                    // A native drag also takes the pointer away, but leaves no active drag here.
                    let lost = match this.read(cx).held {
                        Some(Hold::Press) => true,
                        Some(Hold::Drag) => cx.stop_active_drag(window),
                        None => false,
                    };
                    if lost {
                        this.update(cx, |t, cx| t.release(cx));
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }
}

impl Render for Thumbnail {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let this = cx.entity();
        let leaving = this.clone();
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
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, _| {
                    this.pressed_at = Some(e.position);
                    this.hold(Hold::Press);
                }),
            )
            .on_click(cx.listener(|this, _, _, cx| this.open(cx)))
            .on_drag(self.path.clone(), move |_, _, _, cx| {
                this.update(cx, |t, _| t.hold(Hold::Drag));
                cx.new(|_| Empty)
            })
            .external_drag_payload(move |path: &PathBuf, _, cx| {
                leaving.update(cx, |t, _| t.pressed_at = None);
                let files = FileDragPaths::new([(path.clone(), false)]);
                Some(ExternalDragPayload::Files(files))
            })
            .child(Self::drag_end_listener(cx))
            .child(
                img(self.image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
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

    fn visual(cx: &mut TestAppContext) -> VisualTestContext {
        let handle = cx.update(|cx| thumbnail_slot(cx).handle().unwrap());
        VisualTestContext::from_window(handle.into(), cx)
    }

    fn at(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    fn press_and_move(vcx: &mut VisualTestContext, to: &[Point<Pixels>]) {
        vcx.simulate_mouse_down(at(10., 10.), MouseButton::Left, Modifiers::default());
        for p in to {
            vcx.simulate_mouse_move(*p, MouseButton::Left, Modifiers::default());
        }
    }

    fn open_after(cx: &mut TestAppContext, wait: Duration) -> bool {
        cx.advance_clock(wait);
        cx.run_until_parked();
        windows(cx) == 1
    }

    const PAST_DEADLINE: Duration = SHOW_FOR.saturating_add(Duration::from_millis(100));

    #[gpui::test]
    fn dragging_out_pauses_the_deadline(cx: &mut TestAppContext) {
        setup(cx);
        show_one(cx);
        let mut vcx = visual(cx);
        press_and_move(&mut vcx, &[at(20., 20.), at(-5., -5.)]);
        assert!(open_after(cx, Duration::from_secs(30)));
        vcx.simulate_event(FileDropEvent::Ended);
        assert!(!open_after(cx, PAST_DEADLINE));
    }

    #[gpui::test]
    fn declined_drag_still_expires(cx: &mut TestAppContext) {
        setup(cx);
        show_one(cx);
        let mut vcx = visual(cx);
        press_and_move(&mut vcx, &[at(20., 20.), at(-5., -5.)]);
        assert!(open_after(cx, Duration::from_secs(30)));
        vcx.simulate_mouse_up(at(-5., -5.), MouseButton::Left, Modifiers::default());
        assert!(!open_after(cx, PAST_DEADLINE));
    }

    #[gpui::test]
    fn dragging_inside_the_thumbnail_pauses_the_deadline(cx: &mut TestAppContext) {
        setup(cx);
        show_one(cx);
        let mut vcx = visual(cx);
        // The first move is under the drag threshold but already ends the hover.
        press_and_move(&mut vcx, &[at(11., 10.), at(20., 20.)]);
        assert!(open_after(cx, Duration::from_secs(30)));
        vcx.simulate_mouse_up(at(20., 20.), MouseButton::Left, Modifiers::default());
        // The release asks for a frame, which brings the hover back.
        vcx.update(|window, cx| window.draw(cx));
        assert!(open_after(cx, PAST_DEADLINE), "still hovered");
        vcx.simulate_mouse_move(at(-5., -5.), None, Modifiers::default());
        assert!(!open_after(cx, PAST_DEADLINE));
    }

    #[gpui::test]
    fn pressing_pauses_the_deadline_before_the_drag_starts(cx: &mut TestAppContext) {
        setup(cx);
        show_one(cx);
        let mut vcx = visual(cx);
        press_and_move(&mut vcx, &[at(11., 10.)]);
        assert!(open_after(cx, Duration::from_secs(30)));
        vcx.simulate_mouse_up(at(-5., -5.), MouseButton::Left, Modifiers::default());
        assert!(!open_after(cx, PAST_DEADLINE));
    }

    #[gpui::test]
    fn a_click_that_slips_past_the_drag_threshold_is_still_a_click(cx: &mut TestAppContext) {
        setup(cx);
        show_one(cx);
        let mut vcx = visual(cx);
        let is_click = |cx: &mut TestAppContext, up| {
            let handle = cx.update(|cx| thumbnail_slot(cx).handle().unwrap());
            handle.read_with(cx, |t, _| t.is_click(up)).unwrap()
        };
        press_and_move(&mut vcx, &[at(14., 10.)]);
        assert!(cx.update(|cx| cx.has_active_drag()));
        assert!(is_click(cx, at(14., 10.)));
        assert!(!is_click(cx, at(20., 20.)));
        vcx.simulate_mouse_move(at(-5., 10.), MouseButton::Left, Modifiers::default());
        assert!(!is_click(cx, at(10., 10.)), "left the window");
    }

    #[gpui::test]
    fn losing_the_pointer_mid_drag_still_expires(cx: &mut TestAppContext) {
        setup(cx);
        for to in [at(11., 10.), at(20., 20.)] {
            show_one(cx);
            let mut vcx = visual(cx);
            press_and_move(&mut vcx, &[to]);
            vcx.simulate_event(MouseExitEvent::default());
            assert!(!cx.update(|cx| cx.has_active_drag()));
            assert!(!open_after(cx, PAST_DEADLINE));
        }
    }

    #[gpui::test]
    fn hiding_mid_drag_ends_the_drag(cx: &mut TestAppContext) {
        setup(cx);
        show_one(cx);
        let mut vcx = visual(cx);
        press_and_move(&mut vcx, &[at(20., 20.)]);
        assert!(cx.update(|cx| cx.has_active_drag()));
        cx.update(hide);
        assert!(!cx.update(|cx| cx.has_active_drag()));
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
