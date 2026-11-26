//! Private `dbus-daemon` for tests. Never touches the user's session bus.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use tempfile::TempDir;
use zbus::Connection;
use zbus::connection::Builder;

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

    pub async fn connect(&self) -> zbus::Result<Connection> {
        Builder::address(self.address.as_str())?.build().await
    }
}

impl Drop for TestBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `None` when `f` is still pending after `limit`.
pub(crate) async fn within<T>(limit: Duration, f: impl Future<Output = T>) -> Option<T> {
    smol::future::or(async { Some(f.await) }, async {
        smol::Timer::after(limit).await;
        None
    })
    .await
}
