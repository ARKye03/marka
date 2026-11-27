use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ashpd::desktop::file_chooser::OpenFileRequest;
use gpui::{AnyElement, App, AsyncApp, Context, Entity, IntoElement, div, prelude::*, px};
use marka_system::{WallState, Wallpaper, bounded};
use marka_ui::{theme::ActiveTheme, widgets::icon_button_state};

use crate::live::{BUS_TIMEOUT, Live, next_burst};
use crate::services::Services;
use crate::view::QuickMenu;

/// The daemon canonicalizes and validates every path, which can take a while for big sets.
const SET_TIMEOUT: Duration = Duration::from_secs(30);
const IMAGE_EXTENSIONS: [&str; 8] = ["png", "jpg", "jpeg", "webp", "gif", "svg", "svgz", "jxl"];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WallUi {
    pub state: Option<WallState>,
    pub busy: bool,
    pub picker_failed: bool,
    pub set_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RowView {
    pub label: String,
    pub counter: Option<String>,
    pub steps: bool,
    pub choose: bool,
}

pub(crate) fn row_view(ui: &WallUi) -> RowView {
    let ready = matches!(ui.state, Some(WallState::Ready { .. }));
    let label = if ui.picker_failed {
        "File picker unavailable".to_owned()
    } else if let Some(e) = &ui.set_error {
        e.clone()
    } else {
        match &ui.state {
            None => "…".to_owned(),
            Some(WallState::NotRunning) => "Wallpaper daemon not running".to_owned(),
            Some(WallState::Ready { current, .. }) => current
                .as_deref()
                .and_then(|p| p.file_name())
                .map_or("None".to_owned(), |n| n.to_string_lossy().into_owned()),
        }
    };
    let mut counter = None;
    let mut steps = false;
    if let Some(WallState::Ready { index, len, .. }) = &ui.state
        && *len > 1
        && !ui.busy
    {
        counter = Some(format!("({}/{len})", index + 1));
        steps = true;
    }
    RowView {
        label,
        counter,
        steps,
        choose: ready && !ui.busy,
    }
}

pub(crate) fn image_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    paths
        .into_iter()
        .filter(|p| {
            p.extension()
                .and_then(OsStr::to_str)
                .is_some_and(|e| IMAGE_EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
        })
        .collect()
}

async fn read(wall: &Wallpaper, live: &Entity<Live>, cx: &mut AsyncApp) {
    match bounded(BUS_TIMEOUT, wall.state()).await {
        Ok(state) => live.update(cx, |l, cx| {
            l.wall.state = Some(state);
            cx.notify();
        }),
        Err(e) => log::warn!("wallpaper: read state: {e}"),
    }
}

pub(crate) fn watch(live: Entity<Live>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let wall = match Wallpaper::connect().await {
            Ok(w) => Arc::new(w),
            Err(e) => {
                log::warn!("wallpaper unavailable: {e}");
                live.update(cx, |l, cx| {
                    l.wall.state = Some(WallState::NotRunning);
                    cx.notify();
                });
                return;
            }
        };
        // Subscribed before the first read so no event falls in the gap.
        let changes = wall.changes().await;
        let client = wall.clone();
        cx.update(|cx| cx.global_mut::<Services>().wall = Some(client));
        read(&wall, &live, cx).await;
        let mut changes = match changes {
            Ok(c) => c,
            Err(e) => return log::warn!("wallpaper changes: {e}"),
        };
        while next_burst(&mut changes).await {
            read(&wall, &live, cx).await;
        }
    })
    .detach();
}

fn set_busy(live: &Entity<Live>, busy: bool, cx: &mut App) {
    live.update(cx, |l, cx| {
        l.wall.busy = busy;
        cx.notify();
    });
}

fn step(forward: bool, cx: &mut App) {
    let s = cx.global::<Services>();
    let (Some(wall), live) = (s.wall.clone(), s.live.clone()) else {
        return;
    };
    set_busy(&live, true, cx);
    cx.spawn(async move |cx| {
        let result = if forward {
            bounded(BUS_TIMEOUT, wall.next()).await
        } else {
            bounded(BUS_TIMEOUT, wall.prev()).await
        };
        if let Err(e) = result {
            log::warn!("wallpaper: step: {e}");
        }
        live.update(cx, |l, cx| {
            l.wall.busy = false;
            cx.notify();
        });
    })
    .detach();
}

pub(crate) fn next(cx: &mut App) {
    step(true, cx);
}

pub(crate) fn prev(cx: &mut App) {
    step(false, cx);
}

