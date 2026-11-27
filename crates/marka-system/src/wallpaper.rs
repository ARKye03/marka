use std::path::{Path, PathBuf};

use smol::stream::{Stream, StreamExt};
use zbus::Connection;

pub const NAME: &str = "org.marka.Wallpaper";
pub const PATH: &str = "/org/marka/Wallpaper";
pub const UNIT: &str = "marka-wall.service";

/// Name, description, drawn path or "", width, height, scale. Mirrors the daemon's tuple.
pub type Output = (String, String, String, u32, u32, f64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WallState {
    NotRunning,
    Ready {
        current: Option<PathBuf>,
        index: usize,
        len: usize,
    },
}

pub fn state_from(paths: Vec<String>, index: u32) -> WallState {
    let index = index as usize;
    let len = paths.len();
    let current = paths.into_iter().nth(index).map(PathBuf::from);
    WallState::Ready {
        current,
        index,
        len,
    }
}

#[zbus::proxy(
    interface = "org.marka.Wallpaper",
    default_service = "org.marka.Wallpaper",
    default_path = "/org/marka/Wallpaper",
    gen_blocking = false
)]
trait Daemon {
    fn set_playlist(&self, paths: &[&str], mode: &str) -> zbus::Result<()>;
    fn set_mode(&self, mode: &str) -> zbus::Result<()>;
    fn set(&self, path: &str, output: &str, mode: &str) -> zbus::Result<()>;
    fn get(&self, output: &str) -> zbus::Result<(String, String)>;
    fn outputs(&self) -> zbus::Result<Vec<Output>>;
    fn next(&self) -> zbus::Result<()>;
    fn prev(&self) -> zbus::Result<()>;
    fn playlist(&self) -> zbus::Result<(Vec<String>, u32)>;

    #[zbus(signal)]
    fn changed(&self) -> zbus::Result<()>;
}

pub struct Wallpaper {
    conn: Connection,
    proxy: DaemonProxy<'static>,
}

impl Wallpaper {
    pub async fn connect() -> zbus::Result<Wallpaper> {
        Wallpaper::with_connection(Connection::session().await?).await
    }

    pub async fn with_connection(conn: Connection) -> zbus::Result<Wallpaper> {
        let proxy = DaemonProxy::new(&conn).await?;
        Ok(Wallpaper { conn, proxy })
    }

    pub async fn state(&self) -> zbus::Result<WallState> {
        match self.proxy.playlist().await {
            Ok((paths, index)) => Ok(state_from(paths, index)),
            Err(e) if crate::clipboard::is_down(&e) => Ok(WallState::NotRunning),
            Err(e) => Err(e),
        }
    }

    pub async fn set_playlist(&self, paths: &[PathBuf]) -> zbus::Result<()> {
        let strs: Vec<&str> = paths
            .iter()
            .filter_map(|p| {
                let s = p.to_str();
                if s.is_none() {
                    log::warn!("wallpaper: skipping non-UTF-8 path {}", p.display());
                }
                s
            })
            .collect();
        log::info!("wallpaper: set playlist ({} files)", strs.len());
        self.proxy.set_playlist(&strs, "").await
    }

    pub async fn set_mode(&self, mode: &str) -> zbus::Result<()> {
        log::info!("wallpaper: mode {mode}");
        self.proxy.set_mode(mode).await
    }

    /// Pins `path` to `output`; an empty `output` replaces the playlist. Empty `mode` keeps the current one.
    pub async fn set(&self, path: &Path, output: &str, mode: &str) -> zbus::Result<()> {
        let path = path
            .to_str()
            .ok_or_else(|| zbus::Error::Failure("wallpaper path is not UTF-8".into()))?;
        log::info!("wallpaper: set {path} on {output:?}");
        self.proxy.set(path, output, mode).await
    }

    /// Path and mode drawn on `output`; an empty `output` is the playlist's current entry.
    pub async fn get(&self, output: &str) -> zbus::Result<(String, String)> {
        self.proxy.get(output).await
    }

    pub async fn outputs(&self) -> zbus::Result<Vec<Output>> {
        self.proxy.outputs().await
    }

    pub async fn next(&self) -> zbus::Result<()> {
        self.proxy.next().await
    }

