// Preset list and label are consumed by the UI in a later task.
#[allow(dead_code)]
mod caffeine;
mod layout;
mod live;
mod night;
mod page;
mod sections;
mod services;
mod theme_page;
mod view;

use gpui::App;

use crate::services::Services;
use crate::view::open_menu;

pub fn init(cx: &mut App) {
    view::bind_keys(cx);
    services::init(cx);
    marka_powermenu::set_on_open(close);
}

pub fn toggle(cx: &mut App) {
    if let Some(handle) = cx.global_mut::<Services>().window.take()
        && handle
            .update(cx, |_, window, _| window.remove_window())
            .is_ok()
    {
        return;
    }
    marka_powermenu::close(cx);
    match open_menu(cx) {
        Ok(handle) => cx.global_mut::<Services>().window = Some(handle),
        Err(e) => log::error!("open quick menu: {e}"),
    }
}

/// Dropping the window drops the view, so the next open starts on the main page.
pub fn close(cx: &mut App) {
    if let Some(handle) = cx.global_mut::<Services>().window.take() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}
