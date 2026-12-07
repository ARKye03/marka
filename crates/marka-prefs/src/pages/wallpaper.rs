use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AsyncApp, Context, IntoElement, Render, SharedString, Task, WeakEntity, Window, div,
    prelude::*, px,
};
use marka_i18n::{Msg, tr};
use marka_system::{BUS_TIMEOUT, Output, WallState, Wallpaper, bounded, next_burst};
use marka_ui::segmented::segmented;
use marka_ui::theme::ActiveTheme;

use super::{label, text_button};
use crate::wall::{image_paths, pick};

/// The daemon canonicalizes and validates every path, which can take a while for big sets.
const SET_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FillMode {
    Fill,
    Fit,
    Center,
    Tile,
}

impl FillMode {
    const ALL: [FillMode; 4] = [
        FillMode::Fill,
        FillMode::Fit,
        FillMode::Center,
        FillMode::Tile,
    ];

    fn as_str(self) -> &'static str {
        match self {
            FillMode::Fill => "fill",
            FillMode::Fit => "fit",
            FillMode::Center => "center",
            FillMode::Tile => "tile",
        }
    }

    fn label(self) -> &'static str {
        tr(match self {
            FillMode::Fill => Msg::PrefsWallpaperFill,
            FillMode::Fit => Msg::PrefsWallpaperFit,
            FillMode::Center => Msg::PrefsWallpaperCenter,
            FillMode::Tile => Msg::PrefsWallpaperTile,
        })
    }

    fn parse(s: &str) -> Option<FillMode> {
        FillMode::ALL.into_iter().find(|m| m.as_str() == s)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct WallUi {
    pub state: Option<WallState>,
    pub mode: Option<FillMode>,
    pub outputs: Vec<Output>,
    pub busy: bool,
    pub picker_failed: bool,
    pub set_error: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct OutputView {
    pub name: String,
    pub description: String,
    pub drawn: String,
    pub can_pin: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct WallView {
    pub notice: Option<String>,
    pub current: String,
    pub counter: Option<String>,
    pub steps: bool,
    pub controls: bool,
    pub outputs: Vec<OutputView>,
}

fn file_name(p: &Path) -> Option<String> {
    p.file_name().map(|n| n.to_string_lossy().into_owned())
}

pub(crate) fn view(ui: &WallUi) -> WallView {
    let (ready, current, index, len) = match &ui.state {
        Some(WallState::Ready {
            current,
            index,
            len,
        }) => (true, current.as_deref(), *index, *len),
        _ => (false, None, 0, 0),
    };
    let controls = ready && !ui.busy;
    let notice = if matches!(ui.state, Some(WallState::NotRunning)) {
        Some(tr(Msg::PrefsWallpaperNotRunning).to_owned())
    } else if ui.picker_failed {
        Some(tr(Msg::PrefsWallpaperPickerUnavailable).to_owned())
    } else {
        ui.set_error.clone()
    };
    let current_name = match &ui.state {
        None => "…".to_owned(),
        _ => current
            .and_then(file_name)
            .unwrap_or_else(|| tr(Msg::PrefsWallpaperNone).to_owned()),
    };
    let steps = controls && len > 1;
    let outputs = if ready {
        ui.outputs
            .iter()
            .map(|(name, description, drawn, ..)| OutputView {
                name: name.clone(),
                description: description.clone(),
                drawn: file_name(Path::new(drawn))
                    .unwrap_or_else(|| tr(Msg::PrefsWallpaperNone).to_owned()),
                can_pin: controls && current.is_some_and(|c| c != Path::new(drawn)),
            })
            .collect()
    } else {
        Vec::new()
    };
    WallView {
        notice,
        current: current_name,
        counter: steps.then(|| format!("({}/{len})", index + 1)),
        steps,
        controls,
        outputs,
    }
}

fn warn_default<T: Default>(what: &str, r: Result<T, String>) -> T {
    r.unwrap_or_else(|e| {
        log::warn!("wallpaper: read {what}: {e}");
        T::default()
    })
}

async fn refresh(wall: &Wallpaper, this: &WeakEntity<WallPage>, cx: &mut AsyncApp) -> bool {
    let state = bounded(BUS_TIMEOUT, wall.state()).await;
    let (mode, outputs) = if matches!(state, Ok(WallState::Ready { .. })) {
        let got = warn_default("mode", bounded(BUS_TIMEOUT, wall.get("")).await.map(Some));
        let outputs = warn_default("outputs", bounded(BUS_TIMEOUT, wall.outputs()).await);
        (got.and_then(|(_, m)| FillMode::parse(&m)), outputs)
    } else {
        (None, Vec::new())
    };
    this.update(cx, |page, cx| {
        match state {
            Ok(s) => {
                page.ui.state = Some(s);
                page.ui.mode = mode;
                page.ui.outputs = outputs;
            }
            Err(e) => log::warn!("wallpaper: read state: {e}"),
        }
        cx.notify();
    })
    .is_ok()
}

#[derive(Default)]
pub(crate) struct WallPage {
    ui: WallUi,
    client: Option<Arc<Wallpaper>>,
    task: Option<Task<()>>,
}

impl WallPage {
    /// Connects and follows the daemon until the view is dropped. Idempotent.
    pub(crate) fn start(&mut self, cx: &mut Context<Self>) {
        if self.task.is_some() {
            return;
        }
        self.task = Some(cx.spawn(async move |this, cx| {
            let wall = match bounded(BUS_TIMEOUT, Wallpaper::connect()).await {
                Ok(w) => Arc::new(w),
                Err(e) => {
                    log::warn!("wallpaper unavailable: {e}");
                    this.update(cx, |page, cx| {
                        page.ui.state = Some(WallState::NotRunning);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            // Subscribed before the first read so no event falls in the gap.
            let changes = bounded(BUS_TIMEOUT, wall.changes()).await;
            let client = wall.clone();
            if this
                .update(cx, |page, _| page.client = Some(client))
                .is_err()
            {
                return;
            }
            if !refresh(&wall, &this, cx).await {
                return;
            }
            let mut changes = match changes {
                Ok(c) => c,
                Err(e) => return log::warn!("wallpaper changes: {e}"),
            };
            while next_burst(&mut changes).await {
                if !refresh(&wall, &this, cx).await {
                    return;
                }
            }
        }));
    }

    fn client_when_ready(&mut self, cx: &mut Context<Self>) -> Option<Arc<Wallpaper>> {
        let wall = self.client.clone().filter(|_| view(&self.ui).controls)?;
        self.ui.busy = true;
        cx.notify();
        Some(wall)
    }

    fn run(
        &mut self,
        cx: &mut Context<Self>,
        call: impl AsyncFnOnce(Arc<Wallpaper>) -> Result<(), String> + 'static,
    ) {
        let Some(wall) = self.client_when_ready(cx) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = call(wall.clone()).await;
            if let Err(e) = &result {
                log::warn!("wallpaper: {e}");
            }
            refresh(&wall, &this, cx).await;
            this.update(cx, |page, cx| {
                page.ui.busy = false;
                page.ui.set_error = result.err();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.run(cx, async move |w| {
            if forward {
                bounded(BUS_TIMEOUT, w.next()).await
            } else {
                bounded(BUS_TIMEOUT, w.prev()).await
            }
        });
    }

    fn set_mode(&mut self, mode: FillMode, cx: &mut Context<Self>) {
        self.run(cx, async move |w| {
            bounded(BUS_TIMEOUT, w.set_mode(mode.as_str())).await
        });
    }

    fn pin_current(&mut self, output: String, cx: &mut Context<Self>) {
        let Some(WallState::Ready {
            current: Some(path),
            ..
        }) = self.ui.state.clone()
        else {
            return;
        };
        self.run(cx, async move |w| {
            bounded(SET_TIMEOUT, w.set(&path, &output, "")).await
        });
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        let Some(wall) = self.client_when_ready(cx) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let mut failed = None;
            let mut set_error = None;
            match pick().await {
                Ok(Some(paths)) => {
                    failed = Some(false);
                    let images: Vec<PathBuf> = image_paths(paths);
                    if !images.is_empty()
                        && let Err(e) = bounded(SET_TIMEOUT, wall.set_playlist(&images)).await
                    {
                        log::warn!("wallpaper: set playlist: {e}");
                        set_error = Some(e);
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    log::warn!("wallpaper: file picker: {e}");
                    failed = Some(true);
                }
            }
            refresh(&wall, &this, cx).await;
            this.update(cx, |page, cx| {
                page.ui.busy = false;
                if let Some(f) = failed {
                    page.ui.picker_failed = f;
                    page.ui.set_error = set_error;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for WallPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let p = t.palette;
        let v = view(&self.ui);
        let this = cx.entity();
        let modes = FillMode::ALL
            .into_iter()
            .map(|m| (m, "icons/image.svg", SharedString::from(m.label())))
            .collect();
        let step_button = |id: &'static str, icon: &'static str, forward: bool| {
            marka_ui::widgets::icon_button_state(&t, id, icon, false, false)
                .on_click(cx.listener(move |page, _, _, cx| page.step(forward, cx)))
        };
        let outputs = v.outputs.iter().enumerate().map(|(i, o)| {
            let name = o.name.clone();
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(t.shape.padding))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().truncate().child(o.name.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.muted_foreground)
                                .truncate()
                                .child(format!("{} - {}", o.description, o.drawn)),
                        ),
                )
                .child(
                    text_button(
                        &t,
                        ("pin", i),
                        "icons/pin.svg",
                        tr(Msg::PrefsWallpaperUseForScreen),
                        o.can_pin,
                    )
                    .when(o.can_pin, |d| {
                        d.on_click(
                            cx.listener(move |page, _, _, cx| page.pin_current(name.clone(), cx)),
                        )
                    }),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(t.shape.gap))
            .children(v.notice.map(|n| {
                div()
                    .flex_none()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .child(n)
            }))
            .child(label(&t, tr(Msg::PrefsWallpaperCurrent)))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(t.shape.padding))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .truncate()
                            .child(v.current),
                    )
                    .children(v.counter.map(|c| {
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(p.muted_foreground)
                            .child(c)
                    }))
                    .when(v.steps, |d| {
                        d.child(step_button("wall-prev", "icons/chevron-left.svg", false))
                            .child(step_button("wall-next", "icons/chevron-right.svg", true))
                    })
                    .child(
                        text_button(
                            &t,
                            "wall-choose",
                            "icons/image.svg",
                            tr(Msg::PrefsWallpaperChoose),
                            v.controls,
                        )
                        .when(v.controls, |d| {
                            d.on_click(cx.listener(|page, _, _, cx| page.choose(cx)))
                        }),
                    ),
            )
            .child(label(&t, tr(Msg::PrefsWallpaperFillMode)))
            .child(div().when(!v.controls, |d| d.opacity(0.5)).child(segmented(
                &t,
                "wall-mode",
                modes,
                self.ui.mode,
                move |m, _, cx| this.update(cx, |page, cx| page.set_mode(m, cx)),
            )))
            .when(!v.outputs.is_empty(), |d| {
                d.child(label(&t, tr(Msg::PrefsWallpaperScreens)))
                    .children(outputs)
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::pages::test_util::init;

    fn ready(current: Option<&str>, index: usize, len: usize) -> WallUi {
        WallUi {
            state: Some(WallState::Ready {
                current: current.map(PathBuf::from),
                index,
                len,
            }),
            ..WallUi::default()
        }
    }

    fn output(name: &str, drawn: &str) -> Output {
        (
            name.into(),
            format!("{name} desc"),
            drawn.into(),
            1920,
            1080,
            1.0,
        )
    }

    #[test]
    fn daemon_down_disables_controls() {
        let mut ui = WallUi {
            state: Some(WallState::NotRunning),
            outputs: vec![output("DP-1", "/p/a.jpg")],
            ..WallUi::default()
        };
        let v = view(&ui);
        assert_eq!(v.notice.as_deref(), Some("marka-wall isn't running"));
        assert!(!v.controls && !v.steps);
        assert!(v.counter.is_none() && v.outputs.is_empty());
        ui.state = None;
        let v = view(&ui);
        assert!(!v.controls);
        assert_eq!((v.current.as_str(), v.notice), ("…", None));
    }

    #[test]
    fn ready_view_states() {
        let v = view(&ready(Some("/p/forest.jpg"), 1, 5));
        assert_eq!(v.current, "forest.jpg");
        assert_eq!(v.counter.as_deref(), Some("(2/5)"));
        assert!(v.controls && v.steps && v.notice.is_none());
        let v = view(&ready(Some("/p/forest.jpg"), 0, 1));
        assert!(v.controls && !v.steps && v.counter.is_none());
        assert_eq!(view(&ready(None, 0, 0)).current, "None");
        let mut busy = ready(Some("/p/forest.jpg"), 1, 5);
        busy.busy = true;
        let v = view(&busy);
        assert!(!v.controls && !v.steps);
    }

    #[test]
    fn notices_for_picker_and_set_errors() {
        let mut ui = ready(Some("/p/a.jpg"), 0, 1);
        ui.picker_failed = true;
        assert_eq!(view(&ui).notice.as_deref(), Some("File picker unavailable"));
        ui.picker_failed = false;
        ui.set_error = Some("not an image".into());
        assert_eq!(view(&ui).notice.as_deref(), Some("not an image"));
    }

    #[test]
    fn pin_offered_only_for_other_images() {
        let mut ui = ready(Some("/p/a.jpg"), 0, 2);
        ui.outputs = vec![
            output("DP-1", "/p/a.jpg"),
            output("HDMI-A-1", "/p/b.jpg"),
            output("eDP-1", ""),
        ];
        let pins: Vec<bool> = view(&ui).outputs.iter().map(|o| o.can_pin).collect();
        assert_eq!(pins, [false, true, true]);
        assert_eq!(view(&ui).outputs[2].drawn, "None");
        let mut none = ready(None, 0, 0);
        none.outputs = ui.outputs.clone();
        assert!(view(&none).outputs.iter().all(|o| !o.can_pin));
    }

    #[test]
    fn view_text_follows_language() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            let down = WallUi {
                state: Some(WallState::NotRunning),
                ..WallUi::default()
            };
            assert_eq!(
                view(&down).notice.as_deref(),
                Some("marka-wall no está en ejecución")
            );
            assert_eq!(view(&ready(None, 0, 0)).current, "Ninguno");
            assert_eq!(FillMode::Tile.label(), "Mosaico");
        });
    }

    #[test]
    fn fill_mode_round_trips() {
        for m in FillMode::ALL {
            assert_eq!(FillMode::parse(m.as_str()), Some(m));
        }
        assert_eq!(FillMode::parse("stretch"), None);
    }

    #[gpui::test]
    fn renders_down_and_ready(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| init(cx, dir.path()));
        let mut up = ready(Some("/p/a.jpg"), 0, 3);
        up.mode = Some(FillMode::Fit);
        up.outputs = vec![output("DP-1", "/p/b.jpg")];
        let down = WallUi {
            state: Some(WallState::NotRunning),
            ..WallUi::default()
        };
        for ui in [up, down] {
            let window = cx.add_window(|_, _| WallPage {
                ui,
                ..WallPage::default()
            });
            cx.update_window(window.into(), |_, w, cx| w.draw(cx).clear(cx))
                .unwrap();
        }
    }
}
