use std::sync::Arc;

use gpui::{App, AppContext as _, Entity, RenderImage};
use marka_sni::{CALL_TIMEOUT, Host, Item, ItemId, Status, TrayEvent, connect, start};

use crate::icon::{Resolved, TrayIcon, resolve};

pub(crate) struct Entry {
    pub item: Item,
    pub icons: Resolved,
}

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

    pub fn get(&self, id: &ItemId) -> Option<&Entry> {
        self.entries.iter().find(|e| &e.item.id == id)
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
                tray.update(cx, |t, cx| {
                    if t.apply(Update::Unavailable) {
                        cx.notify();
                    }
                });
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
            tray.update(cx, |t, cx| {
                if t.apply(update) {
                    cx.notify();
                }
            });
        }
    })
    .detach();
}

#[cfg(test)]
pub(crate) mod tests {
    use marka_sni::{Icon, ItemId};

    use super::*;

    pub(crate) fn item(name: &str, title: &str, status: Status) -> Item {
        Item {
            id: ItemId {
                bus: format!(":1.{name}"),
                path: "/StatusNotifierItem".into(),
            },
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
