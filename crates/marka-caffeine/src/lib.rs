mod button;
mod state;

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{AnyView, App, AppContext as _, Entity, Global, Task, WindowHandle};
use marka_system::{Inhibitor, Logind};
use marka_ui::panel as exclusive;

use crate::button::{CaffeineButton, Menu};
use crate::state::{CaffeineState, Preset};

const TICK: Duration = Duration::from_secs(60);

/// Where the bar button sits, so the popover opens under it.
#[derive(Clone, Copy, Default)]
pub(crate) struct Anchor {
    pub button_right: f32,
    pub viewport_w: f32,
}

#[derive(Default)]
pub(crate) struct Model {
    pub state: CaffeineState,
    pub available: bool,
}

pub(crate) struct Services {
    model: Entity<Model>,
    button: Entity<CaffeineButton>,
    logind: Option<Arc<Logind>>,
    inhibitor: Option<Inhibitor>,
    timer: Option<Task<()>>,
    pub popover: Option<WindowHandle<Menu>>,
    pub anchor: Anchor,
}

impl Global for Services {}

pub fn init(cx: &mut App) {
    install(cx);
    button::bind_keys(cx);
    exclusive::register_panel(cx, "caffeine", close_popover);
    let model = cx.global::<Services>().model.clone();
    cx.spawn(async move |cx| {
        let logind = match Logind::connect().await {
            Ok(l) => Arc::new(l),
            Err(e) => return log::warn!("logind unavailable; caffeine disabled: {e}"),
        };
        cx.update(|cx| {
            cx.global_mut::<Services>().logind = Some(logind);
            model.update(cx, |m, cx| {
                m.available = true;
                cx.notify();
            });
        });
    })
    .detach();
}

fn install(cx: &mut App) {
    let model = cx.new(|_| Model::default());
    let button = cx.new(|cx| CaffeineButton::new(model.clone(), cx));
    cx.set_global(Services {
        model,
        button,
        logind: None,
        inhibitor: None,
        timer: None,
        popover: None,
        anchor: Anchor::default(),
    });
}

pub fn button(cx: &App) -> AnyView {
    cx.global::<Services>().button.clone().into()
}

pub(crate) fn model(cx: &App) -> Entity<Model> {
    cx.global::<Services>().model.clone()
}

pub(crate) fn is_active(cx: &App) -> bool {
    model(cx).read(cx).state.is_active()
}

pub(crate) fn toggle_popover(cx: &mut App) {
    if close_popover_if_open(cx) {
        return;
    }
    exclusive::opening(cx, "caffeine");
    match button::open_popover(cx) {
        Ok(handle) => cx.global_mut::<Services>().popover = Some(handle),
        Err(e) => log::error!("open caffeine popover: {e}"),
    }
}

fn close_popover_if_open(cx: &mut App) -> bool {
    let Some(handle) = cx.global_mut::<Services>().popover.take() else {
        return false;
    };
    handle
        .update(cx, |_, window, _| window.remove_window())
        .is_ok()
}

fn close_popover(cx: &mut App) {
    close_popover_if_open(cx);
}

/// Restarting while active takes the new lock first, then drops the old lock and timer.
pub(crate) fn start(cx: &mut App, preset: Preset) {
    let Some(logind) = cx.global::<Services>().logind.clone() else {
        return;
    };
    let model = model(cx);
    let epoch = model.update(cx, |m, _| m.state.request());
    cx.spawn(async move |cx| {
        let inhibitor = match logind.inhibit_idle("Marka", "Caffeine").await {
            Ok(i) => i,
            Err(e) => return log::warn!("caffeine: {e}"),
        };
        cx.update(|cx| {
            let activated = model.update(cx, |m, cx| {
                let activated = m.state.activate(epoch, Instant::now(), preset);
                if activated {
                    cx.notify();
                }
                activated
            });
            if !activated {
                return;
            }
            let timer = preset.duration().map(|_| timer(model.clone(), cx));
            let s = cx.global_mut::<Services>();
            s.inhibitor = Some(inhibitor);
            s.timer = timer;
        });
    })
    .detach();
}

pub(crate) fn stop(cx: &mut App) {
    let s = cx.global_mut::<Services>();
    s.inhibitor = None;
    s.timer = None;
    model(cx).update(cx, |m, cx| {
        m.state.stop();
        cx.notify();
    });
}

pub(crate) fn toggle(cx: &mut App) {
    if is_active(cx) {
        stop(cx);
    } else {
        start(cx, Preset::Indefinite);
    }
}

fn wake_delay(until: Instant, now: Instant) -> Duration {
    until.saturating_duration_since(now).min(TICK)
}

/// Acts through the model and the `Services` global so it keeps working with the popover closed.
/// Dropping the returned task cancels it.
fn timer(model: Entity<Model>, cx: &mut App) -> Task<()> {
    cx.spawn(async move |cx| {
        loop {
            let Some(until) = model.read_with(cx, |m, _| m.state.until()) else {
                return;
            };
            cx.background_executor()
                .timer(wake_delay(until, Instant::now()))
                .await;
            let expired = cx.update(|cx| {
                let expired = model.update(cx, |m, cx| {
                    let expired = m.state.expire_if_due(Instant::now());
                    cx.notify();
                    expired
                });
                if expired {
                    let s = cx.global_mut::<Services>();
                    s.inhibitor = None;
                    // Detached rather than dropped: this is the running task.
                    if let Some(t) = s.timer.take() {
                        t.detach();
                    }
                }
                expired
            });
            if expired {
                return;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[test]
    fn wake_delay_caps_and_saturates() {
        let now = Instant::now();
        let secs = Duration::from_secs;
        assert_eq!(wake_delay(now + secs(3600), now), secs(60));
        assert_eq!(wake_delay(now + secs(20), now), secs(20));
        assert_eq!(wake_delay(now, now + secs(5)), Duration::ZERO);
    }

    #[gpui::test]
    fn toggle_without_logind_is_noop(cx: &mut TestAppContext) {
        cx.update(|cx| {
            install(cx);
            toggle(cx);
            assert!(!is_active(cx));
            start(cx, Preset::Min15);
            assert!(!is_active(cx));
        });
    }

    #[gpui::test]
    fn popover_renders_and_closes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
            install(cx);
            let model = model(cx);
            let handle = cx
                .open_window(gpui::WindowOptions::default(), |window, cx| {
                    cx.new(|cx| Menu::new(model, window, cx))
                })
                .unwrap();
            cx.global_mut::<Services>().popover = Some(handle);
        });
        let handle = cx.update(|cx| cx.global::<Services>().popover.unwrap());
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        handle
            .update(cx, |menu, window, cx| menu.close(window, cx))
            .unwrap();
        assert!(cx.update(|cx| cx.global::<Services>().popover.is_none()));
    }
}
