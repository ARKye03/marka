use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use marka_system::bounded;
use smol::channel::{Receiver, Sender, unbounded};
use smol::stream::{Stream, StreamExt};
use zbus::Connection;
use zbus::fdo::{self, RequestNameFlags};
use zbus::proxy::CacheProperties;

use crate::item::{StatusNotifierItemProxy, changes, fetch, next_burst};
use crate::unit::unit_of;
use crate::watcher::resolve;
use crate::{
    Item, ItemId, MenuClient, Orientation, TrayEvent, WATCHER_NAME, WatcherProxy, claim,
    parse_entry, serve_watcher,
};

pub async fn connect() -> zbus::Result<Connection> {
    Connection::session().await
}

#[derive(Clone)]
pub struct Host {
    conn: Connection,
    limit: Duration,
}

impl Host {
    async fn call(
        &self,
        id: &ItemId,
        f: impl AsyncFnOnce(StatusNotifierItemProxy<'static>) -> zbus::Result<()>,
    ) -> Result<(), String> {
        bounded(self.limit, async {
            let proxy = StatusNotifierItemProxy::builder(&self.conn)
                .destination(id.bus.clone())?
                .path(id.path.clone())?
                .cache_properties(CacheProperties::No)
                .build()
                .await?;
            f(proxy).await
        })
        .await
    }

    pub fn menu(&self, item: &Item) -> Option<MenuClient> {
        Some(MenuClient {
            conn: self.conn.clone(),
            bus: item.id.bus.clone(),
            path: item.menu.clone()?,
            limit: self.limit,
        })
    }

    pub async fn activate(&self, id: &ItemId, x: i32, y: i32) -> Result<(), String> {
        self.call(id, async |p| p.activate(x, y).await).await
    }

    pub async fn secondary_activate(&self, id: &ItemId, x: i32, y: i32) -> Result<(), String> {
        self.call(id, async |p| p.secondary_activate(x, y).await)
            .await
    }

    pub async fn context_menu(&self, id: &ItemId, x: i32, y: i32) -> Result<(), String> {
        self.call(id, async |p| p.context_menu(x, y).await).await
    }

    pub async fn scroll(&self, id: &ItemId, delta: i32, o: Orientation) -> Result<(), String> {
        self.call(id, async |p| p.scroll(delta, o.as_str()).await)
            .await
    }
}

/// Pauses between attempts to read an item that did not answer, for apps that are busy starting.
const RETRIES: [Duration; 5] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];

/// Some apps, such as Electron ones, move to a systemd scope of their own shortly after their
/// tray item appears.
const UNIT_SETTLE: Duration = Duration::from_secs(1);

enum Signal {
    Registered(String),
    Unregistered(String),
    Owner { name: String, gone: bool },
}

struct Known {
    task: smol::Task<()>,
    announced: Arc<AtomicBool>,
}

struct Tracker {
    conn: Connection,
    dbus: fdo::DBusProxy<'static>,
    watcher: WatcherProxy<'static>,
    host_name: String,
    limit: Duration,
    tx: Sender<TrayEvent>,
    known: HashMap<ItemId, Known>,
    aliases: HashMap<ItemId, ItemId>,
    owns_watcher: bool,
}

/// Tries again after a pause, or as soon as the item signals a change.
async fn fetch_retrying(
    conn: &Connection,
    id: &ItemId,
    limit: Duration,
    signals: &mut (impl Stream + Unpin),
) -> Result<crate::Item, String> {
    let mut result = fetch(conn, id, limit).await;
    for pause in RETRIES {
        let Err(e) = &result else { break };
        log::debug!("tray: reading {id} again in {pause:?} at most: {e}");
        let paused = async {
            smol::Timer::after(pause).await;
            true
        };
        if !smol::future::or(next_burst(signals), paused).await {
            break;
        }
        result = fetch(conn, id, limit).await;
    }
    result
}

fn unit_lookup(
    dbus: fdo::DBusProxy<'static>,
    id: ItemId,
    limit: Duration,
) -> impl Fn() -> smol::future::Boxed<Option<String>> {
    move || {
        let (dbus, id) = (dbus.clone(), id.clone());
        Box::pin(async move { unit_of(&dbus, &id, limit).await })
    }
}

