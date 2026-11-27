//! D-Bus front of the daemon: a thin adapter over `core::Request`.

use smol::channel::{Sender, bounded};
use zbus::fdo::{self, RequestNameReply};
use zbus::object_server::SignalEmitter;
use zbus::{Connection, interface, proxy};

use crate::core::{Request, StatusInfo};
use crate::{Error, Kind, Query};

pub const NAME: &str = "org.marka.Clipboard";
pub const PATH: &str = "/org/marka/Clipboard";

/// Entry summary: id, created_at (ms), pinned, kind, preview, size in bytes.
pub type Entry = (i64, i64, bool, String, String, u64);

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 1000;

struct Service {
    requests: Sender<Request>,
}

fn failed(e: impl std::fmt::Display) -> fdo::Error {
    fdo::Error::Failed(e.to_string())
}

impl Service {
    async fn ask<T>(
        &self,
        make: impl FnOnce(Sender<Result<T, Error>>) -> Request,
    ) -> fdo::Result<T> {
        let (tx, rx) = bounded(1);
        self.requests
            .send(make(tx))
            .await
            .map_err(|_| failed("daemon core stopped"))?;
        rx.recv()
            .await
            .map_err(|_| failed("daemon core stopped"))?
            .map_err(failed)
    }

    async fn status(&self) -> fdo::Result<StatusInfo> {
        self.ask(Request::Status).await
    }
}

#[interface(name = "org.marka.Clipboard")]
impl Service {
    /// `limit` 0 means 50, capped at 1000. Empty `query` lists everything, empty `kind`
    /// means any kind, an unknown `kind` is `InvalidArgs`.
    async fn list(&self, query: &str, kind: &str, limit: u32) -> fdo::Result<Vec<Entry>> {
        let kind = match kind {
            "" => None,
            k => Some(
                Kind::parse(k)
                    .ok_or_else(|| fdo::Error::InvalidArgs(format!("unknown kind: {k}")))?,
            ),
        };
        let text = match query.trim() {
            "" => None,
            _ => Some(query.to_owned()),
        };
        let limit = match limit {
            0 => DEFAULT_LIMIT,
            n => n.min(MAX_LIMIT),
        };
        let query = Query { text, kind, limit };
        let list = self.ask(|r| Request::List(query, r)).await?;
        Ok(list
            .into_iter()
            .map(|s| {
                (
                    s.id,
                    s.created_at,
                    s.pinned,
                    s.kind.as_str().to_owned(),
                    s.preview,
                    s.size,
                )
            })
            .collect())
    }

    /// `InvalidArgs` when the entry or the MIME type does not exist.
    async fn data(&self, id: i64, mime: &str) -> fdo::Result<Vec<u8>> {
        let mime = mime.to_owned();
        self.ask(|reply| Request::Data { id, mime, reply })
            .await?
            .ok_or_else(|| fdo::Error::InvalidArgs("no such entry or MIME type".into()))
    }

    /// Empty when the id is unknown.
    async fn mimes(&self, id: i64) -> fdo::Result<Vec<String>> {
        self.ask(|reply| Request::Mimes(id, reply)).await
    }

    /// `InvalidArgs` when the entry does not exist.
    async fn copy(&self, id: i64) -> fdo::Result<()> {
        match self.ask(|r| Request::Copy(id, r)).await? {
            true => Ok(()),
            false => Err(fdo::Error::InvalidArgs("no such entry".into())),
        }
    }

    /// `false` when the entry does not exist.
    async fn pin(&self, id: i64, pinned: bool) -> fdo::Result<bool> {
        self.ask(|reply| Request::Pin { id, pinned, reply }).await
    }

    /// `false` when the entry does not exist.
    async fn delete(&self, id: i64) -> fdo::Result<bool> {
        self.ask(|r| Request::Delete(id, r)).await
    }

    /// Returns the number of entries removed.
    async fn clear(&self, keep_pinned: bool) -> fdo::Result<u64> {
        self.ask(|reply| Request::Clear { keep_pinned, reply })
            .await
    }

