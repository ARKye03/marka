use std::fmt::Display;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AsyncApp, Entity, Task};
use marka_gamma::Status;
use std::path::Path;

use marka_system::backlight::SYS_ROOT;
use marka_system::{
    Backlight, BacklightWatch, Battery, BatteryInfo, ClipState, Clipboard, Logind, PowerProfiles,
    ProfilesInfo,
};
use smol::channel::Receiver;
use smol::stream::{Stream, StreamExt};

use crate::caffeine::CaffeineState;
use crate::clip::{ClipUi, apply_read};
use crate::services::Services;

const CAFFEINE_TICK: Duration = Duration::from_secs(60);
pub(crate) const BUS_TIMEOUT: Duration = Duration::from_secs(5);

/// A hung peer must not leave the UI waiting: the call fails with a message instead.
pub(crate) async fn bounded<T, E: Display>(
    limit: Duration,
    call: impl Future<Output = Result<T, E>>,
) -> Result<T, String> {
    let call = async { call.await.map_err(|e| e.to_string()) };
    let timeout = async {
        smol::Timer::after(limit).await;
        Err(format!("no reply within {}s", limit.as_secs_f32()))
    };
    smol::future::or(call, timeout).await
}

/// Hardware state that arrives in the background. The open menu observes it.
pub(crate) struct Live {
    pub battery: Option<BatteryInfo>,
    pub profiles: Option<ProfilesInfo>,
    pub gamma: Status,
    pub clip: ClipUi,
    pub caffeine: CaffeineState,
}

impl Live {
    pub(crate) fn new(gamma: Status) -> Self {
        Self {
            battery: None,
            profiles: None,
            gamma,
            clip: ClipUi::default(),
            caffeine: CaffeineState::default(),
        }
    }
}

fn set<T: PartialEq>(live: &Entity<Live>, cx: &mut AsyncApp, slot: fn(&mut Live) -> &mut T, v: T) {
    live.update(cx, |l, cx| {
        let s = slot(l);
        if *s != v {
            *s = v;
            cx.notify();
        }
    });
}

/// Waits for the next change, then swallows the rest of its burst: one real change
/// arrives as several property signals.
async fn next_burst(changes: &mut (impl Stream<Item = ()> + Unpin)) -> bool {
    if changes.next().await.is_none() {
        return false;
    }
    while let Some(Some(())) = smol::future::poll_once(changes.next()).await {}
    true
}

pub(crate) fn watch_gamma(live: Entity<Live>, rx: Receiver<Status>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Ok(mut status) = rx.recv().await {
            while let Ok(s) = rx.try_recv() {
                status = s;
            }
            set(&live, cx, |l| &mut l.gamma, status);
        }
    })
    .detach();
}

/// External writes (brightnessctl) wake the open menu, which re-reads sysfs.
pub(crate) fn watch_brightness(
    live: Entity<Live>,
    bl: &Backlight,
    cx: &mut App,
) -> Option<BacklightWatch> {
    let (tx, rx) = smol::channel::bounded(1);
    let watch = bl
        .watch(Path::new(SYS_ROOT), move || {
            let _ = tx.try_send(());
        })
        .inspect_err(|e| log::warn!("brightness watch unavailable: {e}"))
        .ok()?;
    cx.spawn(async move |cx| {
        while rx.recv().await.is_ok() {
            live.update(cx, |_, cx| cx.notify());
        }
    })
    .detach();
    Some(watch)
}

/// A successful read also clears a stale failure; a failed one never clears anything.
pub(crate) async fn read_clip(clip: &Clipboard, live: &Entity<Live>, cx: &mut AsyncApp) {
    let state = bounded(BUS_TIMEOUT, clip.state()).await;
    if let Err(e) = &state {
        log::warn!("clipboard: read state: {e}");
    }
    live.update(cx, |l, cx| {
        apply_read(&mut l.clip, state.map_err(|_| ()));
        cx.notify();
    });
}

