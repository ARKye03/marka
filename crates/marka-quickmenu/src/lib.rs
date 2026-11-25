mod layout;
mod page;
mod sections;
mod view;

use gpui::{App, Global, WindowHandle};

use crate::view::{QuickMenu, open_menu};

#[derive(Default)]
pub(crate) struct Services {
    pub window: Option<WindowHandle<QuickMenu>>,
}

impl Global for Services {}

pub fn init(cx: &mut App) {
    view::bind_keys(cx);
    cx.set_global(Services::default());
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
