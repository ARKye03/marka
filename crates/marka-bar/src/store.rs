use std::sync::Arc;

use gpui::{AppContext as _, AsyncApp, Context, Task, WeakEntity};
use marka_hyprland::{Event, Hypr, HyprState, WorkspaceInfo, parse_workspaces};
use smol::channel::{Receiver, unbounded};

pub struct HyprStore {
    pub state: HyprState,
    hypr: Option<Arc<Hypr>>,
    _tasks: Vec<Task<()>>,
}

impl HyprStore {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let hypr = match Hypr::from_env() {
            Ok(h) => Some(Arc::new(h)),
            Err(e) => {
                log::error!("hyprland unavailable: {e}");
                None
            }
        };
        let mut tasks = Vec::new();
        if let Some(hypr) = &hypr {
            let (tx, rx) = unbounded();
            let watcher = hypr.clone();
            tasks.push(cx.background_spawn(async move {
                watcher
                    .watch(move |ev| {
                        let _ = tx.send_blocking(ev);
                    })
                    .await
            }));
            let hypr = hypr.clone();
            tasks.push(cx.spawn(async move |this, cx| run(this, hypr, rx, cx).await));
        }
        Self {
            state: HyprState::default(),
            hypr,
            _tasks: tasks,
        }
    }

    pub fn dispatch(&self, lua: String, cx: &mut Context<Self>) {
        let Some(hypr) = self.hypr.clone() else {
            return;
        };
        cx.background_spawn(async move {
            if let Err(e) = hypr.dispatch(&lua).await {
                log::error!("dispatch `{lua}`: {e}");
            }
        })
        .detach();
    }
}

/// Seeds from a snapshot, then replays queued events on top of it in order.
async fn run(this: WeakEntity<HyprStore>, hypr: Arc<Hypr>, rx: Receiver<Event>, cx: &mut AsyncApp) {
    let h = hypr.clone();
    match cx
        .background_executor()
        .spawn(async move { h.snapshot().await })
        .await
    {
        Ok(seed) => {
            let updated = this.update(cx, |store, cx| {
                if store.state != seed {
                    store.state = seed;
                    cx.notify();
                }
            });
            if updated.is_err() {
                return;
            }
        }
        Err(e) => log::error!("hyprland snapshot failed: {e}"),
    }

    while let Ok(first) = rx.recv().await {
        let mut batch = vec![first];
        while let Ok(ev) = rx.try_recv() {
            batch.push(ev);
        }
        let Ok(fx) = this.update(cx, |store, _| store.state.apply_batch(&batch)) else {
            return;
        };
        let mut changed = fx.changed;
        if fx.refetch_workspaces
            && let Some(ws) = fetch_workspaces(&hypr, cx).await
        {
            let Ok(c) = this.update(cx, |store, _| store.state.set_occupancy(&ws)) else {
                return;
            };
            changed |= c;
        }
        if changed && this.update(cx, |_, cx| cx.notify()).is_err() {
            return;
        }
    }
}

async fn fetch_workspaces(hypr: &Arc<Hypr>, cx: &AsyncApp) -> Option<Vec<WorkspaceInfo>> {
    let h = hypr.clone();
    let reply = cx
        .background_executor()
        .spawn(async move { h.request("j/workspaces").await })
        .await;
    match reply.map(|r| parse_workspaces(&r)) {
        Ok(Ok(ws)) => Some(ws),
        Ok(Err(e)) => {
            log::error!("parse j/workspaces: {e}");
            None
        }
        Err(e) => {
            log::error!("request j/workspaces: {e}");
            None
        }
    }
}
