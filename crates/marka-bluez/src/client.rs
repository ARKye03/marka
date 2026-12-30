use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use smol::channel::{Receiver, Sender};
use smol::stream::{Stream, StreamExt};
use zbus::fdo::{DBusProxy, ObjectManagerProxy};
use zbus::message::Type as MessageType;
use zbus::proxy::CacheProperties;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};
use zbus::{Connection, MatchRule, Message, MessageStream};

use marka_system::bounded;

use crate::agent::{AGENT_PATH, AgentState};
use crate::model::{Event, Objects, Props};
use crate::prompt::AgentEvent;
use crate::proxy::{Adapter1Proxy, AgentManager1Proxy, Device1Proxy};

pub const BUS_NAME: &str = "org.bluez";
pub const CALL_TIMEOUT: Duration = Duration::from_secs(10);
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
pub const PAIR_TIMEOUT: Duration = Duration::from_secs(90);
/// BlueZ answers from memory, so a late reply is a lost one.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(2);
const SNAPSHOT_TRIES: usize = 3;

pub struct Bluez {
    pub(crate) conn: Connection,
    scans: Mutex<Vec<OwnedObjectPath>>,
    pub(crate) pending_pair: Arc<Mutex<Option<OwnedObjectPath>>>,
    pub(crate) agent: Mutex<Option<Arc<AgentState>>>,
    pub(crate) local: (Sender<Event>, Receiver<Event>),
}

async fn adapter_proxy<'a>(
    conn: &Connection,
    path: &ObjectPath<'a>,
) -> zbus::Result<Adapter1Proxy<'a>> {
    Adapter1Proxy::builder(conn)
        .path(path.clone())?
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

async fn device_proxy<'a>(
    conn: &Connection,
    path: &ObjectPath<'a>,
) -> zbus::Result<Device1Proxy<'a>> {
    Device1Proxy::builder(conn)
        .path(path.clone())?
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

impl Bluez {
    pub async fn system() -> zbus::Result<Arc<Bluez>> {
        Ok(Bluez::new(Connection::system().await?))
    }

    pub fn new(conn: Connection) -> Arc<Bluez> {
        Arc::new(Bluez {
            conn,
            scans: Mutex::default(),
            pending_pair: Arc::default(),
            agent: Mutex::default(),
            local: smol::channel::unbounded(),
        })
    }

    pub fn scanning(&self) -> bool {
        !self.scans.lock().unwrap().is_empty()
    }

    pub async fn set_powered(&self, adapter: &ObjectPath<'_>, on: bool) -> Result<(), String> {
        log::info!("bluez: powered {on} on {adapter}");
        bounded(CALL_TIMEOUT, async {
            adapter_proxy(&self.conn, adapter)
                .await?
                .set_powered(on)
                .await
        })
        .await
    }

    pub async fn discovery(&self, adapter: &ObjectPath<'_>, on: bool) -> Result<(), String> {
        log::info!("bluez: discovery {on} on {adapter}");
        bounded(CALL_TIMEOUT, async {
            let proxy = adapter_proxy(&self.conn, adapter).await?;
            if on {
                proxy.start_discovery().await
            } else {
                proxy.stop_discovery().await
            }
        })
        .await
    }

    pub async fn connect(&self, dev: &ObjectPath<'_>) -> Result<(), String> {
        log::info!("bluez: connect {dev}");
        bounded(CONNECT_TIMEOUT, async {
            device_proxy(&self.conn, dev).await?.connect().await
        })
        .await
    }

    pub async fn disconnect(&self, dev: &ObjectPath<'_>) -> Result<(), String> {
        log::info!("bluez: disconnect {dev}");
        bounded(CALL_TIMEOUT, async {
            device_proxy(&self.conn, dev).await?.disconnect().await
        })
        .await
    }

    pub async fn set_trusted(&self, dev: &ObjectPath<'_>, on: bool) -> Result<(), String> {
        log::info!("bluez: trusted {on} on {dev}");
        bounded(CALL_TIMEOUT, async {
            device_proxy(&self.conn, dev).await?.set_trusted(on).await
        })
        .await
    }

