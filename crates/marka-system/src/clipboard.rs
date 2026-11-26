use smol::stream::{Stream, StreamExt};
use zbus::Connection;

pub const NAME: &str = "org.marka.Clipboard";
pub const PATH: &str = "/org/marka/Clipboard";
pub const UNIT: &str = "marka-clip.service";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipState {
    Recording,
    Paused,
    Unavailable,
    NotRunning,
}

pub fn state_from(recording: bool, available: bool) -> ClipState {
    match (available, recording) {
        (false, _) => ClipState::Unavailable,
        (true, true) => ClipState::Recording,
        (true, false) => ClipState::Paused,
    }
}

pub fn is_down(e: &zbus::Error) -> bool {
    const DOWN: [&str; 2] = [
        "org.freedesktop.DBus.Error.ServiceUnknown",
        "org.freedesktop.DBus.Error.NameHasNoOwner",
    ];
    match e {
        zbus::Error::MethodError(name, ..) => DOWN.contains(&name.as_str()),
        zbus::Error::FDO(e) => matches!(
            **e,
            zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NameHasNoOwner(_)
        ),
        _ => false,
    }
}

#[zbus::proxy(
    interface = "org.marka.Clipboard",
    default_service = "org.marka.Clipboard",
    default_path = "/org/marka/Clipboard",
    gen_blocking = false
)]
trait Daemon {
    fn set_recording(&self, on: bool) -> zbus::Result<()>;
    fn put(&self, mime: &str, data: &[u8]) -> zbus::Result<i64>;

    #[zbus(property(emits_changed_signal = "false"))]
    fn recording(&self) -> zbus::Result<bool>;
    #[zbus(property(emits_changed_signal = "false"))]
    fn available(&self) -> zbus::Result<bool>;

    #[zbus(signal)]
    fn changed(&self) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.systemd1.Manager",
    default_service = "org.freedesktop.systemd1",
    default_path = "/org/freedesktop/systemd1",
    gen_blocking = false
)]
trait Systemd {
    fn start_unit(&self, name: &str, mode: &str) -> zbus::Result<zbus::zvariant::OwnedObjectPath>;
}

pub struct Clipboard {
    conn: Connection,
    proxy: DaemonProxy<'static>,
}

impl Clipboard {
    pub async fn connect() -> zbus::Result<Clipboard> {
        Clipboard::with_connection(Connection::session().await?).await
    }

    pub async fn with_connection(conn: Connection) -> zbus::Result<Clipboard> {
        let proxy = DaemonProxy::new(&conn).await?;
        Ok(Clipboard { conn, proxy })
    }

    pub async fn state(&self) -> zbus::Result<ClipState> {
        let read = async {
            let recording = self.proxy.recording().await?;
            let available = self.proxy.available().await?;
            Ok(state_from(recording, available))
        };
        match read.await {
            Err(e) if is_down(&e) => Ok(ClipState::NotRunning),
            other => other,
        }
    }

    pub async fn set_recording(&self, on: bool) -> zbus::Result<()> {
        log::info!("clipboard: recording {on}");
        self.proxy.set_recording(on).await
    }

    pub async fn put(&self, mime: &str, data: &[u8]) -> zbus::Result<i64> {
        log::info!("clipboard: put {mime} ({} bytes)", data.len());
        self.proxy.put(mime, data).await
    }

    pub async fn start_daemon(&self) -> zbus::Result<()> {
        log::info!("clipboard: start {UNIT}");
        SystemdProxy::new(&self.conn)
            .await?
            .start_unit(UNIT, "replace")
            .await?;
        Ok(())
    }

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
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::io::{BufRead, BufReader, ErrorKind};
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use smol::stream::StreamExt;
    use zbus::connection::Builder;
    use zbus::object_server::SignalEmitter;

    use super::*;

    #[test]
    fn state_from_maps_properties() {
        assert_eq!(state_from(true, true), ClipState::Recording);
        assert_eq!(state_from(false, true), ClipState::Paused);
        assert_eq!(state_from(true, false), ClipState::Unavailable);
        assert_eq!(state_from(false, false), ClipState::Unavailable);
    }

