use std::sync::Arc;

use gpui::{App, AsyncApp, Entity};
use marka_net::{Client, NetError, SETTLE, Snapshot, next_burst};

use crate::NetGlobal;
use crate::state::{Action, NetState, SCAN_CAP};

fn set_snapshot(state: &Entity<NetState>, cx: &mut AsyncApp, snapshot: Snapshot) {
    state.update(cx, |s, cx| {
        if s.snapshot != snapshot {
            s.snapshot = snapshot;
            cx.notify();
        }
    });
}

async fn refresh(client: &Client, state: &Entity<NetState>, cx: &mut AsyncApp) {
    match client.snapshot().await {
        Ok(snapshot) => set_snapshot(state, cx, snapshot),
        Err(e) => log::warn!("network: {e}"),
    }
}

pub(crate) fn watch(state: Entity<NetState>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let client = match Client::system().await {
            Ok(c) => Arc::new(c),
            Err(e) => {
                log::warn!("network unavailable: {e}");
                return set_snapshot(&state, cx, Snapshot::default());
            }
        };
        // Subscribed before the first snapshot so no change falls in the gap.
        let changes = client.changes().await;
        let shared = client.clone();
        cx.update(|cx| cx.global_mut::<NetGlobal>().client = Some(shared));
        refresh(&client, &state, cx).await;
        let mut changes = match changes {
            Ok(c) => c,
            Err(e) => return log::warn!("network changes: {e}"),
        };
        while next_burst(&mut changes, SETTLE).await {
            refresh(&client, &state, cx).await;
        }
    })
    .detach();
}

/// Detached on the app, not tied to the page: a closed menu must not drop `connect`
/// mid-flight, which would leave the profile it just created behind.
pub(crate) fn run(a: Action, cx: &mut App) {
    let global = cx.global::<NetGlobal>();
    let (state, client) = (global.state.clone(), global.client.clone());
    let kind = a.kind();
    let Some(client) = client else {
        state.update(cx, |s, cx| {
            s.finish(kind, Err(NetError::NoNm));
            cx.notify();
        });
        return;
    };
    state.update(cx, |s, cx| {
        s.begin(&a);
        cx.notify();
    });
    cx.spawn(async move |cx| {
        let result = match a {
            Action::Connect { ssid, psk } => client.connect(&ssid, psk).await,
            Action::Disconnect => client.disconnect().await,
            Action::Forget(ssid) => client.forget(&ssid).await.map(|_| ()),
            Action::SetWifi(on) => client.set_wifi(on).await,
            Action::SetAirplane(on) => client.set_airplane(on).await,
            Action::Scan => client.scan().await,
        };
        if let Err(e) = &result {
            log::warn!("network: {e}");
        }
        state.update(cx, |s, cx| {
            s.finish(kind, result);
            cx.notify();
        });
        // Wakes the page to stop its spinner when no new scan result arrives.
        if kind == crate::state::ActionKind::Scan {
            cx.background_executor().timer(SCAN_CAP).await;
            state.update(cx, |_, cx| cx.notify());
        }
    })
    .detach();
}
