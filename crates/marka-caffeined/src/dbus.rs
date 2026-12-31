//! D-Bus front of the daemon.

use std::sync::Arc;

use smol::channel::{Receiver, Sender, bounded};
use smol::lock::Mutex;
use zbus::connection::Builder;
use zbus::fdo::{self, RequestNameFlags, RequestNameReply};
use zbus::object_server::SignalEmitter;
use zbus::{Connection, interface};

use crate::state::{Caffeine, Status};

pub(crate) const NAME: &str = "org.marka.Caffeine";
const PATH: &str = "/org/marka/Caffeine";

#[derive(Clone)]
struct Service {
    caffeine: Arc<Mutex<Caffeine>>,
    wake: Sender<()>,
}

impl Service {
    async fn announce(&self, emitter: &SignalEmitter<'_>, before: Status, after: Status) {
        if before == after {
            return;
        }
        // Full means that a wake is already pending.
        let _ = self.wake.try_send(());
        if let Err(e) = Service::changed(emitter).await {
            log::debug!("cannot emit Changed: {e}");
        }
    }

    async fn expire(&self, emitter: &SignalEmitter<'_>) -> Status {
        let (before, after) = {
            let mut caffeine = self.caffeine.lock().await;
            let before = caffeine.status();
            caffeine.expire();
            (before, caffeine.status())
        };
        self.announce(emitter, before, after).await;
        after
    }
}

#[interface(name = "org.marka.Caffeine")]
impl Service {
    /// `secs` 0 means indefinitely. Replaces a running timer.
    async fn start(
        &self,
        secs: u64,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let (before, result, after) = {
            let mut caffeine = self.caffeine.lock().await;
            let before = caffeine.status();
            let result = caffeine.start(secs).await;
            (before, result, caffeine.status())
        };
        self.announce(&emitter, before, after).await;
        result.map_err(|e| {
            log::warn!("cannot start caffeine: {e}");
            fdo::Error::Failed(e)
        })
    }

    async fn stop(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        let (before, after) = {
            let mut caffeine = self.caffeine.lock().await;
            let before = caffeine.status();
            caffeine.stop();
            (before, caffeine.status())
        };
        self.announce(&emitter, before, after).await;
    }

    /// Whether caffeine is on, and its end in Unix milliseconds (0 when off or indefinite).
    async fn status(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) -> (bool, u64) {
        let status = self.expire(&emitter).await;
        (status.active, status.until_ms)
    }

    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

pub(crate) struct Server {
    conn: Connection,
    service: Service,
    wake: Receiver<()>,
}

/// Connects, serves `PATH` and claims `NAME` without queuing; fails with `zbus::Error::NameTaken`
/// when another daemon owns it.
pub(crate) async fn serve(bus: Builder<'_>, caffeine: Caffeine) -> zbus::Result<Server> {
    let (tx, wake) = bounded(1);
    let service = Service {
        caffeine: Arc::new(Mutex::new(caffeine)),
        wake: tx,
    };
    // `serve_at` waits for the handler; `ObjectServer::at` could lose a call made right after
    // the name appears.
    let conn = bus.serve_at(PATH, service.clone())?.build().await?;
    let flags = RequestNameFlags::DoNotQueue.into();
    match conn.request_name_with_flags(NAME, flags).await? {
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => Ok(Server {
            conn,
            service,
            wake,
        }),
        _ => Err(zbus::Error::NameTaken),
    }
}

impl Server {
    /// Ends timers when they are due. Returns when the bus connection is lost.
    pub async fn run(self) {
        smol::future::or(self.conn.closed(), async {
            if let Err(e) = self.watch().await {
                log::error!("caffeine timer: {e}");
            }
        })
        .await
    }

