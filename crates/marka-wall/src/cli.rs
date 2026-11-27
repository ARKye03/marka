//! Client side of `marka-wall`: subcommands that talk to the daemon over D-Bus.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Subcommand, ValueEnum};
use serde::Serialize;
use zbus::Connection;

use crate::Mode;
use crate::dbus::WallpaperProxy;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ModeArg {
    Fill,
    Fit,
    Center,
    Tile,
}

impl From<ModeArg> for Mode {
    fn from(m: ModeArg) -> Mode {
        match m {
            ModeArg::Fill => Mode::Fill,
            ModeArg::Fit => Mode::Fit,
            ModeArg::Center => Mode::Center,
            ModeArg::Tile => Mode::Tile,
        }
    }
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum ClientCommand {
    /// Show these images, one after another, on every output
    Set {
        #[arg(required = true)]
        images: Vec<PathBuf>,
        /// Pin the image to this output only
        #[arg(long)]
        output: Option<String>,
        /// How the image fits the screen
        #[arg(long, value_enum)]
        mode: Option<ModeArg>,
    },
    /// Show the next playlist image
    Next,
    /// Show the previous playlist image
    Prev,
    /// Print the image drawn on an output, or the current playlist entry
    Get {
        #[arg(long)]
        output: Option<String>,
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Show outputs and the playlist
    List {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub code: u8,
}

const DOWN_NAMES: [&str; 2] = [
    "org.freedesktop.DBus.Error.ServiceUnknown",
    "org.freedesktop.DBus.Error.NameHasNoOwner",
];

pub fn daemon_down_message() -> &'static str {
    "marka-wall daemon is not running; start it with: systemctl --user start marka-wall"
}

/// Paths come from the user's files; control characters must not reach the terminal.
fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { '·' } else { c })
        .collect()
}

fn ok(stdout: impl Into<String>) -> Output {
    Output {
        stdout: stdout.into(),
        ..Output::default()
    }
}

fn failure_with(message: &str, code: u8) -> Output {
    Output {
        stderr: format!("{message}\n"),
        code,
        ..Output::default()
    }
}

fn failure(message: &str) -> Output {
    failure_with(message, 1)
}

fn daemon_down() -> Output {
    failure(daemon_down_message())
}

