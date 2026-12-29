use gpui::{
    App, Bounds, Context, FocusHandle, IntoElement, KeyBinding, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Render, Subscription, Task, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, actions,
    black, div, img,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point,
    prelude::*,
    px, size,
};
use marka_capture::frame::Frame;
use marka_capture::geom::{self, Drag, Handle, Rect, handle_at, to_buffer, to_global};
use marka_capture::options::{self, Mode, Options};
use marka_capture::record::Target;
use marka_capture::wayland::{CaptureError, Capturer};
use marka_compositor::{Output, Window as CompWindow};
use marka_i18n::{Msg, tr};
use marka_ui::theme::{ActiveTheme, Theme};

use crate::freeze::{self, Scene};
use crate::services::{overlay_slot, state};
use crate::{recording, shot, toolbar};

actions!(capture_overlay, [Cancel, Commit]);

const CONTEXT: &str = "CaptureOverlay";
const SLOP: f32 = 8.;
const HANDLE: f32 = 8.;
const DIM: f32 = 0.45;

pub fn bind_keys(cx: &mut App) {
    let ctx = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("escape", Cancel, ctx),
        KeyBinding::new("enter", Commit, ctx),
    ]);
}

/// What runs once the overlay is gone, possibly after a countdown.
#[derive(Clone, Debug, PartialEq)]
pub enum Pending {
    Shot {
        mode: Mode,
        region: Option<Rect>,
        window: Option<Box<CompWindow>>,
        monitor: Option<Output>,
        logical_w: f32,
    },
    Record(Target),
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Screen,
    Window,
    Region,
}

fn kind(mode: Mode) -> Kind {
    match mode {
        Mode::ShotScreen | Mode::RecordScreen => Kind::Screen,
        Mode::ShotWindow => Kind::Window,
        Mode::ShotRegion | Mode::RecordRegion => Kind::Region,
    }
}

pub fn open_window(
    cx: &mut App,
    scene: Scene,
    mode: Option<Mode>,
    delay: Option<u32>,
) -> Task<gpui::Result<WindowHandle<Overlay>>> {
    // Anchored on all four edges the compositor sets the real size; the monitor's logical size
    // is only the initial request.
    let requested = scene
        .monitor
        .as_ref()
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
                namespace: "marka.capture".into(),
                layer: Layer::Overlay,
                anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                exclusive_zone: Some(px(-1.)),
                keyboard_interactivity: KeyboardInteractivity::Exclusive,
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| Overlay::new(scene, mode, delay, window, cx)),
    )
}

pub struct Overlay {
    scene: Scene,
    mode: Mode,
    region: Option<Rect>,
    preselect: bool,
    drag: Option<Drag>,
    hover: Option<usize>,
    delay: Option<u32>,
    card_open: bool,
    focus: FocusHandle,
    _theme: Subscription,
}

impl Overlay {
    fn new(
        scene: Scene,
        mode: Option<Mode>,
        delay: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mode = mode.unwrap_or(state(cx).read(cx).options.mode);
        Self {
            scene,
            mode,
            region: None,
            preselect: true,
            drag: None,
            hover: None,
            delay,
            card_open: false,
            focus,
            _theme: cx.observe_global::<Theme>(|_, cx| cx.notify()),
        }
    }

    pub fn region(&self) -> Option<Rect> {
        self.region
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn card_open(&self) -> bool {
        self.card_open
    }

    pub fn disabled_reason(&self, mode: Mode, cx: &App) -> Option<&'static str> {
        let capture = state(cx).read(cx);
        if mode == Mode::ShotWindow && self.scene.windows.is_none() {
            Some(tr(Msg::CaptureHyprUnavailable))
        } else if !mode.is_record() {
            None
        } else if capture.recorder_bin.is_none() {
            Some(tr(Msg::CaptureRecorderMissing))
        } else if capture.recording.is_some() {
            Some(tr(Msg::CaptureAlreadyRecording))
        } else {
            None
        }
    }

