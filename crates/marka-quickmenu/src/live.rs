use std::sync::Arc;

use gpui::{App, AsyncApp, Entity};
use marka_gamma::Status;
use marka_system::{Battery, BatteryInfo, Logind, PowerProfiles, ProfilesInfo};
use smol::channel::Receiver;
use smol::stream::{Stream, StreamExt};

use crate::services::Services;

/// Hardware state that arrives in the background. The open menu observes it.
pub(crate) struct Live {
    pub battery: Option<BatteryInfo>,
    pub profiles: Option<ProfilesInfo>,
    pub gamma: Status,
}

impl Live {
    pub(crate) fn new(gamma: Status) -> Self {
        Self {
            battery: None,
            profiles: None,
            gamma,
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
