//! Private `dbus-daemon` for tests. Never touches the user's session bus.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};

use smol::channel::{Sender, unbounded};
use tempfile::TempDir;
use zbus::Connection;
use zbus::connection::Builder;

use crate::core::{Request, run};
use crate::dbus::{self, ClipboardProxy};
use crate::wayland::Event;
use crate::{Db, Limits, TursoStore};

static FORK_GATE: Mutex<()> = Mutex::new(());

/// A forked child holds copies of open fds until it execs, and a flock outlives the parent's
/// close while any copy is open. Tests that reopen a database take this gate; `TestBus::start`
/// holds it while spawning.
pub(crate) fn fork_gate() -> MutexGuard<'static, ()> {
    FORK_GATE.lock().unwrap_or_else(|p| p.into_inner())
}

pub(crate) struct TestBus {
    address: String,
    child: Child,
    _dir: TempDir,
}

impl TestBus {
    /// `None` (with a note on stderr) when `dbus-daemon` is not installed.
    pub fn start() -> Option<TestBus> {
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
        let gate = fork_gate();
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
            Err(e) => {
                eprintln!("skipping: dbus-daemon unavailable ({e})");
                return None;
            }
        };
        drop(gate);
        let mut address = String::new();
        let read =
            BufReader::new(child.stdout.take().expect("piped stdout")).read_line(&mut address);
        let address = address.trim().to_owned();
        if read.is_err() || address.is_empty() {
            let _ = child.kill();
            let _ = child.wait();
            eprintln!("skipping: dbus-daemon printed no address");
            return None;
        }
        Some(TestBus {
            address,
            child,
            _dir: dir,
        })
    }

    #[allow(dead_code)] // for tests that spawn the CLI
    pub fn address(&self) -> &str {
        &self.address
    }

    pub async fn connect(&self) -> zbus::Result<Connection> {
        Builder::address(self.address.as_str())?.build().await
    }

    /// Runs a `Core` over an in-memory store and serves it on this bus. `Changed` is emitted
    /// whenever the core reports a change.
    pub async fn serve_core(&self) -> Served {
        let server = self.connect().await.expect("server connection");
        let client = self.connect().await.expect("client connection");
        let (events, events_rx) = unbounded::<Event>();
        let (requests, requests_rx) = unbounded::<Request>();
        let (changed_tx, changed_rx) = unbounded::<()>();
        let store = TursoStore::new(Db::memory().await.expect("memory db"));
        let core = smol::spawn(run(
            store,
            Limits::DEFAULT,
            events_rx,
            requests_rx,
            |_| {},
            move || {
                let _ = changed_tx.try_send(());
            },
            || 0,
        ));
        dbus::serve(&server, requests.clone()).await.expect("serve");
        let emitter = server.clone();
        let signals = smol::spawn(async move {
            while changed_rx.recv().await.is_ok() {
                let _ = dbus::emit_changed(&emitter).await;
            }
        });
        let proxy = ClipboardProxy::new(&client).await.expect("proxy");
        Served {
            _server: server,
            proxy,
            events,
            requests,
            _tasks: [core, signals],
        }
    }
}

impl Drop for TestBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) struct Served {
    _server: Connection,
    pub proxy: ClipboardProxy<'static>,
    pub events: Sender<Event>,
    pub requests: Sender<Request>,
    _tasks: [smol::Task<()>; 2],
}
