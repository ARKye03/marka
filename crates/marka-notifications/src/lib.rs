pub mod card;
pub mod popups;
pub mod store;

pub use store::Store;

pub fn init(cx: &mut gpui::App) {
    store::init(cx);
}

pub fn toggle(_cx: &mut gpui::App) {}

pub fn close(_cx: &mut gpui::App) {}
