use std::io;
use std::sync::Arc;

use gpui::{App, AppContext as _, AsyncApp, Context, Task, WeakEntity};
use marka_compositor::{Action, BarState, Change, Compositor, Window};
use smol::channel::{Receiver, unbounded};

pub struct CompositorStore {
    pub state: BarState,
    comp: Option<Arc<Compositor>>,
    _tasks: Vec<Task<()>>,
}

impl CompositorStore {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let comp = Compositor::detect().map(Arc::new);
        if comp.is_none() {
            log::error!("no compositor detected");
        }
        let mut tasks = Vec::new();
        if let Some(comp) = &comp {
            let (tx, rx) = unbounded();
            let watcher = comp.clone();
            tasks.push(cx.background_spawn(async move {
                watcher
                    .watch(move |c| {
                        let _ = tx.send_blocking(c);
                    })
                    .await
            }));
            let comp = comp.clone();
            tasks.push(cx.spawn(async move |this, cx| run(this, comp, rx, cx).await));
        }
        Self {
            state: BarState::default(),
            comp,
            _tasks: tasks,
        }
    }

    pub fn dispatch(&self, a: Action, cx: &mut Context<Self>) {
        let Some(comp) = self.comp.clone() else {
            return;
        };
        cx.background_spawn(async move {
            if let Err(e) = comp.dispatch(&a).await {
                log::error!("dispatch {a:?}: {e}");
            }
        })
        .detach();
    }

    pub(crate) fn windows(&self, cx: &App) -> Task<io::Result<Vec<Window>>> {
        let Some(comp) = self.comp.clone() else {
            return Task::ready(Err(io::ErrorKind::NotConnected.into()));
        };
        cx.background_spawn(async move { comp.windows().await })
    }

    /// Skips actions whose window has closed: some compositors apply those to another window.
    /// Also skips moves to the workspace the window is on: fht re-inserts it, which reorders tiles.
    pub(crate) fn dispatch_if_open(&self, actions: Vec<Action>, cx: &App) {
        let Some(comp) = self.comp.clone() else {
            return;
        };
        cx.background_spawn(async move {
            let windows = match comp.windows().await {
                Ok(w) => w,
                Err(e) => return log::error!("windows: {e}"),
            };
            for a in actions.iter().filter(|a| applies(a, &windows)) {
                if let Err(e) = comp.dispatch(a).await {
                    log::error!("dispatch {a:?}: {e}");
                }
            }
        })
        .detach();
    }

    #[cfg(test)]
    pub(crate) fn for_test(state: BarState) -> Self {
        Self {
            state,
            comp: None,
            _tasks: Vec::new(),
        }
    }
}

fn applies(a: &Action, windows: &[Window]) -> bool {
    match a {
        Action::MoveWindow { id, slot } => {
            windows.iter().any(|w| &w.id == id && w.workspace != *slot)
        }
        Action::FocusWindow(id)
        | Action::CloseWindow(id)
        | Action::SetFullscreen { id, .. }
        | Action::SetFloating { id, .. } => windows.iter().any(|w| &w.id == id),
        Action::FocusWorkspace(_) | Action::FocusRelative { .. } | Action::MoveFocused { .. } => {
            true
        }
    }
}

/// Seeds from a snapshot, then replays queued changes on top of it in order.
async fn run(
    this: WeakEntity<CompositorStore>,
    comp: Arc<Compositor>,
    rx: Receiver<Change>,
    cx: &mut AsyncApp,
) {
    if !reseed(&this, &comp, cx).await {
        return;
    }

    while let Ok(first) = rx.recv().await {
        let mut batch = vec![first];
        while let Ok(c) = rx.try_recv() {
            batch.push(c);
        }
        let Ok(fx) = this.update(cx, |store, _| store.state.apply_batch(&batch)) else {
            return;
        };
        let mut changed = fx.changed;
        if batch.contains(&Change::Connected) {
            if !reseed(&this, &comp, cx).await {
                return;
            }
        } else if fx.refetch
            && let Some(occ) = fetch_occupancy(&comp, cx).await
        {
            let Ok(c) = this.update(cx, |store, _| store.state.set_occupied(occ)) else {
                return;
            };
            changed |= c;
        }
        if changed && this.update(cx, |_, cx| cx.notify()).is_err() {
            return;
        }
    }
}

/// Returns false once the store is gone.
async fn reseed(
    this: &WeakEntity<CompositorStore>,
    comp: &Arc<Compositor>,
    cx: &mut AsyncApp,
) -> bool {
    let c = comp.clone();
    match cx
        .background_executor()
        .spawn(async move { c.bar_state().await })
        .await
    {
        Ok(seed) => this
            .update(cx, |store, cx| {
                if store.state != seed {
                    store.state = seed;
                    cx.notify();
                }
            })
            .is_ok(),
        Err(e) => {
            log::error!("bar state failed: {e}");
            true
        }
    }
}

async fn fetch_occupancy(
    comp: &Arc<Compositor>,
    cx: &AsyncApp,
) -> Option<[bool; marka_compositor::WORKSPACE_COUNT]> {
    let c = comp.clone();
    match cx
        .background_executor()
        .spawn(async move { c.occupancy().await })
        .await
    {
        Ok(occ) => Some(occ),
        Err(e) => {
            log::error!("occupancy failed: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_menu::test_window;

    #[test]
    fn actions_on_closed_windows_are_dropped() {
        let open = [test_window("1", "foot")];
        assert!(applies(&Action::CloseWindow("1".into()), &open));
        assert!(!applies(&Action::CloseWindow("2".into()), &open));
        let unset = Action::SetFullscreen {
            id: "2".into(),
            on: false,
        };
        assert!(!applies(&unset, &open));
        assert!(applies(&Action::FocusWorkspace(1), &open));
    }

    #[test]
    fn move_to_the_current_workspace_is_dropped() {
        let open = [test_window("1", "foot")];
        let to = |slot| Action::MoveWindow {
            id: "1".into(),
            slot,
        };
        assert!(!applies(&to(open[0].workspace), &open));
        assert!(applies(&to(open[0].workspace + 1), &open));
    }
}
