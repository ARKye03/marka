use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Context, Entity, Global, Subscription, WindowHandle};
use marka_gamma::{Gamma, Status};
use marka_settings::{NIGHT_TEMP_MAX, NIGHT_TEMP_MIN, NIGHT_TEMP_STEP, Settings};
use marka_system::backlight::SYS_ROOT;
use marka_system::{
    Backlight, BacklightWatch, ClipState, Clipboard, Coalescer, Logind, Origin, PowerProfiles,
    Profile, Toggle, Wallpaper, bounded, toggle_action,
};
use marka_ui::settings_store::{self, SettingsStore};
use marka_ui::slider::snap;

use crate::layout::Visible;
use crate::live::{self, BUS_TIMEOUT, Live};
use crate::view::QuickMenu;
use crate::wall;

const START_POLL: Duration = Duration::from_millis(300);
const START_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct Services {
    pub window: Option<WindowHandle<QuickMenu>>,
    pub clip: Option<Arc<Clipboard>>,
    pub wall: Option<Arc<Wallpaper>>,
    pub logind: Option<Arc<Logind>>,
    pub backlight: Option<Backlight>,
    pub brightness: Arc<Coalescer<u32>>,
    pub _backlight_watch: Option<BacklightWatch>,
    pub profiles: Option<Arc<PowerProfiles>>,
    pub live: Entity<Live>,
}

impl Global for Services {}

pub(crate) fn init(cx: &mut App) {
    let settings = settings_store::settings(cx);
    let (tx, rx) = smol::channel::unbounded();
    let gamma = Arc::new(Gamma::spawn(move |s| {
        let _ = tx.try_send(s);
    }));
    gamma.set(settings.night_light, settings.night_temp);
    let mut applied = (settings.night_light, settings.night_temp);
    let observed = gamma.clone();
    cx.observe_global::<SettingsStore>(move |cx| {
        let s = settings_store::settings(cx);
        if let Some((on, temp)) = gamma_target(applied, s) {
            observed.set(on, temp);
            applied = (on, temp);
        }
    })
    .detach();
    let live = cx.new(|_| Live::new(gamma.status()));
    let backlight = Backlight::find(Path::new(SYS_ROOT));
    if backlight.is_none() {
        log::info!("no backlight; brightness hidden");
    }
    let backlight_watch = backlight
        .as_ref()
        .and_then(|bl| live::watch_brightness(live.clone(), bl, cx));
    cx.set_global(Services {
        window: None,
        clip: None,
        wall: None,
        logind: None,
        backlight,
        brightness: Arc::new(Coalescer::new()),
        _backlight_watch: backlight_watch,
        profiles: None,
        live: live.clone(),
    });
    live::watch_gamma(live.clone(), rx, cx);
    live::watch_clipboard(live.clone(), cx);
    wall::watch(live.clone(), cx);
    live::watch_battery(live.clone(), cx);
    live::watch_profiles(live.clone(), cx);
    live::connect_logind(live, cx);
}

pub(crate) fn visible(cx: &App) -> Visible {
    let s = cx.global::<Services>();
    let live = s.live.read(cx);
    let profiles = live.profiles.as_ref().filter(|p| !p.available.is_empty());
    Visible {
        brightness: s.backlight.is_some() && s.logind.is_some(),
        battery: live.battery.is_some(),
        profiles: profiles.is_some(),
        degraded: profiles.is_some_and(|p| p.degraded.is_some()),
    }
}

pub fn gamma_status(cx: &App) -> Status {
    cx.global::<Services>().live.read(cx).gamma
}

/// Calls `f` when live state (including gamma status) changes; `None` before `init`.
pub fn observe_live<T: 'static>(
    cx: &mut Context<T>,
    mut f: impl FnMut(&mut T, &mut Context<T>) + 'static,
) -> Option<Subscription> {
    let live = cx.try_global::<Services>()?.live.clone();
    Some(cx.observe(&live, move |this, _, cx| f(this, cx)))
}

pub(crate) fn settings(cx: &App) -> Settings {
    settings_store::settings(cx).clone()
}

/// Applies `f` to the settings and writes them to disk.
pub(crate) fn update_settings(cx: &mut App, f: impl FnOnce(&mut Settings)) {
    settings_store::update(cx, f);
}

fn gamma_target(applied: (bool, u16), s: &Settings) -> Option<(bool, u16)> {
    let target = (s.night_light, s.night_temp);
    let idle = !applied.0 && !s.night_light;
    (target != applied && !idle).then_some(target)
}

pub(crate) fn save_settings(cx: &App) {
    settings_store::save(cx);
}

pub(crate) fn clipboard_refresh(cx: &mut App) {
    let s = cx.global::<Services>();
    let (Some(clip), live) = (s.clip.clone(), s.live.clone()) else {
        return;
    };
    cx.spawn(async move |cx| live::read_clip(&clip, &live, cx).await)
        .detach();
}

pub(crate) fn clipboard_toggle(cx: &mut App) {
    let s = cx.global::<Services>();
    let (Some(clip), live) = (s.clip.clone(), s.live.clone()) else {
        return;
    };
    let Some(action) = toggle_action(&live.read(cx).clip) else {
        return;
    };
    live.update(cx, |l, cx| {
        l.clip.busy = true;
        l.clip.failed = false;
        cx.notify();
    });
    cx.spawn(async move |cx| {
        let result = run_toggle(&clip, action).await;
        if let Err(e) = &result {
            log::warn!("clipboard: {action:?}: {e}");
        }
        let state = bounded(BUS_TIMEOUT, clip.state()).await;
        if let Err(e) = &state {
            log::warn!("clipboard: read state: {e}");
        }
        live.update(cx, |l, cx| {
            l.clip.busy = false;
            l.clip.failed = result.is_err() || state.is_err();
            if let Ok(s) = state {
                l.clip.state = Some(s);
            }
            cx.notify();
        });
    })
    .detach();
}