    fn method_error(name: &str) -> zbus::Error {
        let call = zbus::Message::method_call("/", "Ping")
            .unwrap()
            .build(&())
            .unwrap();
        let reply = zbus::Message::error(&call.header(), name)
            .unwrap()
            .build(&())
            .unwrap();
        zbus::Error::from(reply)
    }

    #[test]
    fn is_down_matches_no_owner_errors() {
        for name in [
            "org.freedesktop.DBus.Error.ServiceUnknown",
            "org.freedesktop.DBus.Error.NameHasNoOwner",
        ] {
            assert!(is_down(&method_error(name)), "{name}");
        }
        assert!(is_down(&zbus::Error::FDO(Box::new(
            zbus::fdo::Error::ServiceUnknown("x".into())
        ))));
        assert!(is_down(&zbus::Error::FDO(Box::new(
            zbus::fdo::Error::NameHasNoOwner("x".into())
        ))));
        assert!(!is_down(&method_error(
            "org.freedesktop.DBus.Error.InvalidArgs"
        )));
        assert!(!is_down(&zbus::Error::FDO(Box::new(
            zbus::fdo::Error::AccessDenied("x".into())
        ))));
        assert!(!is_down(&zbus::Error::NameTaken));
    }

    struct PrivateBus {
        address: String,
        child: Child,
        _dir: tempfile::TempDir,
    }

    impl PrivateBus {
        fn start() -> Option<PrivateBus> {
            let dir = tempfile::tempdir().expect("tempdir");
            let socket = dir.path().join("bus");
            let config = dir.path().join("bus.conf");
            std::fs::write(
                &config,
                format!(
                    "<busconfig><type>session</type><listen>unix:path={}</listen>\
                     <auth>EXTERNAL</auth><policy context=\"default\">\
                     <allow send_destination=\"*\" eavesdrop=\"true\"/>\
                     <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
                    socket.display()
                ),
            )
            .expect("write bus config");
            let mut child = match Command::new("dbus-daemon")
                .arg("--nofork")
                .arg("--print-address=1")
                .arg("--config-file")
                .arg(&config)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .env_remove("DBUS_SESSION_BUS_ADDRESS")
                .spawn()
            {
                Ok(c) => c,
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    eprintln!("skipping: dbus-daemon not found");
                    return None;
                }
                Err(e) => panic!("dbus-daemon failed to start: {e}"),
            };
            let mut address = String::new();
            let read =
                BufReader::new(child.stdout.take().expect("piped stdout")).read_line(&mut address);
            let address = address.trim().to_owned();
            if read.is_err() || address.is_empty() {
                let _ = child.kill();
                let _ = child.wait();
                panic!("dbus-daemon printed no address");
            }
            Some(PrivateBus {
                address,
                child,
                _dir: dir,
            })
        }

