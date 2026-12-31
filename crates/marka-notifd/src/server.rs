use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use marka_system::{bounded, unit_of};
use smol::channel::{Receiver, Sender};
use zbus::Connection;
use zbus::fdo::{DBusProxy, RequestNameFlags, RequestNameReply};
use zbus::message::Header;

use crate::hints::{self, ImageRef};
use crate::markup;
use crate::model::{
    BODY_MAX, CloseReason, Icon, LABEL_MAX, Notification, SUMMARY_MAX, actions_from_flat,
    truncate_chars,
};

pub const BUS_NAME: &str = "org.freedesktop.Notifications";
pub const PATH: &str = "/org/freedesktop/Notifications";

const CAPABILITIES: [&str; 7] = [
    "actions",
    "body",
    "body-markup",
    "body-hyperlinks",
    "icon-static",
    "persistence",
    "sound",
];

// zbus runs each call as its own task, so a full queue parks those tasks rather than
// throttling the client; the bound only caps events buffered ahead of the UI.
const EVENT_QUEUE: usize = 64;

/// The app waits for its reply this long at most when the bus is slow to name its process.
const SENDER_LIMIT: Duration = Duration::from_millis(200);

// Nearly every event is `Notified`; boxing would only add an allocation.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum Event {
    Notified {
        n: Notification,
        replaced: bool,
    },
    /// The app called `CloseNotification`.
    Closed(u32),
}

struct Ids {
    next: u32,
    live: HashSet<u32>,
}

impl Ids {
    fn new(next: u32, live: impl IntoIterator<Item = u32>) -> Self {
        Self {
            next: next.max(1),
            live: live.into_iter().collect(),
        }
    }

    fn alloc(&mut self) -> u32 {
        loop {
            let id = self.next;
            self.next = self.next.checked_add(1).unwrap_or(1);
            if !self.live.contains(&id) {
                return id;
            }
        }
    }

    fn resolve(&mut self, replaces_id: u32) -> (u32, bool) {
        if replaces_id != 0 && self.live.contains(&replaces_id) {
            return (replaces_id, true);
        }
        let id = self.alloc();
        // Live until the UI retires it, so a quick `replaces_id` follow-up still matches.
        self.live.insert(id);
        (id, false)
    }
}

fn lock(ids: &Mutex<Ids>) -> MutexGuard<'_, Ids> {
    ids.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone)]
pub struct Server {
    conn: Connection,
    ids: Arc<Mutex<Ids>>,
}

impl Server {
    /// Only signals; the caller drops `id` from the live set itself (`remove_live`), synchronously,
    /// so this can't race a replace that made it live again.
    pub async fn closed(&self, id: u32, reason: CloseReason) {
        self.emit("NotificationClosed", &(id, reason as u32)).await;
    }

    pub async fn invoke(&self, id: u32, key: &str) {
        self.emit("ActionInvoked", &(id, key)).await;
    }

    pub fn add_live(&self, ids: impl IntoIterator<Item = u32>) {
        lock(&self.ids).live.extend(ids);
    }

    pub fn remove_live(&self, ids: impl IntoIterator<Item = u32>) {
        let mut g = lock(&self.ids);
        for id in ids {
            g.live.remove(&id);
        }
    }

    async fn emit<B>(&self, signal: &str, body: &B)
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        if let Err(e) = self
            .conn
            .emit_signal(None::<&str>, PATH, BUS_NAME, signal, body)
            .await
        {
            log::warn!("notifd: emitting {signal} failed: {e}");
        }
    }
}

