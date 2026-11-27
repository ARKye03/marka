mod clip;
mod layout;
mod live;
mod night;
mod page;
mod sections;
mod services;
mod theme_page;
mod view;
mod wall;

use gpui::App;
use marka_ui::{commands, panel};

pub use sections::night_disabled;
pub use services::{gamma_status, night_frac, observe_live, set_night_temp};

use crate::services::Services;
use crate::view::open_menu;

pub fn init(cx: &mut App) {
    view::bind_keys(cx);
    services::init(cx);
    commands::register_window(cx, "quickmenu", toggle);
    panel::register_panel(cx, "quickmenu", close);
}

pub fn toggle(cx: &mut App) {
    if let Some(handle) = cx.global_mut::<Services>().window.take()
        && handle
            .update(cx, |_, window, _| window.remove_window())
            .is_ok()
    {
        return;
    }
    panel::opening(cx, "quickmenu");
    match open_menu(cx) {
        Ok(handle) => cx.global_mut::<Services>().window = Some(handle),
        Err(e) => log::error!("open quick menu: {e}"),
    }
}

pub fn toggle_network(cx: &mut App) {
    toggle(cx);
    if let Some(handle) = cx.global::<Services>().window {
        let _ = handle.update(cx, |menu, _, cx| menu.set_page(page::Page::Network, cx));
        marka_network::scan(cx);
    }
}

/// Dropping the window drops the view, so the next open starts on the main page.
pub fn close(cx: &mut App) {
    if let Some(handle) = cx.global_mut::<Services>().window.take() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}