        async fn connect(&self) -> zbus::Result<Connection> {
            Builder::address(self.address.as_str())?.build().await
        }
    }

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    type Put = Option<(String, Vec<u8>)>;

    #[derive(Clone)]
    struct Fake {
        recording: Arc<AtomicBool>,
        available: Arc<AtomicBool>,
        put: Arc<Mutex<Put>>,
    }

    impl Fake {
        fn new(recording: bool, available: bool) -> Fake {
            Fake {
                recording: Arc::new(AtomicBool::new(recording)),
                available: Arc::new(AtomicBool::new(available)),
                put: Arc::default(),
            }
        }
    }

    #[zbus::interface(name = "org.marka.Clipboard")]
    impl Fake {
        async fn set_recording(&self, on: bool) {
            self.recording.store(on, Ordering::SeqCst);
        }

        async fn put(&self, mime: String, data: Vec<u8>) -> i64 {
            *self.put.lock().unwrap() = Some((mime, data));
            9
        }

        #[zbus(property(emits_changed_signal = "false"))]
        async fn recording(&self) -> bool {
            self.recording.load(Ordering::SeqCst)
        }

        #[zbus(property(emits_changed_signal = "false"))]
        async fn available(&self) -> bool {
            self.available.load(Ordering::SeqCst)
        }

        #[zbus(signal)]
        async fn changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
    }

    async fn serve(bus: &PrivateBus, fake: Fake) -> Connection {
        let conn = bus.connect().await.expect("service connection");
        conn.object_server().at(PATH, fake).await.expect("register");
        conn.request_name(NAME).await.expect("claim name");
        conn
    }

    async fn emit_changed(conn: &Connection) {
        let iface = conn
            .object_server()
            .interface::<_, Fake>(PATH)
            .await
            .expect("interface");
        Fake::changed(iface.signal_emitter()).await.expect("emit");
    }

    async fn within<T>(f: impl Future<Output = T>) -> T {
        smol::future::or(async { Some(f.await) }, async {
            smol::Timer::after(Duration::from_secs(10)).await;
            None
        })
        .await
        .expect("timed out")
    }

    async fn quiet(s: &mut (impl Stream<Item = ()> + Unpin)) -> bool {
        smol::future::or(async { s.next().await.is_none() }, async {
            smol::Timer::after(Duration::from_millis(300)).await;
            true
        })
        .await
    }

    #[test]
    fn state_not_running_without_service() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let clip = Clipboard::with_connection(bus.connect().await.unwrap())
                .await
                .unwrap();
            assert_eq!(clip.state().await.unwrap(), ClipState::NotRunning);
        }));
    }

    #[test]
    fn state_reads_recording_paused_unavailable() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let fake = Fake::new(true, true);
            let _service = serve(&bus, fake.clone()).await;
            let clip = Clipboard::with_connection(bus.connect().await.unwrap())
                .await
                .unwrap();
            assert_eq!(clip.state().await.unwrap(), ClipState::Recording);
            fake.recording.store(false, Ordering::SeqCst);
            assert_eq!(clip.state().await.unwrap(), ClipState::Paused);
            fake.available.store(false, Ordering::SeqCst);
            assert_eq!(clip.state().await.unwrap(), ClipState::Unavailable);
        }));
    }

    #[test]
    fn set_recording_round_trips() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let fake = Fake::new(true, true);
            let _service = serve(&bus, fake.clone()).await;
            let clip = Clipboard::with_connection(bus.connect().await.unwrap())
                .await
                .unwrap();
            clip.set_recording(false).await.unwrap();
            assert!(!fake.recording.load(Ordering::SeqCst));
            assert_eq!(clip.state().await.unwrap(), ClipState::Paused);
            clip.set_recording(true).await.unwrap();
            assert_eq!(clip.state().await.unwrap(), ClipState::Recording);
        }));
    }

    #[test]
    fn put_round_trips() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let fake = Fake::new(true, true);
            let _service = serve(&bus, fake.clone()).await;
            let clip = Clipboard::with_connection(bus.connect().await.unwrap())
                .await
                .unwrap();
            assert_eq!(clip.put("image/png", &[1, 2, 3]).await.unwrap(), 9);
            assert_eq!(
                fake.put.lock().unwrap().take(),
                Some(("image/png".to_owned(), vec![1, 2, 3]))
            );
        }));
    }

    #[test]
    fn changes_fire_on_changed_signal() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let service = serve(&bus, Fake::new(true, true)).await;
            let clip = Clipboard::with_connection(bus.connect().await.unwrap())
                .await
                .unwrap();
            let mut changes = clip.changes().await.unwrap();
            assert!(quiet(&mut changes).await);
            emit_changed(&service).await;
            assert_eq!(changes.next().await, Some(()));
            assert!(quiet(&mut changes).await);
        }));
    }

    #[test]
    fn changes_fire_on_name_owner_change() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let clip = Clipboard::with_connection(bus.connect().await.unwrap())
                .await
                .unwrap();
            let mut changes = clip.changes().await.unwrap();
            let service = serve(&bus, Fake::new(true, true)).await;
            assert_eq!(changes.next().await, Some(()));
            assert!(quiet(&mut changes).await);
            drop(service);
            assert_eq!(changes.next().await, Some(()));
            assert!(quiet(&mut changes).await);
        }));
    }
}
