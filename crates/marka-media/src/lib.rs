//! What is playing: the pill in the centre of the bar, and the player panel it opens.

mod art;
mod panel;
mod pill;
mod store;
mod wave;

use gpui::{App, AppContext as _, Entity, Global, IntoElement, canvas, div, prelude::*};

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

/// The pill in the centre of its parent. Add it after the bar's side groups.
pub fn pill(cx: &App) -> impl IntoElement + use<> {
    centred(cx.global::<Services>().pill.clone())
}

/// Lays the pill out only once the elements before it have their final place, so that it fits
/// between them in the same frame.
fn centred(pill: Entity<Pill>) -> impl IntoElement {
    canvas(
        |bounds, window, cx| {
            let layer = div().size_full().flex().items_center().justify_center();
            let mut layer = layer.child(pill).into_any_element();
            layer.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
            layer
        },
        |_, mut layer, window, cx| layer.paint(window, cx),
    )
    .absolute()
    .inset_0()
}

/// Tells the pill how far the bar's side groups reach in from the left and right screen edges.
/// Call it while they are prepainted.
pub fn set_sides(left: f32, right: f32, cx: &mut App) {
    let pill = cx.global::<Services>().pill.clone();
    pill.update(cx, |p, _| p.set_sides((left, right)));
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
