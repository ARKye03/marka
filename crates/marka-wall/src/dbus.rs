//! D-Bus front of the daemon: a thin adapter over `core::Request`.

use std::path::PathBuf;

use smol::channel::{Sender, bounded};
use zbus::fdo::{self, RequestNameReply};
use zbus::object_server::SignalEmitter;
use zbus::{Connection, interface, proxy};

use crate::Mode;
use crate::core::{OutputRow, Request};

pub const NAME: &str = "org.marka.Wallpaper";
pub const PATH: &str = "/org/marka/Wallpaper";

/// Name, description, drawn path or "", width, height, scale.
pub type Output = (String, String, String, u32, u32, f64);

struct Service {
    requests: Sender<Request>,
}

fn failed(e: impl std::fmt::Display) -> fdo::Error {
    fdo::Error::Failed(e.to_string())
}

fn mode(m: &str) -> fdo::Result<Option<Mode>> {
    match m {
        "" => Ok(None),
        m => Mode::parse(m)
            .map(Some)
            .ok_or_else(|| fdo::Error::InvalidArgs(format!("unknown mode: {m}"))),
    }
}

fn text(path: PathBuf) -> String {
    path.to_string_lossy().into_owned()
}

impl Service {
    async fn ask<T>(&self, make: impl FnOnce(Sender<T>) -> Request) -> fdo::Result<T> {
        let (tx, rx) = bounded(1);
        self.requests
            .send(make(tx))
            .await
            .map_err(|_| failed("daemon core stopped"))?;
        rx.recv().await.map_err(|_| failed("daemon core stopped"))
    }

    async fn ask_checked(
        &self,
        make: impl FnOnce(Sender<Result<(), String>>) -> Request,
    ) -> fdo::Result<()> {
        self.ask(make).await?.map_err(fdo::Error::InvalidArgs)
    }
}

#[interface(name = "org.marka.Wallpaper")]
impl Service {
    /// Empty `mode` keeps the current one; an empty `paths` clears the wallpaper. Clears all
    /// per-output pins. `InvalidArgs` names the first path that cannot be decoded.
    async fn set_playlist(&self, paths: Vec<String>, mode_name: &str) -> fdo::Result<()> {
        let mode = mode(mode_name)?;
        let paths = paths.into_iter().map(PathBuf::from).collect();
        self.ask_checked(|reply| Request::SetPlaylist { paths, mode, reply })
            .await
    }

    /// Empty `output` is `set_playlist([path], mode)`; otherwise pins `path` to that output.
    async fn set(&self, path: &str, output: &str, mode_name: &str) -> fdo::Result<()> {
        let mode = mode(mode_name)?;
        let path = PathBuf::from(path);
        match output {
            "" => {
                let paths = vec![path];
                self.ask_checked(|reply| Request::SetPlaylist { paths, mode, reply })
                    .await
            }
            output => {
                let output = output.to_owned();
                self.ask_checked(|reply| Request::Pin {
                    output,
                    path,
                    mode,
                    reply,
                })
                .await
            }
        }
    }

    /// Changes the playlist mode only; per-output pins keep their own.
    async fn set_mode(&self, mode_name: &str) -> fdo::Result<()> {
        let mode =
            mode(mode_name)?.ok_or_else(|| fdo::Error::InvalidArgs("mode required".into()))?;
        self.ask(|reply| Request::SetMode { mode, reply }).await
    }

    async fn next(&self) -> fdo::Result<()> {
        self.ask(|r| Request::Step(crate::Dir::Next, r)).await
    }

    async fn prev(&self) -> fdo::Result<()> {
        self.ask(|r| Request::Step(crate::Dir::Prev, r)).await
    }

    /// Path and mode drawn on `output`; empty `output` asks for the playlist's current
    /// entry. `("", "")` when there is none.
    async fn get(&self, output: &str) -> fdo::Result<(String, String)> {
        let output = output.to_owned();
        let choice = self.ask(|r| Request::Get(output, r)).await?;
        Ok(choice.map_or_else(Default::default, |c| {
            (text(c.path), c.mode.as_str().to_owned())
        }))
    }

    async fn playlist(&self) -> fdo::Result<(Vec<String>, u32)> {
        let (paths, index) = self.ask(Request::Playlist).await?;
        let index = u32::try_from(index).unwrap_or(u32::MAX);
        Ok((paths.into_iter().map(text).collect(), index))
    }

    async fn outputs(&self) -> fdo::Result<Vec<Output>> {
        let rows = self.ask(Request::Outputs).await?;
        Ok(rows
            .into_iter()
            .map(|o: OutputRow| {
                (
                    o.name,
                    o.description,
                    o.path.map(text).unwrap_or_default(),
                    o.logical.0,
                    o.logical.1,
                    o.scale,
                )
            })
            .collect())
    }

