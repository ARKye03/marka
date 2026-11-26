mod caffeine;
mod clip;
mod layout;
mod live;
mod night;
mod page;
mod sections;
mod services;
mod theme_page;
mod view;

use std::sync::Mutex;

use gpui::App;

use crate::services::Services;
use crate::view::open_menu;

static ON_OPEN: Mutex<Option<fn(&mut App)>> = Mutex::new(None);

/// Runs `f` each time the menu opens; lets another menu close itself without a crate cycle.
pub fn set_on_open(f: fn(&mut App)) {
    *ON_OPEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
}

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
    let on_open = *ON_OPEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = on_open {
        f(cx);
    }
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
