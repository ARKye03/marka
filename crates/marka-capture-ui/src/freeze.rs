use std::sync::Arc;
use std::time::Duration;

use gpui::{App, RenderImage, Task};
use marka_capture::desktop::Note;
use marka_capture::frame::Frame;
use marka_capture::options::Mode;
use marka_capture::wayland::{CaptureError, Capturer};
use marka_capture::windows::{Candidate, candidates};
use marka_hyprland::{Hypr, MonitorInfo, parse_client_rects, parse_monitors};
use marka_system::bounded;

use crate::overlay::{self, Overlay};
use crate::services::state;
use crate::{actions, thumbnail};

pub(crate) const REPAINT: Duration = Duration::from_millis(50);
const HYPR_LIMIT: Duration = Duration::from_secs(1);

pub struct Scene {
    pub frame: Frame,
    pub image: Arc<RenderImage>,
    pub monitor: Option<MonitorInfo>,
    /// `None` when Hyprland is unreachable: window mode is then disabled.
    pub windows: Option<Vec<Candidate>>,
}

pub fn prepare(cx: &mut App) -> Task<Result<Scene, CaptureError>> {
    let hid = thumbnail::hide(cx);
    let cursor = state(cx).read(cx).options.show_cursor;
    cx.spawn(async move |cx| {
        if hid {
            cx.background_executor().timer(REPAINT).await;
        }
        let hypr = Hypr::from_env().ok();
        let monitor = match &hypr {
            Some(h) => focused_monitor(h).await,
            None => None,
        };
        let name = monitor.as_ref().map(|m| m.name.clone());
        let (frame, windows) = smol::future::zip(Capturer::output(name, cursor), async {
            match (&hypr, &monitor) {
                (Some(h), Some(m)) => windows(h, m).await,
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

pub(crate) async fn focused() -> Option<MonitorInfo> {
    focused_monitor(&Hypr::from_env().ok()?).await
}

async fn focused_monitor(hypr: &Hypr) -> Option<MonitorInfo> {
    let json = bounded(HYPR_LIMIT, hypr.request("j/monitors"))
        .await
        .inspect_err(|e| log::warn!("capture: monitors: {e}"))
        .ok()?;
    parse_monitors(&json)
        .inspect_err(|e| log::warn!("capture: monitors: {e}"))
        .ok()?
        .into_iter()
        .find(|m| m.focused)
}

async fn windows(hypr: &Hypr, monitor: &MonitorInfo) -> Option<Vec<Candidate>> {
    let json = bounded(HYPR_LIMIT, hypr.request("j/clients"))
        .await
        .inspect_err(|e| log::warn!("capture: clients: {e}"))
        .ok()?;
    let clients = parse_client_rects(&json)
        .inspect_err(|e| log::warn!("capture: clients: {e}"))
        .ok()?;
    Some(candidates(&clients, monitor))
}

pub fn open(cx: &mut App, mode: Option<Mode>, delay: Option<u32>) {
    let scene = prepare(cx);
    cx.spawn(async move |cx| match scene.await {
        Ok(scene) => cx.update(|cx| {
            close_overlay(cx);
            if let Err(e) = overlay::open_window(cx, scene, mode, delay) {
                log::error!("capture: open overlay: {e}");
            }
        }),
        Err(e) => cx.update(|cx| fail(cx, &e)),
    })
    .detach();
}

pub fn close_overlay(cx: &mut App) -> bool {
    let handle = state(cx).update(cx, |c, _| c.overlay.take());
    let Some(handle) = handle.and_then(|h| h.downcast::<Overlay>()) else {
        return false;
    };
    handle.update(cx, |o, window, _| o.dismiss(window)).is_ok()
}

pub fn toggle(cx: &mut App) {
    if !close_overlay(cx) {
        open(cx, None, None);
    }
}

pub(crate) fn fail(cx: &mut App, e: &CaptureError) {
    let summary = match e {
        CaptureError::NoProtocol | CaptureError::NoDisplay => "Screenshots unavailable",
        _ => "Screenshot failed",
    };
    actions::notify(
        cx,
        Note {
            summary: summary.into(),
            body: e.to_string(),
            image: None,
            file_actions: false,
        },
        None,
    );
}