/// Asks the portal directly, with no parent window: gpui's picker exports the
/// focused surface through xdg-foreign, and exporting a layer surface is a protocol
/// error that drops marka's whole Wayland connection.
async fn pick() -> ashpd::Result<Option<Vec<PathBuf>>> {
    let request = OpenFileRequest::default()
        .title("Set wallpaper")
        .accept_label("Set wallpaper")
        .multiple(true)
        .send()
        .await?;
    match request.response() {
        Ok(files) => Ok(Some(
            files
                .uris()
                .iter()
                .filter_map(|u| url::Url::parse(u.as_str()).ok()?.to_file_path().ok())
                .collect(),
        )),
        Err(ashpd::Error::Response(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn choose(cx: &mut App) {
    let s = cx.global::<Services>();
    let (Some(wall), live) = (s.wall.clone(), s.live.clone()) else {
        return;
    };
    set_busy(&live, true, cx);
    cx.spawn(async move |cx| {
        let mut failed = None;
        let mut set_error = None;
        match pick().await {
            Ok(Some(paths)) => {
                failed = Some(false);
                let images = image_paths(paths);
                if !images.is_empty()
                    && let Err(e) = bounded(SET_TIMEOUT, wall.set_playlist(&images)).await
                {
                    log::warn!("wallpaper: set playlist: {e}");
                    set_error = Some(e.to_string());
                }
            }
            Ok(None) => {}
            Err(e) => {
                log::warn!("wallpaper: file picker: {e}");
                failed = Some(true);
            }
        }
        live.update(cx, |l, cx| {
            l.wall.busy = false;
            if let Some(f) = failed {
                l.wall.picker_failed = f;
                l.wall.set_error = set_error;
            }
            cx.notify();
        });
    })
    .detach();
}

pub(crate) fn row(cx: &mut Context<QuickMenu>) -> AnyElement {
    let t = cx.theme().clone();
    let p = t.palette;
    let v = row_view(&cx.global::<Services>().live.read(cx).wall);
    let choose_button = icon_button_state(&t, "wall-choose", "icons/image.svg", false, !v.choose)
        .flex_none()
        .gap(px(t.shape.padding))
        .pr(px(t.shape.padding * 2.))
        .text_sm()
        .child("Choose…")
        .when(v.choose, |d| d.on_click(|_, _, cx| choose(cx)));
    let step_button = |id: &'static str, icon: &'static str, f: fn(&mut App)| {
        icon_button_state(&t, id, icon, false, false).on_click(move |_, _, cx| f(cx))
    };
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(t.shape.padding))
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(p.muted_foreground)
                .child("Wallpaper"),
        )
        .child(div().flex_1().min_w_0().text_sm().truncate().child(v.label))
        .children(v.counter.map(|c| {
            div()
                .flex_none()
                .text_xs()
                .text_color(p.muted_foreground)
                .child(c)
        }))
        .when(v.steps, |d| {
            d.child(step_button("wall-prev", "icons/chevron-left.svg", prev))
                .child(step_button("wall-next", "icons/chevron-right.svg", next))
        })
        .child(choose_button)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(current: Option<&str>, index: usize, len: usize) -> Option<WallState> {
        Some(WallState::Ready {
            current: current.map(PathBuf::from),
            index,
            len,
        })
    }

    fn ui(state: Option<WallState>, busy: bool, picker_failed: bool) -> WallUi {
        WallUi {
            state,
            busy,
            picker_failed,
            set_error: None,
        }
    }

    fn view(label: &str, counter: Option<&str>, steps: bool, choose: bool) -> RowView {
        RowView {
            label: label.to_owned(),
            counter: counter.map(str::to_owned),
            steps,
            choose,
        }
    }

    #[test]
    fn row_view_states() {
        let forest = Some("/p/forest.jpg");
        let table = [
            (ui(None, false, false), view("…", None, false, false)),
            (
                ui(Some(WallState::NotRunning), false, false),
                view("Wallpaper daemon not running", None, false, false),
            ),
            (
                ui(ready(None, 0, 0), false, false),
                view("None", None, false, true),
            ),
            (
                ui(ready(forest, 0, 1), false, false),
                view("forest.jpg", None, false, true),
            ),
            (
                ui(ready(forest, 1, 5), false, false),
                view("forest.jpg", Some("(2/5)"), true, true),
            ),
            (
                ui(ready(forest, 1, 5), true, false),
                view("forest.jpg", None, false, false),
            ),
            (
                ui(ready(forest, 0, 1), false, true),
                view("File picker unavailable", None, false, true),
            ),
        ];
        for (ui, want) in table {
            assert_eq!(row_view(&ui), want, "{ui:?}");
        }
    }

    #[test]
    fn set_error_shown_in_label() {
        let mut u = ui(ready(Some("/p/forest.jpg"), 0, 1), false, false);
        u.set_error = Some("not an image".into());
        assert_eq!(row_view(&u).label, "not an image");
    }

    #[test]
    fn image_paths_filters_extensions() {
        let p = |v: &[&str]| v.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(
            image_paths(p(&["a.PNG", "b.txt", "c.jpeg", "d", "e.JXL", "f.svg"])),
            p(&["a.PNG", "c.jpeg", "e.JXL", "f.svg"])
        );
        assert!(image_paths(vec![]).is_empty());
    }
}
