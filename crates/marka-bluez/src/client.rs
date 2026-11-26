use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use smol::channel::{Receiver, Sender};
use smol::stream::{Stream, StreamExt};
use zbus::fdo::{DBusProxy, ObjectManagerProxy};
use zbus::message::Type as MessageType;
use zbus::zvariant::OwnedObjectPath;
use zbus::{Connection, MatchRule, Message, MessageStream};

use crate::model::{Event, Objects, Props};

pub const BUS_NAME: &str = "org.bluez";

pub struct Bluez {
    conn: Connection,
}

impl Bluez {
    pub async fn system() -> zbus::Result<Arc<Bluez>> {
        Ok(Bluez::new(Connection::system().await?))
    }

    pub fn new(conn: Connection) -> Arc<Bluez> {
        Arc::new(Bluez { conn })
    }

    /// Snapshot first (or `Down`), then live changes. Dropping the stream stops the watcher.
    pub fn watch(self: &Arc<Self>) -> impl Stream<Item = Event> + Send + Unpin + 'static {
        let (tx, rx) = smol::channel::unbounded();
        let task = smol::spawn(self.clone().run(tx));
        Watch {
            rx: Box::pin(rx),
            _task: task,
        }
    }

    async fn run(self: Arc<Self>, tx: Sender<Event>) {
        if let Err(e) = self.pump(&tx).await {
            log::warn!("bluez: watch ended: {e}");
        }
    }

    async fn pump(&self, tx: &Sender<Event>) -> zbus::Result<()> {
        let conn = &self.conn;
        let dbus = DBusProxy::new(conn).await?;
        let manager = ObjectManagerProxy::builder(conn)
            .destination(BUS_NAME)?
            .path("/")?
            .build()
            .await?;
        let rule = MatchRule::builder()
            .msg_type(MessageType::Signal)
            .sender(BUS_NAME)?
            .interface("org.freedesktop.DBus.Properties")?
            .member("PropertiesChanged")?
            .path_namespace("/org/bluez")?
            .build();

        let owner = dbus
            .receive_name_owner_changed_with_args(&[(0, BUS_NAME)])
            .await?
            .map(|s| {
                s.args()
                    .ok()
                    .map(|a| Signal::Owner(a.new_owner().is_some()))
            });
        let added = manager.receive_interfaces_added().await?.map(|s| {
            let a = s.args().ok()?;
            let ifaces = a
                .interfaces_and_properties()
                .iter()
                .map(|(i, props)| (i.to_string(), owned_props(props.iter())))
                .collect();
            Some(Signal::Event(Event::Added(
                a.object_path().to_owned().into(),
                ifaces,
            )))
        });
        let removed = manager.receive_interfaces_removed().await?.map(|s| {
            let a = s.args().ok()?;
            let ifaces = a.interfaces().iter().map(|i| i.to_string()).collect();
            Some(Signal::Event(Event::Removed(
                a.object_path().to_owned().into(),
                ifaces,
            )))
        });
        let changed = MessageStream::for_match_rule(rule, conn, None)
            .await?
            .map(|m| {
                m.ok()
                    .and_then(|m| properties_changed(&m))
                    .map(Signal::Event)
            });
        let mut signals = Box::pin(owner.race(added).race(removed).race(changed));

        let first = if dbus.name_has_owner(BUS_NAME.try_into()?).await? {
            self.snapshot(&manager).await
        } else {
            Event::Down
        };
        if tx.send(first).await.is_err() {
            return Ok(());
        }
        while let Some(signal) = signals.next().await {
            let event = match signal {
                Some(Signal::Owner(true)) => self.snapshot(&manager).await,
                Some(Signal::Owner(false)) => Event::Down,
                Some(Signal::Event(e)) => e,
                None => continue,
            };
            if tx.send(event).await.is_err() {
                break;
            }
        }
        Ok(())
    }

    async fn snapshot(&self, manager: &ObjectManagerProxy<'_>) -> Event {
        match manager.get_managed_objects().await {
            Ok(objects) => Event::Snapshot(
                objects
                    .into_iter()
                    .map(|(path, ifaces)| {
                        let ifaces = ifaces
                            .into_iter()
                            .map(|(i, props)| (i.to_string(), props.into_iter().collect()))
                            .collect();
                        (path, ifaces)
                    })
                    .collect::<Objects>(),
            ),
            Err(e) => {
                log::warn!("bluez: GetManagedObjects: {e}");
                Event::Down
            }
        }
    }
}

