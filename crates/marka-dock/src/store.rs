use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, AppContext as _, AsyncApp, Context, Subscription, Task, WeakEntity};
use marka_apps::{AppEntry, Matcher};
use marka_compositor::{Action, Change, Compositor, Window};
use marka_runner::AppIndex;
use marka_tray::TrayApps;
use marka_ui::settings_store::{self, SettingsStore};
use smol::channel::{Receiver, unbounded};

use crate::defaults::{pick_defaults, should_seed, system_defaults};
use crate::model::{
    Click, DockItem, LaunchOrder, background_apps, build_items, click_target, cycle, reorder,
};

const PENDING_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) struct DockStore {
    pub(crate) items: Vec<DockItem>,
    pub(crate) focused: Option<String>,
    pending: HashMap<String, Task<()>>,
    clients: Vec<Window>,
    matcher: Matcher,
    order: LaunchOrder,
    comp: Option<Arc<Compositor>>,
    seeding: bool,
    launch_fn: fn(&mut App, Arc<AppEntry>),
    _tasks: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl DockStore {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let comp = Compositor::detect().map(Arc::new);
        if comp.is_none() {
            log::error!("dock: no compositor detected");
        }
        Self::build(comp, marka_runner::launch_app, cx)
    }

    fn build(
        comp: Option<Arc<Compositor>>,
        launch_fn: fn(&mut App, Arc<AppEntry>),
        cx: &mut Context<Self>,
    ) -> Self {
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
        let subscriptions = vec![
            cx.observe_global::<AppIndex>(|this, cx| this.on_index(cx)),
            cx.observe_global::<SettingsStore>(|this, cx| this.rebuild(cx)),
            cx.observe_global::<TrayApps>(|this, cx| this.rebuild(cx)),
        ];
        let mut this = Self {
            items: Vec::new(),
            focused: None,
            pending: HashMap::new(),
            clients: Vec::new(),
            matcher: Matcher::new(&[]),
            order: LaunchOrder::default(),
            comp,
            seeding: false,
            launch_fn,
            _tasks: tasks,
            _subscriptions: subscriptions,
        };
        // The observer only fires on later changes; an index loaded before us needs this pass.
        this.on_index(cx);
        this
    }

    fn on_index(&mut self, cx: &mut Context<Self>) {
        let apps = cx
            .try_global::<AppIndex>()
            .map_or(&[][..], |i| i.apps.as_slice());
        self.matcher = Matcher::new(apps);
        let index_len = apps.len();
        self.maybe_seed(index_len, cx);
        self.rebuild(cx);
    }

    fn maybe_seed(&mut self, index_len: usize, cx: &mut Context<Self>) {
        if self.seeding || !should_seed(settings_store::pins(cx), index_len) {
            return;
        }
        self.seeding = true;
        self._tasks.push(cx.spawn(async move |this, cx| {
            let (terminal, browser, files) =
                cx.background_executor().spawn(system_defaults()).await;
            let _ = this.update(cx, |store, cx| {
                // The user may have pinned something while defaults were resolving.
                if settings_store::pins(cx).is_some() {
                    return;
                }
                let pins = pick_defaults(terminal, browser, files, |id| {
                    store.matcher.by_id(id).is_some()
                });
                settings_store::update_pins(cx, |p| *p = pins);
            });
        }));
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let pinned = settings_store::pins(cx).unwrap_or_default().to_vec();
        let background = cx
            .try_global::<TrayApps>()
            .map(|t| background_apps(&t.0, &self.matcher))
            .unwrap_or_default();
        let items = build_items(
            &pinned,
            &self.clients,
            &background,
            self.focused.as_deref(),
            &self.matcher,
            &mut self.order,
        );
        if items != self.items {
            self.items = items;
            cx.notify();
        }
    }

    fn apply_focus(&mut self, id: Option<String>) {
        if let Some(a) = &id {
            for c in &mut self.clients {
                c.focus_history = if &c.id == a { 0 } else { c.focus_history + 1 };
            }
        }
        self.focused = id;
    }

    pub(crate) fn set_clients(&mut self, clients: Vec<Window>, cx: &mut Context<Self>) {
        let before = self.pending.len();
        let matcher = &self.matcher;
        self.pending.retain(|id, _| {
            !clients.iter().any(|c| {
                matcher
                    .lookup(&c.class, &c.initial_class)
                    .is_some_and(|e| &e.id == id)
            })
        });
        if self.pending.len() != before {
            cx.notify();
        }
        self.clients = clients;
        self.rebuild(cx);
    }

    pub(crate) fn activate(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(ix) else {
            return;
        };
        match click_target(item, self.focused.as_deref()) {
            Click::Launch => {
                if let Some(entry) = item.entry.clone() {
                    self.launch(entry, cx);
                }
            }
            Click::Focus(id) => self.focus(&id, cx),
        }
    }

    pub(crate) fn launch(&mut self, entry: Arc<AppEntry>, cx: &mut Context<Self>) {
        (self.launch_fn)(cx, entry.clone());
        let id = entry.id.clone();
        let timer = cx.spawn({
            let id = id.clone();
            async move |this, cx| {
                cx.background_executor().timer(PENDING_TIMEOUT).await;
                let _ = this.update(cx, |store, cx| {
                    if store.pending.remove(&id).is_some() {
                        cx.notify();
                    }
                });
            }
        });
        self.pending.insert(id, timer);
        cx.notify();
    }

    pub(crate) fn is_pending(&self, id: &str) -> bool {
        self.pending.contains_key(id)
    }

    pub(crate) fn scroll(&mut self, ix: usize, forward: bool, cx: &mut Context<Self>) {
        let target = self
            .items
            .get(ix)
            .and_then(|item| cycle(item, self.focused.as_deref(), forward));
        if let Some(id) = target {
            self.focus(&id, cx);
        }
    }

    pub(crate) fn focus(&self, id: &str, cx: &mut Context<Self>) {
        self.dispatch(Action::FocusWindow(id.to_string()), cx);
    }

    pub(crate) fn close_all(&self, ix: usize, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(ix) else {
            return;
        };
        for w in &item.windows {
            self.dispatch(Action::CloseWindow(w.id.clone()), cx);
        }
    }

    /// Pinning appends; no-op when the state already matches.
    pub(crate) fn set_pinned(&self, id: &str, pinned: bool, cx: &mut Context<Self>) {
        let current = settings_store::pins(cx).unwrap_or_default();
        if current.iter().any(|p| p == id) == pinned {
            return;
        }
        settings_store::update_pins(cx, |list| {
            if pinned {
                list.push(id.to_string());
            } else {
                list.retain(|p| p != id);
            }
        });
    }

    /// `from` and `to` index `items` and must both be pinned. Settings may hold pins that
    /// are hidden (uninstalled apps), so they are resolved to IDs before moving.
    pub(crate) fn move_pin(&self, from: usize, to: usize, cx: &mut Context<Self>) {
        let (Some(id), Some(target)) = (self.pinned_id(from), self.pinned_id(to)) else {
            return;
        };
        if id == target {
            return;
        }
        let (id, target) = (id.to_string(), target.to_string());
        settings_store::update_pins(cx, |list| move_id(list, &id, &target));
    }

    fn pinned_id(&self, ix: usize) -> Option<&str> {
        let item = self.items.get(ix).filter(|i| i.pinned)?;
        item.entry.as_ref().map(|e| e.id.as_str())
    }

    fn dispatch(&self, a: Action, cx: &mut Context<Self>) {
        let Some(comp) = self.comp.clone() else {
            return;
        };
        cx.background_spawn(async move {
            if let Err(e) = comp.dispatch(&a).await {
                log::error!("dock: dispatch {a:?}: {e}");
            }
        })
        .detach();
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        apps: Vec<Arc<AppEntry>>,
        pins: Vec<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        // Unwritable paths: saves fail with a warning instead of touching disk.
        let dead = |name: &str| std::path::PathBuf::from("/dev/null").join(name);
        cx.set_global(SettingsStore::in_memory(
            marka_settings::Settings::default(),
            dead("settings.toml"),
            Some(pins),
            dead("dock.json"),
        ));
        cx.set_global(AppIndex { apps });
        Self::build(None, |_, _| {}, cx)
    }
}

