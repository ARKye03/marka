//! Private `dbus-daemon` for tests. Never touches the user's session bus.

use std::future::Future;
use std::io::{BufRead, BufReader, ErrorKind};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use smol::stream::{Stream, StreamExt};
use zbus::Connection;
use zbus::connection::Builder;

pub(crate) struct PrivateBus {
    address: String,
    child: Child,
    _dir: tempfile::TempDir,
}

impl PrivateBus {
    pub fn start() -> Option<PrivateBus> {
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

    pub async fn connect(&self) -> zbus::Result<Connection> {
        self.builder()?.build().await
    }

    /// Serve objects with `serve_at` here: `ObjectServer::at` can lose a call that arrives
    /// right after the name is claimed.
    pub fn builder(&self) -> zbus::Result<Builder<'_>> {
        Builder::address(self.address.as_str())
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) async fn within<T>(f: impl Future<Output = T>) -> T {
    smol::future::or(async { Some(f.await) }, async {
        smol::Timer::after(Duration::from_secs(10)).await;
        None
    })
    .await
    .expect("timed out")
}

pub(crate) async fn quiet(s: &mut (impl Stream<Item = ()> + Unpin)) -> bool {
    smol::future::or(async { s.next().await.is_none() }, async {
        smol::Timer::after(Duration::from_millis(300)).await;
        true
    })
    .await
}
