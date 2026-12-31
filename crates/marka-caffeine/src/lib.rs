mod button;
mod state;

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use gpui::{AnyView, App, AppContext as _, Entity, Global, Task};
use marka_system::{BUS_TIMEOUT, Caffeine, CaffeineStatus, bounded};
use marka_ui::panel as exclusive;
use marka_ui::window_slot::{self, WindowSlot};
use smol::channel::{Sender, unbounded};

use crate::button::{CaffeineButton, Menu};
use crate::state::{CaffeineState, Preset};

const MINUTE: Duration = Duration::from_secs(60);

/// Where the bar button sits, so the popover opens under it.
#[derive(Clone, Copy, Default)]
pub(crate) struct Anchor {
    pub button_right: f32,
    pub viewport_w: f32,
}

pub(crate) struct Services {
    model: Entity<CaffeineState>,
    button: Entity<CaffeineButton>,
    daemon: Option<Daemon>,
    ticker: Option<Task<()>>,
    pub popover: WindowSlot<Menu>,
    pub anchor: Anchor,
}

impl Global for Services {}

#[derive(Clone)]
struct Daemon {
    client: Arc<Caffeine>,
    /// Makes the status be read again.
    refresh: Sender<()>,
}

pub fn init(cx: &mut App) {
    install(cx);
    button::bind_keys(cx);
    exclusive::register_panel(cx, "caffeine", close_popover);
    cx.spawn(async move |cx| {
        let client = match Caffeine::connect().await {
            Ok(c) => Arc::new(c),
            Err(e) => return log::warn!("session bus unavailable; caffeine disabled: {e}"),
        };
        let (refresh, refreshes) = unbounded();
        let daemon = Daemon {
            client: client.clone(),
            refresh,
        };
        cx.update(|cx| cx.global_mut::<Services>().daemon = Some(daemon));
        client
            .follow(refreshes, |status| cx.update(|cx| report(cx, status)))
            .await;
    })
    .detach();
}

fn install(cx: &mut App) {
    let model = cx.new(|_| CaffeineState::default());
    let button = cx.new(|cx| CaffeineButton::new(model.clone(), cx));
    cx.set_global(Services {
        model,
        button,
        daemon: None,
        ticker: None,
        popover: WindowSlot::default(),
        anchor: Anchor::default(),
    });
}

pub fn button(cx: &App) -> AnyView {
    cx.global::<Services>().button.clone().into()
}

pub(crate) fn model(cx: &App) -> Entity<CaffeineState> {
    cx.global::<Services>().model.clone()
}

pub(crate) fn is_active(cx: &App) -> bool {
    model(cx).read(cx).is_active()
}

fn slot(cx: &mut App) -> &mut WindowSlot<Menu> {
    &mut cx.global_mut::<Services>().popover
}

pub(crate) fn toggle_popover(cx: &mut App) {
    if window_slot::close(cx, slot) {
        return;
    }
    exclusive::opening(cx, "caffeine");
    let opening = button::open_popover(cx);
    window_slot::open(cx, slot, opening, |e, _| {
        log::error!("open caffeine popover: {e}")
    });
}

fn close_popover(cx: &mut App) {
    window_slot::close(cx, slot);
}

/// Shows what the daemon reported, and keeps the time left fresh while a timer runs.
fn report(cx: &mut App, status: Option<CaffeineStatus>) {
    let model = model(cx);
    let until = model.update(cx, |state, cx| {
        *state = CaffeineState(status);
        cx.notify();
        state.until()
    });
    let ticker = until.map(|until| ticker(model, until, cx));
    cx.global_mut::<Services>().ticker = ticker;
    if status.is_none() {
        // Its rows would do nothing.
        close_popover(cx);
    }
}

pub(crate) fn start(cx: &mut App, preset: Preset) {
    request(cx, async move |c| c.start(preset.duration()).await);
}

pub(crate) fn stop(cx: &mut App) {
    request(cx, async |c| c.stop().await);
}