enum Signal {
    Owner(bool),
    Event(Event),
}

fn owned_props<'a>(
    props: impl Iterator<Item = (&'a &'a str, &'a zbus::zvariant::Value<'a>)>,
) -> Props {
    props
        .filter_map(|(k, v)| Some(((*k).to_owned(), v.try_to_owned().ok()?)))
        .collect()
}

fn properties_changed(msg: &Message) -> Option<Event> {
    let header = msg.header();
    let path = OwnedObjectPath::from(header.path()?.to_owned());
    let (iface, changed, invalidated): (String, Props, Vec<String>) =
        msg.body().deserialize().ok()?;
    Some(Event::Changed {
        path,
        iface,
        changed,
        invalidated,
    })
}

struct Watch {
    rx: Pin<Box<Receiver<Event>>>,
    _task: smol::Task<()>,
}

impl Stream for Watch {
    type Item = Event;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Event>> {
        self.rx.as_mut().poll_next(cx)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::fake::FakeBluez;
    use crate::model::{Bt, Model};
    use crate::testbus::TestBus;

    async fn within<T>(f: impl Future<Output = T>) -> T {
        smol::future::or(async { Some(f.await) }, async {
            smol::Timer::after(Duration::from_secs(5)).await;
            None
        })
        .await
        .expect("timed out")
    }

    async fn until(
        events: &mut (impl Stream<Item = Event> + Unpin),
        model: &mut Model,
        done: impl Fn(&Bt) -> bool,
    ) {
        within(async {
            while let Some(e) = events.next().await {
                model.apply(e);
                if done(&model.bt()) {
                    return;
                }
            }
            panic!("watch ended");
        })
        .await
    }

    fn has_alias(bt: &Bt, alias: &str) -> bool {
        matches!(bt, Bt::Ready { devices, .. } if devices.values().any(|d| d.alias == alias))
    }

    #[test]
    fn snapshot_reaches_model() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let fake = FakeBluez::serve(&bus).await;
            fake.add_device("AA:BB:CC:DD:EE:01", "Buds", Some("Buds Pro"))
                .await;
            let bluez = Bluez::new(bus.connect().await.unwrap());
            let mut events = bluez.watch();
            let mut model = Model::default();
            until(&mut events, &mut model, |bt| has_alias(bt, "Buds")).await;
            let bt = model.bt();
            let dev = bt.find("aa:bb:cc:dd:ee:01").unwrap();
            assert_eq!(dev.name.as_deref(), Some("Buds Pro"));
            assert!(!dev.connected);
            assert_eq!(bt.adapter().unwrap().alias, "laptop");
        });
    }

    #[test]
    fn signals_reach_model() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let fake = FakeBluez::serve(&bus).await;
            let bluez = Bluez::new(bus.connect().await.unwrap());
            let mut events = bluez.watch();
            let mut model = Model::default();
            until(&mut events, &mut model, |bt| matches!(bt, Bt::Ready { .. })).await;

            let path = fake.add_device("AA:BB:CC:DD:EE:02", "Mouse", None).await;
            until(&mut events, &mut model, |bt| has_alias(bt, "Mouse")).await;
            assert_eq!(model.bt().find("AA:BB:CC:DD:EE:02").unwrap().name, None);

            fake.set_connected(&path, true).await;
            until(&mut events, &mut model, |bt| {
                bt.find("AA:BB:CC:DD:EE:02").is_some_and(|d| d.connected)
            })
            .await;
        });
    }

    #[test]
    fn owner_loss_and_return() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let bluez = Bluez::new(bus.connect().await.unwrap());
            let mut events = bluez.watch();
            let mut model = Model::default();
            let first = within(events.next()).await.unwrap();
            assert!(matches!(first, Event::Down));
            model.apply(first);

            let fake = FakeBluez::serve(&bus).await;
            until(&mut events, &mut model, |bt| matches!(bt, Bt::Ready { .. })).await;
            fake.stop().await;
            until(&mut events, &mut model, |bt| matches!(bt, Bt::Down)).await;

            let fake = FakeBluez::serve(&bus).await;
            fake.add_device("AA:BB:CC:DD:EE:03", "Back", Some("Back"))
                .await;
            until(&mut events, &mut model, |bt| has_alias(bt, "Back")).await;
        });
    }
}