fn invalid_args_message(e: &zbus::Error) -> Option<String> {
    match e {
        zbus::Error::MethodError(name, detail, _)
            if name.as_str() == "org.freedesktop.DBus.Error.InvalidArgs" =>
        {
            Some(detail.clone().unwrap_or_default())
        }
        zbus::Error::FDO(f) => match &**f {
            zbus::fdo::Error::InvalidArgs(m) => Some(m.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn is_daemon_down(e: &zbus::Error) -> bool {
    match e {
        zbus::Error::MethodError(name, ..) => DOWN_NAMES.contains(&name.as_str()),
        zbus::Error::FDO(f) => matches!(
            **f,
            zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NameHasNoOwner(_)
        ),
        zbus::Error::InputOutput(_) | zbus::Error::Address(_) => true,
        _ => false,
    }
}

/// Maps a client error to its message and exit status 1.
pub fn finish(result: zbus::Result<Output>) -> Output {
    match result {
        Ok(out) => out,
        Err(e) if is_daemon_down(&e) => daemon_down(),
        Err(e) => failure(&format!("marka-wall: {e}")),
    }
}

/// Absolute UTF-8 paths, so the daemon sees what the user meant whatever its working directory.
pub fn resolve(paths: &[PathBuf]) -> Result<Vec<String>, String> {
    paths
        .iter()
        .map(|p| {
            let path = std::fs::canonicalize(p)
                .map_err(|e| format!("cannot read {}: {e}", p.display()))?;
            path.to_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{}: path is not valid UTF-8", path.display()))
        })
        .collect()
}

fn non_empty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

fn scale_text(scale: f64) -> String {
    let text = format!("{scale:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[derive(Serialize)]
struct OutputRow {
    name: String,
    description: String,
    path: Option<String>,
    mode: Option<String>,
    width: u32,
    height: u32,
    scale: f64,
}

async fn set(
    proxy: &WallpaperProxy<'_>,
    images: &[PathBuf],
    output: Option<&str>,
    mode: Option<ModeArg>,
) -> zbus::Result<Output> {
    if output.is_some() && images.len() > 1 {
        return Ok(failure_with(
            "marka-wall: --output takes exactly one image",
            2,
        ));
    }
    let paths = match resolve(images) {
        Ok(p) => p,
        Err(message) => return Ok(failure(&message)),
    };
    let mode = mode.map_or("", |m| Mode::from(m).as_str());
    let result = match output {
        Some(output) => proxy.set(&paths[0], output, mode).await,
        None => {
            let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
            proxy.set_playlist(&paths, mode).await
        }
    };
    match result {
        Ok(()) => Ok(ok("")),
        Err(e) => match invalid_args_message(&e) {
            Some(message) => Ok(failure(&format!("marka-wall: {message}"))),
            None => Err(e),
        },
    }
}

async fn list(proxy: &WallpaperProxy<'_>, json: bool) -> zbus::Result<Output> {
    let mut rows = Vec::new();
    for (name, description, _, width, height, scale) in proxy.outputs().await? {
        let (path, mode) = proxy.get(&name).await?;
        rows.push(OutputRow {
            name,
            description,
            path: non_empty(path),
            mode: non_empty(mode),
            width,
            height,
            scale,
        });
    }
    let (playlist, index) = proxy.playlist().await?;
    if json {
        let v = serde_json::json!({ "outputs": rows, "playlist": playlist, "index": index });
        return Ok(ok(format!("{v}\n")));
    }
    let mut out = String::new();
    for r in &rows {
        out.push_str(&format!(
            "{}  {}x{}@{}  {}  {}\n",
            sanitize(&r.name),
            r.width,
            r.height,
            scale_text(r.scale),
            r.mode.as_deref().unwrap_or("-"),
            sanitize(r.path.as_deref().unwrap_or("-")),
        ));
    }
    if !rows.is_empty() {
        out.push('\n');
    }
    for (i, path) in playlist.iter().enumerate() {
        let marker = if i == index as usize { "* " } else { "  " };
        out.push_str(&format!("{marker}{}\n", sanitize(path)));
    }
    Ok(ok(out))
}

pub async fn run(cmd: ClientCommand, conn: &Connection) -> zbus::Result<Output> {
    let proxy = WallpaperProxy::new(conn).await?;
    match cmd {
        ClientCommand::Set {
            images,
            output,
            mode,
        } => set(&proxy, &images, output.as_deref(), mode).await,
        ClientCommand::Next => proxy.next().await.map(|()| ok("")),
        ClientCommand::Prev => proxy.prev().await.map(|()| ok("")),
        ClientCommand::Get { output, json } => {
            let (path, mode) = proxy.get(output.as_deref().unwrap_or("")).await?;
            Ok(if json {
                let v = serde_json::json!({ "path": non_empty(path), "mode": non_empty(mode) });
                ok(format!("{v}\n"))
            } else if path.is_empty() {
                ok("")
            } else {
                ok(format!("{}\n", sanitize(&path)))
            })
        }
        ClientCommand::List { json } => list(&proxy, json).await,
    }
}

/// Connects to the session bus, runs `cmd`, prints the result and returns the exit status.
pub fn execute(cmd: ClientCommand) -> ExitCode {
    let out = smol::block_on(async {
        match Connection::session().await {
            Ok(conn) => finish(run(cmd, &conn).await),
            Err(_) => daemon_down(),
        }
    });
    let _ = std::io::stdout().write_all(out.stdout.as_bytes());
    let _ = std::io::stderr().write_all(out.stderr.as_bytes());
    ExitCode::from(out.code)
}

#[cfg(test)]
mod tests {
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::time::Duration;

    use clap::Parser;
    use image::{Rgba, RgbaImage};

    use super::*;
    use crate::State;
    use crate::render::Scale;
    use crate::testbus::TestBus;
    use crate::wayland::{Event, OutputInfo, Status};

    #[derive(Parser, Debug)]
    struct Harness {
        #[command(subcommand)]
        command: ClientCommand,
    }

    fn parse(args: &[&str]) -> Result<ClientCommand, clap::Error> {
        let argv = ["marka-wall"].iter().chain(args);
        Harness::try_parse_from(argv).map(|h| h.command)
    }

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn parse_commands() {
        assert_eq!(
            parse(&["set", "a.png", "b.png", "--mode", "tile"]).unwrap(),
            ClientCommand::Set {
                images: paths(&["a.png", "b.png"]),
                output: None,
                mode: Some(ModeArg::Tile),
            }
        );
        assert_eq!(
            parse(&["set", "a.png", "--output", "DP-1"]).unwrap(),
            ClientCommand::Set {
                images: paths(&["a.png"]),
                output: Some("DP-1".into()),
                mode: None,
            }
        );
        assert_eq!(parse(&["next"]).unwrap(), ClientCommand::Next);
        assert_eq!(parse(&["prev"]).unwrap(), ClientCommand::Prev);
        assert_eq!(
            parse(&["get", "--output", "DP-1", "--json"]).unwrap(),
            ClientCommand::Get {
                output: Some("DP-1".into()),
                json: true
            }
        );
        assert_eq!(
            parse(&["list", "--json"]).unwrap(),
            ClientCommand::List { json: true }
        );
        assert!(parse(&["set"]).is_err());
        assert!(parse(&["set", "a.png", "--mode", "zoom"]).is_err());
    }

    #[test]
    fn paths_canonicalized_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("my wall.png");
        std::fs::write(&file, b"x").unwrap();
        let canonical = std::fs::canonicalize(&file).unwrap();
        let dotted = dir.path().join(".").join("my wall.png");
        assert_eq!(
            resolve(&[dotted]).unwrap(),
            [canonical.to_str().unwrap().to_owned()]
        );

        let err = resolve(&[dir.path().join("missing.png")]).unwrap_err();
        assert!(err.starts_with("cannot read"), "{err}");

        let bad = dir.path().join(std::ffi::OsStr::from_bytes(b"bad\xff.png"));
        std::fs::write(&bad, b"x").unwrap();
        let err = resolve(&[bad]).unwrap_err();
        assert!(err.ends_with("path is not valid UTF-8"), "{err}");
    }

    #[test]
    fn finish_maps_daemon_down() {
        let down = zbus::Error::FDO(Box::new(zbus::fdo::Error::ServiceUnknown("x".into())));
        let out = finish(Err(down));
        assert_eq!(out.code, 1);
        assert_eq!(out.stderr.trim_end(), daemon_down_message());
        assert_eq!(out.stdout, "");
    }

    #[test]
    fn scale_text_trims_zeros() {
        assert_eq!(scale_text(1.0), "1");
        assert_eq!(scale_text(1.25), "1.25");
        assert_eq!(scale_text(1.5), "1.5");
        assert_eq!(scale_text(2.0), "2");
    }

    async fn within<T>(f: impl Future<Output = T>) -> T {
        smol::future::or(async { Some(f.await) }, async {
            smol::Timer::after(Duration::from_secs(10)).await;
            None
        })
        .await
        .expect("timed out")
    }

    fn png(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        RgbaImage::from_pixel(40, 20, Rgba([10, 20, 30, 255]))
            .save(&path)
            .unwrap();
        std::fs::canonicalize(path).unwrap()
    }

    fn set_cmd(images: &[&Path], output: Option<&str>) -> ClientCommand {
        ClientCommand::Set {
            images: images.iter().map(PathBuf::from).collect(),
            output: output.map(Into::into),
            mode: None,
        }
    }

    #[test]
    fn client_round_trip() {
        let Some(bus) = TestBus::start() else {
            eprintln!("skipping client_round_trip: no dbus-daemon");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (png(dir.path(), "a.png"), png(dir.path(), "b.png"));
        let garbage = dir.path().join("garbage.png");
        std::fs::write(&garbage, b"not an image").unwrap();
        smol::block_on(within(async {
            let s = bus.serve_core(State::default()).await;
            let conn = bus.connect().await.unwrap();
            s.events.send(Event::Status(Status::Ready)).await.unwrap();

            let out = run(set_cmd(&[&a, &b], None), &conn).await.unwrap();
            assert_eq!(out, Output::default());
            run(ClientCommand::Next, &conn).await.unwrap();
            let get = ClientCommand::Get {
                output: None,
                json: false,
            };
            let out = run(get, &conn).await.unwrap();
            assert_eq!(out.stdout, format!("{}\n", b.display()));

            let out = run(set_cmd(&[&a, &b], Some("DP-1")), &conn).await.unwrap();
            assert_eq!(out.code, 2);
            assert_eq!(out.stderr, "marka-wall: --output takes exactly one image\n");

            let missing = dir.path().join("missing.png");
            let out = run(set_cmd(&[&missing], None), &conn).await.unwrap();
            assert_eq!(out.code, 1);
            assert!(out.stderr.starts_with("cannot read"), "{out:?}");

            let out = run(set_cmd(&[&garbage], None), &conn).await.unwrap();
            assert_eq!(out.code, 1);
            assert!(out.stderr.starts_with("marka-wall: "), "{out:?}");
            assert!(out.stderr.contains("garbage.png"), "{out:?}");

            let info = OutputInfo {
                name: "DP-1".into(),
                description: "Dell".into(),
                logical: (100, 50),
                scale: Scale::Fractional(150),
            };
            s.events.send(Event::Output(info)).await.unwrap();
            while s.proxy.outputs().await.unwrap().is_empty() {
                smol::Timer::after(Duration::from_millis(10)).await;
            }

            let out = run(ClientCommand::List { json: false }, &conn)
                .await
                .unwrap();
            let lines: Vec<&str> = out.stdout.lines().collect();
            let drawn = format!("DP-1  100x50@1.25  fill  {}", b.display());
            let (la, lb) = (format!("  {}", a.display()), format!("* {}", b.display()));
            assert_eq!(lines, [drawn.as_str(), "", la.as_str(), lb.as_str()]);

            let out = run(ClientCommand::List { json: true }, &conn)
                .await
                .unwrap();
            let v: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
            assert_eq!(v["index"], 1);
            assert_eq!(v["playlist"].as_array().unwrap().len(), 2);
            assert_eq!(v["outputs"][0]["name"], "DP-1");
            assert_eq!(v["outputs"][0]["mode"], "fill");

            s.proxy.set_playlist(&[], "").await.unwrap();
            let json_get = ClientCommand::Get {
                output: None,
                json: true,
            };
            let out = run(json_get, &conn).await.unwrap();
            let v: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
            assert!(v["path"].is_null() && v["mode"].is_null());
            let plain = ClientCommand::Get {
                output: None,
                json: false,
            };
            assert_eq!(run(plain, &conn).await.unwrap().stdout, "");
        }));
    }

    #[test]
    fn client_reports_daemon_down_on_empty_bus() {
        let Some(bus) = TestBus::start() else {
            eprintln!("skipping client_reports_daemon_down_on_empty_bus: no dbus-daemon");
            return;
        };
        smol::block_on(within(async {
            let conn = bus.connect().await.unwrap();
            let out = finish(run(ClientCommand::Next, &conn).await);
            assert_eq!(out.code, 1);
            assert_eq!(out.stderr.trim_end(), daemon_down_message());
        }));
    }
}