    /// Stores `data` as a new entry and makes it the selection. Returns its id. `InvalidArgs`
    /// when `mime` is not allowed or `data` is empty or too large.
    async fn put(&self, mime: String, data: Vec<u8>) -> fdo::Result<i64> {
        self.ask(|reply| Request::Put { mime, data, reply })
            .await?
            .ok_or_else(|| fdo::Error::InvalidArgs("unsupported or too large".into()))
    }

    async fn set_recording(&self, on: bool) -> fdo::Result<()> {
        self.ask(|r| Request::SetRecording(on, r)).await
    }

    #[zbus(property(emits_changed_signal = "false"))]
    async fn recording(&self) -> fdo::Result<bool> {
        Ok(self.status().await?.recording)
    }

    #[zbus(property(emits_changed_signal = "false"))]
    async fn available(&self) -> fdo::Result<bool> {
        Ok(self.status().await?.available)
    }

    #[zbus(property(emits_changed_signal = "false"))]
    async fn count(&self) -> fdo::Result<u64> {
        Ok(self.status().await?.count)
    }

    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.marka.Clipboard",
    default_service = "org.marka.Clipboard",
    default_path = "/org/marka/Clipboard",
    gen_blocking = false
)]
pub trait Clipboard {
    fn list(&self, query: &str, kind: &str, limit: u32) -> zbus::Result<Vec<Entry>>;
    fn data(&self, id: i64, mime: &str) -> zbus::Result<Vec<u8>>;
    fn mimes(&self, id: i64) -> zbus::Result<Vec<String>>;
    fn copy(&self, id: i64) -> zbus::Result<()>;
    fn put(&self, mime: &str, data: &[u8]) -> zbus::Result<i64>;
    fn pin(&self, id: i64, pinned: bool) -> zbus::Result<bool>;
    fn delete(&self, id: i64) -> zbus::Result<bool>;
    fn clear(&self, keep_pinned: bool) -> zbus::Result<u64>;
    fn set_recording(&self, on: bool) -> zbus::Result<()>;

    #[zbus(property(emits_changed_signal = "false"))]
    fn recording(&self) -> zbus::Result<bool>;
    #[zbus(property(emits_changed_signal = "false"))]
    fn available(&self) -> zbus::Result<bool>;
    #[zbus(property(emits_changed_signal = "false"))]
    fn count(&self) -> zbus::Result<u64>;

    #[zbus(signal)]
    fn changed(&self) -> zbus::Result<()>;
}

/// Registers `PATH` and claims `NAME` without queuing; fails with `zbus::Error::NameTaken`
/// when another daemon owns it.
pub async fn serve(conn: &Connection, requests: Sender<Request>) -> zbus::Result<()> {
    conn.object_server().at(PATH, Service { requests }).await?;
    let flags = fdo::RequestNameFlags::DoNotQueue.into();
    let owned = match conn.request_name_with_flags(NAME, flags).await {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => Ok(()),
        Ok(_) => Err(zbus::Error::NameTaken),
        Err(e) => Err(e),
    };
    if owned.is_err() {
        let _ = conn.object_server().remove::<Service, _>(PATH).await;
    }
    owned
}