    pub async fn forget(
        &self,
        adapter: &ObjectPath<'_>,
        dev: &ObjectPath<'_>,
    ) -> Result<(), String> {
        log::info!("bluez: forget {dev}");
        bounded(CALL_TIMEOUT, async {
            adapter_proxy(&self.conn, adapter)
                .await?
                .remove_device(dev)
                .await
        })
        .await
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
        let local = self.local.1.clone().map(|e| Some(Signal::Event(e)));
        let mut signals = Box::pin(owner.race(added).race(removed).race(changed).race(local));

        let up = dbus.name_has_owner(BUS_NAME.try_into()?).await?;
        if !(if up {
            self.bring_up(&manager, tx).await
        } else {
            tx.send(Event::Down).await.is_ok()
        }) {
            return Ok(());
        }
        while let Some(signal) = signals.next().await {
            let sent = match signal {
                Some(Signal::Owner(true)) => self.bring_up(&manager, tx).await,
                Some(Signal::Owner(false)) => tx.send(Event::Down).await.is_ok(),
                Some(Signal::Event(e)) => tx.send(e).await.is_ok(),
                None => continue,
            };
            if !sent {
                break;
            }
        }
        Ok(())
    }

    /// Registers the agent (when one is served), then sends the snapshot. `false` once `tx` is closed.
    async fn bring_up(&self, manager: &ObjectManagerProxy<'_>, tx: &Sender<Event>) -> bool {
        if let Some(ok) = self.register_agent().await
            && tx.send(Event::Agent(ok)).await.is_err()
        {
            return false;
        }
        tx.send(self.snapshot(manager).await).await.is_ok()
    }

    /// `None` when no agent is served.
    async fn register_agent(&self) -> Option<bool> {
        let default = self.agent.lock().unwrap().as_ref()?.opts.default;
        let call = async {
            let manager = AgentManager1Proxy::new(&self.conn)
                .await
                .map_err(|e| e.to_string())?;
            let path = ObjectPath::from_static_str_unchecked(AGENT_PATH);
            bounded(
                CALL_TIMEOUT,
                manager.register_agent(&path, "KeyboardDisplay"),
            )
            .await?;
            if default {
                bounded(CALL_TIMEOUT, manager.request_default_agent(&path)).await?;
            }
            Ok::<_, String>(())
        };
        Some(match call.await {
            Ok(()) => true,
            Err(e) => {
                log::warn!("bluez: register agent: {e}");
                false
            }
        })
    }

    async fn snapshot(&self, manager: &ObjectManagerProxy<'_>) -> Event {
        let read = || bounded(SNAPSHOT_TIMEOUT, manager.get_managed_objects());
        let mut objects = read().await;
        // A service that has just started can miss a call, or not have its objects yet.
        for _ in 1..SNAPSHOT_TRIES {
            let Err(e) = &objects else { break };
            log::debug!("bluez: GetManagedObjects, trying again: {e}");
            smol::Timer::after(Duration::from_millis(300)).await;
            objects = read().await;
        }
        match objects {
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

struct PendingPair<'a> {
    bluez: &'a Bluez,
    dev: OwnedObjectPath,
}

impl<'a> PendingPair<'a> {
    fn begin(bluez: &'a Bluez, dev: &ObjectPath<'_>) -> Result<Self, String> {
        let mut pending = bluez.pending_pair.lock().unwrap();
        if pending.is_some() {
            return Err("another pairing is running".into());
        }
        let dev = OwnedObjectPath::from(dev.clone());
        *pending = Some(dev.clone());
        Ok(PendingPair { bluez, dev })
    }
}

impl Drop for PendingPair<'_> {
    fn drop(&mut self) {
        *self.bluez.pending_pair.lock().unwrap() = None;
        if let Some(agent) = self.bluez.agent.lock().unwrap().as_ref() {
            let _ = agent.events.try_send(AgentEvent::Clear(self.dev.clone()));
        }
    }
}

impl Bluez {
    pub async fn pair(&self, dev: &ObjectPath<'_>) -> Result<(), String> {
        self.pair_within(dev, PAIR_TIMEOUT).await
    }

    pub async fn pair_within(&self, dev: &ObjectPath<'_>, limit: Duration) -> Result<(), String> {
        let pending = PendingPair::begin(self, dev)?;
        log::info!("bluez: pair {dev}");
        let proxy = device_proxy(&self.conn, dev)
            .await
            .map_err(|e| e.to_string())?;
        let paired = smol::future::or(
            async { Some(proxy.pair().await.map_err(|e| e.to_string())) },
            async {
                smol::Timer::after(limit).await;
                None
            },
        )
        .await;
        match paired {
            Some(result) => result?,
            None => {
                self.cancel_pairing().await;
                return Err(format!("pairing timed out after {}s", limit.as_secs_f32()));
            }
        }
        drop(pending);
        if let Err(e) = self.set_trusted(dev, true).await {
            log::warn!("bluez: trust after pair: {e}");
        }
        if let Err(e) = self.connect(dev).await {
            log::warn!("bluez: connect after pair: {e}");
        }
        Ok(())
    }

