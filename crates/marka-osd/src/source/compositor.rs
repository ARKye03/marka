use std::time::Duration;

use gpui::{App, AppContext as _, AsyncApp};
use marka_compositor::{Change, Compositor, KeyboardInfo, Kind, main_keyboard};
use marka_system::bounded;

use crate::show;
use crate::state::{LayoutTracker, Osd};

const REQUEST_LIMIT: Duration = Duration::from_secs(2);

pub(crate) async fn keyboards(comp: &Compositor) -> Result<Vec<KeyboardInfo>, String> {
    bounded(REQUEST_LIMIT, comp.keyboards()).await
}

pub(crate) fn spawn(comp: Option<Compositor>, cx: &mut App) {
    let comp = match comp {
        Some(c) if c.kind() == Kind::Hyprland => c,
        _ => return log::info!("osd: no keyboard layout source on this compositor"),
    };
    let (tx, rx) = smol::channel::unbounded::<Change>();
    let watcher = comp.clone();
    cx.background_spawn(async move {
        watcher
            .watch(move |change| {
                let _ = tx.try_send(change);
            })
            .await
    })
    .detach();
    cx.spawn(async move |cx| {
        let mut tracker = LayoutTracker::default();
        while let Ok(change) = rx.recv().await {
            match change {
                Change::Connected => {
                    let name = keyboards(&comp)
                        .await
                        .ok()
                        .and_then(|kbs| main_keyboard(&kbs).map(|k| k.active_keymap.clone()));
                    tracker.rebaseline(name);
                }
                Change::Layout { keyboard, layout } => {
                    if !tracker.observe(&layout) {
                        continue;
                    }
                    let code = keyboards(&comp)
                        .await
                        .ok()
                        .and_then(|kbs| {
                            kbs.iter()
                                .find(|k| k.name == keyboard)
                                .or_else(|| main_keyboard(&kbs))
                                .map(KeyboardInfo::code)
                        })
                        .unwrap_or_default();
                    let osd = Osd::Layout { name: layout, code };
                    cx.update(|cx| show(osd, cx));
                }
                _ => {}
            }
        }
    })
    .detach();
}

pub(crate) async fn show_caps_lock(comp: &Compositor, cx: &mut AsyncApp) {
    match keyboards(comp).await {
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
