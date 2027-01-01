pub mod calendar;
pub mod card;
mod center;
mod focus;
mod popup_view;
pub mod popups;
pub mod store;

use std::sync::Arc;

use gpui::{App, Global};
use marka_ui::window_slot::{self, WindowSlot};
use marka_ui::{commands, panel};

use crate::center::CenterView;
use crate::popup_view::PopupView;
pub use store::Store;

#[derive(Default)]
struct Services {
    popup: WindowSlot<PopupView>,
    center: WindowSlot<CenterView>,
    calendar: Option<Arc<marka_system::Calendar>>,
}

impl Global for Services {}

pub fn init(cx: &mut App) {
    store::init(cx);
    focus::init(cx);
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
    follow_center(cx);
    connect_calendar(cx);
}

fn connect_calendar(cx: &mut App) {
    cx.spawn(
        async move |cx| match marka_system::Calendar::connect().await {
            Ok(client) => {
                cx.update(|cx| cx.global_mut::<Services>().calendar = Some(Arc::new(client)));
            }
            Err(e) => log::warn!("session bus unavailable; no events in the calendar: {e}"),
        },
    )
    .detach();
}

/// The compositor closes the center when its display goes away. Popups stay off while it is open.
fn follow_center(cx: &mut App) {
    cx.on_window_closed(|cx, id| {
        if slot(cx).handle().is_some_and(|h| h.window_id() == id) {
            close(cx);
        }
    })
    .detach();
}

fn slot(cx: &mut App) -> &mut WindowSlot<CenterView> {
    &mut cx.global_mut::<Services>().center
}

pub fn toggle(cx: &mut App) {
    if window_slot::close(cx, slot) {
        set_center_open(false, cx);
        return;
    }
    panel::opening(cx, "notifications");
    set_center_open(true, cx);
    let opening = center::open(cx);
    window_slot::open(cx, slot, opening, |e, cx| {
        log::error!("open notification center: {e}");
        set_center_open(false, cx);
    });
}

/// Dropping the window drops the view, so the next open starts on the current month.
pub fn close(cx: &mut App) {
    let s = slot(cx);
    if s.is_pending() || s.handle().is_some() {
        window_slot::close(cx, slot);
        set_center_open(false, cx);
    }
}

fn set_center_open(open: bool, cx: &mut App) {
    Store::global(cx).update(cx, |s, cx| s.set_center_open(open, cx));
}