/// Emits `Changed`. The daemon calls it from a task draining the core's `changed` callback.
pub async fn emit_changed(conn: &Connection) -> zbus::Result<()> {
    let iface = conn.object_server().interface::<_, Service>(PATH).await?;
    Service::changed(iface.signal_emitter()).await
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use smol::stream::StreamExt;

    use super::*;
    use crate::testbus::TestBus;
    use crate::wayland::{Event, Selection};
    use crate::{Item, Snapshot};

    fn text(s: &str) -> Event {
        let item = Item {
            mime: "text/plain".into(),
            data: s.as_bytes().to_vec(),
        };
        Event::Selection(Selection::Captured(Snapshot::new(vec![item]).unwrap()))
    }

    async fn within<T>(f: impl Future<Output = T>) -> T {
        smol::future::or(async { Some(f.await) }, async {
            smol::Timer::after(Duration::from_secs(10)).await;
            None
        })
        .await
        .expect("timed out")
    }

    fn error_name(e: &zbus::Error) -> String {
        match e {
            zbus::Error::MethodError(name, ..) => name.to_string(),
            other => panic!("not a method error: {other:?}"),
        }
    }

    #[test]
    fn dbus_round_trip() {
        let Some(bus) = TestBus::start() else {
            eprintln!("skipping dbus_round_trip: no dbus-daemon");
            return;
        };
        smol::block_on(within(async {
            let s = bus.serve_core().await;
            let p = &s.proxy;
            let mut changed = p.receive_changed().await.unwrap();

            assert!(p.recording().await.unwrap());
            assert!(!p.available().await.unwrap());
            assert_eq!(p.count().await.unwrap(), 0);

            for t in ["alpha", "beta", "gamma"] {
                s.events.send(text(t)).await.unwrap();
            }
            while p.count().await.unwrap() < 3 {
                smol::Timer::after(Duration::from_millis(10)).await;
            }
            assert!(changed.next().await.is_some());

            let all = p.list("", "", 0).await.unwrap();
            assert_eq!(all.len(), 3);
            let alpha = all.iter().find(|e| e.4 == "alpha").unwrap();
            assert_eq!((alpha.2, alpha.3.as_str(), alpha.5), (false, "text", 5));
            let id = alpha.0;

            assert_eq!(p.list("alpha", "", 10).await.unwrap().len(), 1);
            assert_eq!(p.list("   ", "", 10).await.unwrap().len(), 3);
            assert!(p.list("", "image", 10).await.unwrap().is_empty());
            assert_eq!(p.list("", "text", 10).await.unwrap().len(), 3);
            let err = p.list("", "bogus", 10).await.unwrap_err();
            assert_eq!(error_name(&err), "org.freedesktop.DBus.Error.InvalidArgs");

            assert_eq!(p.data(id, "text/plain").await.unwrap(), b"alpha");
            let err = p.data(id, "image/png").await.unwrap_err();
            assert_eq!(error_name(&err), "org.freedesktop.DBus.Error.InvalidArgs");

            assert_eq!(p.mimes(id).await.unwrap(), ["text/plain"]);
            assert!(p.mimes(9999).await.unwrap().is_empty());

            assert!(p.pin(id, true).await.unwrap());
            assert!(!p.pin(9999, true).await.unwrap());
            assert!(p.list("alpha", "", 10).await.unwrap()[0].2);
            p.copy(id).await.unwrap();
            let err = p.copy(9999).await.unwrap_err();
            assert_eq!(error_name(&err), "org.freedesktop.DBus.Error.InvalidArgs");
            assert!(!p.delete(9999).await.unwrap());
            assert!(
                p.delete(all.iter().find(|e| e.4 == "beta").unwrap().0)
                    .await
                    .unwrap()
            );
            assert_eq!(p.count().await.unwrap(), 2);

            assert_eq!(p.clear(true).await.unwrap(), 1);
            assert_eq!(p.list("", "", 10).await.unwrap().len(), 1);
            p.set_recording(false).await.unwrap();
            assert!(!p.recording().await.unwrap());
            assert_eq!(p.clear(false).await.unwrap(), 1);
            assert_eq!(p.count().await.unwrap(), 0);

            let put = p.put("image/png", &[1, 2, 3]).await.unwrap();
            assert_eq!(p.data(put, "image/png").await.unwrap(), [1, 2, 3]);
            let err = p.put("bogus", &[1]).await.unwrap_err();
            assert_eq!(error_name(&err), "org.freedesktop.DBus.Error.InvalidArgs");

            let second = bus.connect().await.unwrap();
            let err = serve(&second, s.requests.clone()).await.unwrap_err();
            assert!(matches!(err, zbus::Error::NameTaken), "{err:?}");
        }));
    }
}
