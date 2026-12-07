use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use marka_i18n::{Msg, tr};
use smol::stream::{Stream, StreamExt};
use zbus::Connection;
use zbus::zvariant::Value;

use crate::files::file_uri;

pub struct Note {
    pub summary: String,
    pub body: String,
    pub image: Option<PathBuf>,
    pub file_actions: bool,
}

impl Note {
    pub fn actions(&self) -> Vec<&'static str> {
        if self.file_actions {
            vec![
                "default",
                tr(Msg::CaptureOpen),
                "open",
                tr(Msg::CaptureOpen),
                "folder",
                tr(Msg::CaptureShowInFolder),
            ]
        } else {
            Vec::new()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Open,
    Folder,
}

pub fn act_for(key: &str) -> Option<Act> {
    match key {
        "default" | "open" => Some(Act::Open),
        "folder" => Some(Act::Folder),
        _ => None,
    }
}

pub fn xdg_open(p: &Path) -> io::Result<smol::process::Child> {
    smol::process::Command::new("xdg-open").arg(p).spawn()
}

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications",
    gen_blocking = false
)]
trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;

    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: &str) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.FileManager1",
    default_service = "org.freedesktop.FileManager1",
    default_path = "/org/freedesktop/FileManager1",
    gen_blocking = false
)]
trait FileManager {
    fn show_items(&self, uris: &[&str], startup_id: &str) -> zbus::Result<()>;
}

pub struct Desktop {
    conn: Connection,
}

impl Desktop {
    pub async fn connect() -> zbus::Result<Desktop> {
        Ok(Desktop::with_connection(Connection::session().await?))
    }

    pub fn with_connection(conn: Connection) -> Desktop {
        Desktop { conn }
    }

    pub async fn notify(&self, n: &Note) -> zbus::Result<u32> {
        let mut hints = HashMap::new();
        if let Some(image) = &n.image {
            hints.insert(
                "image-path",
                Value::from(image.to_string_lossy().into_owned()),
            );
        }
        NotificationsProxy::new(&self.conn)
            .await?
            .notify("Marka", 0, "", &n.summary, &n.body, &n.actions(), hints, -1)
            .await
    }

    pub async fn actions(&self) -> zbus::Result<impl Stream<Item = (u32, String)> + Unpin + use<>> {
        let signals = NotificationsProxy::new(&self.conn)
            .await?
            .receive_action_invoked()
            .await?;
        Ok(signals.filter_map(|s| s.args().ok().map(|a| (a.id, a.action_key.to_owned()))))
    }