/// Moves `id` to `target`'s slot in the settings list, shifting the rest.
fn move_id(list: &mut Vec<String>, id: &str, target: &str) {
    let pos = |s: &str| list.iter().position(|p| p == s);
    if let (Some(from), Some(to)) = (pos(id), pos(target)) {
        *list = reorder(list, from, to);
    }
}

/// Each batch applies focus changes locally and issues at most one `windows()` request.
async fn run(
    this: WeakEntity<DockStore>,
    comp: Arc<Compositor>,
    rx: Receiver<Change>,
    cx: &mut AsyncApp,
) {
    while let Ok(first) = rx.recv().await {
        let mut batch = vec![first];
        while let Ok(c) = rx.try_recv() {
            batch.push(c);
        }
        let connected = batch.contains(&Change::Connected);
        let refetch = connected
            || batch
                .iter()
                .any(|c| matches!(c, Change::Windows | Change::WindowTitle { .. }));
        let focus: Vec<Option<String>> = batch
            .into_iter()
            .filter_map(|c| match c {
                Change::ActiveWindow(id) => Some(id),
                _ => None,
            })
            .collect();

        // No ActiveWindow arrives on connect, so read the current focus once.
        let active = if connected {
            let c = comp.clone();
            fetch("bar_state", async move { c.bar_state().await }, cx)
                .await
                .map(|s| s.active_id)
        } else {
            None
        };
        let clients = if refetch {
            let c = comp.clone();
            fetch("windows", async move { c.windows().await }, cx).await
        } else {
            None
        };

        let alive = this.update(cx, |store, cx| {
            for id in focus {
                store.apply_focus(id);
            }
            if let Some(active) = active {
                store.focused = active;
            }
            match clients {
                Some(clients) => store.set_clients(clients, cx),
                None => store.rebuild(cx),
            }
        });
        if alive.is_err() {
            return;
        }
    }
}