struct Notifications {
    ids: Arc<Mutex<Ids>>,
    tx: Sender<Event>,
    /// zbus runs calls as concurrent tasks; an icon load must not let a later `-r` update overtake.
    order: smol::lock::Mutex<()>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: hints::RawHints,
        expire_timeout: i32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> u32 {
        let h = hints::parse(&hints);
        let sender = header.sender().map(|s| s.as_str());
        let icons = async {
            let order = self.order.lock().await;
            let icons = load_icons(self::app_icon(&app_icon), h.image).await;
            (order, icons)
        };
        // Before the reply: `notify-send` exits as soon as it gets one. Not behind `order`:
        // an app that wants no reply can be gone by its turn.
        let ((_order, (app_icon, image)), sender_unit) =
            smol::future::zip(icons, sender_unit(conn, sender)).await;
        let (id, replaced) = lock(&self.ids).resolve(replaces_id);
        let mut n = Notification {
            id,
            app_name: truncate_chars(&app_name, LABEL_MAX),
            app_icon,
            image,
            summary: truncate_chars(&summary, SUMMARY_MAX),
            body: markup::parse(&truncate_chars(&body, BODY_MAX)),
            actions: actions_from_flat(&actions),
            urgency: h.urgency,
            time: chrono::Utc::now().timestamp(),
            expire_timeout,
            transient: h.transient,
            resident: h.resident,
            sound: h.sound,
            desktop_entry: h.desktop_entry,
            sender_unit,
        };
        n.promote_app_icon_thumb();
        let _ = self.tx.send(Event::Notified { n, replaced }).await;
        id
    }

    async fn close_notification(&self, id: u32) {
        let _order = self.order.lock().await;
        let live = lock(&self.ids).live.contains(&id);
        if live {
            let _ = self.tx.send(Event::Closed(id)).await;
        }
    }

    fn get_capabilities(&self) -> Vec<&'static str> {
        CAPABILITIES.to_vec()
    }

    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        ("Marka", "marka", env!("CARGO_PKG_VERSION"), "1.2")
    }
}

fn app_icon(s: &str) -> ImageRef {
    if s.starts_with('/') || s.starts_with("file://") {
        hints::file_ref(s)
    } else {
        hints::themed_ref(s)
    }
}

async fn sender_unit(conn: &Connection, sender: Option<&str>) -> Option<String> {
    let sender = sender?;
    bounded(SENDER_LIMIT, async {
        let dbus = DBusProxy::new(conn).await?;
        Ok::<_, zbus::Error>(unit_of(&dbus, sender, SENDER_LIMIT).await)
    })
    .await
    .inspect_err(|e| log::debug!("notifd: no unit for {sender}: {e}"))
    .ok()?
}

async fn load_icons(app_icon: ImageRef, image: ImageRef) -> (Icon, Icon) {
    if app_icon.is_file() || image.is_file() {
        smol::unblock(move || (app_icon.load(), image.load())).await
    } else {
        (app_icon.load(), image.load())
    }
}

fn parts(
    next_id: u32,
    live: impl IntoIterator<Item = u32>,
) -> (Notifications, Arc<Mutex<Ids>>, Receiver<Event>) {
    let ids = Arc::new(Mutex::new(Ids::new(next_id, live)));
    let (tx, rx) = smol::channel::bounded(EVENT_QUEUE);
    let iface = Notifications {
        ids: ids.clone(),
        tx,
        order: smol::lock::Mutex::new(()),
    };
    (iface, ids, rx)
}

/// Registers the object on `conn` without requesting a bus name.
///
/// `conn` should already have a running object server (e.g. built with `serve_at`):
/// zbus starts it lazily without waiting, and calls arriving before that are dropped.
pub async fn serve(
    conn: &Connection,
    next_id: u32,
    live: impl IntoIterator<Item = u32>,
) -> zbus::Result<(Server, Receiver<Event>)> {
    let (iface, ids, rx) = parts(next_id, live);
    conn.object_server().at(PATH, iface).await?;
    let server = Server {
        conn: conn.clone(),
        ids,
    };
    Ok((server, rx))
}

