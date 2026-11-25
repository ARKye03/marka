mod defaults;
mod geometry;
mod matcher;
mod menu;
mod model;
mod reveal;
mod store;
mod view;

use gpui::App;

/// Opens the dock. Needs the settings store, theme and `marka_runner::init` first.
pub fn init(cx: &mut App) {
    view::open(cx);
}
