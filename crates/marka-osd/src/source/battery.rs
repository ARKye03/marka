use std::time::Duration;

use gpui::App;
use marka_system::{Battery, bounded};
use smol::stream::StreamExt;

use crate::show;
use crate::state::{BatteryTracker, Osd};

const READ_LIMIT: Duration = Duration::from_secs(5);

pub(crate) fn spawn(cx: &mut App) {
    cx.spawn(async move |cx| {
        let battery = match Battery::connect().await {
            Ok(b) => b,
            Err(e) => return log::info!("osd: no UPower: {e}"),
        };
        let mut changes = match battery.power_changes().await {
            Ok(c) => c,
            Err(e) => return log::warn!("osd: battery changes: {e}"),
        };
        let base = match bounded(READ_LIMIT, battery.power_state()).await {
            Ok(s) => s,
            Err(e) => return log::warn!("osd: battery state: {e}"),
        };
        if !base.present {
            return log::info!("osd: no battery");
        }
        let mut tracker = BatteryTracker::default();
        tracker.observe(base.on_battery, base.warning);
        while changes.next().await.is_some() {
            let state = match bounded(READ_LIMIT, battery.power_state()).await {
                Ok(s) => s,
                Err(e) => {
                    log::warn!("osd: battery state: {e}");
                    continue;
                }
            };
            if let Some(event) = tracker.observe(state.on_battery, state.warning) {
                let osd = Osd::Battery {
                    percent: state.percent,
                    event,
                };
                cx.update(|cx| show(osd, cx));
            }
        }
        log::warn!("osd: battery change stream ended");
    })
    .detach();
}
