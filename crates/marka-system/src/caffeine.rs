use std::pin::pin;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use smol::channel::Receiver;
use smol::stream::{Stream, StreamExt};
use zbus::Connection;

use crate::bounded::{BUS_TIMEOUT, bounded, next_burst};
use crate::clipboard::is_down;
use crate::systemd;

const NAME: &str = "org.marka.Caffeine";
const UNIT: &str = "marka-caffeine.service";
const RETRY: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaffeineStatus {
    pub active: bool,
    /// `None` when off or indefinite.
    pub until: Option<SystemTime>,
}

#[zbus::proxy(
    interface = "org.marka.Caffeine",
    default_service = "org.marka.Caffeine",
    default_path = "/org/marka/Caffeine",
    gen_blocking = false
)]
trait Daemon {
    fn start(&self, secs: u64) -> zbus::Result<()>;
    fn stop(&self) -> zbus::Result<()>;
    fn status(&self) -> zbus::Result<(bool, u64)>;

    #[zbus(signal)]
    fn changed(&self) -> zbus::Result<()>;
}

/// Client of the caffeine daemon.
pub struct Caffeine {
    conn: Connection,
    proxy: DaemonProxy<'static>,
}

impl Caffeine {
    pub async fn connect() -> zbus::Result<Caffeine> {
        Caffeine::with_connection(Connection::session().await?).await
    }

    pub async fn with_connection(conn: Connection) -> zbus::Result<Caffeine> {
        let proxy = DaemonProxy::new(&conn).await?;
        Ok(Caffeine { conn, proxy })
    }

