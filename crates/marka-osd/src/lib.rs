mod brightness;
mod source;
mod state;
mod view;

use gpui::{App, Global, Task, WindowHandle};
use marka_compositor::{Compositor, Kind};
use marka_sound::Player;
use marka_ui::commands::{self, OsdOp, Request, Topic};

pub use state::{BatteryEvent, Osd};
use state::{HIDE_AFTER, OsdState};
use view::OsdView;

pub(crate) struct Service {
    state: OsdState,
    window: Option<WindowHandle<OsdView>>,
    hide: Option<Task<()>>,
    player: Option<Player>,
    comp: Option<Compositor>,
}

impl Global for Service {}

impl Service {
    pub(crate) fn new(player: Option<Player>, comp: Option<Compositor>) -> Self {
        Self {
            state: OsdState::default(),
            window: None,
            hide: None,
            player,
            comp,
        }
    }
}

pub fn init(cx: &mut App) {
    let comp = Compositor::detect();
    cx.set_global(Service::new(Some(Player::default()), comp.clone()));
    brightness::init(cx);
    source::backlight::spawn(cx);
    source::battery::spawn(cx);
    source::compositor::spawn(comp, cx);
    source::audio::spawn(cx);
    commands::register(cx, Topic::Osd, Box::new(handle));
}

fn handle(req: &Request, cx: &mut App) -> Result<(), String> {
    let Request::Osd(OsdOp::CapsLock) = req else {
        return Err("not an osd request".into());
    };
    let comp = match cx.global::<Service>().comp.clone() {
        Some(c) if c.kind() == Kind::Hyprland => c,
        Some(_) => return Err("keyboard state unavailable on this compositor".into()),
        None => return Err("no compositor detected".into()),
    };
    cx.spawn(async move |cx| source::compositor::show_caps_lock(&comp, cx).await)
        .detach();
    Ok(())
}

pub fn show(osd: Osd, cx: &mut App) {
    if !cx.has_global::<Service>() {
        return;
    }
    let svc = cx.global_mut::<Service>();
    if let (Some(req), Some(player)) = (svc.state.show(osd), &svc.player) {
        player.play(&req);
    }
    let live = svc
        .window
        .filter(|h| cx.windows().iter().any(|w| w.window_id() == h.window_id()));
    match live {
        Some(h) => {
            let _ = h.update(cx, |_, _, cx| cx.notify());
        }
        None => match view::open(cx) {
            Ok(h) => cx.global_mut::<Service>().window = Some(h),
            Err(e) => {
                cx.global_mut::<Service>().window = None;
                log::warn!("open osd: {e}");
            }
        },
    }
    // Replacing the task cancels the old one: that is the deadline push.
    let hide = cx.spawn(async move |cx| {
        cx.background_executor().timer(HIDE_AFTER).await;
        cx.update(hide_now);
    });
    cx.global_mut::<Service>().hide = Some(hide);
}

fn hide_now(cx: &mut App) {
    let svc = cx.global_mut::<Service>();
    svc.state.hide();
    if let Some(h) = svc.window.take() {
        let _ = h.update(cx, |_, window, _| window.remove_window());
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::TestAppContext;
    use marka_settings::Mode;
    use marka_ui::settings_store;
    use marka_ui::theme::builtin;

    use super::*;

    fn windows(cx: &mut TestAppContext) -> usize {
        cx.update(|cx| cx.windows().len())
    }

    fn card(cx: &mut TestAppContext) -> Option<Osd> {
        cx.update(|cx| cx.global::<Service>().state.card().cloned())
    }

    #[gpui::test]
    fn burst_keeps_one_window(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        cx.update(|cx| {
            settings_store::init(cx, path, dir.path().join("dock.json"));
            marka_ui::theme::apply(cx, builtin(), Mode::Dark);
            cx.set_global(Service::new(None, None));
        });
        fn secs(cx: &mut TestAppContext, n: u64) {
            cx.executor().advance_clock(Duration::from_secs(n));
        }

        cx.update(|cx| show(Osd::Brightness(0.5), cx));
        cx.run_until_parked();
        assert_eq!(windows(cx), 1);

        secs(cx, 2);
        cx.update(|cx| show(Osd::Brightness(0.55), cx));
        cx.run_until_parked();
        assert_eq!(windows(cx), 1);
        assert_eq!(card(cx), Some(Osd::Brightness(0.55)));

        secs(cx, 2);
        cx.run_until_parked();
        assert_eq!(windows(cx), 1);

        secs(cx, 1);
        cx.run_until_parked();
        assert_eq!(windows(cx), 0);
        assert_eq!(card(cx), None);

        cx.update(|cx| show(Osd::CapsLock(true), cx));
        cx.run_until_parked();
        assert_eq!(windows(cx), 1);
    }
}