/// The daemon announces the result; only a failure needs a fresh read.
fn request<E: std::fmt::Display + 'static>(
    cx: &mut App,
    call: impl AsyncFnOnce(&Caffeine) -> Result<(), E> + 'static,
) {
    let Some(daemon) = cx.global::<Services>().daemon.clone() else {
        return;
    };
    if !model(cx).read(cx).is_available() {
        return;
    }
    cx.spawn(async move |_| {
        if let Err(e) = bounded(BUS_TIMEOUT, call(&daemon.client)).await {
            log::warn!("caffeine: {e}");
            let _ = daemon.refresh.try_send(());
        }
    })
    .detach();
}

pub(crate) fn toggle(cx: &mut App) {
    if is_active(cx) {
        stop(cx);
    } else {
        start(cx, Preset::Indefinite);
    }
}

/// Time until the label's minutes change; `None` once the end has passed.
fn label_delay(until: SystemTime, now: SystemTime) -> Option<Duration> {
    let left = until.duration_since(now).ok().filter(|d| !d.is_zero())?;
    let over = Duration::from_nanos((left.as_nanos() % MINUTE.as_nanos()) as u64);
    Some(if over.is_zero() { MINUTE } else { over })
}

fn ticker(model: Entity<CaffeineState>, until: SystemTime, cx: &mut App) -> Task<()> {
    cx.spawn(async move |cx| {
        while let Some(delay) = label_delay(until, SystemTime::now()) {
            cx.background_executor().timer(delay).await;
            model.update(cx, |_, cx| cx.notify());
        }
    })
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[test]
    fn label_refreshes_when_the_minute_changes() {
        let now = SystemTime::UNIX_EPOCH;
        let secs = Duration::from_secs;
        assert_eq!(label_delay(now + secs(3600), now), Some(secs(60)));
        assert_eq!(label_delay(now + secs(3610), now), Some(secs(10)));
        assert_eq!(label_delay(now + secs(20), now), Some(secs(20)));
        assert_eq!(label_delay(now, now), None);
        assert_eq!(label_delay(now, now + secs(5)), None);
    }

    #[gpui::test]
    fn nothing_starts_while_unavailable(cx: &mut TestAppContext) {
        cx.update(|cx| {
            install(cx);
            toggle(cx);
            assert!(!is_active(cx));
            start(cx, Preset::Min15);
            assert!(!is_active(cx));
        });
    }

    #[gpui::test]
    fn losing_the_daemon_turns_the_button_off(cx: &mut TestAppContext) {
        cx.update(|cx| {
            install(cx);
            let until = SystemTime::now() + Duration::from_secs(900);
            report(
                cx,
                Some(CaffeineStatus {
                    active: true,
                    until: Some(until),
                }),
            );
            assert!(is_active(cx));
            assert!(cx.global::<Services>().ticker.is_some());
            report(cx, None);
            assert!(!is_active(cx));
            assert!(!model(cx).read(cx).is_available());
            assert!(cx.global::<Services>().ticker.is_none());
        });
    }

    #[gpui::test]
    fn popover_renders_and_closes(cx: &mut TestAppContext) {
        let model = cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
            install(cx);
            model(cx)
        });
        let handle = cx.add_window(|window, cx| Menu::new(model, window, cx));
        cx.update(|cx| cx.global_mut::<Services>().popover.set(handle));
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx))
            .unwrap();
        handle
            .update(cx, |menu, window, cx| menu.close(window, cx))
            .unwrap();
        assert!(cx.update(|cx| cx.global::<Services>().popover.handle().is_none()));
    }

    #[gpui::test]
    fn losing_the_daemon_closes_the_popover(cx: &mut TestAppContext) {
        let model = cx.update(|cx| {
            marka_ui::theme::apply(cx, marka_ui::theme::builtin(), marka_settings::Mode::Dark);
            install(cx);
            model(cx)
        });
        let handle = cx.add_window(|window, cx| Menu::new(model, window, cx));
        cx.update(|cx| {
            cx.global_mut::<Services>().popover.set(handle);
            report(cx, None);
            assert!(cx.global::<Services>().popover.handle().is_none());
        });
        assert!(handle.update(cx, |_, _, _| ()).is_err());
    }
}