async fn fetch<T: Send + 'static>(
    what: &'static str,
    req: impl Future<Output = io::Result<T>> + Send + 'static,
    cx: &AsyncApp,
) -> Option<T> {
    match cx.background_executor().spawn(req).await {
        Ok(v) => Some(v),
        Err(e) => {
            log::error!("dock: {what}: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{Entity, TestAppContext};
    use marka_apps::parse_entry;
    use marka_tray::TrayApp;

    use super::*;
    use crate::model::test_window;

    fn app(id: &str, exec: &str) -> Arc<AppEntry> {
        let src = format!("[Desktop Entry]\nType=Application\nName={id}\nExec={exec}\n");
        Arc::new(parse_entry(id, &src, "Hyprland").unwrap())
    }

    fn client(id: &str, class: &str) -> Window {
        test_window(id, class)
    }

    fn store(
        cx: &mut TestAppContext,
        apps: Vec<Arc<AppEntry>>,
        pins: &[&str],
    ) -> Entity<DockStore> {
        let pins = pins.iter().map(|p| p.to_string()).collect();
        cx.new(|cx| DockStore::for_test(apps, pins, cx))
    }

    fn pins(cx: &mut TestAppContext) -> Option<Vec<String>> {
        cx.update(|cx| settings_store::pins(cx).map(<[String]>::to_vec))
    }

    #[gpui::test]
    fn pending_clears_on_match(cx: &mut TestAppContext) {
        let ff = app("firefox.desktop", "firefox");
        let store = store(cx, vec![ff.clone()], &["firefox.desktop"]);
        store.update(cx, |s, cx| s.launch(ff, cx));
        assert!(store.read_with(cx, |s, _| s.is_pending("firefox.desktop")));
        store.update(cx, |s, cx| s.set_clients(vec![client("a1", "firefox")], cx));
        assert!(!store.read_with(cx, |s, _| s.is_pending("firefox.desktop")));
    }

    #[gpui::test]
    fn pending_times_out(cx: &mut TestAppContext) {
        let ff = app("firefox.desktop", "firefox");
        let store = store(cx, vec![ff.clone()], &[]);
        store.update(cx, |s, cx| s.launch(ff, cx));
        cx.advance_clock(Duration::from_secs(9));
        cx.run_until_parked();
        assert!(store.read_with(cx, |s, _| s.is_pending("firefox.desktop")));
        cx.advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert!(!store.read_with(cx, |s, _| s.is_pending("firefox.desktop")));
    }

    #[gpui::test]
    fn notifies_only_on_change(cx: &mut TestAppContext) {
        let store = store(cx, vec![app("a.desktop", "a")], &[]);
        let fired = std::rc::Rc::new(std::cell::Cell::new(0));
        let f = fired.clone();
        cx.update(|cx| cx.observe(&store, move |_, _| f.set(f.get() + 1)).detach());

        store.update(cx, |s, cx| s.set_clients(vec![client("a1", "a")], cx));
        assert_eq!(fired.get(), 1);
        store.update(cx, |s, cx| s.set_clients(vec![client("a1", "a")], cx));
        assert_eq!(fired.get(), 1);

        let mut renamed = client("a1", "a");
        renamed.title = "new".into();
        store.update(cx, |s, cx| s.set_clients(vec![renamed], cx));
        assert_eq!(fired.get(), 2);
    }

    #[gpui::test]
    fn focus_updates_history_and_flag(cx: &mut TestAppContext) {
        let store = store(cx, vec![app("a.desktop", "a"), app("b.desktop", "b")], &[]);
        let mut a = client("a1", "a");
        a.focus_history = 1;
        let mut b = client("b1", "b");
        b.focus_history = 0;
        b.order = 2;
        store.update(cx, |s, cx| s.set_clients(vec![a, b], cx));
        store.update(cx, |s, cx| {
            s.apply_focus(Some("a1".into()));
            s.rebuild(cx);
        });
        store.read_with(cx, |s, _| {
            assert_eq!(s.focused.as_deref(), Some("a1"));
            assert!(s.items[0].focused && !s.items[1].focused);
            assert_eq!(s.items[0].windows[0].focus_history, 0);
            assert_eq!(s.items[1].windows[0].focus_history, 1);
        });
    }

    #[gpui::test]
    fn empty_class_is_tolerated(cx: &mut TestAppContext) {
        let store = store(cx, vec![app("a.desktop", "a")], &[]);
        store.update(cx, |s, cx| s.set_clients(vec![client("x1", "")], cx));
        store.update(cx, |s, cx| s.activate(0, cx));
        assert_eq!(store.read_with(cx, |s, _| s.items.len()), 1);
    }

    #[gpui::test]
    fn pin_writes_go_through_settings(cx: &mut TestAppContext) {
        let apps = vec![
            app("a.desktop", "a"),
            app("b.desktop", "b"),
            app("c.desktop", "c"),
        ];
        let store = store(cx, apps, &["a.desktop", "gone.desktop", "b.desktop"]);
        store.update(cx, |s, cx| s.set_pinned("c.desktop", true, cx));
        store.update(cx, |s, cx| s.set_pinned("c.desktop", true, cx));
        assert_eq!(
            pins(cx).unwrap(),
            ["a.desktop", "gone.desktop", "b.desktop", "c.desktop"]
        );
        // Items: a, b, c (gone is hidden). Move a onto c.
        store.update(cx, |s, cx| s.move_pin(0, 2, cx));
        assert_eq!(
            pins(cx).unwrap(),
            ["gone.desktop", "b.desktop", "c.desktop", "a.desktop"]
        );
        store.update(cx, |s, cx| s.set_pinned("b.desktop", false, cx));
        assert_eq!(
            pins(cx).unwrap(),
            ["gone.desktop", "c.desktop", "a.desktop"]
        );
        let ids: Vec<String> = store.read_with(cx, |s, _| {
            s.items.iter().map(|i| i.name.to_string()).collect()
        });
        assert_eq!(ids, ["c.desktop", "a.desktop"]);
    }

    fn set_tray(cx: &mut TestAppContext, ids: &[&str]) {
        let app = |id: &&str| TrayApp {
            app_id: id.to_string(),
            title: String::new(),
            unit: None,
        };
        let apps = TrayApps(ids.iter().map(app).collect());
        cx.update(|cx| cx.set_global(apps));
    }

    fn marked(cx: &mut TestAppContext, store: &Entity<DockStore>) -> Vec<String> {
        store.read_with(cx, |s, _| {
            let items = s.items.iter().filter(|i| i.background);
            items.map(|i| i.name.to_string()).collect()
        })
    }

    #[gpui::test]
    fn tray_apps_come_and_go(cx: &mut TestAppContext) {
        let store = store(cx, vec![app("a.desktop", "a")], &[]);
        set_tray(cx, &["a", "a"]);
        assert_eq!(marked(cx, &store), ["a.desktop"]);
        set_tray(cx, &["a"]);
        assert_eq!(marked(cx, &store), ["a.desktop"]);
        set_tray(cx, &[]);
        assert!(store.read_with(cx, |s, _| s.items.is_empty()));
    }

    #[gpui::test]
    fn tray_apps_appear_once_the_app_list_loads(cx: &mut TestAppContext) {
        let store = store(cx, Vec::new(), &[]);
        set_tray(cx, &["a"]);
        assert!(marked(cx, &store).is_empty());
        let apps = vec![app("a.desktop", "a")];
        cx.update(|cx| cx.set_global(AppIndex { apps }));
        assert_eq!(marked(cx, &store), ["a.desktop"]);
    }

    #[gpui::test]
    fn activating_a_background_app_launches_it(cx: &mut TestAppContext) {
        let store = store(cx, vec![app("a.desktop", "a")], &[]);
        set_tray(cx, &["a"]);
        store.update(cx, |s, cx| s.activate(0, cx));
        assert!(store.read_with(cx, |s, _| s.is_pending("a.desktop")));
    }

    #[test]
    fn move_id_shifts_neighbours() {
        let mut l: Vec<String> = ["a", "x", "b", "c"].map(String::from).to_vec();
        move_id(&mut l, "c", "a");
        assert_eq!(l, ["c", "a", "x", "b"]);
        move_id(&mut l, "c", "b");
        assert_eq!(l, ["a", "x", "b", "c"]);
        move_id(&mut l, "missing", "a");
        assert_eq!(l, ["a", "x", "b", "c"]);
    }
}