async fn run_item<F: Future<Output = Option<String>>>(
    conn: Connection,
    unit_of: impl Fn() -> F,
    id: ItemId,
    limit: Duration,
    tx: Sender<TrayEvent>,
    announced: Arc<AtomicBool>,
) {
    let mut stream = match changes(&conn, &id).await {
        Ok(s) => s,
        Err(e) => return log::debug!("tray: no signals from {id}: {e}"),
    };
    let mut item = match fetch_retrying(&conn, &id, limit, &mut stream).await {
        Ok(i) => i,
        Err(e) => return log::debug!("tray: skipping {id}: {e}"),
    };
    item.unit = unit_of().await;
    announced.store(true, Ordering::SeqCst);
    if tx
        .try_send(TrayEvent::Added(id.clone(), item.clone()))
        .is_err()
    {
        announced.store(false, Ordering::SeqCst);
        return;
    }
    let mut settle = Some(smol::Timer::after(UNIT_SETTLE));
    loop {
        let signalled = async { next_burst(&mut stream).await.then_some(true) };
        let settled = async {
            match &mut settle {
                Some(timer) => timer.await,
                None => std::future::pending().await,
            };
            Some(false)
        };
        let Some(refresh) = smol::future::or(signalled, settled).await else {
            return;
        };
        let mut next = if refresh {
            match fetch_retrying(&conn, &id, limit, &mut stream).await {
                Ok(next) => next,
                Err(e) => {
                    log::warn!("tray: refreshing {id}: {e}");
                    continue;
                }
            }
        } else {
            settle = None;
            item.clone()
        };
        next.unit = unit_of().await.or_else(|| item.unit.clone());
        if next != item {
            item = next;
            if tx
                .try_send(TrayEvent::Changed(id.clone(), item.clone()))
                .is_err()
            {
                return;
            }
        }
    }
}

impl Tracker {
    async fn add(&mut self, raw: ItemId) {
        let Some(id) = resolve(&self.dbus, raw.clone()).await else {
            return log::debug!("tray: {raw} has no owner");
        };
        self.aliases.insert(raw, id.clone());
        if self.known.get(&id).is_some_and(|k| !k.task.is_finished()) {
            return;
        }
        let announced = Arc::new(AtomicBool::new(false));
        let task = smol::spawn(run_item(
            self.conn.clone(),
            unit_lookup(self.dbus.clone(), id.clone(), self.limit),
            id.clone(),
            self.limit,
            self.tx.clone(),
            announced.clone(),
        ));
        self.known.insert(id, Known { task, announced });
    }

    fn remove(&mut self, id: &ItemId) {
        self.aliases.retain(|_, v| v != id);
        if let Some(k) = self.known.remove(id)
            && k.announced.load(Ordering::SeqCst)
        {
            let _ = self.tx.try_send(TrayEvent::Removed(id.clone()));
        }
    }

    async fn resync(&mut self) {
        let name = self.host_name.as_str();
        if let Err(e) = bounded(self.limit, self.watcher.register_status_notifier_host(name)).await
        {
            log::warn!("tray: registering host failed: {e}");
        }
        match bounded(self.limit, self.watcher.registered_status_notifier_items()).await {
            Ok(entries) => {
                for id in entries.iter().filter_map(|e| parse_entry(e)) {
                    self.add(id).await;
                }
            }
            Err(e) => log::warn!("tray: reading items failed: {e}"),
        }
    }

    async fn handle(&mut self, signal: Signal) {
        match signal {
            Signal::Registered(entry) => {
                if let Some(id) = parse_entry(&entry) {
                    self.add(id).await;
                }
            }
            Signal::Unregistered(entry) => {
                if let Some(raw) = parse_entry(&entry) {
                    let id = self.aliases.get(&raw).cloned().unwrap_or(raw);
                    self.remove(&id);
                }
            }
            Signal::Owner { name, gone: true } if name == WATCHER_NAME => {
                if !self.owns_watcher {
                    self.owns_watcher = claim(&self.conn).await.unwrap_or_else(|e| {
                        log::warn!("tray: claiming watcher failed: {e}");
                        false
                    });
                    self.resync().await;
                }
            }
            Signal::Owner { name, gone: true } => {
                let lost: Vec<_> = self
                    .known
                    .keys()
                    .filter(|i| i.bus == name)
                    .cloned()
                    .collect();
                for id in lost {
                    self.remove(&id);
                }
            }
            Signal::Owner { .. } => {}
        }
    }
}

async fn run(mut tracker: Tracker, signals: impl Stream<Item = Signal>, _watcher: smol::Task<()>) {
    let mut signals = Box::pin(signals);
    while let Some(signal) = signals.next().await {
        tracker.handle(signal).await;
    }
}

