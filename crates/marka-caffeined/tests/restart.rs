//! Runs the real binary on a private bus that also carries a fake logind.

#[path = "../src/testbus.rs"]
mod testbus;

use std::io::{ErrorKind, Read};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use testbus::TestBus;
use zbus::{Connection, fdo};

/// The daemon holds one end of each pair; ours reads EOF once it lets go.
#[derive(Clone, Default)]
struct Logind {
    locks: Arc<Mutex<Vec<UnixStream>>>,
    refuse: Arc<Mutex<bool>>,
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Logind {
    async fn inhibit(
        &self,
        what: &str,
        who: &str,
        why: &str,
        mode: &str,
    ) -> fdo::Result<zbus::zvariant::OwnedFd> {
        assert_eq!(
            (what, who, why, mode),
            ("idle", "Marka", "Caffeine", "block")
        );
        if *self.refuse.lock().unwrap() {
            return Err(fdo::Error::AccessDenied("refused".into()));
        }
        let (ours, theirs) = UnixStream::pair().unwrap();
        ours.set_nonblocking(true).unwrap();
        self.locks.lock().unwrap().push(ours);
        Ok(std::os::fd::OwnedFd::from(theirs).into())
    }

    #[zbus(property)]
    async fn block_inhibited(&self) -> String {
        String::new()
    }
}

impl Logind {
    fn held(&self) -> usize {
        let mut locks = self.locks.lock().unwrap();
        locks.retain_mut(
            |s| matches!(s.read(&mut [0]), Err(e) if e.kind() == ErrorKind::WouldBlock),
        );
        locks.len()
    }
}

struct Daemon(Child);

impl Daemon {
    fn spawn(bus: &TestBus, dir: &Path) -> Daemon {
        let child = Command::new(env!("CARGO_BIN_EXE_marka-caffeine"))
            .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
            .env("DBUS_SYSTEM_BUS_ADDRESS", &bus.address)
            .env("RUNTIME_DIRECTORY", dir)
            .spawn()
            .unwrap();
        Daemon(child)
    }

    fn signal(mut self, signal: &str) {
        let pid = self.0.id().to_string();
        let sent = Command::new("kill").args([signal, &pid]).status().unwrap();
        assert!(sent.success());
        self.0.wait().unwrap();
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn call(conn: &Connection, method: &str, secs: Option<u64>) -> zbus::Result<zbus::Message> {
    let (name, path) = ("org.marka.Caffeine", "/org/marka/Caffeine");
    match secs {
        Some(s) => {
            conn.call_method(Some(name), path, Some(name), method, &s)
                .await
        }
        None => {
            conn.call_method(Some(name), path, Some(name), method, &())
                .await
        }
    }
}

/// The first answer after a start: an early "off" would show here.
async fn first_status(conn: &Connection) -> (bool, u64) {
    for _ in 0..500 {
        if let Ok(reply) = call(conn, "Status", None).await {
            return reply.body().deserialize().unwrap();
        }
        smol::Timer::after(Duration::from_millis(20)).await;
    }
    panic!("the daemon never answered");
}

#[test]
fn caffeine_survives_restart_and_crash() {
    let Some(bus) = TestBus::start() else { return };
    let dir = tempfile::tempdir().unwrap();
    smol::block_on(async {
        let logind = Logind::default();
        let system = bus.connect().await;
        let path = "/org/freedesktop/login1";
        assert!(
            system
                .object_server()
                .at(path, logind.clone())
                .await
                .unwrap()
        );
        system.request_name("org.freedesktop.login1").await.unwrap();
        let client = bus.connect().await;

        let mut daemon = Daemon::spawn(&bus, dir.path());
        assert_eq!(first_status(&client).await, (false, 0));
        call(&client, "Start", Some(7200)).await.unwrap();
        let on = first_status(&client).await;
        assert!(on.0 && on.1 > 0);
        assert_eq!(logind.held(), 1);

        for signal in ["-TERM", "-KILL"] {
            daemon.signal(signal);
            assert_eq!(logind.held(), 0, "after {signal}");
            daemon = Daemon::spawn(&bus, dir.path());
            assert_eq!(first_status(&client).await, on, "after {signal}");
            assert_eq!(logind.held(), 1, "after {signal}");
        }

        daemon.signal("-TERM");
        *logind.refuse.lock().unwrap() = true;
        let exit = Daemon::spawn(&bus, dir.path()).0.wait().unwrap();
        assert_eq!(exit.code(), Some(1), "refused while resuming");
        *logind.refuse.lock().unwrap() = false;
        daemon = Daemon::spawn(&bus, dir.path());
        assert_eq!(first_status(&client).await, on, "after a refusal");

        call(&client, "Stop", None).await.unwrap();
        assert_eq!(logind.held(), 0);
        daemon.signal("-TERM");
        let _daemon = Daemon::spawn(&bus, dir.path());
        assert_eq!(first_status(&client).await, (false, 0));
    });
}
