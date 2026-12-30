use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use marka_system::bounded;
use smol::stream::{Stream, StreamExt};
use zbus::Connection;
use zbus::proxy::CacheProperties;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::{MenuNode, RawLayout, parse_layout};

#[zbus::proxy(interface = "com.canonical.dbusmenu", assume_defaults = false)]
pub(crate) trait DBusMenu {
    fn get_layout(&self, parent: i32, depth: i32, props: &[&str])
    -> zbus::Result<(u32, RawLayout)>;
    fn about_to_show(&self, id: i32) -> zbus::Result<bool>;
    fn event(&self, id: i32, event_id: &str, data: &Value<'_>, timestamp: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    fn layout_updated(&self, revision: u32, parent: i32) -> zbus::Result<()>;
    #[zbus(signal)]
    fn items_properties_updated(
        &self,
        updated: Vec<(i32, HashMap<String, OwnedValue>)>,
        removed: Vec<(i32, Vec<String>)>,
    ) -> zbus::Result<()>;
}

#[derive(Debug)]
pub enum MenuUpdate {
    Layout,
    Props {
        updated: Vec<(i32, HashMap<String, OwnedValue>)>,
        removed: Vec<(i32, Vec<String>)>,
    },
}

#[derive(Clone)]
pub struct MenuClient {
    pub(crate) conn: Connection,
    pub(crate) bus: String,
    pub(crate) path: OwnedObjectPath,
    pub(crate) limit: Duration,
}

impl MenuClient {
    async fn proxy(&self) -> zbus::Result<DBusMenuProxy<'static>> {
        DBusMenuProxy::builder(&self.conn)
            .destination(self.bus.clone())?
            .path(self.path.clone())?
            .cache_properties(CacheProperties::No)
            .build()
            .await
    }

    pub async fn layout(&self) -> Result<MenuNode, String> {
        let (_, raw) = bounded(self.limit, async {
            self.proxy().await?.get_layout(0, -1, &[]).await
        })
        .await?;
        Ok(parse_layout(&raw))
    }

    pub async fn about_to_show(&self, id: i32) -> Result<bool, String> {
        bounded(self.limit, async {
            self.proxy().await?.about_to_show(id).await
        })
        .await
    }

    pub async fn event(&self, id: i32, kind: &str) -> Result<(), String> {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as u32);
        bounded(self.limit, async {
            self.proxy()
                .await?
                .event(id, kind, &Value::I32(0), secs)
                .await
        })
        .await
    }

    pub async fn updates(
        &self,
    ) -> Result<impl Stream<Item = MenuUpdate> + Unpin + Send + use<>, String> {
        let (layout, props) = bounded(self.limit, async {
            let proxy = self.proxy().await?;
            let layout = proxy.receive_layout_updated().await?;
            let props = proxy.receive_items_properties_updated().await?;
            Ok::<_, zbus::Error>((layout, props))
        })
        .await?;
        let layout = layout.map(|_| MenuUpdate::Layout);
        let props = props.filter_map(|m| {
            let a = m.args().ok()?;
            Some(MenuUpdate::Props {
                updated: a.updated().clone(),
                removed: a.removed().clone(),
            })
        });
        Ok(Box::pin(layout.or(props)))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Duration;

    use zbus::zvariant::{OwnedValue, Value};

    use super::*;
    use crate::fake::{FakeItem, FakeMenu, MENU_PATH, sample_layout};
    use crate::testbus::{TestBus, within};
    use crate::{Host, Item, TrayEvent, start};

    const LIMIT: Duration = Duration::from_secs(2);
    /// Generous: only a failing test waits this long.
    const WAIT: Duration = Duration::from_secs(20);

    struct Rig {
        _bus: TestBus,
        app: Connection,
        host: Host,
        item: Item,
    }

    async fn rig(bus: TestBus, menu: FakeMenu) -> Rig {
        let (host, rx) = start(bus.connect().await.unwrap(), LIMIT).await.unwrap();
        let app = bus.connect().await.unwrap();
        menu.serve(&app).await.unwrap();
        let fake = FakeItem::new("a");
        fake.set(
            "Menu",
            zbus::zvariant::ObjectPath::from_static_str_unchecked(MENU_PATH),
        );
        fake.register(&app).await.unwrap();
        let item = match within(WAIT, rx.recv()).await.expect("event").unwrap() {
            TrayEvent::Added(_, item) => item,
            e => panic!("expected Added, got {e:?}"),
        };
        Rig {
            _bus: bus,
            app,
            host,
            item,
        }
    }

    impl Rig {
        fn client(&self) -> MenuClient {
            self.host.menu(&self.item).expect("item has a menu")
        }
    }

    #[test]
    fn fetches_layout() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let rig = rig(bus, FakeMenu::new(sample_layout())).await;
            let root = rig.client().layout().await.unwrap();
            let labels: Vec<_> = root.rows().map(|r| r.label.as_str()).collect();
            assert_eq!(labels, ["Open", "Settings", "Quit"]);
        });
    }

    #[test]
    fn events_recorded() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let menu = FakeMenu {
                about_to_show: true,
                ..FakeMenu::new(sample_layout())
            };
            let events = menu.events.clone();
            let rig = rig(bus, menu).await;
            let client = rig.client();
            assert!(client.about_to_show(5).await.unwrap());
            client.event(5, "clicked").await.unwrap();
            let seen = events.lock().unwrap().clone();
            assert_eq!(seen, [(5, "clicked".to_string())]);
        });
    }

    #[test]
    fn updates_stream() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let menu = FakeMenu::new(sample_layout());
            let rig = rig(bus, menu).await;
            let mut updates = rig.client().updates().await.unwrap();
            FakeMenu::emit_layout_updated(&rig.app, 2, 0).await.unwrap();
            let first = within(WAIT, updates.next()).await.flatten();
            assert!(matches!(first, Some(MenuUpdate::Layout)), "{first:?}");

            let label: OwnedValue = Value::from("x").try_into().unwrap();
            let props = HashMap::from([("label".to_string(), label)]);
            FakeMenu::emit_props_updated(&rig.app, vec![(5, props)], vec![])
                .await
                .unwrap();
            match within(WAIT, updates.next()).await.flatten() {
                Some(MenuUpdate::Props { updated, removed }) => {
                    assert!(removed.is_empty());
                    assert_eq!(updated.len(), 1);
                    assert_eq!(updated[0].0, 5);
                    let v = updated[0].1["label"].try_clone().unwrap();
                    assert_eq!(String::try_from(v).unwrap(), "x");
                }
                other => panic!("expected Props, got {other:?}"),
            }
        });
    }

    #[test]
    fn hung_menu_times_out() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let menu = FakeMenu {
                hang: true,
                ..FakeMenu::new(sample_layout())
            };
            let rig = rig(bus, menu).await;
            let started = std::time::Instant::now();
            assert!(rig.client().layout().await.is_err());
            assert!(started.elapsed() < WAIT);
        });
    }
}