/// Serves and claims the watcher when nobody else does, registers as a host and follows items.
/// `limit` bounds every call to the watcher and to items.
pub async fn start(
    conn: Connection,
    limit: Duration,
) -> Result<(Host, Receiver<TrayEvent>), String> {
    let err = |e: zbus::Error| e.to_string();
    let watcher_task = serve_watcher(&conn).await.map_err(err)?;
    let owns_watcher = claim(&conn).await.map_err(err)?;
    let host_name = format!("org.kde.StatusNotifierHost-{}", std::process::id());
    if let Err(e) = conn
        .request_name_with_flags(host_name.as_str(), RequestNameFlags::DoNotQueue.into())
        .await
    {
        log::debug!("tray: host name {host_name}: {e}");
    }

    let watcher = WatcherProxy::builder(&conn)
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(err)?;
    let dbus = fdo::DBusProxy::new(&conn).await.map_err(err)?;
    let registered = watcher
        .receive_status_notifier_item_registered()
        .await
        .map_err(err)?
        .filter_map(|m| Some(Signal::Registered(m.args().ok()?.service().to_string())));
    let unregistered = watcher
        .receive_status_notifier_item_unregistered()
        .await
        .map_err(err)?
        .filter_map(|m| Some(Signal::Unregistered(m.args().ok()?.service().to_string())));
    let owners = dbus
        .receive_name_owner_changed()
        .await
        .map_err(err)?
        .filter_map(|m| {
            let args = m.args().ok()?;
            Some(Signal::Owner {
                name: args.name().to_string(),
                gone: args.new_owner().is_none(),
            })
        });

    bounded(limit, watcher.register_status_notifier_host(&host_name)).await?;
    let entries = bounded(limit, watcher.registered_status_notifier_items()).await?;

    let (tx, rx) = unbounded();
    let mut tracker = Tracker {
        conn: conn.clone(),
        dbus,
        watcher,
        host_name,
        limit,
        tx,
        known: HashMap::new(),
        aliases: HashMap::new(),
        owns_watcher,
    };
    for id in entries.iter().filter_map(|e| parse_entry(e)) {
        tracker.add(id).await;
    }
    smol::spawn(run(
        tracker,
        registered.or(unregistered).or(owners),
        watcher_task,
    ))
    .detach();
    Ok((Host { conn, limit }, rx))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use zbus::fdo::DBusProxy;
    use zbus::names::BusName;

    use super::*;
    use crate::fake::FakeItem;
    use crate::testbus::{TestBus, within};
    use crate::unit::unit_from_cgroup;
    use crate::{Icon, Status};

    const LIMIT: Duration = Duration::from_secs(2);
    /// Generous: only a failing test waits this long.
    const WAIT: Duration = Duration::from_secs(20);
    /// How long to watch for an event that must not come.
    const QUIET: Duration = Duration::from_millis(300);

    async fn recv_within(rx: &Receiver<TrayEvent>, d: Duration) -> Option<TrayEvent> {
        within(d, rx.recv()).await?.ok()
    }

    async fn next(rx: &Receiver<TrayEvent>) -> TrayEvent {
        recv_within(rx, WAIT).await.expect("tray event")
    }

    async fn added(rx: &Receiver<TrayEvent>) -> (ItemId, crate::Item) {
        match next(rx).await {
            TrayEvent::Added(id, item) => (id, item),
            e => panic!("expected Added, got {e:?}"),
        }
    }

    async fn changed(rx: &Receiver<TrayEvent>) -> crate::Item {
        match next(rx).await {
            TrayEvent::Changed(_, item) => item,
            e => panic!("expected Changed, got {e:?}"),
        }
    }

    fn own_unit() -> Option<String> {
        unit_from_cgroup(&std::fs::read_to_string("/proc/self/cgroup").unwrap())
    }

    async fn host(bus: &TestBus) -> (Host, Receiver<TrayEvent>) {
        start(bus.connect().await.unwrap(), LIMIT).await.unwrap()
    }

    fn unique(conn: &Connection) -> String {
        conn.unique_name().unwrap().to_string()
    }

    #[test]
    fn item_lifecycle() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let (_host, rx) = host(&bus).await;
            let app = bus.connect().await.unwrap();
            let fake = FakeItem::new("a");
            fake.register(&app).await.unwrap();
            let (id, item) = added(&rx).await;
            assert_eq!(id.bus, unique(&app));
            assert_eq!(item.icon, Icon::Name("a".into()));
            assert_eq!(item.app_id, "fake");
            assert_eq!(item.unit, own_unit());

            fake.set("IconName", "b");
            fake.emit_new_icon(&app).await.unwrap();
            let item = changed(&rx).await;
            assert_eq!(item.icon, Icon::Name("b".into()));
            assert_eq!(item.unit, own_unit());

            fake.set("Status", "NeedsAttention");
            fake.emit_new_status(&app).await.unwrap();
            assert_eq!(changed(&rx).await.status, Status::NeedsAttention);

            drop(app);
            assert_eq!(next(&rx).await, TrayEvent::Removed(id));
        });
    }

    #[test]
    fn item_without_a_process_is_announced() {
        let (Some(bus), Some(other)) = (TestBus::start(), TestBus::start()) else {
            return;
        };
        smol::block_on(async {
            let _first = bus.connect().await.unwrap();
            let app = bus.connect().await.unwrap();
            FakeItem::new("a").serve(&app).await.unwrap();
            let id = ItemId {
                bus: unique(&app),
                path: crate::fake::ITEM_PATH.into(),
            };
            // The other bus does not know the app, so asking it for the process fails.
            let dbus = DBusProxy::new(&other.connect().await.unwrap())
                .await
                .unwrap();
            let (tx, rx) = unbounded();
            let conn = bus.connect().await.unwrap();
            let lookup = unit_lookup(dbus, id.clone(), LIMIT);
            let _task = smol::spawn(run_item(conn, lookup, id, LIMIT, tx, Arc::default()));
            assert_eq!(added(&rx).await.1.unit, None);
        });
    }

    /// Follows a fake item whose unit is whatever the returned handle holds.
    async fn follow_unit(
        bus: &TestBus,
        app: &Connection,
    ) -> (
        Arc<Mutex<Option<String>>>,
        Receiver<TrayEvent>,
        smol::Task<()>,
    ) {
        let unit = Arc::new(Mutex::new(Some("terminal.scope".to_string())));
        let id = ItemId {
            bus: unique(app),
            path: crate::fake::ITEM_PATH.into(),
        };
        let (tx, rx) = unbounded();
        let conn = bus.connect().await.unwrap();
        let current = unit.clone();
        let lookup = move || std::future::ready(current.lock().unwrap().clone());
        let task = smol::spawn(run_item(conn, lookup, id, LIMIT, tx, Arc::default()));
        (unit, rx, task)
    }

    #[test]
    fn app_that_moves_to_its_own_unit_is_followed() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let app = bus.connect().await.unwrap();
            FakeItem::new("a").serve(&app).await.unwrap();
            let (unit, rx, _task) = follow_unit(&bus, &app).await;
            assert_eq!(added(&rx).await.1.unit.as_deref(), Some("terminal.scope"));
            *unit.lock().unwrap() = Some("app.scope".into());
            assert_eq!(changed(&rx).await.unit.as_deref(), Some("app.scope"));
        });
    }

    #[test]
    fn refresh_reads_the_unit_again() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let app = bus.connect().await.unwrap();
            let fake = FakeItem::new("a");
            fake.serve(&app).await.unwrap();
            let (unit, rx, _task) = follow_unit(&bus, &app).await;
            added(&rx).await;
            assert!(recv_within(&rx, UNIT_SETTLE + QUIET).await.is_none());

            *unit.lock().unwrap() = Some("app.scope".into());
            fake.emit_new_icon(&app).await.unwrap();
            assert_eq!(changed(&rx).await.unit.as_deref(), Some("app.scope"));

            *unit.lock().unwrap() = None;
            fake.set("IconName", "b");
            fake.emit_new_icon(&app).await.unwrap();
            assert_eq!(changed(&rx).await.unit.as_deref(), Some("app.scope"));
        });
    }

    #[test]
    fn exit_removes_item() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let (_host, rx) = host(&bus).await;
            let app = bus.connect().await.unwrap();
            FakeItem::new("a").register(&app).await.unwrap();
            let (id, _) = added(&rx).await;
            drop(app);
            assert_eq!(next(&rx).await, TrayEvent::Removed(id));
            assert!(recv_within(&rx, QUIET).await.is_none());
        });
    }

    #[test]
    fn signal_storm_coalesces() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let (_host, rx) = host(&bus).await;
            let app = bus.connect().await.unwrap();
            let fake = FakeItem::new("a");
            fake.register(&app).await.unwrap();
            added(&rx).await;
            fake.set("IconName", "b");
            for _ in 0..50 {
                fake.emit_new_icon(&app).await.unwrap();
            }
            let item = recv_within(&rx, WAIT).await;
            assert!(matches!(item, Some(TrayEvent::Changed(..))));
            assert!(recv_within(&rx, QUIET).await.is_none());
        });
    }

    #[test]
    fn hung_item_skipped() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let (_host, rx) = host(&bus).await;
            let hung_app = bus.connect().await.unwrap();
            let hung = FakeItem {
                hang: Arc::new(AtomicBool::new(true)),
                ..FakeItem::new("x")
            };
            hung.register(&hung_app).await.unwrap();
            let app = bus.connect().await.unwrap();
            FakeItem::new("a").register(&app).await.unwrap();
            let (id, _) = added(&rx).await;
            assert_eq!(id.bus, unique(&app));
            assert!(recv_within(&rx, LIMIT + QUIET).await.is_none());
            drop(hung_app);
            assert!(recv_within(&rx, QUIET).await.is_none());
        });
    }

    #[test]
    fn slow_item_appears_once_it_answers() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let (_host, rx) = host(&bus).await;
            let app = bus.connect().await.unwrap();
            let fake = FakeItem {
                hang: Arc::new(AtomicBool::new(true)),
                ..FakeItem::new("a")
            };
            fake.register(&app).await.unwrap();
            assert!(recv_within(&rx, LIMIT + QUIET).await.is_none());
            fake.hang.store(false, Ordering::SeqCst);
            assert_eq!(added(&rx).await.0.bus, unique(&app));
        });
    }

    async fn foreign_watcher(bus: &TestBus) -> (Connection, smol::Task<()>) {
        let conn = bus.connect().await.unwrap();
        let task = serve_watcher(&conn).await.unwrap();
        assert!(claim(&conn).await.unwrap());
        (conn, task)
    }

    #[test]
    fn host_only_follows_foreign_watcher() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let (_a, _task) = foreign_watcher(&bus).await;
            let (_host, rx) = host(&bus).await;
            let app = bus.connect().await.unwrap();
            FakeItem::new("a").register(&app).await.unwrap();
            let (id, _) = added(&rx).await;
            drop(app);
            assert_eq!(next(&rx).await, TrayEvent::Removed(id));
        });
    }

    #[test]
    fn reclaims_watcher() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let (a, task) = foreign_watcher(&bus).await;
            let b = bus.connect().await.unwrap();
            let b_name = unique(&b);
            let _host = start(b.clone(), LIMIT).await.unwrap();
            drop(task);
            drop(a);
            let dbus = DBusProxy::new(&b).await.unwrap();
            let owner = within(WAIT, async {
                loop {
                    let name = BusName::try_from(WATCHER_NAME).unwrap();
                    if let Ok(o) = dbus.get_name_owner(name).await
                        && o.as_str() == b_name
                    {
                        return;
                    }
                    smol::Timer::after(Duration::from_millis(20)).await;
                }
            })
            .await;
            assert!(owner.is_some(), "host did not take over the watcher name");
        });
    }

    #[test]
    fn dedupes_reregistration() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let (_host, rx) = host(&bus).await;
            let app = bus.connect().await.unwrap();
            let fake = FakeItem::new("a");
            fake.register(&app).await.unwrap();
            fake.register(&app).await.unwrap();
            added(&rx).await;
            assert!(recv_within(&rx, QUIET).await.is_none());
        });
    }

    #[test]
    fn unique_and_well_known_registration_gives_one_item() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let (_host, rx) = host(&bus).await;
            let app = bus.connect().await.unwrap();
            app.request_name("org.test.Fake").await.unwrap();
            let fake = FakeItem::new("a");
            fake.register(&app).await.unwrap();
            let proxy = WatcherProxy::new(&app).await.unwrap();
            proxy
                .register_status_notifier_item("org.test.Fake")
                .await
                .unwrap();
            let (id, _) = added(&rx).await;
            assert_eq!(id.bus, unique(&app));
            assert!(recv_within(&rx, QUIET).await.is_none());
            drop(proxy);
            drop(app);
            assert_eq!(next(&rx).await, TrayEvent::Removed(id));
            assert!(recv_within(&rx, QUIET).await.is_none());
        });
    }

    #[test]
    fn action_calls_reach_item() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let (host, rx) = host(&bus).await;
            let app = bus.connect().await.unwrap();
            let fake = FakeItem::new("a");
            fake.register(&app).await.unwrap();
            let (id, _) = added(&rx).await;
            host.activate(&id, 3, 4).await.unwrap();
            host.scroll(&id, 120, Orientation::Vertical).await.unwrap();
            assert_eq!(fake.calls(), ["Activate 3 4", "Scroll 120 vertical"]);
        });
    }
}
