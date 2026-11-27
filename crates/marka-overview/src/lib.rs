mod data;
mod model;
mod thumbs;
mod view;

use gpui::{App, Global, WindowHandle};
use marka_ui::{commands, panel};

use crate::view::Overview;

#[derive(Default)]
struct State {
    window: Option<WindowHandle<Overview>>,
}

impl Global for State {}

pub fn init(cx: &mut App) {
    view::bind_keys(cx);
    cx.set_global(State::default());
    cx.set_global(thumbs::Thumbs::default());
    commands::register_window(cx, "overview", toggle);
}

pub fn toggle(cx: &mut App) {
    if let Some(handle) = cx.global_mut::<State>().window.take()
        && handle
            .update(cx, |_, window, _| window.remove_window())
            .is_ok()
    {
        return;
    }
    panel::opening(cx, "overview");
    match view::open(cx) {
        Ok(handle) => cx.global_mut::<State>().window = Some(handle),
        Err(e) => log::error!("open overview: {e}"),
    }
}
