mod cli;
mod format;
mod page;
mod store;
mod tile;

use std::num::NonZeroUsize;

use gpui::{App, Subscription};
use marka_ipc::Topic;

pub use marka_audio::{Change, Levels, Origin, Recording, Target};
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

/// The streams recording from a microphone right now, one entry per stream.
pub fn recordings(cx: &App) -> Vec<Recording> {
    store::store(cx).read(cx).snapshot.recordings.clone()
}

/// Calls `f` only when [`recordings`] changes.
pub fn observe_recordings(cx: &mut App, f: impl Fn(&mut App) + 'static) -> Subscription {
    let mut last = recordings(cx);
    cx.observe(&store::store(cx), move |store, cx| {
        let now = &store.read(cx).snapshot.recordings;
        if *now != last {
            last.clone_from(now);
            f(cx);
        }
    })
}
