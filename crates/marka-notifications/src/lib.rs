pub mod calendar;
pub mod card;
mod popup_view;
pub mod popups;
pub mod store;

use gpui::{Global, WindowHandle};

use crate::popup_view::PopupView;
pub use store::Store;

#[derive(Default)]
struct Services {
    popup: Option<WindowHandle<PopupView>>,
}

impl Global for Services {}

pub fn init(cx: &mut gpui::App) {
    store::init(cx);
    cx.set_global(Services::default());
    let store = Store::global(cx);
    // The store never opens windows; they follow its state.
    cx.observe(&store, |_, cx| popup_view::sync_window(cx))
        .detach();
}

pub fn toggle(_cx: &mut gpui::App) {}

pub fn close(_cx: &mut gpui::App) {}
