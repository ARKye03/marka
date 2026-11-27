pub mod calendar;
pub mod card;
mod center;
mod popup_view;
pub mod popups;
pub mod store;

use gpui::{App, Global, WindowHandle};
use marka_ui::{commands, panel};

use crate::center::CenterView;
use crate::popup_view::PopupView;
pub use store::Store;

#[derive(Default)]
struct Services {
    popup: Option<WindowHandle<PopupView>>,
    center: Option<WindowHandle<CenterView>>,
}

impl Global for Services {}

pub fn init(cx: &mut App) {
    store::init(cx);
    center::bind_keys(cx);
    cx.set_global(Services::default());
    commands::register_window(cx, "notifications", toggle);
    panel::register_panel(cx, "notifications", close);
    commands::on_shutdown(
        cx,
        Box::new(|cx| Store::global(cx).update(cx, |s, cx| s.flush(cx))),
    );
    let store = Store::global(cx);
    // The store never opens windows; they follow its state.
    cx.observe(&store, |_, cx| popup_view::sync_window(cx))
        .detach();
}

pub fn toggle(cx: &mut App) {
    if let Some(handle) = cx.global_mut::<Services>().center.take()
        && handle
            .update(cx, |_, window, _| window.remove_window())
            .is_ok()
    {
        set_center_open(false, cx);
        return;
    }
    panel::opening(cx, "notifications");
    set_center_open(true, cx);
    match center::open(cx) {
        Ok(handle) => cx.global_mut::<Services>().center = Some(handle),
        Err(e) => {
            log::error!("open notification center: {e}");
            set_center_open(false, cx);
        }
    }
}

/// Dropping the window drops the view, so the next open starts on the current month.
pub fn close(cx: &mut App) {
    if let Some(handle) = cx.global_mut::<Services>().center.take() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
        set_center_open(false, cx);
    }
}

fn set_center_open(open: bool, cx: &mut App) {
    Store::global(cx).update(cx, |s, cx| s.set_center_open(open, cx));
}
