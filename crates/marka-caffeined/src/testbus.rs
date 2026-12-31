//! Private `dbus-daemon` for tests. Never touches the user's session bus.

use std::io::{BufRead, BufReader, ErrorKind};
use std::process::{Child, Command, Stdio};

use tempfile::TempDir;
use zbus::Connection;
use zbus::connection::Builder;

pub(crate) struct TestBus {
    pub address: String,
    child: Child,
    _dir: TempDir,
}

impl TestBus {
    /// `None` (with a note on stderr) when `dbus-daemon` is not installed.
    pub fn start() -> Option<TestBus> {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = dir.path().join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<busconfig><type>session</type><listen>unix:path={}</listen>\
                 <auth>EXTERNAL</auth><policy context=\"default\">\
                 <allow send_destination=\"*\" eavesdrop=\"true\"/>\
                 <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
                dir.path().join("bus").display()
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
        Some(TestBus {
            address,
            child,
            _dir: dir,
        })
    }

    pub async fn connect(&self) -> Connection {
        self.builder().build().await.expect("bus connection")
    }

    pub fn builder(&self) -> Builder<'_> {
        Builder::address(self.address.as_str()).expect("bus address")
    }
}

impl Drop for TestBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