pub(crate) fn watch_clipboard(live: Entity<Live>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let clip = match Clipboard::connect().await {
            Ok(c) => Arc::new(c),
            Err(e) => {
                log::warn!("clipboard unavailable: {e}");
                live.update(cx, |l, cx| {
                    l.clip.state = Some(ClipState::Unavailable);
                    cx.notify();
                });
                return;
            }
        };
        // Subscribed before the first read so no event falls in the gap.
        let changes = clip.changes().await;
        let client = clip.clone();
        cx.update(|cx| cx.global_mut::<Services>().clip = Some(client));
        read_clip(&clip, &live, cx).await;
        let mut changes = match changes {
            Ok(c) => c,
            Err(e) => return log::warn!("clipboard changes: {e}"),
        };
        while next_burst(&mut changes).await {
            read_clip(&clip, &live, cx).await;
        }
    })
    .detach();
}

pub(crate) fn watch_battery(live: Entity<Live>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let battery = match Battery::connect().await {
            Ok(b) => b,
            Err(e) => return log::warn!("battery unavailable: {e}"),
        };
        let mut changes = match battery.changes().await {
            Ok(c) => c,
            Err(e) => return log::warn!("battery changes: {e}"),
        };
        loop {
            match battery.get().await {
                Ok(info) => set(&live, cx, |l| &mut l.battery, info.present.then_some(info)),
                Err(e) => log::warn!("battery: {e}"),
            }
            if !next_burst(&mut changes).await {
                return;
            }
        }
    })
    .detach();
}

pub(crate) fn watch_profiles(live: Entity<Live>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let profiles = match PowerProfiles::connect().await {
            Ok(p) => Arc::new(p),
            Err(e) => return log::warn!("power profiles unavailable: {e}"),
        };
        let mut changes = match profiles.changes().await {
            Ok(c) => c,
            Err(e) => return log::warn!("power profiles changes: {e}"),
        };
        let client = profiles.clone();
        cx.update(|cx| cx.global_mut::<Services>().profiles = Some(client));
        loop {
            match profiles.get().await {
                Ok(info) => set(&live, cx, |l| &mut l.profiles, Some(info)),
                Err(e) => log::warn!("power profiles: {e}"),
            }
            if !next_burst(&mut changes).await {
                return;
            }
        }
    })
    .detach();
}

fn caffeine_wake_delay(until: Instant, now: Instant) -> Duration {
    until.saturating_duration_since(now).min(CAFFEINE_TICK)
}

/// Acts through `Live` and the `Services` global so it keeps working with the menu closed.
/// Dropping the returned task cancels it.
pub(crate) fn caffeine_timer(live: Entity<Live>, cx: &mut App) -> Task<()> {
    cx.spawn(async move |cx| {
        loop {
            let Some(until) = live.read_with(cx, |l, _| l.caffeine.until()) else {
                return;
            };
            cx.background_executor()
                .timer(caffeine_wake_delay(until, Instant::now()))
                .await;
            let expired = cx.update(|cx| {
                let expired = live.update(cx, |l, cx| {
                    let expired = l.caffeine.expire_if_due(Instant::now());
                    cx.notify();
                    expired
                });
                if expired {
                    let s = cx.global_mut::<Services>();
                    s.inhibitor = None;
                    // Detached rather than dropped: this is the running task.
                    if let Some(t) = s.caffeine_timer.take() {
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

pub(crate) fn connect_logind(live: Entity<Live>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let logind = match Logind::connect().await {
            Ok(l) => Arc::new(l),
            Err(e) => return log::warn!("logind unavailable; brightness hidden: {e}"),
        };
        cx.update(|cx| {
            cx.global_mut::<Services>().logind = Some(logind);
            // Brightness visibility depends on logind; wake the open menu's observer.
            live.update(cx, |_, cx| cx.notify());
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_times_out_and_passes_through() {
        let ms = Duration::from_millis;
        let hung = bounded(ms(20), std::future::pending::<Result<(), String>>());
        assert!(smol::block_on(hung).is_err());
        let ok = bounded(ms(20), async { Ok::<_, String>(7) });
        assert_eq!(smol::block_on(ok), Ok(7));
        let err = bounded(ms(20), async { Err::<(), _>("boom") });
        assert_eq!(smol::block_on(err), Err("boom".to_string()));
    }

    #[test]
    fn wake_delay_caps_and_saturates() {
        let now = Instant::now();
        let secs = Duration::from_secs;
        assert_eq!(caffeine_wake_delay(now + secs(3600), now), secs(60));
        assert_eq!(caffeine_wake_delay(now + secs(20), now), secs(20));
        assert_eq!(caffeine_wake_delay(now, now + secs(5)), Duration::ZERO);
    }
}