    pub async fn cancel_pairing(&self) {
        let Some(dev) = self.pending_pair.lock().unwrap().clone() else {
            return;
        };
        log::info!("bluez: cancel pairing {dev}");
        let cancel = bounded(CALL_TIMEOUT, async {
            device_proxy(&self.conn, &dev).await?.cancel_pairing().await
        });
        if let Err(e) = cancel.await {
            log::warn!("bluez: cancel pairing: {e}");
        }
    }

    /// Stops discovery and unregisters the agent, each within 800 ms, so exit stays under a second.
    pub fn shutdown(&self) -> impl Future<Output = ()> + Send + 'static {
        let conn = self.conn.clone();
        let mut adapters = self.scans.lock().unwrap().clone();
        adapters.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        adapters.dedup();
        let agent = self.agent.lock().unwrap().is_some();
        let limit = Duration::from_millis(800);
        let stop = {
            let conn = conn.clone();
            async move {
                for adapter in adapters {
                    let _ = bounded(limit, async {
                        adapter_proxy(&conn, &adapter).await?.stop_discovery().await
                    })
                    .await;
                }
            }
        };
        let unregister = async move {
            if agent {
                let _ = bounded(limit, async {
                    let manager = AgentManager1Proxy::new(&conn).await?;
                    manager
                        .unregister_agent(&ObjectPath::from_static_str_unchecked(AGENT_PATH))
                        .await
                })
                .await;
            }
        };
        async move {
            smol::future::zip(stop, unregister).await;
        }
    }
}

/// Holds discovery on. The count is raised before `StartDiscovery` is awaited, so a start
/// dropped midway (page closed) still sends `StopDiscovery` from `Drop`.
pub struct Discovery {
    bluez: Arc<Bluez>,
    adapter: OwnedObjectPath,
}