    pub fn mode_enabled(&self, mode: Mode, cx: &App) -> bool {
        self.disabled_reason(mode, cx).is_none()
    }

    /// Buffer-size text for the selection, from the same crop the screenshot uses.
    pub fn readout(&self, window: &Window) -> Option<String> {
        let px = self.crop(self.region?, window)?;
        Some(format!("{} × {}", px.w, px.h))
    }

    fn crop(&self, r: Rect, window: &Window) -> Option<geom::PxRect> {
        let f = &self.scene.frame;
        let ratio = geom::ratio(f.width, f32::from(window.viewport_size().width));
        to_buffer(r, ratio, f.width, f.height)
    }

    fn bounds(window: &Window) -> Rect {
        let v = window.viewport_size();
        Rect {
            x: 0.,
            y: 0.,
            w: f32::from(v.width),
            h: f32::from(v.height),
        }
    }

    pub(crate) fn dismiss(&mut self, window: &mut Window) {
        window.drop_image(self.scene.image.clone()).ok();
        window.remove_window();
    }

    pub(crate) fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        overlay_slot(cx).clear();
        self.dismiss(window);
    }

    pub(crate) fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if !self.mode_enabled(mode, cx) {
            return;
        }
        self.mode = mode;
        self.hover = None;
        self.drag = None;
        self.preselect = self.region.is_none();
        self.update_options(cx, |o| o.mode = mode);
    }

    pub(crate) fn toggle_card(&mut self, cx: &mut Context<Self>) {
        self.card_open = !self.card_open;
        cx.notify();
    }

    pub(crate) fn close_card(&mut self, cx: &mut Context<Self>) {
        if self.card_open {
            self.card_open = false;
            cx.notify();
        }
    }

    pub(crate) fn update_options(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Options),
    ) {
        let opts = state(cx).update(cx, |c, _| {
            change(&mut c.options);
            c.options.clone()
        });
        if let Err(e) = options::save(&opts, &options::default_path()) {
            log::warn!("capture: save options: {e}");
        }
        cx.notify();
    }

    fn ensure_region(&mut self, window: &Window, cx: &App) {
        let bounds = Self::bounds(window);
        if !self.preselect || bounds.w < 1. {
            return;
        }
        self.preselect = false;
        if kind(self.mode) != Kind::Region || self.region.is_some() {
            return;
        }
        self.region = state(cx)
            .read(cx)
            .options
            .last_region
            .filter(|r| !r.is_empty() && r.clamp_to(bounds) == *r);
    }

    fn cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
    }

    fn on_commit(&mut self, _: &Commit, window: &mut Window, cx: &mut Context<Self>) {
        self.commit(window, cx);
    }

    fn pending(&self, logical_w: f32) -> Option<Pending> {
        let monitor = self.scene.monitor.clone();
        let region = || self.region.filter(|r| !r.is_empty());
        Some(match self.mode {
            Mode::ShotScreen => Pending::Shot {
                mode: self.mode,
                region: None,
                window: None,
                monitor,
                logical_w,
            },
            Mode::ShotRegion => Pending::Shot {
                mode: self.mode,
                region: Some(region()?),
                window: None,
                monitor,
                logical_w,
            },
            Mode::ShotWindow => {
                let c = self.scene.windows.as_ref()?.get(self.hover?)?;
                Pending::Shot {
                    mode: self.mode,
                    region: Some(c.rect),
                    window: Some(Box::new(c.client.clone())),
                    monitor,
                    logical_w,
                }
            }
            Mode::RecordScreen => Pending::Record(match monitor {
                Some(m) => Target::Output(m.name),
                None => Target::Default,
            }),
            Mode::RecordRegion => {
                let origin = monitor.map_or((0, 0), |m| (m.x, m.y));
                let (x, y, w, h) = to_global(region()?, origin);
                Pending::Record(Target::Region { x, y, w, h })
            }
        })
    }

    pub(crate) fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let logical_w = f32::from(window.viewport_size().width);
        let Some(pending) = self.pending(logical_w) else {
            return;
        };
        if let (Kind::Region, Some(r)) = (kind(self.mode), self.region) {
            self.update_options(cx, |o| o.last_region = Some(r));
        }
        let timer = match self.delay {
            Some(secs) => Some(secs),
            None => state(cx).read(cx).options.timer.secs(),
        }
        .filter(|s| *s > 0);
        let frozen = self.scene.frame.clone();
        self.close(window, cx);
        cx.defer(move |cx| match timer {
            Some(secs) => crate::countdown(cx, secs, pending),
            None => run(cx, pending, Some(frozen)),
        });
    }

    fn mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let p = point_of(ev.position);
        match kind(self.mode) {
            Kind::Screen => self.commit(window, cx),
            Kind::Window => {
                self.hover = self.hit(p);
                self.commit(window, cx);
            }
            Kind::Region => {
                self.drag = Some(match self.region.filter(|r| !r.is_empty()) {
                    Some(r) => match handle_at(r, p, SLOP) {
                        Some(handle) => Drag::Resize { handle, start: r },
                        None if r.contains(p) => Drag::Move { grab: p, start: r },
                        None => Drag::New { anchor: p },
                    },
                    None => Drag::New { anchor: p },
                });
                cx.notify();
            }
        }
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let p = point_of(ev.position);
        match kind(self.mode) {
            Kind::Region => {
                if self.drag.is_some() && ev.pressed_button != Some(MouseButton::Left) {
                    self.end_drag(cx);
                } else if let Some(drag) = &self.drag {
                    self.region = Some(geom::apply(drag, p, Self::bounds(window)));
                    cx.notify();
                }
            }
            Kind::Window => {
                let hover = self.hit(p);
                if hover != self.hover {
                    self.hover = hover;
                    cx.notify();
                }
            }
            Kind::Screen => {}
        }
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let drawn = matches!(self.drag, Some(Drag::New { .. }));
        self.end_drag(cx);
        if takes_on_release(self.mode, drawn, self.region) {
            self.commit(window, cx);
        }
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            if self.region.is_some_and(|r| r.is_empty()) {
                self.region = None;
            }
            cx.notify();
        }
    }

    fn hit(&self, p: (f32, f32)) -> Option<usize> {
        marka_capture::windows::hit(self.scene.windows.as_deref()?, p)
    }

    fn clear_rect(&self) -> Option<Rect> {
        match kind(self.mode) {
            Kind::Screen => None,
            Kind::Region => self.region,
            Kind::Window => self
                .scene
                .windows
                .as_ref()
                .and_then(|w| w.get(self.hover?))
                .map(|c| c.rect),
        }
    }
}

