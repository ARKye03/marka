mod icons;
mod page;
mod prompt_card;
mod service;
pub mod state;

use std::sync::Arc;

use gpui::{App, AppContext as _, AsyncApp, Entity, Global, Task};
use marka_bluez::{AgentEvent, AgentOptions, Bluez, Notifier, watch_blocked};
use marka_i18n::{Msg, tr};
use marka_ui::tile::{Tile, tile as ui_tile};
use smol::stream::StreamExt;
use zbus::Connection;

pub use crate::page::BluetoothPage;
pub use crate::service::{
    answer_prompt, cancel_pairing, click_device, client, forget, set_trusted, start_discovery,
    state, toggle_power,
};
pub use crate::state::BtState;
use crate::state::tile_view;

struct Bluetooth {
    state: Entity<BtState>,
    client: Option<Arc<Bluez>>,
}

impl Global for Bluetooth {}

pub fn init(cx: &mut App) {
    let state = cx.new(|_| BtState::default());
    cx.set_global(Bluetooth {
        state: state.clone(),
        client: None,
    });
    marka_ui::input::bind_keys(cx);
    prompt_card::bind_keys(cx);
    marka_ui::commands::on_shutdown(
        cx,
        Box::new(|cx| match client(cx) {
            Some(client) => cx.background_spawn(client.shutdown()),
            None => Task::ready(()),
        }),
    );
    cx.spawn(async move |cx| run(state, cx).await).detach();
}

async fn run(state: Entity<BtState>, cx: &mut AsyncApp) {
    let bluez = match Bluez::system().await {
        Ok(b) => b,
        Err(e) => return log::warn!("bluetooth unavailable: {e}"),
    };
    let shared = bluez.clone();
    cx.update(|cx| cx.global_mut::<Bluetooth>().client = Some(shared));
    let notifier = match Connection::session().await {
        Ok(session) => Some(Notifier::new(session)),
        Err(e) => {
            log::info!("bluetooth: no session bus, unsolicited requests are rejected: {e}");
            None
        }
    };
    let agent = bluez
        .serve_agent(AgentOptions {
            default: true,
            notifier,
        })
        .await;
    match agent {
        Ok(events) => {
            let state = state.clone();
            cx.spawn(async move |cx| {
                while let Ok(event) = events.recv().await {
                    state.update(cx, |s, cx| {
                        match event {
                            AgentEvent::Prompt(p) => s.prompt = Some(p),
                            AgentEvent::Clear(dev) => {
                                if s.prompt.as_ref().is_some_and(|p| p.device == dev) {
                                    s.prompt = None;
                                }
                            }
                            AgentEvent::Released => {}
                        }
                        cx.notify();
                    });
                }
            })
            .detach();
        }
        Err(e) => log::warn!("bluetooth: pairing agent: {e}"),
    }
    if let Some(mut blocked) = watch_blocked() {
        let state = state.clone();
        cx.spawn(async move |cx| {
            while let Some(b) = blocked.next().await {
                state.update(cx, |s, cx| {
                    s.rfkill = Some(b);
                    cx.notify();
                });
            }
        })
        .detach();
    }
    let mut events = bluez.watch();
    while let Some(e) = events.next().await {
        state.update(cx, |s, cx| {
            s.model.apply(e);
            cx.notify();
        });
    }
}

pub fn tile(cx: &mut App) -> Tile {
    let view = tile_view(state(cx).read(cx));
    ui_tile(
        "bluetooth",
        "icons/bluetooth.svg",
        tr(Msg::QuickmenuBluetooth).into(),
        view.status.into(),
        view.active,
    )
    .disabled(view.disabled)
    .on_toggle(|_, _, cx| toggle_power(cx))
}
