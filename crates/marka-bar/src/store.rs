use std::io;
use std::sync::Arc;

use gpui::{App, AppContext as _, AsyncApp, Context, Task, WeakEntity};
use marka_compositor::{Action, BarState, Change, Compositor, Window};
use marka_ui::settings_store::SettingsStore;
use smol::channel::{Receiver, unbounded};
use uuid::Uuid;

use crate::bar::bar_display;

pub struct CompositorStore {
    pub state: BarState,
    comp: Option<Arc<Compositor>>,
    wave_wanted: bool,
    cover_check: Option<Task<()>>,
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
        cx.observe(&marka_media::store(cx), |this, _, cx| this.follow_wave(cx))
            .detach();
        cx.observe_global::<SettingsStore>(Self::follow_wave)
            .detach();
        Self {
            state: BarState::default(),
            comp,
            // Music may already play when the bar is opened again.
            wave_wanted: marka_media::wave_wanted(cx),
            cover_check: None,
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

    fn follow_wave(&mut self, cx: &mut Context<Self>) {
        let wanted = marka_media::wave_wanted(cx);
        if self.wave_wanted != wanted {
            self.wave_wanted = wanted;
            self.check_covered(cx);
        }
    }

    /// Asks the compositor only while the answer matters. A newer check replaces a running one.
    fn check_covered(&mut self, cx: &mut Context<Self>) {
        let Some(comp) = self.comp.clone().filter(|_| self.wave_wanted) else {
            self.cover_check = None;
            return;
        };
        let outputs = cx.background_spawn(async move { comp.covered_outputs().await });
        self.cover_check = Some(cx.spawn(async move |_, cx| {
            // On an error the bar counts as visible: an old answer could keep the wave flat.
            let outputs = outputs.await.unwrap_or_else(|e| {
                log::error!("covered outputs: {e}");
                Vec::new()
            });
            cx.update(|cx| {
                let bar = bar_display(cx).and_then(|d| d.uuid().ok());
                marka_media::set_covered(covered(&outputs, bar), cx);
            });
        }));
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
            wave_wanted: false,
            cover_check: None,
            _tasks: Vec::new(),
        }
    }
}

/// Whether the bar's display is one of `outputs`. GPUI has no output names, only ids made from them.
fn covered(outputs: &[String], bar: Option<Uuid>) -> bool {
    let id = |name: &String| Uuid::new_v5(&Uuid::NAMESPACE_DNS, name.as_bytes());
    bar.is_some_and(|bar| outputs.iter().any(|name| id(name) == bar))
}

fn may_cover(c: &Change) -> bool {
    matches!(
        c,
        Change::Connected | Change::Windows | Change::Workspace(_) | Change::ActiveWindow(_)
    )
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
    let _ = this.update(cx, CompositorStore::check_covered);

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
        if batch.iter().any(may_cover) {
            let _ = this.update(cx, CompositorStore::check_covered);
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
    fn covered_only_on_the_bars_own_output() {
        let bar = Some(Uuid::new_v5(&Uuid::NAMESPACE_DNS, b"eDP-1"));
        let outputs = ["DP-1", "eDP-1"].map(String::from);
        assert!(covered(&outputs, bar));
        assert!(!covered(&outputs[..1], bar));
        assert!(!covered(&outputs, None));
    }

    #[test]
    fn titles_and_layouts_never_cover() {
        for c in [
            Change::Connected,
            Change::Windows,
            Change::Workspace(2),
            Change::ActiveWindow(None),
        ] {
            assert!(may_cover(&c), "{c:?}");
        }
        assert!(!may_cover(&Change::WindowTitle {
            id: "1".into(),
            title: "t".into()
        }));
        assert!(!may_cover(&Change::ActiveClass(None)));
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