    /// `None` when the daemon isn't running.
    pub async fn status(&self) -> zbus::Result<Option<CaffeineStatus>> {
        match self.proxy.status().await {
            Ok((active, until_ms)) => Ok(Some(CaffeineStatus {
                active,
                until: (active && until_ms > 0)
                    .then(|| UNIX_EPOCH + Duration::from_millis(until_ms)),
            })),
            Err(e) if is_down(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `None` means indefinitely. Replaces a running timer.
    pub async fn start(&self, duration: Option<Duration>) -> zbus::Result<()> {
        // 0 on the wire means indefinitely.
        let secs = duration.map_or(0, |d| d.as_secs().max(1));
        log::info!("caffeine: start {secs}");
        self.proxy.start(secs).await
    }

    pub async fn stop(&self) -> zbus::Result<()> {
        log::info!("caffeine: stop");
        self.proxy.stop().await
    }

    pub async fn start_daemon(&self) -> zbus::Result<()> {
        log::info!("caffeine: start {UNIT}");
        systemd::start_unit(&self.conn, UNIT).await
    }

    /// Fires when the status changes and when the daemon comes or goes.
    pub async fn changes(&self) -> zbus::Result<impl Stream<Item = ()> + Unpin + use<>> {
        let owner = zbus::fdo::DBusProxy::new(&self.conn)
            .await?
            .receive_name_owner_changed_with_args(&[(0, NAME)])
            .await?;
        Ok(self
            .proxy
            .receive_changed()
            .await?
            .map(|_| ())
            .or(owner.map(|_| ())))
    }

    /// Reports the status now, after every change and on every `refresh`; `None` when it can't be
    /// read, which is tried again every `RETRY`. Starts a missing daemon once, at the beginning:
    /// one that stops later was stopped on purpose. Returns when the bus connection is lost.
    pub async fn follow(
        &self,
        refresh: Receiver<()>,
        mut report: impl FnMut(Option<CaffeineStatus>),
    ) {
        let changes = loop {
            match bounded(BUS_TIMEOUT, self.changes()).await {
                Ok(changes) => break changes,
                Err(e) => log::warn!("caffeine: cannot watch the daemon: {e}"),
            }
            report(None);
            let lost = async {
                self.conn.closed().await;
                true
            };
            let retry = async {
                smol::Timer::after(RETRY).await;
                false
            };
            if smol::future::or(lost, retry).await {
                return;
            }
        };
        // `or` ends with its second stream, which is the one tied to the connection.
        let mut events = pin!(refresh.or(changes));
        let mut answered = false;
        loop {
            let read = bounded(BUS_TIMEOUT, self.status()).await;
            if !answered
                && read == Ok(None)
                && let Err(e) = bounded(BUS_TIMEOUT, self.start_daemon()).await
            {
                log::warn!("caffeine: cannot start {UNIT}: {e}");
            }
            answered |= read.is_ok();
            // A daemon that recovers announces nothing, so only a retry can notice it.
            let retry = read.is_err();
            report(read.unwrap_or_else(|e| {
                log::warn!("caffeine: cannot read the status: {e}");
                None
            }));
            let retry = async {
                if !retry {
                    std::future::pending::<()>().await;
                }
                smol::Timer::after(RETRY).await;
                true
            };
            if !smol::future::or(next_burst(&mut events), retry).await {
                return report(None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use smol::channel::unbounded;
    use zbus::fdo;
    use zbus::object_server::SignalEmitter;
    use zbus::zvariant::OwnedObjectPath;

    use super::*;
    use crate::testbus::{PrivateBus, quiet, within};

    const PATH: &str = "/org/marka/Caffeine";
    const OFF: CaffeineStatus = CaffeineStatus {
        active: false,
        until: None,
    };
    const FOREVER: CaffeineStatus = CaffeineStatus {
        active: true,
        until: None,
    };

    #[derive(Clone, Default)]
    struct Fake {
        status: Arc<Mutex<(bool, u64)>>,
        calls: Arc<Mutex<Vec<String>>>,
        broken: Arc<Mutex<bool>>,
    }

    impl Fake {
        fn set(&self, active: bool, until_ms: u64) {
            *self.status.lock().unwrap() = (active, until_ms);
        }
    }

    #[zbus::interface(name = "org.marka.Caffeine")]
    impl Fake {
        async fn start(&self, secs: u64) {
            self.calls.lock().unwrap().push(format!("start {secs}"));
        }

        async fn stop(&self) {
            self.calls.lock().unwrap().push("stop".into());
        }

        async fn status(&self) -> fdo::Result<(bool, u64)> {
            if *self.broken.lock().unwrap() {
                return Err(fdo::Error::Failed("broken".into()));
            }
            Ok(*self.status.lock().unwrap())
        }

        #[zbus(signal)]
        async fn changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
    }

    #[derive(Clone, Default)]
    struct FakeSystemd(Arc<Mutex<Vec<String>>>);

    #[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
    impl FakeSystemd {
        async fn start_unit(&self, name: String, _mode: String) -> OwnedObjectPath {
            self.0.lock().unwrap().push(name);
            OwnedObjectPath::try_from("/job/1").unwrap()
        }
    }

    async fn serve(bus: &PrivateBus, fake: &Fake) -> Connection {
        let builder = bus.builder().unwrap().serve_at(PATH, fake.clone());
        let conn = builder.unwrap().build().await.unwrap();
        conn.request_name(NAME).await.unwrap();
        conn
    }

    async fn serve_systemd(bus: &PrivateBus) -> (Connection, FakeSystemd) {
        let systemd = FakeSystemd::default();
        let path = "/org/freedesktop/systemd1";
        let builder = bus.builder().unwrap().serve_at(path, systemd.clone());
        let conn = builder.unwrap().build().await.unwrap();
        conn.request_name("org.freedesktop.systemd1").await.unwrap();
        (conn, systemd)
    }

    async fn emit_changed(conn: &Connection) {
        let emitter = SignalEmitter::new(conn, PATH).unwrap();
        Fake::changed(&emitter).await.unwrap();
    }

    async fn client(bus: &PrivateBus) -> Caffeine {
        let conn = bus.connect().await.unwrap();
        Caffeine::with_connection(conn).await.unwrap()
    }

    #[test]
    fn status_is_none_without_the_daemon() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            assert_eq!(client(&bus).await.status().await.unwrap(), None);
        }));
    }

    #[test]
    fn status_maps_the_end_time() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let fake = Fake::default();
            let _service = serve(&bus, &fake).await;
            let client = client(&bus).await;
            assert_eq!(client.status().await.unwrap(), Some(OFF));
            fake.set(true, 0);
            assert_eq!(client.status().await.unwrap(), Some(FOREVER));
            fake.set(true, 1_800_000_000_500);
            let until = UNIX_EPOCH + Duration::new(1_800_000_000, 500_000_000);
            assert_eq!(
                client.status().await.unwrap(),
                Some(CaffeineStatus {
                    active: true,
                    until: Some(until)
                })
            );
        }));
    }

    #[test]
    fn start_and_stop_reach_the_daemon() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let fake = Fake::default();
            let _service = serve(&bus, &fake).await;
            let client = client(&bus).await;
            client.start(None).await.unwrap();
            client.start(Some(Duration::from_secs(900))).await.unwrap();
            // Rounding down to 0 would mean indefinitely.
            client.start(Some(Duration::from_millis(5))).await.unwrap();
            client.stop().await.unwrap();
            assert_eq!(
                *fake.calls.lock().unwrap(),
                ["start 0", "start 900", "start 1", "stop"]
            );
        }));
    }

    #[test]
    fn changes_fire_on_the_signal_and_when_the_daemon_comes_or_goes() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let mut changes = client(&bus).await.changes().await.unwrap();
            let service = serve(&bus, &Fake::default()).await;
            assert_eq!(changes.next().await, Some(()));
            assert!(quiet(&mut changes).await);
            emit_changed(&service).await;
            assert_eq!(changes.next().await, Some(()));
            assert!(quiet(&mut changes).await);
            drop(service);
            assert_eq!(changes.next().await, Some(()));
        }));
    }

    #[test]
    fn follow_starts_the_daemon_once_and_tracks_it() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let (_systemd, started) = serve_systemd(&bus).await;
            let client = client(&bus).await;
            let (_refresh, refreshes) = unbounded();
            let (tx, reports) = unbounded();
            let _follow = smol::spawn(async move {
                client.follow(refreshes, |s| tx.try_send(s).unwrap()).await;
            });
            assert_eq!(reports.recv().await.unwrap(), None);
            assert_eq!(*started.0.lock().unwrap(), ["marka-caffeine.service"]);

            let fake = Fake::default();
            fake.set(true, 0);
            let service = serve(&bus, &fake).await;
            assert_eq!(reports.recv().await.unwrap(), Some(FOREVER));
            fake.set(false, 0);
            emit_changed(&service).await;
            assert_eq!(reports.recv().await.unwrap(), Some(OFF));
            drop(service);
            assert_eq!(reports.recv().await.unwrap(), None);
            assert!(quiet(&mut std::pin::pin!(reports.clone().map(|_| ()))).await);
            assert_eq!(started.0.lock().unwrap().len(), 1);
        }));
    }

    #[test]
    fn follow_rereads_on_refresh_and_reports_failures_as_none() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let (_systemd, started) = serve_systemd(&bus).await;
            let fake = Fake::default();
            fake.set(true, 0);
            let _service = serve(&bus, &fake).await;
            let client = client(&bus).await;
            let (refresh, refreshes) = unbounded();
            let (tx, reports) = unbounded();
            let _follow = smol::spawn(async move {
                client.follow(refreshes, |s| tx.try_send(s).unwrap()).await;
            });
            assert_eq!(reports.recv().await.unwrap(), Some(FOREVER));
            *fake.broken.lock().unwrap() = true;
            refresh.send(()).await.unwrap();
            assert_eq!(reports.recv().await.unwrap(), None);
            *fake.broken.lock().unwrap() = false;
            refresh.send(()).await.unwrap();
            assert_eq!(reports.recv().await.unwrap(), Some(FOREVER));
            assert!(started.0.lock().unwrap().is_empty());
        }));
    }

    #[test]
    fn follow_retries_a_failed_read_and_then_starts_a_missing_daemon() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let (_systemd, started) = serve_systemd(&bus).await;
            let fake = Fake::default();
            fake.set(true, 0);
            *fake.broken.lock().unwrap() = true;
            let service = serve(&bus, &fake).await;
            let client = client(&bus).await;
            let (_refresh, refreshes) = unbounded();
            let (tx, reports) = unbounded();
            let _follow = smol::spawn(async move {
                client.follow(refreshes, |s| tx.try_send(s).unwrap()).await;
            });
            assert_eq!(reports.recv().await.unwrap(), None);
            assert!(started.0.lock().unwrap().is_empty());
            drop(service);
            assert_eq!(reports.recv().await.unwrap(), None);
            assert_eq!(started.0.lock().unwrap().len(), 1);

            let _service = serve(&bus, &fake).await;
            assert_eq!(reports.recv().await.unwrap(), None);
            *fake.broken.lock().unwrap() = false;
            assert_eq!(reports.recv().await.unwrap(), Some(FOREVER));
        }));
    }

    #[test]
    fn follow_ends_when_the_bus_is_already_gone() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let client = client(&bus).await;
            drop(bus);
            let (_refresh, refreshes) = unbounded();
            let mut last = Some(FOREVER);
            client.follow(refreshes, |s| last = s).await;
            assert_eq!(last, None);
        }));
    }

    #[test]
    fn follow_ends_with_none_when_the_bus_goes_away() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let fake = Fake::default();
            fake.set(true, 0);
            let _service = serve(&bus, &fake).await;
            let client = client(&bus).await;
            let (_refresh, refreshes) = unbounded();
            let (tx, reports) = unbounded();
            let follow = smol::spawn(async move {
                client.follow(refreshes, |s| tx.try_send(s).unwrap()).await;
            });
            assert_eq!(reports.recv().await.unwrap(), Some(FOREVER));
            drop(bus);
            follow.await;
            let mut last = Some(FOREVER);
            while let Ok(s) = reports.try_recv() {
                last = s;
            }
            assert_eq!(last, None);
        }));
    }
}
