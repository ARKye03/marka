mod cli;
mod format;
mod page;
mod store;
mod tile;

use std::num::NonZeroUsize;

use gpui::App;
use marka_ipc::Topic;

pub use marka_audio::{Change, Levels, Origin, Target};
pub use page::page;
pub use store::AudioStore;
pub use tile::tile;

use marka_audio::Audio;

fn apply_boost(cx: &mut App) {
    let max = format::max_for(marka_ui::settings_store::settings(cx).audio_boost);
    store::store(cx).update(cx, |s, cx| {
        if s.max == max {
            return;
        }
        s.max = max;
        s.audio.set_max(max);
        cx.notify();
    });
}

pub fn init(cx: &mut App) {
    let (audio, snaps, changes) = Audio::spawn();
    store::install(cx, audio, snaps, changes);
    apply_boost(cx);
    cx.observe_global::<marka_ui::settings_store::SettingsStore>(apply_boost)
        .detach();
    marka_ui::commands::register(cx, Topic::Audio, Box::new(cli::handle));
}

pub fn changes(cx: &mut App) -> smol::channel::Receiver<Change> {
    store::store(cx).update(cx, |s, _| s.subscribe())
}

/// See [`Audio::levels`].
pub fn levels(cx: &App, bars: NonZeroUsize) -> Levels {
    store::store(cx).read(cx).audio.levels(bars)
}
