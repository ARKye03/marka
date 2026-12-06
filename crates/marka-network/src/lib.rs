mod indicator;
mod page;
mod service;
pub mod state;

use std::sync::Arc;

use gpui::{App, AppContext as _, Entity, Global};
use marka_i18n::{Msg, tr};
use marka_net::Client;
use marka_ui::tile::{Tile, tile as ui_tile};

pub use crate::indicator::Indicator;
pub use crate::page::{NetworkPage, page_actions};
use crate::service::{run, watch};
use crate::state::{Action, NetState, tile_view};

struct NetGlobal {
    state: Entity<NetState>,
    client: Option<Arc<Client>>,
}

impl Global for NetGlobal {}

pub fn init(cx: &mut App) {
    let state = cx.new(|_| NetState::default());
    cx.set_global(NetGlobal {
        state: state.clone(),
        client: None,
    });
    page::bind_keys(cx);
    marka_ui::input::bind_keys(cx);
    watch(state, cx);
}

pub fn state(cx: &App) -> Entity<NetState> {
    cx.global::<NetGlobal>().state.clone()
}

pub fn scan(cx: &mut App) {
    let on = state(cx)
        .read(cx)
        .snapshot
        .wifi
        .as_ref()
        .is_some_and(|w| w.enabled);
    if on {
        run(Action::Scan, cx);
    }
}

pub fn tile(cx: &mut App) -> Tile {
    let state = state(cx).read(cx);
    let view = tile_view(&state.snapshot, state.busy.is_some());
    let active = view.active;
    ui_tile(
        "wifi",
        view.icon,
        tr(Msg::QuickmenuWifi).into(),
        view.status.into(),
        active,
    )
    .disabled(view.disabled)
    .on_toggle(move |_, _, cx| run(Action::SetWifi(!active), cx))
}

#[cfg(test)]
pub(crate) fn set_test_global(state: Entity<NetState>, cx: &mut App) {
    cx.set_global(NetGlobal {
        state,
        client: None,
    });
}
