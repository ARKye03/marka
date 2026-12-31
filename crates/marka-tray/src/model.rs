use std::sync::Arc;

use gpui::{App, AppContext as _, Entity, Global, RenderImage};
use marka_sni::{CALL_TIMEOUT, Host, Item, ItemId, Status, TrayEvent, connect, start};

use crate::icon::{Resolved, TrayIcon, resolve};

pub(crate) struct Entry {
    pub item: Item,
    pub icons: Resolved,
}

/// What is known about the app behind one tray item.
#[derive(Clone, Debug, PartialEq)]
pub struct TrayApp {
    pub app_id: String,
    pub title: String,
    pub unit: Option<String>,
}

/// The apps in the tray, in tray order. Replaced only when the list differs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrayApps(pub Vec<TrayApp>);

impl Global for TrayApps {}

#[expect(clippy::large_enum_variant, reason = "short-lived, one per event")]
pub(crate) enum Update {
    Upsert(Item, Resolved),
    Removed(ItemId),
    Unavailable,
}

pub(crate) struct Tray {
    pub entries: Vec<Entry>,
    pub available: bool,
    pub host: Option<Host>,
    /// Replaced images, for the view to release from the window's atlas.
    pub pending_drops: Vec<Arc<RenderImage>>,
}

fn images(r: &Resolved) -> impl Iterator<Item = Arc<RenderImage>> {
    [Some(&r.icon), r.attention.as_ref(), r.overlay.as_ref()]
        .into_iter()
        .flatten()
        .filter_map(|i| match i {
            TrayIcon::Image(img) => Some(img.clone()),
            _ => None,
        })
}

impl Tray {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            available: true,
            host: None,
            pending_drops: Vec::new(),
        }
    }

    pub fn apply(&mut self, u: Update) -> bool {
        match u {
            Update::Upsert(item, icons) => {
                match self.entries.iter_mut().find(|e| e.item.id == item.id) {
                    Some(e) if e.item == item => return false,
                    Some(e) => {
                        let old = std::mem::replace(e, Entry { item, icons });
                        self.pending_drops.extend(images(&old.icons));
                    }
                    None => self.entries.push(Entry { item, icons }),
                }
                true
            }
            Update::Removed(id) => {
                let Some(i) = self.entries.iter().position(|e| e.item.id == id) else {
                    return false;
                };
                let old = self.entries.remove(i);
                self.pending_drops.extend(images(&old.icons));
                true
            }
            Update::Unavailable => {
                let changed = self.available || !self.entries.is_empty();
                for e in self.entries.drain(..) {
                    self.pending_drops.extend(images(&e.icons));
                }
                self.available = false;
                changed
            }
        }
    }

    pub fn needs_attention(&self) -> bool {
        self.entries
            .iter()
            .any(|e| e.item.status == Status::NeedsAttention)
    }

    fn apps(&self) -> TrayApps {
        let app = |e: &Entry| TrayApp {
            app_id: e.item.app_id.clone(),
            title: e.item.title.clone(),
            unit: e.item.unit.clone(),
        };
        TrayApps(self.entries.iter().map(app).collect())
    }

    pub fn get(&self, id: &ItemId) -> Option<&Entry> {
        self.entries.iter().find(|e| &e.item.id == id)
    }
}

fn apply(tray: &Entity<Tray>, u: Update, cx: &mut App) {
    let changed = tray.update(cx, |t, cx| {
        let changed = t.apply(u);
        if changed {
            cx.notify();
        }
        changed
    });
    if !changed {
        return;
    }
    let apps = tray.read(cx).apps();
    if *cx.global::<TrayApps>() != apps {
        cx.set_global(apps);
    }
}

