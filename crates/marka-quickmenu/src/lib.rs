mod clip;
mod layout;
mod live;
mod night;
mod page;
mod sections;
mod services;
mod view;

use gpui::App;
use marka_ui::window_slot::{self, WindowSlot};
use marka_ui::{commands, panel};

pub use sections::night_disabled;
pub use services::{gamma_status, night_frac, observe_live, set_night_temp};

use crate::services::Services;
use crate::view::{QuickMenu, open_menu};

pub fn init(cx: &mut App) {
    view::bind_keys(cx);
    services::init(cx);
    commands::register_window(cx, "quickmenu", toggle);
    panel::register_panel(cx, "quickmenu", close);
}

fn slot(cx: &mut App) -> &mut WindowSlot<QuickMenu> {
    &mut cx.global_mut::<Services>().window
}

pub fn toggle(cx: &mut App) {
    if window_slot::close(cx, slot) {
        return;
    }
    panel::opening(cx, "quickmenu");
    let opening = open_menu(cx);
    window_slot::open(cx, slot, opening, |e, _| {
        log::error!("open quick menu: {e}")
    });
}

pub fn toggle_network(cx: &mut App) {
    toggle(cx);
    window_slot::when_open(cx, slot, |menu, _, cx| {
        menu.set_page(page::Page::Network, cx);
        marka_network::scan(cx);
    });
}

/// Dropping the window drops the view, so the next open starts on the main page.
pub fn close(cx: &mut App) {
    window_slot::close(cx, slot);
}