fn point_of(p: gpui::Point<Pixels>) -> (f32, f32) {
    (f32::from(p.x), f32::from(p.y))
}

pub(crate) fn dim_rects(clear: Option<Rect>, w: f32, h: f32) -> Vec<Rect> {
    let full = Rect { x: 0., y: 0., w, h };
    let Some(c) = clear.map(|c| c.clamp_to(full)).filter(|c| !c.is_empty()) else {
        return vec![full];
    };
    vec![
        Rect {
            x: 0.,
            y: 0.,
            w,
            h: c.y,
        },
        Rect {
            x: 0.,
            y: c.y + c.h,
            w,
            h: h - (c.y + c.h),
        },
        Rect {
            x: 0.,
            y: c.y,
            w: c.x,
            h: c.h,
        },
        Rect {
            x: c.x + c.w,
            y: c.y,
            w: w - (c.x + c.w),
            h: c.h,
        },
    ]
}

fn at(r: Rect) -> gpui::Div {
    div()
        .absolute()
        .left(px(r.x))
        .top(px(r.y))
        .w(px(r.w))
        .h(px(r.h))
}

/// A freshly drawn screenshot region is taken on release; adjusting one, or a
/// recording region, still waits for Enter.
fn takes_on_release(mode: Mode, drawn: bool, region: Option<Rect>) -> bool {
    mode == Mode::ShotRegion && drawn && region.is_some_and(|r| !r.is_empty())
}