pub(crate) fn spawn_host(tray: Entity<Tray>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let started = cx
            .background_spawn(async {
                let conn = connect().await.map_err(|e| e.to_string())?;
                start(conn, CALL_TIMEOUT).await
            })
            .await;
        let (host, events) = match started {
            Ok(started) => started,
            Err(e) => {
                log::warn!("tray unavailable: {e}");
                cx.update(|cx| apply(&tray, Update::Unavailable, cx));
                return;
            }
        };
        tray.update(cx, |t, _| t.host = Some(host));
        while let Ok(event) = events.recv().await {
            let update = match event {
                TrayEvent::Added(_, item) | TrayEvent::Changed(_, item) => {
                    cx.background_spawn(async move {
                        let icons = resolve(&item);
                        Update::Upsert(item, icons)
                    })
                    .await
                }
                TrayEvent::Removed(id) => Update::Removed(id),
                TrayEvent::Unavailable => Update::Unavailable,
            };
            cx.update(|cx| apply(&tray, update, cx));
        }
    })
    .detach();
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::TestAppContext;
    use marka_sni::{Icon, ItemId};

    use super::*;

    pub(crate) fn item(name: &str, title: &str, status: Status) -> Item {
        Item {
            id: ItemId {
                bus: format!(":1.{name}"),
                path: "/StatusNotifierItem".into(),
            },
            app_id: name.into(),
            unit: Some(format!("app-{name}-1.scope")),
            title: title.into(),
            status,
            icon: Icon::Name(String::new()),
            attention: None,
            overlay: None,
            tooltip: None,
            is_menu: false,
            menu: None,
            theme_path: None,
        }
    }

    pub(crate) fn upsert(item: Item) -> Update {
        let icons = resolve(&item);
        Update::Upsert(item, icons)
    }

    fn order(t: &Tray) -> Vec<String> {
        t.entries.iter().map(|e| e.item.id.bus.clone()).collect()
    }

    #[test]
    fn apply_order_and_dedupe() {
        let mut t = Tray::new();
        let (a, b) = (
            item("a", "A", Status::Active),
            item("b", "B", Status::Active),
        );
        assert!(t.apply(upsert(a.clone())));
        assert!(t.apply(upsert(b.clone())));
        assert_eq!(order(&t), [":1.a", ":1.b"]);
        assert!(!t.apply(upsert(a.clone())));
        let renamed = Item {
            title: "A2".into(),
            ..a
        };
        assert!(t.apply(upsert(renamed)));
        assert_eq!(order(&t), [":1.a", ":1.b"]);
        assert_eq!(t.get(&b.id).unwrap().item.title, "B");
        assert!(t.apply(Update::Removed(b.id.clone())));
        assert!(!t.apply(Update::Removed(b.id)));
    }

    fn app(name: &str, title: &str) -> TrayApp {
        TrayApp {
            app_id: name.into(),
            title: title.into(),
            unit: Some(format!("app-{name}-1.scope")),
        }
    }

    #[gpui::test]
    fn publishes_the_apps_in_the_tray(cx: &mut TestAppContext) {
        let notified = Rc::new(Cell::new(0));
        let tray = cx.update(|cx| {
            cx.set_global(TrayApps::default());
            let count = notified.clone();
            cx.observe_global::<TrayApps>(move |_| count.set(count.get() + 1))
                .detach();
            cx.new(|_| Tray::new())
        });
        let send = |u: Update, cx: &mut TestAppContext| {
            cx.update(|cx| apply(&tray, u, cx));
            cx.update(|cx| cx.global::<TrayApps>().0.clone())
        };
        let (a, b) = (
            item("a", "A", Status::Active),
            item("b", "", Status::Active),
        );
        send(upsert(a.clone()), cx);
        assert_eq!(send(upsert(b.clone()), cx), [app("a", "A"), app("b", "")]);
        assert_eq!(notified.get(), 2);

        let new_icon = Item {
            icon: Icon::Name("other".into()),
            ..b
        };
        send(upsert(new_icon), cx);
        assert_eq!(notified.get(), 2);

        assert_eq!(send(Update::Removed(a.id), cx), [app("b", "")]);
        assert_eq!(send(Update::Unavailable, cx), []);
        assert_eq!(notified.get(), 4);
    }

    #[test]
    fn attention() {
        let mut t = Tray::new();
        assert!(!t.needs_attention());
        t.apply(upsert(item("a", "A", Status::Active)));
        t.apply(upsert(item("b", "B", Status::NeedsAttention)));
        assert!(t.needs_attention());
        assert!(t.apply(Update::Unavailable));
        assert!(t.entries.is_empty() && !t.available);
        assert!(!t.apply(Update::Unavailable));
    }
}