    pub async fn prev(&self) -> zbus::Result<()> {
        self.proxy.prev().await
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
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use smol::stream::StreamExt;
    use zbus::connection::Builder;
    use zbus::object_server::SignalEmitter;

    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn state_from_maps_playlist() {
        assert_eq!(
            state_from(vec![], 0),
            WallState::Ready {
                current: None,
                index: 0,
                len: 0
            }
        );
        assert_eq!(
            state_from(s(&["/a", "/b"]), 1),
            WallState::Ready {
                current: Some("/b".into()),
                index: 1,
                len: 2
            }
        );
        assert_eq!(
            state_from(s(&["/a"]), 5),
            WallState::Ready {
                current: None,
                index: 5,
                len: 1
            }
        );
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

    type PinCall = (String, String, String);
    type SetCall = (Vec<String>, String);
    type Playlist = Arc<Mutex<(Vec<String>, u32)>>;

    #[derive(Clone)]
    struct Fake {
        list: Playlist,
        set: Arc<Mutex<Option<SetCall>>>,
        mode: Arc<Mutex<String>>,
        pin: Arc<Mutex<Option<PinCall>>>,
    }

    impl Fake {
        fn new(paths: Vec<String>, index: u32) -> Fake {
            Fake {
                list: Arc::new(Mutex::new((paths, index))),
                set: Arc::default(),
                mode: Arc::default(),
                pin: Arc::default(),
            }
        }
    }

    #[zbus::interface(name = "org.marka.Wallpaper")]
    impl Fake {
        async fn set_playlist(&self, paths: Vec<String>, mode: String) {
            *self.set.lock().unwrap() = Some((paths, mode));
        }

        async fn set_mode(&self, mode: String) {
            *self.mode.lock().unwrap() = mode;
        }

        async fn set(&self, path: String, output: String, mode: String) {
            *self.pin.lock().unwrap() = Some((path, output, mode));
        }

        async fn get(&self, output: String) -> (String, String) {
            (output, self.mode.lock().unwrap().clone())
        }

        async fn outputs(&self) -> Vec<Output> {
            vec![("DP-1".into(), "Dell".into(), "/a".into(), 100, 50, 1.5)]
        }

        async fn next(&self) {
            let mut l = self.list.lock().unwrap();
            l.1 = (l.1 + 1) % l.0.len() as u32;
        }

        async fn prev(&self) {
            let mut l = self.list.lock().unwrap();
            l.1 = (l.1 + l.0.len() as u32 - 1) % l.0.len() as u32;
        }

        async fn playlist(&self) -> (Vec<String>, u32) {
            self.list.lock().unwrap().clone()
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
            let wall = Wallpaper::with_connection(bus.connect().await.unwrap())
                .await
                .unwrap();
            assert_eq!(wall.state().await.unwrap(), WallState::NotRunning);
        }));
    }

    #[test]
    fn set_playlist_sends_paths_and_empty_mode() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let fake = Fake::new(vec![], 0);
            let _service = serve(&bus, fake.clone()).await;
            let wall = Wallpaper::with_connection(bus.connect().await.unwrap())
                .await
                .unwrap();
            wall.set_playlist(&["/x/a.png".into(), "/x/b.jpg".into()])
                .await
                .unwrap();
            assert_eq!(
                fake.set.lock().unwrap().take(),
                Some((s(&["/x/a.png", "/x/b.jpg"]), String::new()))
            );
        }));
    }

    #[test]
    fn mode_pin_get_outputs_round_trip() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let fake = Fake::new(vec![], 0);
            let _service = serve(&bus, fake.clone()).await;
            let wall = Wallpaper::with_connection(bus.connect().await.unwrap())
                .await
                .unwrap();
            wall.set_mode("tile").await.unwrap();
            assert_eq!(wall.get("").await.unwrap(), (String::new(), "tile".into()));
            wall.set(Path::new("/x/a.png"), "DP-1", "fit")
                .await
                .unwrap();
            assert_eq!(
                fake.pin.lock().unwrap().take(),
                Some(("/x/a.png".into(), "DP-1".into(), "fit".into()))
            );
            let outputs = wall.outputs().await.unwrap();
            assert_eq!(outputs.len(), 1);
            assert_eq!(outputs[0].0, "DP-1");
            assert_eq!(outputs[0].5, 1.5);
        }));
    }

    #[test]
    fn next_prev_round_trip() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let fake = Fake::new(s(&["/a", "/b", "/c"]), 0);
            let _service = serve(&bus, fake).await;
            let wall = Wallpaper::with_connection(bus.connect().await.unwrap())
                .await
                .unwrap();
            wall.next().await.unwrap();
            assert_eq!(
                wall.state().await.unwrap(),
                WallState::Ready {
                    current: Some("/b".into()),
                    index: 1,
                    len: 3
                }
            );
            wall.prev().await.unwrap();
            wall.prev().await.unwrap();
            assert_eq!(
                wall.state().await.unwrap(),
                WallState::Ready {
                    current: Some("/c".into()),
                    index: 2,
                    len: 3
                }
            );
        }));
    }

    #[test]
    fn changes_fire_on_changed_signal() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let service = serve(&bus, Fake::new(vec![], 0)).await;
            let wall = Wallpaper::with_connection(bus.connect().await.unwrap())
                .await
                .unwrap();
            let mut changes = wall.changes().await.unwrap();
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
            let wall = Wallpaper::with_connection(bus.connect().await.unwrap())
                .await
                .unwrap();
            let mut changes = wall.changes().await.unwrap();
            let service = serve(&bus, Fake::new(vec![], 0)).await;
            assert_eq!(changes.next().await, Some(()));
            assert!(quiet(&mut changes).await);
            drop(service);
            assert_eq!(changes.next().await, Some(()));
            assert!(quiet(&mut changes).await);
        }));
    }
}
