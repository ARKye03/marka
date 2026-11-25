use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use gpui::{App, AppContext as _, Entity, Global, Task, WindowHandle};
use marka_gamma::{Gamma, Status};
use marka_settings::{Mode, NIGHT_TEMP_MAX, NIGHT_TEMP_MIN, NIGHT_TEMP_STEP, Settings};
use marka_system::backlight::SYS_ROOT;
use marka_system::{Backlight, Coalescer, Inhibitor, Logind, PowerProfiles, Profile};
use marka_ui::slider::snap;
use marka_ui::theme::{self, ThemeDef};

use crate::caffeine::Preset;
use crate::layout::Visible;
use crate::live::{self, Live};
use crate::view::QuickMenu;

pub(crate) struct Services {
    pub window: Option<WindowHandle<QuickMenu>>,
    pub settings: Settings,
    pub path: PathBuf,
    pub gamma: Gamma,
    pub logind: Option<Arc<Logind>>,
    pub backlight: Option<Backlight>,
    pub brightness: Arc<Coalescer<u32>>,
    pub profiles: Option<Arc<PowerProfiles>>,
    pub live: Entity<Live>,
    pub inhibitor: Option<Inhibitor>,
    pub caffeine_timer: Option<Task<()>>,
}

impl Global for Services {}

pub(crate) fn init(cx: &mut App) {
    let path = marka_settings::default_path();
    let settings = Settings::load(&path);
    let (tx, rx) = smol::channel::unbounded();
    let gamma = Gamma::spawn(move |s| {
        let _ = tx.try_send(s);
    });
    gamma.set(settings.night_light, settings.night_temp);
    let live = cx.new(|_| Live::new(gamma.status()));
    let backlight = Backlight::find(Path::new(SYS_ROOT));
    if backlight.is_none() {
        log::info!("no backlight; brightness hidden");
    }
    cx.set_global(Services {
        window: None,
        settings,
        path,
        gamma,
        logind: None,
        backlight,
        brightness: Arc::new(Coalescer::new()),
        profiles: None,
        live: live.clone(),
        inhibitor: None,
        caffeine_timer: None,
    });
    live::watch_gamma(live.clone(), rx, cx);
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

pub(crate) fn gamma_status(cx: &App) -> Status {
    cx.global::<Services>().live.read(cx).gamma
}

pub(crate) fn settings(cx: &App) -> Settings {
    cx.global::<Services>().settings.clone()
}

/// Applies `f` to the settings and writes them to disk.
pub(crate) fn update_settings(cx: &mut App, f: impl FnOnce(&mut Settings, &Gamma)) {
    let s = cx.global_mut::<Services>();
    f(&mut s.settings, &s.gamma);
    save(s);
}

pub(crate) fn select_theme(cx: &mut App, def: &ThemeDef) {
    let s = cx.global_mut::<Services>();
    s.settings.theme = def.id.to_string();
    let mode = s.settings.mode;
    save(s);
    theme::apply(cx, def, mode);
}

pub(crate) fn select_mode(cx: &mut App, mode: Mode) {
    let s = cx.global_mut::<Services>();
    s.settings.mode = mode;
    save(s);
    theme::set_mode(cx, mode);
}

pub(crate) fn save_settings(cx: &mut App) {
    save(cx.global::<Services>());
}

fn save(s: &Services) {
    if let Err(e) = s.settings.save(&s.path) {
        log::warn!("settings: save {}: {e}", s.path.display());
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
            if let Err(e) = logind.set_brightness("backlight", &bl.name, raw).await {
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

// Entry points; the UI consumes them in a later task.
#[allow(dead_code)]
pub(crate) fn caffeine_available(cx: &App) -> bool {
    cx.global::<Services>().logind.is_some()
}

/// Restarting while active takes the new lock first, then drops the old lock and timer.
#[allow(dead_code)]
pub(crate) fn caffeine_start(cx: &mut App, preset: Preset) {
    let s = cx.global::<Services>();
    let Some(logind) = s.logind.clone() else {
        return;
    };
    let live = s.live.clone();
    let epoch = live.update(cx, |l, _| l.caffeine.request());
    cx.spawn(async move |cx| {
        let inhibitor = match logind.inhibit_idle("Marka", "Caffeine").await {
            Ok(i) => i,
            Err(e) => return log::warn!("caffeine: {e}"),
        };
        cx.update(|cx| {
            let activated = live.update(cx, |l, cx| {
                let activated = l.caffeine.activate(epoch, Instant::now(), preset);
                if activated {
                    cx.notify();
                }
                activated
            });
            if !activated {
                return;
            }
            let timer = preset
                .duration()
                .map(|_| live::caffeine_timer(live.clone(), cx));
            let s = cx.global_mut::<Services>();
            s.inhibitor = Some(inhibitor);
            s.caffeine_timer = timer;
        });
    })
    .detach();
}

#[allow(dead_code)]
pub(crate) fn caffeine_stop(cx: &mut App) {
    let s = cx.global_mut::<Services>();
    s.inhibitor = None;
    s.caffeine_timer = None;
    let live = s.live.clone();
    live.update(cx, |l, cx| {
        l.caffeine.stop();
        cx.notify();
    });
}

#[allow(dead_code)]
pub(crate) fn caffeine_toggle(cx: &mut App) {
    let active = cx.global::<Services>().live.read(cx).caffeine.is_active();
    if active {
        caffeine_stop(cx);
    } else {
        caffeine_start(cx, Preset::Indefinite);
    }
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
    let s = cx.global_mut::<Services>();
    let old = s.settings.night_temp;
    set_night_temp(&mut s.settings, f);
    let changed = s.settings.night_temp != old;
    if changed && s.settings.night_light {
        s.gamma.set(true, s.settings.night_temp);
    }
    changed
}

pub(crate) fn toggle_dnd(s: &mut Settings) {
    s.dnd = !s.dnd;
}

pub(crate) fn set_night_temp(s: &mut Settings, f: f32) {
    let (min, max) = (NIGHT_TEMP_MIN as f32, NIGHT_TEMP_MAX as f32);
    let snapped = snap(f, min, max, NIGHT_TEMP_STEP as f32);
    s.night_temp = (min + snapped * (max - min)).round() as u16;
}

pub(crate) fn night_frac(s: &Settings) -> f32 {
    s.night_temp.saturating_sub(NIGHT_TEMP_MIN) as f32 / (NIGHT_TEMP_MAX - NIGHT_TEMP_MIN) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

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