async fn run_toggle(clip: &Clipboard, action: Toggle) -> Result<(), String> {
    match action {
        Toggle::Pause => bounded(BUS_TIMEOUT, clip.set_recording(false)).await,
        Toggle::Resume => bounded(BUS_TIMEOUT, clip.set_recording(true)).await,
        Toggle::Start => {
            bounded(BUS_TIMEOUT, clip.start_daemon()).await?;
            wait_started(clip).await
        }
    }
}

async fn wait_started(clip: &Clipboard) -> Result<(), String> {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        match bounded(BUS_TIMEOUT, clip.state()).await? {
            ClipState::NotRunning => {}
            _ => return Ok(()),
        }
        if Instant::now() >= deadline {
            return Err(format!("not running after {}s", START_TIMEOUT.as_secs()));
        }
        smol::Timer::after(START_POLL).await;
    }
}

/// Sends brightness through logind with at most one call in flight; the latest value wins.
pub(crate) fn set_brightness(f: f32, cx: &mut App) {
    let s = cx.global::<Services>();
    let (Some(logind), Some(bl)) = (s.logind.clone(), s.backlight.clone()) else {
        return;
    };
    let coalescer = s.brightness.clone();
    let Some(mut raw) = coalescer.offer(bl.to_raw(f)) else {
        return;
    };
    cx.background_spawn(async move {
        loop {
            if let Err(e) = bl.set(&logind, raw, Origin::Ui).await {
                log::warn!("set brightness: {e}");
            }
            // Runs after failures too, so one bad call never wedges later updates.
            match coalescer.done() {
                Some(next) => raw = next,
                None => break,
            }
        }
    })
    .detach();
}

pub(crate) fn read_brightness(cx: &App) -> Option<f32> {
    let bl = cx.global::<Services>().backlight.as_ref()?;
    match bl.read(Path::new(SYS_ROOT)) {
        Ok(raw) => Some(bl.to_fraction(raw)),
        Err(e) => {
            log::warn!("read brightness: {e}");
            None
        }
    }
}

pub(crate) fn brightness_floor(cx: &App) -> Option<f32> {
    Some(cx.global::<Services>().backlight.as_ref()?.min_fraction())
}

/// The row updates from the daemon's change stream, not optimistically.
pub(crate) fn set_profile(p: Profile, cx: &mut App) {
    let Some(client) = cx.global::<Services>().profiles.clone() else {
        return;
    };
    cx.background_spawn(async move {
        if let Err(e) = client.set(p).await {
            log::warn!("set power profile: {e}");
        }
    })
    .detach();
}

/// Live temperature preview while dragging; saved on release. Returns whether it changed.
pub(crate) fn preview_night_temp(f: f32, cx: &mut App) -> bool {
    let old = settings_store::settings(cx).night_temp;
    settings_store::preview(cx, |s| set_night_temp(s, f));
    settings_store::settings(cx).night_temp != old
}

pub(crate) fn toggle_dnd(s: &mut Settings) {
    s.dnd = !s.dnd;
}

pub fn set_night_temp(s: &mut Settings, f: f32) {
    let (min, max) = (NIGHT_TEMP_MIN as f32, NIGHT_TEMP_MAX as f32);
    let snapped = snap(f, min, max, NIGHT_TEMP_STEP as f32);
    s.night_temp = (min + snapped * (max - min)).round() as u16;
}

pub fn night_frac(s: &Settings) -> f32 {
    s.night_temp.saturating_sub(NIGHT_TEMP_MIN) as f32 / (NIGHT_TEMP_MAX - NIGHT_TEMP_MIN) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gamma_target_only_on_change() {
        let s = Settings {
            night_light: true,
            night_temp: 3000,
            ..Settings::default()
        };
        assert_eq!(gamma_target((false, 3000), &s), Some((true, 3000)));
        assert_eq!(gamma_target((true, 4000), &s), Some((true, 3000)));
        assert_eq!(gamma_target((true, 3000), &s), None);
        let off = Settings {
            night_light: false,
            night_temp: 4000,
            ..Settings::default()
        };
        assert_eq!(gamma_target((false, 3000), &off), None);
        assert_eq!(gamma_target((true, 3000), &off), Some((false, 4000)));
    }

    #[test]
    fn dnd_flips() {
        let mut s = Settings::default();
        toggle_dnd(&mut s);
        assert!(s.dnd);
        toggle_dnd(&mut s);
        assert!(!s.dnd);
    }

    #[test]
    fn night_temp_snaps_to_step() {
        let mut s = Settings::default();
        set_night_temp(&mut s, 0.375);
        assert_eq!(s.night_temp, 4000);
        set_night_temp(&mut s, 0.3874);
        assert_eq!(s.night_temp, 4000);
        set_night_temp(&mut s, 0.39);
        assert_eq!(s.night_temp, 4100);
        set_night_temp(&mut s, 0.);
        assert_eq!(s.night_temp, 2500);
        set_night_temp(&mut s, 1.);
        assert_eq!(s.night_temp, 6500);
    }

    #[test]
    fn night_frac_maps_range() {
        let mut s = Settings {
            night_temp: 4000,
            ..Settings::default()
        };
        assert_eq!(night_frac(&s), 0.375);
        s.night_temp = 2500;
        assert_eq!(night_frac(&s), 0.);
        s.night_temp = 6500;
        assert_eq!(night_frac(&s), 1.);
    }
}