impl Discovery {
    pub async fn start(bluez: &Arc<Bluez>, adapter: OwnedObjectPath) -> Result<Discovery, String> {
        bluez.scans.lock().unwrap().push(adapter.clone());
        let guard = Discovery {
            bluez: bluez.clone(),
            adapter,
        };
        bluez.discovery(&guard.adapter, true).await?;
        Ok(guard)
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        let mut scans = self.bluez.scans.lock().unwrap();
        if let Some(i) = scans.iter().position(|a| *a == self.adapter) {
            scans.swap_remove(i);
        }
        drop(scans);
        let (bluez, adapter) = (self.bluez.clone(), self.adapter.clone());
        smol::spawn(async move {
            if let Err(e) = bluez.discovery(&adapter, false).await {
                log::debug!("bluez: stop discovery: {e}");
            }
        })
        .detach();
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
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use super::*;
    use crate::agent::AgentOptions;
    use crate::fake::FakeBluez;
    use crate::model::{Bt, Model};
    use crate::prompt::{AgentEvent, Prompt, PromptKind, PromptReply};
    use crate::testbus::TestBus;

    async fn within<T>(f: impl Future<Output = T>) -> T {
        smol::future::or(async { Some(f.await) }, async {
            smol::Timer::after(Duration::from_secs(20)).await;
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

    async fn wait_call(fake: &FakeBluez, prefix: &str) {
        within(async {
            while !fake.calls().iter().any(|c| c.starts_with(prefix)) {
                smol::Timer::after(Duration::from_millis(10)).await;
            }
        })
        .await
    }

    type Events = Box<dyn Stream<Item = Event> + Send + Unpin>;

    struct Rig {
        fake: FakeBluez,
        bluez: Arc<Bluez>,
        agent: Receiver<AgentEvent>,
        events: Events,
        model: Model,
        dev: OwnedObjectPath,
    }

    async fn agent_ready(events: &mut Events, model: &mut Model) {
        within(async {
            while !model.agent_ok() {
                model.apply(events.next().await.expect("watch ended"));
            }
        })
        .await
    }

    async fn rig(bus: &TestBus) -> Rig {
        let fake = FakeBluez::serve(bus).await;
        let dev = fake.add_device("AA:BB:CC:DD:EE:10", "Buds", None).await;
        let bluez = Bluez::new(bus.connect().await.unwrap());
        let agent = bluez
            .serve_agent(AgentOptions {
                default: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let mut events: Events = Box::new(bluez.watch());
        let mut model = Model::default();
        agent_ready(&mut events, &mut model).await;
        Rig {
            fake,
            bluez,
            agent,
            events,
            model,
            dev,
        }
    }

    async fn next_prompt(agent: &Receiver<AgentEvent>) -> Prompt {
        within(async {
            loop {
                if let AgentEvent::Prompt(p) = agent.recv().await.expect("agent channel closed") {
                    return p;
                }
            }
        })
        .await
    }

    async fn next_clear(agent: &Receiver<AgentEvent>, dev: &OwnedObjectPath) {
        within(async {
            loop {
                if let AgentEvent::Clear(p) = agent.recv().await.expect("agent channel closed") {
                    assert_eq!(&p, dev);
                    return;
                }
            }
        })
        .await
    }

    fn spawn_pair(r: &Rig) -> smol::Task<Result<(), String>> {
        let (bluez, dev) = (r.bluez.clone(), r.dev.clone());
        smol::spawn(async move { bluez.pair(&dev).await })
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
    fn discovery_guard_stops_on_drop() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let fake = FakeBluez::serve(&bus).await;
            let bluez = Bluez::new(bus.connect().await.unwrap());
            let guard = Discovery::start(&bluez, fake.adapter()).await.unwrap();
            assert!(fake.calls().contains(&"StartDiscovery".to_string()));
            assert!(bluez.scanning());
            drop(guard);
            assert!(!bluez.scanning());
            wait_call(&fake, "StopDiscovery").await;
        });
    }

    #[test]
    fn dropped_start_still_stops_discovery() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let fake = FakeBluez::serve(&bus).await;
            fake.start_delay_ms.store(500, Ordering::SeqCst);
            let bluez = Bluez::new(bus.connect().await.unwrap());
            let start = smol::spawn({
                let (bluez, adapter) = (bluez.clone(), fake.adapter());
                async move { Discovery::start(&bluez, adapter).await.map(|_| ()) }
            });
            wait_call(&fake, "StartDiscovery").await;
            drop(start);
            wait_call(&fake, "StopDiscovery").await;
            assert!(!bluez.scanning());
        });
    }

    #[test]
    fn connect_and_trust_reach_device() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let fake = FakeBluez::serve(&bus).await;
            let dev = fake.add_device("AA:BB:CC:DD:EE:04", "Pad", None).await;
            let bluez = Bluez::new(bus.connect().await.unwrap());
            bluez.connect(&dev).await.unwrap();
            bluez.set_trusted(&dev, true).await.unwrap();
            let calls = fake.calls();
            assert!(calls.iter().any(|c| c.starts_with("Connect ")));
            assert!(calls.iter().any(|c| c.starts_with("Trusted ")));
            assert!(fake.trusted(&dev).await);
            bluez.disconnect(&dev).await.unwrap();
            assert!(fake.calls().iter().any(|c| c.starts_with("Disconnect ")));
        });
    }

    #[test]
    fn connect_failure_is_err() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let fake = FakeBluez::serve(&bus).await;
            let dev = fake.add_device("AA:BB:CC:DD:EE:05", "Pad", None).await;
            fake.fail_connect.store(true, Ordering::SeqCst);
            let bluez = Bluez::new(bus.connect().await.unwrap());
            assert!(bluez.connect(&dev).await.is_err());
        });
    }

    #[test]
    fn forget_removes_device() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let fake = FakeBluez::serve(&bus).await;
            let dev = fake.add_device("AA:BB:CC:DD:EE:06", "Gone", None).await;
            let bluez = Bluez::new(bus.connect().await.unwrap());
            let mut events = bluez.watch();
            let mut model = Model::default();
            until(&mut events, &mut model, |bt| has_alias(bt, "Gone")).await;
            bluez.forget(&fake.adapter(), &dev).await.unwrap();
            until(&mut events, &mut model, |bt| !has_alias(bt, "Gone")).await;
        });
    }

    #[test]
    fn set_powered_reaches_adapter() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let fake = FakeBluez::serve(&bus).await;
            let bluez = Bluez::new(bus.connect().await.unwrap());
            let mut events = bluez.watch();
            let mut model = Model::default();
            until(&mut events, &mut model, |bt| {
                bt.adapter().is_some_and(|a| a.powered)
            })
            .await;
            bluez.set_powered(&fake.adapter(), false).await.unwrap();
            until(&mut events, &mut model, |bt| {
                bt.adapter().is_some_and(|a| !a.powered)
            })
            .await;
        });
    }

    #[test]
    fn pair_round_trips_through_agent() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let r = rig(&bus).await;
            let pairing = spawn_pair(&r);
            let prompt = next_prompt(&r.agent).await;
            assert_eq!(prompt.kind, PromptKind::Confirm { passkey: 123456 });
            prompt.answer(PromptReply::Accept);
            within(pairing).await.unwrap();
            let calls = r.fake.calls();
            assert!(
                calls
                    .iter()
                    .any(|c| c.starts_with("Trusted ") && c.ends_with("true"))
            );
            assert!(calls.iter().any(|c| c.starts_with("Connect ")));
            next_clear(&r.agent, &r.dev).await;
        });
    }

    #[test]
    fn pair_then_connect_failure_still_ok() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let mut r = rig(&bus).await;
            r.fake.fail_connect.store(true, Ordering::SeqCst);
            let pairing = spawn_pair(&r);
            next_prompt(&r.agent).await.answer(PromptReply::Accept);
            within(pairing).await.unwrap();
            until(&mut r.events, &mut r.model, |bt| {
                bt.find("AA:BB:CC:DD:EE:10").is_some_and(|d| d.paired)
            })
            .await;
        });
    }

    #[test]
    fn prompt_cancel_reply_fails_pair() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let r = rig(&bus).await;
            let pairing = spawn_pair(&r);
            next_prompt(&r.agent).await.answer(PromptReply::Cancel);
            assert!(within(pairing).await.is_err());
        });
    }

    #[test]
    fn cancel_answers_canceled() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let r = rig(&bus).await;
            r.fake.hang_pair.store(true, Ordering::SeqCst);
            let pairing = spawn_pair(&r);
            wait_call(&r.fake, "Pair ").await;
            let request = r.fake.agent_request_confirmation(&r.dev, 42);
            let waiting = async {
                let _held = next_prompt(&r.agent).await;
                r.fake.agent_cancel().await.unwrap();
            };
            let (result, ()) = within(smol::future::zip(request, waiting)).await;
            assert_eq!(result, Err("org.bluez.Error.Canceled".to_string()));
            next_clear(&r.agent, &r.dev).await;
            drop(pairing);
        });
    }

    #[test]
    fn pair_timeout_cancels() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let r = rig(&bus).await;
            r.fake.hang_pair.store(true, Ordering::SeqCst);
            let res = within(r.bluez.pair_within(&r.dev, Duration::from_millis(200))).await;
            assert!(res.is_err());
            assert!(r.fake.calls().contains(&"CancelPairing".to_string()));
        });
    }

    #[test]
    fn second_pair_rejected_while_pending() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let r = rig(&bus).await;
            r.fake.hang_pair.store(true, Ordering::SeqCst);
            let first = smol::spawn({
                let (bluez, dev) = (r.bluez.clone(), r.dev.clone());
                async move { bluez.pair_within(&dev, Duration::from_millis(500)).await }
            });
            wait_call(&r.fake, "Pair ").await;
            assert_eq!(
                r.bluez.pair(&r.dev).await,
                Err("another pairing is running".to_string())
            );
            assert!(within(first).await.is_err());
        });
    }

    #[test]
    fn unsolicited_pin_rejected() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let r = rig(&bus).await;
            let res = within(r.fake.agent_request_pin_code(&r.dev)).await;
            assert_eq!(res, Err("org.bluez.Error.Rejected".to_string()));
            assert!(r.agent.try_recv().is_err());
        });
    }

    #[test]
    fn agent_reregistered_on_new_owner() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let Rig {
                fake,
                mut events,
                mut model,
                ..
            } = rig(&bus).await;
            assert!(fake.calls().contains(&"RegisterAgent".to_string()));
            fake.stop().await;
            until(&mut events, &mut model, |bt| matches!(bt, Bt::Down)).await;

            let fake = FakeBluez::serve(&bus).await;
            within(async {
                while let Some(e) = events.next().await {
                    if matches!(e, Event::Agent(true)) {
                        return;
                    }
                }
                panic!("watch ended");
            })
            .await;
            let calls = fake.calls();
            assert!(calls.contains(&"RegisterAgent".to_string()));
            assert!(calls.contains(&"RequestDefaultAgent".to_string()));
        });
    }

    #[test]
    fn shutdown_unregisters() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let fake = FakeBluez::serve(&bus).await;
            let bluez = Bluez::new(bus.connect().await.unwrap());
            bluez.serve_agent(AgentOptions::default()).await.unwrap();
            let guard = Discovery::start(&bluez, fake.adapter()).await.unwrap();
            within(bluez.shutdown()).await;
            let calls = fake.calls();
            assert!(calls.contains(&"UnregisterAgent".to_string()));
            assert!(calls.contains(&"StopDiscovery".to_string()));
            drop(guard);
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