    pub async fn show_in_folder(&self, file: &Path) -> zbus::Result<()> {
        FileManagerProxy::new(&self.conn)
            .await?
            .show_items(&[&file_uri(file)], "")
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::io::{BufRead, BufReader, ErrorKind};
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use zbus::connection::Builder;
    use zbus::zvariant::OwnedValue;

    use super::*;

    #[test]
    fn actions_follow_language() {
        let n = Note {
            summary: String::new(),
            body: String::new(),
            image: None,
            file_actions: true,
        };
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(
                n.actions(),
                [
                    "default",
                    "Abrir",
                    "open",
                    "Abrir",
                    "folder",
                    "Mostrar en la carpeta"
                ]
            );
        });
    }

    #[test]
    fn act_for_keys() {
        assert_eq!(act_for("default"), Some(Act::Open));
        assert_eq!(act_for("open"), Some(Act::Open));
        assert_eq!(act_for("folder"), Some(Act::Folder));
        assert_eq!(act_for("x"), None);
    }

    #[test]
    fn actions_only_with_file_actions() {
        let mut n = Note {
            summary: "s".into(),
            body: "b".into(),
            image: None,
            file_actions: false,
        };
        assert!(n.actions().is_empty());
        n.file_actions = true;
        assert_eq!(n.actions().len(), 6);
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

    async fn within<T>(f: impl Future<Output = T>) -> T {
        smol::future::or(async { Some(f.await) }, async {
            smol::Timer::after(Duration::from_secs(10)).await;
            None
        })
        .await
        .expect("timed out")
    }

    type Call = (
        String,
        u32,
        String,
        String,
        String,
        Vec<String>,
        HashMap<String, OwnedValue>,
        i32,
    );

    struct FakeNotifications(Arc<Mutex<Option<Call>>>);

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl FakeNotifications {
        #[allow(clippy::too_many_arguments)]
        async fn notify(
            &self,
            app_name: String,
            replaces_id: u32,
            icon: String,
            summary: String,
            body: String,
            actions: Vec<String>,
            hints: HashMap<String, OwnedValue>,
            timeout: i32,
        ) -> u32 {
            *self.0.lock().unwrap() = Some((
                app_name,
                replaces_id,
                icon,
                summary,
                body,
                actions,
                hints,
                timeout,
            ));
            42
        }
    }

    type Shown = Option<(Vec<String>, String)>;

    struct FakeFiles(Arc<Mutex<Shown>>);

    #[zbus::interface(name = "org.freedesktop.FileManager1")]
    impl FakeFiles {
        async fn show_items(&self, uris: Vec<String>, startup_id: String) {
            *self.0.lock().unwrap() = Some((uris, startup_id));
        }
    }

    #[test]
    fn notify_sends_fields() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let seen = Arc::new(Mutex::new(None));
            let service = bus.connect().await.unwrap();
            service
                .object_server()
                .at(
                    "/org/freedesktop/Notifications",
                    FakeNotifications(seen.clone()),
                )
                .await
                .unwrap();
            service
                .request_name("org.freedesktop.Notifications")
                .await
                .unwrap();
            let desktop = Desktop::with_connection(bus.connect().await.unwrap());
            let id = desktop
                .notify(&Note {
                    summary: "Saved".into(),
                    body: "a.png".into(),
                    image: Some(PathBuf::from("/tmp/a.png")),
                    file_actions: true,
                })
                .await
                .unwrap();
            assert_eq!(id, 42);
            let (app, replaces, icon, summary, body, actions, hints, timeout) =
                seen.lock().unwrap().take().unwrap();
            assert_eq!(app, "Marka");
            assert_eq!(replaces, 0);
            assert_eq!(icon, "");
            assert_eq!((summary.as_str(), body.as_str()), ("Saved", "a.png"));
            assert_eq!(
                actions,
                [
                    "default",
                    "Open",
                    "open",
                    "Open",
                    "folder",
                    "Show in folder"
                ]
            );
            let path = String::try_from(hints["image-path"].try_clone().unwrap()).unwrap();
            assert_eq!(path, "/tmp/a.png");
            assert_eq!(timeout, -1);
        }));
    }

    #[test]
    fn action_stream_delivers() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let service = bus.connect().await.unwrap();
            service
                .request_name("org.freedesktop.Notifications")
                .await
                .unwrap();
            let desktop = Desktop::with_connection(bus.connect().await.unwrap());
            let mut actions = desktop.actions().await.unwrap();
            service
                .emit_signal(
                    None::<&str>,
                    "/org/freedesktop/Notifications",
                    "org.freedesktop.Notifications",
                    "ActionInvoked",
                    &(7u32, "folder"),
                )
                .await
                .unwrap();
            assert_eq!(actions.next().await, Some((7, "folder".to_owned())));
        }));
    }

    #[test]
    fn show_in_folder_sends_uri() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let seen = Arc::new(Mutex::new(None));
            let service = bus.connect().await.unwrap();
            service
                .object_server()
                .at("/org/freedesktop/FileManager1", FakeFiles(seen.clone()))
                .await
                .unwrap();
            service
                .request_name("org.freedesktop.FileManager1")
                .await
                .unwrap();
            let desktop = Desktop::with_connection(bus.connect().await.unwrap());
            desktop
                .show_in_folder(Path::new("/tmp/a b.png"))
                .await
                .unwrap();
            assert_eq!(
                seen.lock().unwrap().take(),
                Some((vec!["file:///tmp/a%20b.png".to_owned()], String::new()))
            );
        }));
    }
}