fn handle_center(h: Handle, r: Rect) -> (f32, f32) {
    let fx = match h {
        Handle::W | Handle::NW | Handle::SW => 0.,
        Handle::E | Handle::NE | Handle::SE => 1.,
        Handle::N | Handle::S => 0.5,
    };
    let fy = match h {
        Handle::N | Handle::NW | Handle::NE => 0.,
        Handle::S | Handle::SW | Handle::SE => 1.,
        Handle::E | Handle::W => 0.5,
    };
    (r.x + r.w * fx, r.y + r.h * fy)
}

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_region(window, cx);
        let t = cx.theme().clone();
        let bounds = Self::bounds(window);
        let dim = if kind(self.mode) == Kind::Screen {
            Vec::new()
        } else {
            dim_rects(self.clear_rect(), bounds.w, bounds.h)
        };
        let mut root = div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::on_commit))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .size_full()
            .relative()
            .cursor_crosshair()
            .child(
                div().absolute().top_0().left_0().size_full().child(
                    img(self.scene.image.clone())
                        .size_full()
                        .object_fit(ObjectFit::Fill),
                ),
            )
            .children(dim.into_iter().map(|r| at(r).bg(black().opacity(DIM))));
        match kind(self.mode) {
            Kind::Region => {
                if let Some(r) = self.region.filter(|r| !r.is_empty()) {
                    root = root.child(selection(&t, r, bounds, self.readout(window)));
                }
            }
            Kind::Window => {
                if let Some(r) = self.clear_rect() {
                    root = root.child(at(r).border(px(2.)).border_color(t.palette.primary));
                }
            }
            Kind::Screen => {}
        }
        root.child(toolbar::toolbar(self, &t, cx))
    }
}

fn selection(t: &Theme, r: Rect, bounds: Rect, readout: Option<String>) -> impl IntoElement {
    let label_h = 24.;
    let below = r.y + r.h + t.shape.gap;
    let top = if below + label_h > bounds.h {
        (r.y - label_h - t.shape.gap).max(0.)
    } else {
        below
    };
    div()
        .child(at(r).border(px(1.)).border_color(t.palette.primary))
        .children(Handle::ALL.into_iter().map(|h| {
            let (cx, cy) = handle_center(h, r);
            div()
                .absolute()
                .left(px(cx - HANDLE / 2.))
                .top(px(cy - HANDLE / 2.))
                .size(px(HANDLE))
                .bg(t.palette.primary)
                .border(px(1.))
                .border_color(t.palette.primary_foreground)
        }))
        .children(readout.map(|text| {
            div()
                .absolute()
                .left(px(r.x))
                .top(px(top))
                .h(px(label_h))
                .flex()
                .items_center()
                .px(px(t.shape.padding))
                .rounded(px(t.shape.radius.min(8.)))
                .bg(t.palette.surface)
                .text_xs()
                .text_color(t.palette.foreground)
                .child(text)
        }))
}

pub(crate) fn run(cx: &mut App, pending: Pending, frozen: Option<Frame>) {
    match pending {
        Pending::Record(target) => recording::start(cx, target),
        Pending::Shot {
            mode,
            region,
            window,
            monitor,
            logical_w,
        } => {
            let cursor = state(cx).read(cx).options.show_cursor;
            cx.spawn(async move |cx| {
                let name = monitor.map(|m| m.name);
                match grab(
                    mode,
                    region,
                    window.map(|w| *w),
                    name,
                    logical_w,
                    frozen,
                    cursor,
                )
                .await
                {
                    Ok(frame) => cx.update(|cx| shot::finish(frame, cx)),
                    Err(e) => cx.update(|cx| freeze::fail(cx, &e)),
                }
            })
            .detach();
        }
    }
}

