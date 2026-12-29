//! What is playing: the pill in the centre of the bar, and the player panel it opens.

mod art;
mod panel;
mod pill;
mod store;
mod wave;

use gpui::{AnyView, App, AppContext as _, Entity, Global};

use crate::pill::Pill;

pub use art::{Art, PANEL_ART, PILL_ART};
pub use store::{MediaStore, Seeked};

struct Services {
    store: Entity<MediaStore>,
    pill: Entity<Pill>,
}

impl Global for Services {}

pub fn init(cx: &mut App) {
    let store = cx.new(MediaStore::new);
    store.update(cx, |_, cx| MediaStore::watch(cx));
    let pill = cx.new(|cx| Pill::new(store.clone(), cx));
    cx.set_global(Services { store, pill });
    panel::init(cx);
}

pub fn store(cx: &App) -> Entity<MediaStore> {
    cx.global::<Services>().store.clone()
}

pub fn pill(cx: &App) -> AnyView {
    cx.global::<Services>().pill.clone().into()
}

/// Tells the pill how far the bar's side groups reach in from the left and right screen edges.
/// Safe to call while drawing, and does nothing when neither changed.
pub fn set_sides(left: f32, right: f32, cx: &mut App) {
    let pill = cx.global::<Services>().pill.clone();
    if pill.read(cx).sides() != (left, right) {
        cx.defer(move |cx| pill.update(cx, |p, cx| p.set_sides((left, right), cx)));
    }
}

/// Whether sound moves the wave behind the pill, as long as the bar can be seen.
pub fn wave_wanted(cx: &App) -> bool {
    wave::wanted(&cx.global::<Services>().store, cx)
}

/// Tells the wave whether something hides the whole bar, so that it does not run for nothing.
pub fn set_covered(covered: bool, cx: &mut App) {
    let wave = cx.global::<Services>().pill.read(cx).wave.clone();
    wave.update(cx, |w, cx| w.set_covered(covered, cx));
}
