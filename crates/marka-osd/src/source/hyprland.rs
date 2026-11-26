use std::time::Duration;

use gpui::{App, AppContext as _, AsyncApp};
use marka_hyprland::{Hypr, KeyboardInfo, main_keyboard, parse_devices, parse_layout_event};
use marka_system::bounded;

use crate::show;
use crate::state::{LayoutTracker, Osd};

const REQUEST_LIMIT: Duration = Duration::from_secs(2);

pub(crate) async fn keyboards(hypr: &Hypr) -> Result<Vec<KeyboardInfo>, String> {
    let json = bounded(REQUEST_LIMIT, hypr.request("j/devices")).await?;
    parse_devices(&json).map_err(|e| e.to_string())
}

pub(crate) fn spawn(cx: &mut App) {
    let hypr = match Hypr::from_env() {
        Ok(h) => h,
        Err(e) => return log::info!("osd: no Hyprland: {e}"),
    };
    // `None` marks a (re)connect.
    let (tx, rx) = smol::channel::unbounded::<Option<String>>();
    let watcher = hypr.clone();
    cx.background_spawn(async move {
        watcher
            .watch_lines(move |line| {
                let _ = tx.try_send(line.map(str::to_owned));
            })
            .await
    })
    .detach();
    cx.spawn(async move |cx| {
        let mut tracker = LayoutTracker::default();
        while let Ok(msg) = rx.recv().await {
            match msg {
                None => {
                    let name = keyboards(&hypr)
                        .await
                        .ok()
                        .and_then(|kbs| main_keyboard(&kbs).map(|k| k.active_keymap.clone()));
                    tracker.rebaseline(name);
                }
                Some(line) => {
                    let Some(change) = parse_layout_event(&line) else {
                        continue;
                    };
                    if !tracker.observe(&change.layout) {
                        continue;
                    }
                    let code = keyboards(&hypr)
                        .await
                        .ok()
                        .and_then(|kbs| {
                            kbs.iter()
                                .find(|k| k.name == change.keyboard)
                                .or_else(|| main_keyboard(&kbs))
                                .map(KeyboardInfo::code)
                        })
                        .unwrap_or_default();
                    let osd = Osd::Layout {
                        name: change.layout,
                        code,
                    };
                    cx.update(|cx| show(osd, cx));
                }
            }
        }
    })
    .detach();
}

pub(crate) async fn show_caps_lock(hypr: &Hypr, cx: &mut AsyncApp) {
    match keyboards(hypr).await {
        Ok(kbs) => match main_keyboard(&kbs) {
            Some(kb) => {
                let osd = Osd::CapsLock(kb.caps_lock);
                cx.update(|cx| show(osd, cx));
            }
            None => log::warn!("osd: no keyboard"),
        },
        Err(e) => log::warn!("osd: caps lock: {e}"),
    }
}