async fn grab(
    mode: Mode,
    region: Option<Rect>,
    window: Option<CompWindow>,
    output: Option<String>,
    logical_w: f32,
    frozen: Option<Frame>,
    cursor: bool,
) -> Result<Frame, CaptureError> {
    let screen = async || match frozen.clone() {
        Some(f) => Ok(f),
        None => Capturer::output(output.clone(), cursor).await,
    };
    let cropped = async || {
        let full = screen().await?;
        let r = region.ok_or_else(|| CaptureError::Failed("no region".into()))?;
        let ratio = geom::ratio(full.width, logical_w);
        let px = to_buffer(r, ratio, full.width, full.height)
            .ok_or_else(|| CaptureError::Failed("empty region".into()))?;
        Ok(full.crop(px))
    };
    match mode {
        Mode::ShotScreen => screen().await,
        Mode::ShotRegion => cropped().await,
        Mode::ShotWindow => {
            if let Some(client) = window {
                match Capturer::toplevel(client, cursor).await {
                    Ok(f) => return Ok(f),
                    Err(CaptureError::NoProtocol | CaptureError::NoMatch) => {}
                    Err(e) => return Err(e),
                }
            }
            cropped().await
        }
        Mode::RecordScreen | Mode::RecordRegion => {
            Err(CaptureError::Failed("not a screenshot mode".into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Weak};

    use gpui::{Modifiers, RenderImage, TestAppContext, VisualTestContext};
    use marka_capture::frame::Format;
    use marka_capture::windows::Candidate;
    use marka_ui::window_slot;

    use super::*;
    use crate::services::{Capture, State};
    use crate::thumbnail::render_image;

    fn monitor() -> Output {
        Output {
            name: "T-1".into(),
            x: 1920,
            y: 0,
            width: 800,
            height: 600,
            scale: 1.,
            focused: true,
            active_workspace: 1,
        }
    }

    fn scene(windows: Option<Vec<Candidate>>) -> (Scene, Weak<RenderImage>) {
        let frame = Frame {
            width: 400,
            height: 300,
            stride: 1600,
            format: Format::Argb8888,
            bytes: vec![255; 400 * 300 * 4].into(),
        };
        let image = Arc::new(render_image(&frame).unwrap());
        let weak = Arc::downgrade(&image);
        let scene = Scene {
            frame,
            image,
            monitor: Some(monitor()),
            windows,
        };
        (scene, weak)
    }

    fn open(
        cx: &mut TestAppContext,
        scene: Scene,
        mode: Mode,
    ) -> (WindowHandle<Overlay>, VisualTestContext) {
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
            let capture = cx.new(|_| Capture::new(Default::default(), None));
            cx.set_global(State(capture));
            bind_keys(cx);
        });
        cx.update(|cx| {
            let opening = open_window(cx, scene, Some(mode), None);
            window_slot::open(cx, overlay_slot, opening, |e, _| panic!("{e}"));
        });
        cx.run_until_parked();
        let handle = cx.update(|cx| overlay_slot(cx).handle()).unwrap();
        let mut vcx = VisualTestContext::from_window(handle.into(), cx);
        draw(&mut vcx);
        (handle, vcx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx));
    }

    fn at(x: f32, y: f32) -> gpui::Point<Pixels> {
        point(px(x), px(y))
    }

    #[gpui::test]
    fn escape_closes_overlay(cx: &mut TestAppContext) {
        let (scene, image) = scene(None);
        let (_, mut vcx) = open(cx, scene, Mode::ShotRegion);
        let vcx = &mut vcx;
        assert!(image.upgrade().is_some());
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert_eq!(vcx.cx.update(|cx| cx.windows().len()), 0);
        assert!(image.upgrade().is_none());
        assert!(vcx.cx.update(|cx| overlay_slot(cx).handle().is_none()));
    }

    #[gpui::test]
    fn close_overlay_drops_the_image_of_an_open_window(cx: &mut TestAppContext) {
        let (scene, image) = scene(None);
        let (_, mut vcx) = open(cx, scene, Mode::ShotRegion);
        let vcx = &mut vcx;
        assert!(vcx.cx.update(freeze::close_overlay));
        vcx.cx.run_until_parked();
        assert_eq!(vcx.cx.update(|cx| cx.windows().len()), 0);
        assert!(image.upgrade().is_none());
        assert!(!vcx.cx.update(freeze::close_overlay));
    }

    #[gpui::test]
    fn overlay_closed_while_opening_leaves_no_window(cx: &mut TestAppContext) {
        let (scene, image) = scene(None);
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
            let capture = cx.new(|_| Capture::new(Default::default(), None));
            cx.set_global(State(capture));
            let opening = open_window(cx, scene, None, None);
            window_slot::open(cx, overlay_slot, opening, |e, _| panic!("{e}"));
            assert!(overlay_slot(cx).is_pending());
            assert!(freeze::close_overlay(cx));
            assert!(!freeze::close_overlay(cx));
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.windows().len()), 0);
        assert!(image.upgrade().is_none());
    }

    #[gpui::test]
    fn overlay_cancelled_before_it_reaches_the_slot_frees_the_image(cx: &mut TestAppContext) {
        let (scene, image) = scene(None);
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
            let capture = cx.new(|_| Capture::new(Default::default(), None));
            cx.set_global(State(capture));
            let opening = open_window(cx, scene, None, None);
            window_slot::open(cx, overlay_slot, opening, |e, _| panic!("{e}"));
        });
        while cx.windows().is_empty() {
            assert!(cx.tick());
        }
        assert!(cx.update(|cx| overlay_slot(cx).is_pending()));
        assert!(cx.update(freeze::close_overlay));
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        assert!(image.upgrade().is_none());
    }

    #[gpui::test]
    fn region_drag_updates_readout(cx: &mut TestAppContext) {
        let (scene, _) = scene(None);
        let (handle, mut vcx) = open(cx, scene, Mode::RecordRegion);
        let vcx = &mut vcx;
        let none = Modifiers::none();
        vcx.simulate_mouse_down(at(100., 100.), MouseButton::Left, none);
        vcx.simulate_mouse_move(at(300., 250.), MouseButton::Left, none);
        vcx.simulate_mouse_up(at(300., 250.), MouseButton::Left, none);
        let expected = Rect {
            x: 100.,
            y: 100.,
            w: 200.,
            h: 150.,
        };
        let (region, readout) = handle
            .update(vcx, |o, window, _| (o.region(), o.readout(window)))
            .unwrap();
        assert_eq!(region, Some(expected));
        let px = to_buffer(expected, 0.5, 400, 300).unwrap();
        assert_eq!(readout, Some(format!("{} × {}", px.w, px.h)));
        assert_eq!(readout.as_deref(), Some("100 × 75"));

        vcx.simulate_mouse_down(at(200., 175.), MouseButton::Left, none);
        vcx.simulate_mouse_move(at(210., 185.), MouseButton::Left, none);
        vcx.simulate_mouse_up(at(210., 185.), MouseButton::Left, none);
        let moved = handle.update(vcx, |o, _, _| o.region()).unwrap();
        assert_eq!(
            moved,
            Some(Rect {
                x: 110.,
                y: 110.,
                w: 200.,
                h: 150.
            })
        );
    }

    #[gpui::test]
    fn release_outside_the_overlay_ends_the_drag(cx: &mut TestAppContext) {
        let (scene, _) = scene(None);
        let (handle, mut vcx) = open(cx, scene, Mode::ShotRegion);
        let vcx = &mut vcx;
        let none = Modifiers::none();
        vcx.simulate_mouse_down(at(100., 100.), MouseButton::Left, none);
        vcx.simulate_mouse_move(at(200., 200.), MouseButton::Left, none);
        // The release landed on an occluding toolbar, so only a button-less move arrives.
        vcx.simulate_mouse_move(at(250., 220.), None, none);
        vcx.simulate_mouse_move(at(400., 400.), None, none);
        let region = handle.update(vcx, |o, _, _| o.region()).unwrap();
        assert_eq!(
            region,
            Some(Rect {
                x: 100.,
                y: 100.,
                w: 100.,
                h: 100.
            })
        );
        assert!(handle.update(vcx, |o, _, _| o.drag.is_none()).unwrap());
    }

    #[gpui::test]
    fn window_mode_disabled_without_hyprland(cx: &mut TestAppContext) {
        let (scene, _) = scene(None);
        let (handle, mut vcx) = open(cx, scene, Mode::ShotRegion);
        let vcx = &mut vcx;
        let enabled = |vcx: &mut VisualTestContext, mode| {
            handle
                .update(vcx, |o, _, cx| o.mode_enabled(mode, cx))
                .unwrap()
        };
        assert!(!enabled(vcx, Mode::ShotWindow));
        assert!(enabled(vcx, Mode::ShotScreen));
        assert!(!enabled(vcx, Mode::RecordScreen));
    }

    #[gpui::test]
    fn window_mode_enabled_with_hyprland(cx: &mut TestAppContext) {
        let (scene, _) = scene(Some(Vec::new()));
        let (handle, mut vcx) = open(cx, scene, Mode::ShotRegion);
        let vcx = &mut vcx;
        let on = handle
            .update(vcx, |o, _, cx| o.mode_enabled(Mode::ShotWindow, cx))
            .unwrap();
        assert!(on);
    }

    #[gpui::test]
    fn commit_needs_a_selection(cx: &mut TestAppContext) {
        let (scene, _) = scene(None);
        let (handle, mut vcx) = open(cx, scene, Mode::RecordRegion);
        let vcx = &mut vcx;
        assert_eq!(handle.update(vcx, |o, _, _| o.pending(800.)).unwrap(), None);
        let none = Modifiers::none();
        vcx.simulate_mouse_down(at(10., 20.), MouseButton::Left, none);
        vcx.simulate_mouse_move(at(110., 70.), MouseButton::Left, none);
        vcx.simulate_mouse_up(at(110., 70.), MouseButton::Left, none);
        let pending = handle.update(vcx, |o, _, _| o.pending(800.)).unwrap();
        assert_eq!(
            pending,
            Some(Pending::Record(Target::Region {
                x: 1930,
                y: 20,
                w: 100,
                h: 50
            }))
        );
    }

    #[gpui::test]
    fn toolbar_renders_with_options_card(cx: &mut TestAppContext) {
        let (scene, _) = scene(Some(Vec::new()));
        let (handle, mut vcx) = open(cx, scene, Mode::ShotWindow);
        let vcx = &mut vcx;
        handle
            .update(vcx, |o, _, cx| {
                o.toggle_card(cx);
                assert!(o.card_open());
            })
            .unwrap();
        draw(vcx);
        handle
            .update(vcx, |o, window, cx| {
                o.mode = Mode::RecordScreen;
                o.hover = Some(0);
                o.close_card(cx);
                assert!(o.readout(window).is_none());
            })
            .unwrap();
        draw(vcx);
    }

    #[test]
    fn only_a_drawn_shot_region_is_taken_on_release() {
        let r = Some(Rect {
            x: 0.,
            y: 0.,
            w: 10.,
            h: 10.,
        });
        assert!(takes_on_release(Mode::ShotRegion, true, r));
        assert!(!takes_on_release(Mode::ShotRegion, false, r));
        assert!(!takes_on_release(Mode::ShotRegion, true, None));
        assert!(!takes_on_release(Mode::RecordRegion, true, r));
    }

    #[test]
    fn dim_surrounds_the_clear_area() {
        let clear = Rect {
            x: 10.,
            y: 20.,
            w: 30.,
            h: 40.,
        };
        let rects = dim_rects(Some(clear), 100., 100.);
        assert_eq!(rects.len(), 4);
        let area: f32 = rects.iter().map(|r| r.w * r.h).sum();
        assert_eq!(area, 100. * 100. - 30. * 40.);
        assert_eq!(dim_rects(None, 100., 80.).len(), 1);
        assert_eq!(dim_rects(Some(Rect::default()), 100., 80.).len(), 1);
    }
}
