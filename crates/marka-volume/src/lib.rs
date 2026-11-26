// Views land in a later task and are the only callers of most of these.
#![allow(dead_code)]

mod bar;
mod cli;
mod format;
mod store;

use gpui::App;
use marka_ipc::Topic;

pub use bar::{VolumeButton, bar_button};
pub use marka_audio::{Change, Origin, Target};
pub use store::AudioStore;

use marka_audio::Audio;

fn apply_boost(cx: &mut App) {
    let max = format::max_for(marka_ui::settings_store::settings(cx).audio_boost);
    store::store(cx).update(cx, |s, _| {
        s.max = max;
        s.audio.set_max(max);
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