    #[zbus(property(emits_changed_signal = "false"))]
    async fn available(&self) -> fdo::Result<bool> {
        self.ask(Request::Available).await
    }

    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.marka.Wallpaper",
    default_service = "org.marka.Wallpaper",
    default_path = "/org/marka/Wallpaper",
    gen_blocking = false
)]
pub trait Wallpaper {
    fn set_playlist(&self, paths: &[&str], mode_name: &str) -> zbus::Result<()>;
    fn set(&self, path: &str, output: &str, mode_name: &str) -> zbus::Result<()>;
    fn set_mode(&self, mode_name: &str) -> zbus::Result<()>;
    fn next(&self) -> zbus::Result<()>;
    fn prev(&self) -> zbus::Result<()>;
    fn get(&self, output: &str) -> zbus::Result<(String, String)>;
    fn playlist(&self) -> zbus::Result<(Vec<String>, u32)>;
    fn outputs(&self) -> zbus::Result<Vec<Output>>;

    #[zbus(property(emits_changed_signal = "false"))]
    fn available(&self) -> zbus::Result<bool>;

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
    use std::path::Path;
    use std::time::Duration;

    use image::{Rgba, RgbaImage};
    use smol::stream::StreamExt;

    use super::*;
    use crate::State;
    use crate::render::Scale;
    use crate::testbus::TestBus;
    use crate::wayland::{Event, OutputInfo, Status};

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

    fn png(dir: &Path, name: &str) -> String {
        let path = dir.join(name);
        RgbaImage::from_pixel(40, 20, Rgba([10, 20, 30, 255]))
            .save(&path)
            .unwrap();
        std::fs::canonicalize(path)
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn dbus_round_trip() {
        let Some(bus) = TestBus::start() else {
            eprintln!("skipping dbus_round_trip: no dbus-daemon");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let a = png(dir.path(), "a.png");
        let b = png(dir.path(), "b.png");
        let invalid = "org.freedesktop.DBus.Error.InvalidArgs";
        smol::block_on(within(async {
            let s = bus.serve_core(State::default()).await;
            let p = &s.proxy;
            let mut changed = p.receive_changed().await.unwrap();

            assert!(!p.available().await.unwrap());
            s.events.send(Event::Status(Status::Ready)).await.unwrap();
            while !p.available().await.unwrap() {
                smol::Timer::after(Duration::from_millis(10)).await;
            }

            p.set_playlist(&[&a, &b], "fit").await.unwrap();
            assert_eq!(p.playlist().await.unwrap(), (vec![a.clone(), b.clone()], 0));
            assert!(changed.next().await.is_some());
            assert_eq!(p.get("").await.unwrap(), (a.clone(), "fit".into()));

            p.next().await.unwrap();
            assert_eq!(p.playlist().await.unwrap().1, 1);
            p.prev().await.unwrap();
            assert_eq!(p.playlist().await.unwrap().1, 0);

            p.set(&b, "DP-1", "").await.unwrap();
            assert_eq!(p.get("DP-1").await.unwrap(), (b.clone(), "fit".into()));
            p.set(&a, "", "tile").await.unwrap();
            assert_eq!(p.playlist().await.unwrap(), (vec![a.clone()], 0));
            assert_eq!(p.get("DP-1").await.unwrap(), (a.clone(), "tile".into()));

            p.set(&b, "DP-1", "fit").await.unwrap();
            p.set_mode("center").await.unwrap();
            assert_eq!(p.get("").await.unwrap(), (a.clone(), "center".into()));
            assert_eq!(p.get("DP-1").await.unwrap(), (b.clone(), "fit".into()));
            for bad in ["", "zoom"] {
                let err = p.set_mode(bad).await.unwrap_err();
                assert_eq!(error_name(&err), invalid);
            }
            p.set(&a, "", "tile").await.unwrap();

            let err = p.set_playlist(&["/nope.png"], "").await.unwrap_err();
            assert_eq!(error_name(&err), invalid);
            let err = p.set_playlist(&[&a], "zoom").await.unwrap_err();
            assert_eq!(error_name(&err), invalid);
            assert_eq!(p.playlist().await.unwrap(), (vec![a.clone()], 0));

            let info = OutputInfo {
                name: "DP-1".into(),
                description: "Dell".into(),
                logical: (100, 50),
                scale: Scale::Fractional(150),
            };
            s.events.send(Event::Output(info)).await.unwrap();
            while p.outputs().await.unwrap().is_empty() {
                smol::Timer::after(Duration::from_millis(10)).await;
            }
            assert_eq!(
                p.outputs().await.unwrap(),
                [("DP-1".into(), "Dell".into(), a.clone(), 100, 50, 1.25)]
            );

            p.set_playlist(&[], "").await.unwrap();
            assert_eq!(p.get("").await.unwrap(), (String::new(), String::new()));

            let second = bus.connect().await.unwrap();
            let err = serve(&second, s.requests.clone()).await.unwrap_err();
            assert!(matches!(err, zbus::Error::NameTaken), "{err:?}");
        }));
    }
}
