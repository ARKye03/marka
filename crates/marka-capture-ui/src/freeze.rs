use marka_i18n::{Msg, tr};
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, RenderImage, Task};
use marka_capture::desktop::Note;
use marka_capture::frame::Frame;
use marka_capture::options::Mode;
use marka_capture::wayland::{CaptureError, Capturer};
use marka_capture::windows::{Candidate, candidates};
use marka_compositor::{Compositor, Output};
use marka_system::bounded;
use marka_ui::window_slot;

use crate::overlay;
use crate::services::{overlay_slot, state};
use crate::{actions, thumbnail};

pub(crate) const REPAINT: Duration = Duration::from_millis(50);
const COMP_LIMIT: Duration = Duration::from_secs(1);

pub struct Scene {
    pub frame: Frame,
    pub image: Arc<RenderImage>,
    pub monitor: Option<Output>,
    /// `None` when the compositor is unreachable: window mode is then disabled.
    pub windows: Option<Vec<Candidate>>,
}

pub fn prepare(cx: &mut App) -> Task<Result<Scene, CaptureError>> {
    let hid = thumbnail::hide(cx);
    let cursor = state(cx).read(cx).options.show_cursor;
    cx.spawn(async move |cx| {
        if hid {
            cx.background_executor().timer(REPAINT).await;
        }
        let comp = Compositor::detect();
        let monitor = match &comp {
            Some(c) => focused_output(c).await,
            None => None,
        };
        let name = monitor.as_ref().map(|m| m.name.clone());
        let (frame, windows) = smol::future::zip(Capturer::output(name, cursor), async {
            match (&comp, &monitor) {
                (Some(c), Some(m)) => windows(c, m).await,
                _ => None,
            }
        })
        .await;
        let frame = frame?;
        let shown = frame.clone();
        let image = cx
            .background_executor()
            .spawn(async move { thumbnail::render_image(&shown) })
            .await
            .ok_or_else(|| CaptureError::Failed("unusable frame".into()))?;
        Ok(Scene {
            frame,
            image: Arc::new(image),
            monitor,
            windows,
        })
    })
}

pub(crate) async fn focused() -> Option<Output> {
    focused_output(&Compositor::detect()?).await
}

async fn focused_output(comp: &Compositor) -> Option<Output> {
    bounded(COMP_LIMIT, comp.outputs())
        .await
        .inspect_err(|e| log::warn!("capture: outputs: {e}"))
        .ok()?
        .into_iter()
        .find(|o| o.focused)
}

async fn windows(comp: &Compositor, output: &Output) -> Option<Vec<Candidate>> {
    let clients = bounded(COMP_LIMIT, comp.windows())
        .await
        .inspect_err(|e| log::warn!("capture: windows: {e}"))
        .ok()?;
    Some(candidates(&clients, output))
}

pub fn open(cx: &mut App, mode: Option<Mode>, delay: Option<u32>) {
    let scene = prepare(cx);
    cx.spawn(async move |cx| match scene.await {
        Ok(scene) => cx.update(|cx| {
            close_overlay(cx);
            let opening = overlay::open_window(cx, scene, mode, delay);
            window_slot::open(cx, overlay_slot, opening, |e, _| {
                log::error!("capture: open overlay: {e}")
            });
        }),
        Err(e) => cx.update(|cx| fail(cx, &e)),
    })
    .detach();
}

/// Returns whether an open or still opening overlay was closed.
pub fn close_overlay(cx: &mut App) -> bool {
    let handle = overlay_slot(cx).handle();
    let dismissed = handle.is_some_and(|h| h.update(cx, |o, window, _| o.dismiss(window)).is_ok());
    window_slot::close(cx, overlay_slot) || dismissed
}

pub fn toggle(cx: &mut App) {
    if !close_overlay(cx) {
        open(cx, None, None);
    }
}

pub(crate) fn fail(cx: &mut App, e: &CaptureError) {
    let summary = match e {
        CaptureError::NoProtocol | CaptureError::NoDisplay => tr(Msg::CaptureShotUnavailable),
        _ => tr(Msg::CaptureShotFailed),
    };
    actions::notify(
        cx,
        Note {
            summary: summary.into(),
            body: e.message(),
            image: None,
            file_actions: false,
        },
        None,
    );
}
