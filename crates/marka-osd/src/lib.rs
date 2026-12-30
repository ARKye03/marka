mod brightness;
mod source;
mod state;
mod view;

use gpui::{App, Global, Task};
use marka_compositor::{Compositor, Kind};
use marka_sound::Player;
use marka_ui::commands::{self, OsdOp, Request, Topic};
use marka_ui::window_slot::{self, WindowSlot};

pub use state::{BatteryEvent, Osd};
use state::{HIDE_AFTER, OsdState};
use view::OsdView;

pub(crate) struct Service {
    state: OsdState,
    window: WindowSlot<OsdView>,
    hide: Option<Task<()>>,
    player: Option<Player>,
    comp: Option<Compositor>,
}

impl Global for Service {}

impl Service {
    pub(crate) fn new(player: Option<Player>, comp: Option<Compositor>) -> Self {
        Self {
            state: OsdState::default(),
            window: WindowSlot::default(),
            hide: None,
            player,
            comp,
        }
    }
}

fn slot(cx: &mut App) -> &mut WindowSlot<OsdView> {
    &mut cx.global_mut::<Service>().window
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
    let s = slot(cx);
    let (handle, pending) = (s.handle(), s.is_pending());
    let alive = handle.is_some_and(|h| cx.windows().iter().any(|w| w.window_id() == h.window_id()));
    if pending || alive {
        window_slot::when_open(cx, slot, |_, _, cx| cx.notify());
    } else {
        let opening = view::open(cx);
        window_slot::open(cx, slot, opening, |e, _| log::warn!("open osd: {e}"));
    }
    // Replacing the task cancels the old one: that is the deadline push.
    let hide = cx.spawn(async move |cx| {
        cx.background_executor().timer(HIDE_AFTER).await;
        cx.update(hide_now);
    });
    cx.global_mut::<Service>().hide = Some(hide);
}

fn hide_now(cx: &mut App) {
    cx.global_mut::<Service>().state.hide();
    window_slot::close(cx, slot);
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{AppContext as _, TestAppContext};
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

    fn setup(cx: &mut TestAppContext) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        cx.update(|cx| {
            settings_store::init(cx, path, dir.path().join("dock.json"));
            marka_ui::theme::apply(cx, builtin(), Mode::Dark);
            cx.set_global(Service::new(None, None));
        });
        dir
    }

    #[gpui::test]
    fn second_show_while_opening_reuses_the_window(cx: &mut TestAppContext) {
        let _dir = setup(cx);
        cx.update(|cx| {
            show(Osd::Brightness(0.5), cx);
            show(Osd::Brightness(0.52), cx);
        });
        while windows(cx) == 0 {
            assert!(cx.tick());
        }
        let first = cx.update(|cx| {
            assert!(slot(cx).is_pending());
            let first = cx.windows();
            show(Osd::Brightness(0.55), cx);
            first
        });
        cx.run_until_parked();
        assert_eq!(first.len(), 1);
        assert_eq!(cx.update(|cx| cx.windows()), first);
        assert_eq!(card(cx), Some(Osd::Brightness(0.55)));
    }

    #[gpui::test]
    fn hide_while_opening_leaves_no_window(cx: &mut TestAppContext) {
        let _dir = setup(cx);
        cx.update(|cx| {
            show(Osd::Brightness(0.5), cx);
            assert!(slot(cx).is_pending());
            hide_now(cx);
        });
        cx.run_until_parked();
        assert_eq!(windows(cx), 0);
        assert!(cx.update(|cx| slot(cx).handle().is_none()));
    }

    #[gpui::test]
    fn burst_keeps_one_window(cx: &mut TestAppContext) {
        let _dir = setup(cx);
        fn secs(cx: &mut TestAppContext, n: u64) {
            cx.advance_clock(Duration::from_secs(n));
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

    /// Animation frames asked for by the draw that `osd` causes.
    fn frames_after(osd: Osd, cx: &mut TestAppContext) -> usize {
        cx.update(|cx| show(osd, cx));
        cx.run_until_parked();
        let window = cx.update(|cx| slot(cx).handle()).unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx);
            window.run_next_frame_callbacks(cx)
        })
        .unwrap()
    }

    #[gpui::test]
    fn percentage_rolls_only_within_one_quantity(cx: &mut TestAppContext) {
        let _dir = setup(cx);
        let volume = |level| Osd::Volume {
            level,
            muted: false,
        };
        let battery = Osd::Battery {
            percent: 19.,
            event: BatteryEvent::Low,
        };
        assert_eq!(frames_after(volume(0.62), cx), 0);
        assert_eq!(frames_after(volume(0.67), cx), 1);
        assert_eq!(frames_after(Osd::Brightness(0.35), cx), 0);
        assert_eq!(frames_after(battery, cx), 0);
    }
}