    async fn watch(&self) -> zbus::Result<()> {
        let emitter = SignalEmitter::new(&self.conn, PATH)?;
        loop {
            self.service.expire(&emitter).await;
            let next = self.service.caffeine.lock().await.next_check();
            let woken = async {
                let _ = self.wake.recv().await;
            };
            match next {
                None => woken.await,
                Some(delay) => {
                    let due = async {
                        smol::Timer::after(delay).await;
                    };
                    smol::future::or(woken, due).await
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use smol::stream::{Stream, StreamExt};

    use super::*;
    use crate::state::fake::Fake;
    use crate::testbus::TestBus;

    const T: u64 = 1_800_000_000_000;

    #[zbus::proxy(
        interface = "org.marka.Caffeine",
        default_service = "org.marka.Caffeine",
        default_path = "/org/marka/Caffeine",
        gen_blocking = false
    )]
    trait Client {
        fn start(&self, secs: u64) -> zbus::Result<()>;
        fn stop(&self) -> zbus::Result<()>;
        fn status(&self) -> zbus::Result<(bool, u64)>;
        #[zbus(signal)]
        fn changed(&self) -> zbus::Result<()>;
    }

    async fn within<T>(f: impl Future<Output = T>) -> T {
        smol::future::or(async { Some(f.await) }, async {
            smol::Timer::after(Duration::from_secs(10)).await;
            None
        })
        .await
        .expect("timed out")
    }

    async fn quiet<T>(s: &mut (impl Stream<Item = T> + Unpin)) -> bool {
        smol::future::or(async { s.next().await.is_none() }, async {
            smol::Timer::after(Duration::from_millis(200)).await;
            true
        })
        .await
    }

    #[test]
    fn calls_round_trip_and_announce_changes() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(within(async {
            let server = serve(bus.builder(), Fake::at(T).caffeine(None))
                .await
                .unwrap();
            let _run = smol::spawn(server.run());
            let client = ClientProxy::new(&bus.connect().await).await.unwrap();
            let mut changed = client.receive_changed().await.unwrap();

            assert_eq!(client.status().await.unwrap(), (false, 0));
            client.stop().await.unwrap();
            assert!(quiet(&mut changed).await, "stop while off is no change");

            client.start(900).await.unwrap();
            assert!(changed.next().await.is_some());
            assert_eq!(client.status().await.unwrap(), (true, T + 900_000));
            client.start(0).await.unwrap();
            assert!(changed.next().await.is_some());
            assert_eq!(client.status().await.unwrap(), (true, 0));
            client.stop().await.unwrap();
            assert!(changed.next().await.is_some());
            assert_eq!(client.status().await.unwrap(), (false, 0));
            assert!(quiet(&mut changed).await);
        }));
    }

    #[test]
    fn refused_lock_is_an_error_and_keeps_the_timer() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(within(async {
            let fake = Fake::at(T);
            let server = serve(bus.builder(), fake.caffeine(None)).await.unwrap();
            let _run = smol::spawn(server.run());
            let client = ClientProxy::new(&bus.connect().await).await.unwrap();

            client.start(900).await.unwrap();
            fake.refuse(true);
            let err = client.start(3600).await.unwrap_err();
            assert!(matches!(err, zbus::Error::MethodError(..)), "{err:?}");
            assert_eq!(client.status().await.unwrap(), (true, T + 900_000));
        }));
    }

    #[test]
    fn timer_ends_on_its_own() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(within(async {
            let fake = Fake::at(T);
            let server = serve(bus.builder(), fake.caffeine(None)).await.unwrap();
            let _run = smol::spawn(server.run());
            let client = ClientProxy::new(&bus.connect().await).await.unwrap();

            client.start(1).await.unwrap();
            let mut changed = client.receive_changed().await.unwrap();
            fake.set(T + 1000);
            assert!(changed.next().await.is_some());
            assert_eq!(client.status().await.unwrap(), (false, 0));
            assert_eq!(fake.log(), ["take", "release"]);
        }));
    }

    #[test]
    fn status_never_reports_an_ended_timer() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(within(async {
            let fake = Fake::at(T);
            let server = serve(bus.builder(), fake.caffeine(None)).await.unwrap();
            let _run = smol::spawn(server.run());
            let client = ClientProxy::new(&bus.connect().await).await.unwrap();

            client.start(900).await.unwrap();
            let mut changed = client.receive_changed().await.unwrap();
            fake.set(T + 86_400_000);
            assert_eq!(client.status().await.unwrap(), (false, 0));
            assert!(changed.next().await.is_some());
        }));
    }

    /// marka reads the status as soon as the name appears; that call must not get lost.
    #[test]
    fn answers_as_soon_as_the_name_appears() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(within(async {
            let conn = bus.connect().await;
            let client = ClientProxy::new(&conn).await.unwrap();
            let names = fdo::DBusProxy::new(&conn).await.unwrap();
            let mut owners = names
                .receive_name_owner_changed_with_args(&[(0, NAME)])
                .await
                .unwrap();
            for _ in 0..50 {
                let served = async {
                    let caffeine = Fake::at(T).caffeine(None);
                    serve(bus.builder(), caffeine).await.unwrap()
                };
                let answered = async {
                    owners.next().await.unwrap();
                    client.status().await.unwrap()
                };
                let (server, status) = smol::future::zip(served, answered).await;
                assert_eq!(status, (false, 0));
                server.conn.close().await.unwrap();
                owners.next().await.unwrap();
            }
        }));
    }

    #[test]
    fn taken_name_fails() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(within(async {
            let _server = serve(bus.builder(), Fake::at(T).caffeine(None))
                .await
                .unwrap();
            let result = serve(bus.builder(), Fake::at(T).caffeine(None)).await;
            assert!(matches!(result, Err(zbus::Error::NameTaken)));
        }));
    }

    #[test]
    fn run_ends_when_the_bus_goes_away() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(within(async {
            let server = serve(bus.builder(), Fake::at(T).caffeine(None))
                .await
                .unwrap();
            let run = smol::spawn(server.run());
            smol::Timer::after(Duration::from_millis(100)).await;
            assert!(!run.is_finished());
            drop(bus);
            run.await;
        }));
    }
}
