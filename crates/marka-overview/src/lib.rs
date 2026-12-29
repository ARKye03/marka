mod data;
mod model;
mod thumbs;
mod view;

use gpui::{App, Global};
use marka_ui::window_slot::{self, WindowSlot};
use marka_ui::{commands, panel};

use crate::view::Overview;

#[derive(Default)]
struct State {
    window: WindowSlot<Overview>,
}

impl Global for State {}

pub fn init(cx: &mut App) {
    view::bind_keys(cx);
    cx.set_global(State::default());
    cx.set_global(thumbs::Thumbs::default());
    commands::register_window(cx, "overview", toggle);
}

fn slot(cx: &mut App) -> &mut WindowSlot<Overview> {
    &mut cx.global_mut::<State>().window
}

pub fn toggle(cx: &mut App) {
    if window_slot::close(cx, slot) {
        return;
    }
    panel::opening(cx, "overview");
    let opening = view::open(cx);
    window_slot::open(cx, slot, opening, |e, _| log::error!("open overview: {e}"));
}
