use std::path::Path;

use gpui::App;
use marka_system::Backlight;
use marka_system::Origin;
use marka_system::backlight::{SYS_ROOT, take_origin};

use crate::show;
use crate::state::{LevelTracker, Osd};

pub(crate) fn spawn(cx: &mut App) {
    let root = Path::new(SYS_ROOT);
    let Some(bl) = Backlight::find(root) else {
        log::info!("osd: no backlight");
        return;
    };
    let mut tracker = LevelTracker::default();
    if let Ok(raw) = bl.read(root) {
        tracker.observe(raw, false);
    }
    let (tx, rx) = smol::channel::bounded(1);
    let watch = match bl.watch(root, move || {
        let _ = tx.try_send(());
    }) {
        Ok(w) => w,
        Err(e) => {
            log::info!("osd: backlight watch unavailable: {e}");
            return;
        }
    };
    cx.spawn(async move |cx| {
        let _watch = watch;
        while rx.recv().await.is_ok() {
            let Ok(raw) = bl.read(root) else { continue };
            let quiet = take_origin(raw) != Origin::Command;
            if tracker.observe(raw, quiet) {
                let osd = Osd::Brightness(bl.to_fraction(raw));
                cx.update(|cx| show(osd, cx));
            }
        }
    })
    .detach();
}