/// `live`: ids already held (loaded history), replaceable from the first call.
/// Fails with `NameTaken` when another notification daemon owns the name.
pub async fn start(
    next_id: u32,
    live: impl IntoIterator<Item = u32>,
) -> zbus::Result<(Server, Receiver<Event>)> {
    let (iface, ids, rx) = parts(next_id, live);
    let conn = zbus::connection::Builder::session()?
        .serve_at(PATH, iface)?
        .build()
        .await?;
    match conn
        .request_name_with_flags(BUS_NAME, RequestNameFlags::DoNotQueue.into())
        .await?
    {
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => {
            Ok((Server { conn, ids }, rx))
        }
        RequestNameReply::InQueue | RequestNameReply::Exists => Err(zbus::Error::NameTaken),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CloseReason, Icon};
    use crate::testbus::TestBus;
    use marka_system::unit_from_cgroup;
    use smol::stream::StreamExt;
    use std::collections::HashMap;
    use std::os::unix::net::UnixStream;
    use zbus::zvariant::Value;

    #[zbus::proxy(
        interface = "org.freedesktop.Notifications",
        default_service = "org.freedesktop.Notifications",
        default_path = "/org/freedesktop/Notifications"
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
        fn close_notification(&self, id: u32) -> zbus::Result<()>;
        fn get_capabilities(&self) -> zbus::Result<Vec<String>>;
        fn get_server_information(&self) -> zbus::Result<(String, String, String, String)>;
        #[zbus(signal)]
        fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;
    }

    struct Dummy;

    #[zbus::interface(name = "org.marka.Test")]
    impl Dummy {}

    struct Rig {
        server: Server,
        rx: smol::channel::Receiver<Event>,
        proxy: NotificationsProxy<'static>,
    }

    async fn rig(next_id: u32) -> Rig {
        rig_live(next_id, []).await
    }

    async fn rig_live(next_id: u32, live: impl IntoIterator<Item = u32>) -> Rig {
        let guid = zbus::Guid::generate();
        let (a, b) = UnixStream::pair().unwrap();
        let (srv, cli) = smol::future::try_zip(
            // `serve_at` makes `build` wait for the object server, see `serve`.
            zbus::connection::Builder::async_io_unix_stream(a)
                .server(guid)
                .unwrap()
                .p2p()
                .serve_at("/test", Dummy)
                .unwrap()
                .build(),
            zbus::connection::Builder::async_io_unix_stream(b)
                .p2p()
                .build(),
        )
        .await
        .unwrap();
        let (server, rx) = serve(&srv, next_id, live).await.unwrap();
        let proxy = NotificationsProxy::new(&cli).await.unwrap();
        Rig { server, rx, proxy }
    }

    async fn simple(p: &NotificationsProxy<'_>, replaces_id: u32, body: &str) -> u32 {
        p.notify("app", replaces_id, "", "Hi", body, &[], HashMap::new(), -1)
            .await
            .unwrap()
    }

    #[test]
    fn capabilities() {
        smol::block_on(async {
            let r = rig(1).await;
            assert_eq!(
                r.proxy.get_capabilities().await.unwrap(),
                [
                    "actions",
                    "body",
                    "body-markup",
                    "body-hyperlinks",
                    "icon-static",
                    "persistence",
                    "sound"
                ]
            );
        });
    }

    #[test]
    fn server_information() {
        smol::block_on(async {
            let r = rig(1).await;
            let (name, vendor, _, spec) = r.proxy.get_server_information().await.unwrap();
            assert_eq!(
                (name.as_str(), vendor.as_str(), spec.as_str()),
                ("Marka", "marka", "1.2")
            );
        });
    }

    #[test]
    fn notify_emits_event() {
        smol::block_on(async {
            let r = rig(1).await;
            let id = simple(&r.proxy, 0, "<b>x</b>").await;
            assert!(id >= 1);
            match r.rx.recv().await.unwrap() {
                Event::Notified { n, replaced } => {
                    assert!(!replaced);
                    assert_eq!(n.id, id);
                    assert_eq!(n.app_name, "app");
                    assert_eq!(n.summary, "Hi");
                    assert_eq!(n.body.text, "x");
                    assert_eq!(n.app_icon, Icon::None);
                    assert!(n.time > 0);
                    assert_eq!(n.sender_unit, None, "a peer connection has no sender");
                }
                e => panic!("unexpected {e:?}"),
            }
        });
    }

    #[test]
    fn sender_unit_is_recorded() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let srv = bus.builder().unwrap().serve_at("/test", Dummy).unwrap();
            let srv = srv.build().await.unwrap();
            let (_server, rx) = serve(&srv, 1, []).await.unwrap();
            srv.request_name(BUS_NAME).await.unwrap();
            let app = bus.connect().await.unwrap();
            let proxy = NotificationsProxy::new(&app).await.unwrap();
            simple(&proxy, 0, "x").await;
            let Event::Notified { n, .. } = rx.recv().await.unwrap() else {
                panic!("expected Notified");
            };
            let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap();
            assert_eq!(n.sender_unit, unit_from_cgroup(&cgroup));
        });
    }

    #[test]
    fn sender_unit_survives_a_sender_that_left_the_queue() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let srv = bus.builder().unwrap().serve_at("/test", Dummy).unwrap();
            let srv = srv.build().await.unwrap();
            let (_server, rx) = serve(&srv, 1, []).await.unwrap();
            srv.request_name(BUS_NAME).await.unwrap();
            let iface = srv
                .object_server()
                .interface::<_, super::Notifications>(PATH)
                .await
                .unwrap();
            let iface = iface.get().await;
            let order = iface.order.lock().await;

            let app = bus.connect().await.unwrap();
            let name = app.unique_name().unwrap().to_owned();
            let proxy = NotificationsProxy::new(&app).await.unwrap();
            let hints = HashMap::<&str, Value<'_>>::new();
            let args = ("app", 0u32, "", "Hi", "x", [""; 0].as_slice(), hints, -1i32);
            proxy.inner().call_noreply("Notify", &args).await.unwrap();
            // The lookup has finished or given up by then.
            smol::Timer::after(SENDER_LIMIT * 2).await;
            drop(proxy);
            app.close().await.unwrap();
            let dbus = DBusProxy::new(&srv).await.unwrap();
            while dbus.name_has_owner(name.clone().into()).await.unwrap() {
                smol::Timer::after(Duration::from_millis(5)).await;
            }
            drop(order);

            let Event::Notified { n, .. } = rx.recv().await.unwrap() else {
                panic!("expected Notified");
            };
            let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap();
            assert_eq!(n.sender_unit, unit_from_cgroup(&cgroup));
        });
    }

    #[test]
    fn silent_bus_gives_no_unit() {
        smol::block_on(async {
            // The peer never answers calls to the bus itself.
            let r = rig(1).await;
            let start = std::time::Instant::now();
            assert_eq!(sender_unit(&r.server.conn, Some(":1.5")).await, None);
            assert!(start.elapsed() < SENDER_LIMIT * 10);
        });
    }

    #[test]
    fn notify_applies_caps_and_icon() {
        smol::block_on(async {
            let r = rig(1).await;
            let summary = "s".repeat(500);
            let body = "b".repeat(5000);
            let actions = ["default", "Open", "a", "A", "b", "B", "c", "C", "d", "D"];
            r.proxy
                .notify(
                    "app",
                    0,
                    "file:///tmp/a%20b.png",
                    &summary,
                    &body,
                    &actions,
                    HashMap::new(),
                    -1,
                )
                .await
                .unwrap();
            let Event::Notified { n, .. } = r.rx.recv().await.unwrap() else {
                panic!("expected Notified");
            };
            assert_eq!(n.summary.chars().count(), crate::model::SUMMARY_MAX);
            assert_eq!(n.body.text.chars().count(), crate::model::BODY_MAX);
            assert_eq!(n.actions.len(), 4);
            assert_eq!((n.app_icon, n.image), (Icon::None, Icon::None));
        });
    }

    #[test]
    fn app_name_capped_and_long_icon_names_dropped() {
        smol::block_on(async {
            let r = rig(1).await;
            let name = "n".repeat(500);
            let icon = "i".repeat(crate::model::NAME_MAX + 1);
            r.proxy
                .notify(&name, 0, &icon, "Hi", "", &[], HashMap::new(), -1)
                .await
                .unwrap();
            let Event::Notified { n, .. } = r.rx.recv().await.unwrap() else {
                panic!("expected Notified");
            };
            assert_eq!(n.app_name.chars().count(), crate::model::LABEL_MAX);
            assert_eq!(n.app_icon, Icon::None);
        });
    }

    #[test]
    fn app_icon_mapping() {
        assert_eq!(app_icon(""), ImageRef::Icon(Icon::None));
        assert_eq!(
            app_icon("firefox"),
            ImageRef::Icon(Icon::Themed("firefox".into()))
        );
        assert_eq!(app_icon("/usr/x.png"), ImageRef::File("/usr/x.png".into()));
        assert_eq!(
            app_icon("file:///usr/x.png"),
            ImageRef::File("/usr/x.png".into())
        );
    }

    async fn notify_icons(p: &NotificationsProxy<'_>, icon: &str, image_path: &str) -> u32 {
        let mut hints = HashMap::new();
        if !image_path.is_empty() {
            hints.insert("image-path", Value::from(image_path));
        }
        p.notify("app", 0, icon, "Hi", "", &[], hints, -1)
            .await
            .unwrap()
    }

    #[test]
    fn image_data_over_the_bus() {
        smol::block_on(async {
            let r = rig(1).await;
            let st = zbus::zvariant::Structure::from((
                300i32,
                200i32,
                1200i32,
                true,
                8i32,
                4i32,
                vec![9u8; 300 * 200 * 4],
            ));
            let hints = HashMap::from([
                ("image-data", Value::Structure(st)),
                ("junk", Value::from(vec![0u8; 1 << 20])),
                ("urgency", Value::U8(2)),
            ]);
            r.proxy
                .notify("app", 0, "", "Hi", "", &[], hints, -1)
                .await
                .unwrap();
            let Event::Notified { n, .. } = r.rx.recv().await.unwrap() else {
                panic!("expected Notified");
            };
            assert!(matches!(&n.image, Icon::Thumb(t) if (t.width, t.height) == (64, 42)));
            assert_eq!(n.urgency, crate::model::Urgency::Critical);
        });
    }

    #[test]
    fn relative_app_icon_is_not_themed() {
        assert_eq!(app_icon("../../../../tmp/x"), ImageRef::Icon(Icon::None));
    }

    #[test]
    fn close_waits_for_a_loading_notify() {
        smol::block_on(async {
            let r = rig(1).await;
            let id = simple(&r.proxy, 0, "a").await;
            r.rx.recv().await.unwrap();
            r.server.add_live([id]);
            let dir = tempfile::tempdir().unwrap();
            let png = dir.path().join("a.png");
            image::RgbaImage::new(1000, 1000).save(&png).unwrap();
            let png = png.to_str().unwrap();

            let notify = r
                .proxy
                .notify("app", id, png, "first", "", &[], HashMap::new(), -1);
            let close = r.proxy.close_notification(id);
            let (a, b) = smol::future::zip(notify, close).await;
            assert_eq!(a.unwrap(), id);
            b.unwrap();
            assert!(matches!(r.rx.recv().await.unwrap(), Event::Notified { .. }));
            assert!(matches!(r.rx.recv().await.unwrap(), Event::Closed(x) if x == id));
        });
    }

    #[test]
    fn events_keep_call_order_when_icons_load() {
        smol::block_on(async {
            let r = rig(1).await;
            let id = simple(&r.proxy, 0, "a").await;
            r.rx.recv().await.unwrap();
            r.server.add_live([id]);
            let dir = tempfile::tempdir().unwrap();
            let png = dir.path().join("a.png");
            image::RgbaImage::new(1000, 1000).save(&png).unwrap();
            let png = png.to_str().unwrap();

            let first = r
                .proxy
                .notify("app", id, png, "first", "", &[], HashMap::new(), -1);
            let second = r
                .proxy
                .notify("app", id, "", "second", "", &[], HashMap::new(), -1);
            let (a, b) = smol::future::zip(first, second).await;
            assert_eq!((a.unwrap(), b.unwrap()), (id, id));
            let mut order = vec![];
            for _ in 0..2 {
                let Event::Notified { n, .. } = r.rx.recv().await.unwrap() else {
                    panic!("expected Notified");
                };
                order.push(n.summary);
            }
            assert_eq!(order, ["first", "second"]);
        });
    }

    #[test]
    fn file_icons_become_thumbnails() {
        smol::block_on(async {
            let r = rig(1).await;
            let dir = tempfile::tempdir().unwrap();
            let png = dir.path().join("a.png");
            image::RgbaImage::new(300, 300).save(&png).unwrap();
            let png = png.to_str().unwrap();

            notify_icons(&r.proxy, png, "/dev/zero").await;
            let Event::Notified { n, .. } = r.rx.recv().await.unwrap() else {
                panic!("expected Notified");
            };
            // A failed `image` leaves the slot free for the `app_icon` thumbnail.
            assert_eq!(n.app_icon, Icon::None);
            let Icon::Thumb(t) = n.image else {
                panic!("expected thumb, got {:?}", n.image);
            };
            assert_eq!((t.width, t.height), (64, 64));

            notify_icons(&r.proxy, "/dev/zero", png).await;
            let Event::Notified { n, .. } = r.rx.recv().await.unwrap() else {
                panic!("expected Notified");
            };
            assert_eq!(n.app_icon, Icon::None);
            assert!(matches!(n.image, Icon::Thumb(_)));
        });
    }

    #[test]
    fn replace_live_id() {
        smol::block_on(async {
            let r = rig(1).await;
            let id = simple(&r.proxy, 0, "a").await;
            r.rx.recv().await.unwrap();
            r.server.add_live([id]);

            assert_eq!(simple(&r.proxy, id, "b").await, id);
            assert!(matches!(
                r.rx.recv().await.unwrap(),
                Event::Notified { replaced: true, n } if n.id == id
            ));

            let other = simple(&r.proxy, 999, "c").await;
            assert_ne!(other, id);
            assert_ne!(other, 999);
            assert!(matches!(
                r.rx.recv().await.unwrap(),
                Event::Notified { replaced: false, n } if n.id == other
            ));
        });
    }

    #[test]
    fn close_known_and_unknown() {
        smol::block_on(async {
            let r = rig(1).await;
            let id = simple(&r.proxy, 0, "a").await;
            r.rx.recv().await.unwrap();
            r.server.add_live([id]);

            r.proxy.close_notification(id).await.unwrap();
            assert!(matches!(r.rx.recv().await.unwrap(), Event::Closed(x) if x == id));

            r.proxy.close_notification(4242).await.unwrap();
            r.proxy.get_capabilities().await.unwrap();
            assert!(r.rx.try_recv().is_err());
        });
    }

    #[test]
    fn closed_emits_signal() {
        smol::block_on(async {
            let r = rig(1).await;
            let id = simple(&r.proxy, 0, "a").await;
            r.rx.recv().await.unwrap();
            r.server.add_live([id]);
            let mut sigs = r.proxy.receive_notification_closed().await.unwrap();

            r.server.closed(id, CloseReason::Dismissed).await;
            let sig = sigs.next().await.unwrap();
            let args = sig.args().unwrap();
            assert_eq!((args.id, args.reason), (id, 2));

            // Only signals: the UI updates the live set itself, synchronously.
            assert_eq!(simple(&r.proxy, id, "b").await, id);
        });
    }

    #[test]
    fn initial_ids_are_live_from_the_start() {
        smol::block_on(async {
            let r = rig_live(10, [3]).await;
            assert_eq!(simple(&r.proxy, 3, "a").await, 3);
            assert!(matches!(
                r.rx.recv().await.unwrap(),
                Event::Notified { replaced: true, n } if n.id == 3
            ));
        });
    }

    #[test]
    fn live_deltas_keep_unseen_ids() {
        smol::block_on(async {
            let r = rig(1).await;
            let id = simple(&r.proxy, 0, "a").await;
            r.server.add_live([500]);
            r.server.remove_live([501, 500]);

            assert_eq!(simple(&r.proxy, id, "b").await, id);
            r.rx.recv().await.unwrap();
            assert!(matches!(
                r.rx.recv().await.unwrap(),
                Event::Notified { replaced: true, n } if n.id == id
            ));

            r.server.add_live([700]);
            assert_eq!(simple(&r.proxy, 700, "c").await, 700);
            r.server.remove_live([700]);
            assert_ne!(simple(&r.proxy, 700, "d").await, 700);
        });
    }

    #[test]
    fn ids_skip_zero_and_live_on_wrap() {
        let mut ids = Ids::new(u32::MAX, []);
        ids.live.insert(1);
        assert_eq!(ids.alloc(), u32::MAX);
        assert_eq!(ids.alloc(), 2);
        assert_eq!(Ids::new(0, []).alloc(), 1);
    }
}
