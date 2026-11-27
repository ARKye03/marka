use std::sync::Arc;

use gpui::{App, Entity, Task};
use marka_bluez::{Bluez, Bt, Discovery, PromptReply};
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

use crate::Bluetooth;
use crate::state::{BtState, Op, row_click, tile_view};

pub fn state(cx: &App) -> Entity<BtState> {
    cx.global::<Bluetooth>().state.clone()
}

pub fn client(cx: &App) -> Option<Arc<Bluez>> {
    cx.global::<Bluetooth>().client.clone()
}

fn run_op<F>(
    cx: &mut App,
    path: OwnedObjectPath,
    op: Op,
    call: impl FnOnce(Arc<Bluez>) -> F + 'static,
) where
    F: Future<Output = Result<(), String>> + 'static,
{
    let Some(client) = client(cx) else {
        return;
    };
    let state = state(cx);
    state.update(cx, |s, cx| {
        s.errors.remove(&path);
        s.busy.insert(path.clone(), op);
        cx.notify();
    });
    cx.spawn(async move |cx| {
        let result = call(client).await;
        if let Err(e) = &result {
            log::warn!("bluetooth: {op:?} {path}: {e}");
        }
        state.update(cx, |s, cx| {
            s.busy.remove(&path);
            if result.is_err() {
                s.errors.insert(path, op);
            }
            cx.notify();
        });
    })
    .detach();
}

pub fn toggle_power(cx: &mut App) {
    let state = state(cx);
    let s = state.read(cx);
    let Bt::Ready { adapter, .. } = s.bt() else {
        return;
    };
    if tile_view(s).disabled {
        return;
    }
    let Some(client) = client(cx) else {
        return;
    };
    state.update(cx, |s, cx| {
        s.power_busy = true;
        cx.notify();
    });
    cx.spawn(async move |cx| {
        if let Err(e) = client.set_powered(&adapter.path, !adapter.powered).await {
            log::warn!("bluetooth: power: {e}");
        }
        state.update(cx, |s, cx| {
            s.power_busy = false;
            cx.notify();
        });
    })
    .detach();
}

pub fn click_device(cx: &mut App, path: &ObjectPath<'_>) {
    let s = state(cx).read(cx);
    let Some(dev) = s.bt().device(path).cloned() else {
        return;
    };
    let busy = s.busy.contains_key(&dev.path);
    let Some(op) = row_click(&dev, busy, s.model.agent_ok()) else {
        return;
    };
    let target = dev.path.clone();
    run_op(cx, dev.path, op, move |client| async move {
        match op {
            Op::Connect => client.connect(&target).await,
            Op::Disconnect => client.disconnect(&target).await,
            _ => client.pair(&target).await,
        }
    });
}

pub fn set_trusted(cx: &mut App, path: &ObjectPath<'_>, on: bool) {
    let path = OwnedObjectPath::from(path.clone());
    let target = path.clone();
    run_op(cx, path, Op::Trust, move |client| async move {
        client.set_trusted(&target, on).await
    });
}

pub fn forget(cx: &mut App, path: &ObjectPath<'_>) {
    let Some(adapter) = state(cx).read(cx).bt().adapter().map(|a| a.path.clone()) else {
        return;
    };
    let path = OwnedObjectPath::from(path.clone());
    let target = path.clone();
    run_op(cx, path, Op::Forget, move |client| async move {
        client.forget(&adapter, &target).await
    });
}

pub fn answer_prompt(cx: &mut App, reply: PromptReply) {
    let cancel = state(cx).update(cx, |s, cx| {
        cx.notify();
        s.answer_prompt(reply)
    });
    if cancel {
        spawn_cancel_pairing(cx);
    }
}

pub fn cancel_pairing(cx: &mut App) {
    state(cx).update(cx, |s, cx| {
        s.answer_prompt(PromptReply::Cancel);
        cx.notify();
    });
    spawn_cancel_pairing(cx);
}

fn spawn_cancel_pairing(cx: &mut App) {
    if let Some(client) = client(cx) {
        cx.spawn(async move |_| client.cancel_pairing().await)
            .detach();
    }
}

pub fn start_discovery(cx: &mut App) -> Task<Option<Discovery>> {
    let adapter = state(cx).read(cx).bt().adapter().map(|a| a.path.clone());
    let (Some(client), Some(adapter)) = (client(cx), adapter) else {
        return Task::ready(None);
    };
    cx.spawn(
        async move |_| match Discovery::start(&client, adapter).await {
            Ok(discovery) => Some(discovery),
            Err(e) => {
                log::warn!("bluetooth: discovery: {e}");
                None
            }
        },
    )
}
