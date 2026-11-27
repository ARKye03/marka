use std::time::{Duration, Instant};

use smol::stream::{Stream, StreamExt};
use zbus::Connection;

use crate::bounded::{BUS_TIMEOUT, bounded};

pub const NAME: &str = "org.marka.Clipboard";
pub const PATH: &str = "/org/marka/Clipboard";
pub const UNIT: &str = "marka-clip.service";

// Mirrors the daemon's MAX_LIMIT.
pub const LIST_LIMIT: u32 = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Text,
    Rich,
    Image,
    Files,
    Other,
}

impl EntryKind {
    pub fn parse(s: &str) -> EntryKind {
        match s {
            "text" => EntryKind::Text,
            "rich" => EntryKind::Rich,
            "image" => EntryKind::Image,
            "files" => EntryKind::Files,
            _ => EntryKind::Other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: i64,
    pub created_at_ms: i64,
    pub pinned: bool,
    pub kind: EntryKind,
    pub preview: String,
    pub size: u64,
}

pub fn best_mime(kind: EntryKind, mimes: &[String]) -> Option<&str> {
    const IMAGE: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/bmp"];
    const TEXT: [&str; 4] = [
        "text/plain;charset=utf-8",
        "text/plain",
        "UTF8_STRING",
        "text/html",
    ];
    const FILES: [&str; 2] = ["text/uri-list", "x-special/gnome-copied-files"];
    let prefs: &[&str] = match kind {
        EntryKind::Image => &IMAGE,
        EntryKind::Files => &FILES,
        EntryKind::Text | EntryKind::Rich | EntryKind::Other => &TEXT,
    };
    prefs
        .iter()
        .find_map(|p| mimes.iter().find(|m| m.as_str() == *p))
        .map(String::as_str)
}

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClipUi {
    pub state: Option<ClipState>,
    pub busy: bool,
    pub failed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    Pause,
    Resume,
    Start,
}

pub fn apply_read(ui: &mut ClipUi, read: Result<ClipState, ()>) {
    match read {
        Ok(s) => {
            ui.state = Some(s);
            ui.failed = false;
        }
        Err(()) => ui.failed = true,
    }
}

pub fn toggle_action(ui: &ClipUi) -> Option<Toggle> {
    if ui.busy {
        return None;
    }
    if ui.failed {
        return Some(Toggle::Start);
    }
    match ui.state? {
        ClipState::Recording => Some(Toggle::Pause),
        ClipState::Paused => Some(Toggle::Resume),
        ClipState::NotRunning => Some(Toggle::Start),
        ClipState::Unavailable => None,
    }
}

const START_POLL: Duration = Duration::from_millis(300);
const START_TIMEOUT: Duration = Duration::from_secs(5);

/// Runs `action`; `Start` also waits until the daemon answers on the bus.
pub async fn run_toggle(clip: &Clipboard, action: Toggle) -> Result<(), String> {
    match action {
        Toggle::Pause => bounded(BUS_TIMEOUT, clip.set_recording(false)).await,
        Toggle::Resume => bounded(BUS_TIMEOUT, clip.set_recording(true)).await,
        Toggle::Start => {
            bounded(BUS_TIMEOUT, clip.start_daemon()).await?;
            wait_started(clip).await
        }
    }
}

async fn wait_started(clip: &Clipboard) -> Result<(), String> {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        match bounded(BUS_TIMEOUT, clip.state()).await? {
            ClipState::NotRunning => {}
            _ => return Ok(()),
        }
        if Instant::now() >= deadline {
            return Err(format!("not running after {}s", START_TIMEOUT.as_secs()));
        }
        smol::Timer::after(START_POLL).await;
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
    fn list(
        &self,
        query: &str,
        kind: &str,
        limit: u32,
    ) -> zbus::Result<Vec<(i64, i64, bool, String, String, u64)>>;
    fn mimes(&self, id: i64) -> zbus::Result<Vec<String>>;
    fn data(&self, id: i64, mime: &str) -> zbus::Result<Vec<u8>>;
    fn copy(&self, id: i64) -> zbus::Result<()>;
    fn pin(&self, id: i64, pinned: bool) -> zbus::Result<bool>;
    fn delete(&self, id: i64) -> zbus::Result<bool>;
    fn count(&self) -> zbus::Result<u64>;
    fn clear(&self, keep_pinned: bool) -> zbus::Result<u64>;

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

    pub async fn list(&self, query: &str, limit: u32) -> zbus::Result<Vec<Entry>> {
        let rows = self.proxy.list(query, "", limit).await?;
        Ok(rows
            .into_iter()
            .map(|(id, created_at_ms, pinned, kind, preview, size)| Entry {
                id,
                created_at_ms,
                pinned,
                kind: EntryKind::parse(&kind),
                preview,
                size,
            })
            .collect())
    }

    pub async fn mimes(&self, id: i64) -> zbus::Result<Vec<String>> {
        self.proxy.mimes(id).await
    }

    pub async fn data(&self, id: i64, mime: &str) -> zbus::Result<Vec<u8>> {
        self.proxy.data(id, mime).await
    }

    pub async fn copy(&self, id: i64) -> zbus::Result<()> {
        log::info!("clipboard: copy {id}");
        self.proxy.copy(id).await
    }

    pub async fn pin(&self, id: i64, pinned: bool) -> zbus::Result<bool> {
        log::info!("clipboard: pin {id} {pinned}");
        self.proxy.pin(id, pinned).await
    }

    pub async fn delete(&self, id: i64) -> zbus::Result<bool> {
        log::info!("clipboard: delete {id}");
        self.proxy.delete(id).await
    }

    pub async fn count(&self) -> zbus::Result<u64> {
        self.proxy.count().await
    }

    /// Returns the number of removed entries.
    pub async fn clear(&self, keep_pinned: bool) -> zbus::Result<u64> {
        log::info!("clipboard: clear (keep pinned: {keep_pinned})");
        self.proxy.clear(keep_pinned).await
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
    use std::collections::HashMap;
    use std::future::Future;
    use std::io::{BufRead, BufReader, ErrorKind};
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use smol::stream::StreamExt;
    use zbus::connection::Builder;
    use zbus::fdo;
    use zbus::object_server::SignalEmitter;

    use super::*;

    use ClipState::*;

    fn ui(state: Option<ClipState>, busy: bool, failed: bool) -> ClipUi {
        ClipUi {
            state,
            busy,
            failed,
        }
    }

    #[test]
    fn successful_read_clears_failed() {
        let mut u = ui(Some(NotRunning), false, true);
        apply_read(&mut u, Ok(Recording));
        assert_eq!(u, ui(Some(Recording), false, false));
    }

    #[test]
    fn failed_read_keeps_state_and_marks_failed() {
        let mut u = ui(Some(Paused), false, false);
        apply_read(&mut u, Err(()));
        assert_eq!(u, ui(Some(Paused), false, true));
    }

    #[test]
    fn toggle_recording_pauses() {
        let a = toggle_action(&ui(Some(Recording), false, false));
        assert_eq!(a, Some(Toggle::Pause));
    }

    #[test]
    fn toggle_paused_resumes() {
        let a = toggle_action(&ui(Some(Paused), false, false));
        assert_eq!(a, Some(Toggle::Resume));
    }

    #[test]
    fn toggle_not_running_starts() {
        let a = toggle_action(&ui(Some(NotRunning), false, false));
        assert_eq!(a, Some(Toggle::Start));
    }

    #[test]
    fn toggle_ignored_while_busy() {
        for s in [None, Some(Recording), Some(Paused), Some(NotRunning)] {
            assert_eq!(toggle_action(&ui(s, true, false)), None, "{s:?}");
            assert_eq!(toggle_action(&ui(s, true, true)), None, "{s:?}");
        }
    }

    #[test]
    fn toggle_retries_after_failure() {
        for s in [None, Some(Recording), Some(Paused), Some(Unavailable)] {
            let a = toggle_action(&ui(s, false, true));
            assert_eq!(a, Some(Toggle::Start), "{s:?}");
        }
    }

    #[test]
    fn toggle_none_for_unavailable_and_unknown() {
        assert_eq!(toggle_action(&ui(Some(Unavailable), false, false)), None);
        assert_eq!(toggle_action(&ui(None, false, false)), None);
    }

    #[test]
    fn entry_kind_parses() {
        assert_eq!(EntryKind::parse("text"), EntryKind::Text);
        assert_eq!(EntryKind::parse("rich"), EntryKind::Rich);
        assert_eq!(EntryKind::parse("image"), EntryKind::Image);
        assert_eq!(EntryKind::parse("files"), EntryKind::Files);
        assert_eq!(EntryKind::parse("bogus"), EntryKind::Other);
    }

    #[test]
    fn best_mime_per_kind() {
        let m = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            best_mime(EntryKind::Image, &m(&["image/bmp", "image/png"])),
            Some("image/png")
        );
        assert_eq!(
            best_mime(EntryKind::Text, &m(&["text/html", "UTF8_STRING"])),
            Some("UTF8_STRING")
        );
        assert_eq!(
            best_mime(EntryKind::Rich, &m(&["text/html"])),
            Some("text/html")
        );
        assert_eq!(
            best_mime(EntryKind::Files, &m(&["x-special/gnome-copied-files"])),
            Some("x-special/gnome-copied-files")
        );
        assert_eq!(best_mime(EntryKind::Image, &m(&["text/plain"])), None);
        assert_eq!(best_mime(EntryKind::Text, &[]), None);
    }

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
    type Row = (i64, i64, bool, String, String, u64);
    type Items = Arc<Mutex<HashMap<i64, Vec<(String, Vec<u8>)>>>>;

    #[derive(Clone)]
    struct Fake {
        recording: Arc<AtomicBool>,
        available: Arc<AtomicBool>,
        put: Arc<Mutex<Put>>,
        entries: Arc<Mutex<Vec<Row>>>,
        items: Items,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl Fake {
        fn new(recording: bool, available: bool) -> Fake {
            Fake {
                recording: Arc::new(AtomicBool::new(recording)),
                available: Arc::new(AtomicBool::new(available)),
                put: Arc::default(),
                entries: Arc::default(),
                items: Arc::default(),
                calls: Arc::default(),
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

        async fn list(&self, query: String, kind: String, limit: u32) -> Vec<Row> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("list {query:?} {kind:?} {limit}"));
            self.entries.lock().unwrap().clone()
        }

        async fn mimes(&self, id: i64) -> Vec<String> {
            let items = self.items.lock().unwrap();
            let entry = items.get(&id).cloned().unwrap_or_default();
            entry.into_iter().map(|(m, _)| m).collect()
        }

        async fn data(&self, id: i64, mime: String) -> fdo::Result<Vec<u8>> {
            let items = self.items.lock().unwrap();
            items
                .get(&id)
                .and_then(|v| v.iter().find(|(m, _)| *m == mime))
                .map(|(_, d)| d.clone())
                .ok_or_else(|| fdo::Error::InvalidArgs("no such entry or MIME type".into()))
        }

        async fn copy(&self, id: i64) {
            self.calls.lock().unwrap().push(format!("copy {id}"));
        }

        async fn pin(&self, id: i64, pinned: bool) -> bool {
            self.calls
                .lock()
                .unwrap()
                .push(format!("pin {id} {pinned}"));
            true
        }

        async fn delete(&self, id: i64) -> bool {
            self.calls.lock().unwrap().push(format!("delete {id}"));
            true
        }

        async fn count(&self) -> u64 {
            self.entries.lock().unwrap().len() as u64
        }

        async fn clear(&self, keep_pinned: bool) -> u64 {
            let mut entries = self.entries.lock().unwrap();
            let before = entries.len();
            entries.retain(|row| keep_pinned && row.2);
            (before - entries.len()) as u64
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
    fn history_calls_round_trip() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let fake = Fake::new(true, true);
            let row = |id, kind: &str| (id, id * 10, id == 2, kind.to_owned(), format!("p{id}"), 5);
            *fake.entries.lock().unwrap() = vec![row(3, "weird"), row(2, "text")];
            fake.items.lock().unwrap().insert(
                3,
                vec![
                    ("text/html".to_owned(), b"<b>x</b>".to_vec()),
                    ("text/plain".to_owned(), b"x".to_vec()),
                ],
            );
            let _service = serve(&bus, fake.clone()).await;
            let clip = Clipboard::with_connection(bus.connect().await.unwrap())
                .await
                .unwrap();

            let list = clip.list("q", LIST_LIMIT).await.unwrap();
            assert_eq!(
                list.iter().map(|e| (e.id, e.kind)).collect::<Vec<_>>(),
                [(3, EntryKind::Other), (2, EntryKind::Text)]
            );
            assert_eq!(list[1].created_at_ms, 20);
            assert!(list[1].pinned);
            assert_eq!(list[0].preview, "p3");

            assert_eq!(clip.mimes(3).await.unwrap(), ["text/html", "text/plain"]);
            assert_eq!(clip.data(3, "text/plain").await.unwrap(), b"x");
            assert!(clip.data(3, "image/png").await.is_err());

            assert!(clip.copy(3).await.is_ok());
            assert!(clip.pin(3, true).await.unwrap());
            assert!(clip.delete(3).await.unwrap());
            assert_eq!(
                *fake.calls.lock().unwrap(),
                ["list \"q\" \"\" 1000", "copy 3", "pin 3 true", "delete 3"]
            );
        }));
    }

    #[test]
    fn count_and_clear_round_trip() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let fake = Fake::new(true, true);
            let row = |id| (id, id, id == 2, "text".to_owned(), String::new(), 1);
            *fake.entries.lock().unwrap() = vec![row(1), row(2), row(3)];
            let _service = serve(&bus, fake.clone()).await;
            let clip = Clipboard::with_connection(bus.connect().await.unwrap())
                .await
                .unwrap();
            assert_eq!(clip.count().await.unwrap(), 3);
            assert_eq!(clip.clear(true).await.unwrap(), 2);
            assert_eq!(clip.count().await.unwrap(), 1);
            assert_eq!(clip.clear(false).await.unwrap(), 1);
            assert_eq!(clip.count().await.unwrap(), 0);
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
