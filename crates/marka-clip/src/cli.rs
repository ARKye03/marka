//! Client side of `marka-clip`: subcommands that talk to the daemon over D-Bus.

use std::io::Write;
use std::process::ExitCode;

use clap::{Args, Subcommand, ValueEnum};
use serde::Serialize;
use zbus::Connection;

use crate::dbus::{ClipboardProxy, Entry};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum KindArg {
    Text,
    Image,
    Rich,
    Files,
}

impl KindArg {
    fn as_str(self) -> &'static str {
        match self {
            KindArg::Text => "text",
            KindArg::Image => "image",
            KindArg::Rich => "rich",
            KindArg::Files => "files",
        }
    }
}

#[derive(Args, Debug, PartialEq, Eq)]
pub struct ListArgs {
    /// Only entries matching this text
    #[arg(long)]
    pub search: Option<String>,
    /// Only entries of this kind
    #[arg(long, value_enum)]
    pub kind: Option<KindArg>,
    /// Maximum number of entries
    #[arg(long, default_value_t = 50)]
    pub limit: u32,
    /// Print JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum ClientCommand {
    /// List history entries, newest first
    List(ListArgs),
    /// Put an entry back on the clipboard
    Copy { id: i64 },
    /// Keep an entry through eviction and `clear --keep-pinned`
    Pin { id: i64 },
    /// Undo `pin`
    Unpin { id: i64 },
    /// Delete an entry
    Delete { id: i64 },
    /// Delete all entries
    Clear {
        /// Keep pinned entries
        #[arg(long)]
        keep_pinned: bool,
    },
    /// Stop recording new entries
    Pause,
    /// Resume recording
    Resume,
    /// Show daemon state
    Status {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Row {
    pub id: i64,
    pub created_at: i64,
    pub pinned: bool,
    pub kind: String,
    pub preview: String,
    pub size: u64,
}

impl From<Entry> for Row {
    fn from((id, created_at, pinned, kind, preview, size): Entry) -> Row {
        Row {
            id,
            created_at,
            pinned,
            kind,
            preview,
            size,
        }
    }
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
    "marka-clip daemon is not running; start it with: systemctl --user start marka-clip"
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

fn human_age(created_at: i64, now_ms: i64) -> String {
    let secs = now_ms.saturating_sub(created_at).max(0) / 1000;
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}

/// Previews come from clipboard content; control characters (ESC, newline, ...) must not reach
/// the terminal.
fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { '·' } else { c })
        .collect()
}

pub fn format_list(rows: &[Row], now_ms: i64, json: bool) -> String {
    if json {
        let mut out = serde_json::to_string(rows).unwrap_or_else(|_| "[]".into());
        out.push('\n');
        return out;
    }
    let cells: Vec<[String; 5]> = rows
        .iter()
        .map(|r| {
            [
                r.id.to_string(),
                if r.pinned { "*" } else { " " }.to_owned(),
                sanitize(&r.kind),
                human_size(r.size),
                human_age(r.created_at, now_ms),
            ]
        })
        .collect();
    let widths: [usize; 5] = std::array::from_fn(|i| {
        cells
            .iter()
            .map(|c| c[i].chars().count())
            .max()
            .unwrap_or(0)
    });
    let mut out = String::new();
    for (cell, row) in cells.iter().zip(rows) {
        let line = format!(
            "{:>w0$}  {}  {:<w2$}  {:>w3$}  {:>w4$}  {}",
            cell[0],
            cell[1],
            cell[2],
            cell[3],
            cell[4],
            sanitize(&row.preview),
            w0 = widths[0],
            w2 = widths[2],
            w3 = widths[3],
            w4 = widths[4],
        );
        out.push_str(&line);
        out.push('\n');
    }
    out
}

fn ok(stdout: impl Into<String>) -> Output {
    Output {
        stdout: stdout.into(),
        ..Output::default()
    }
}

fn missing(id: i64) -> Output {
    Output {
        stderr: format!("no entry with id {id}\n"),
        code: 1,
        ..Output::default()
    }
}

fn is_invalid_args(e: &zbus::Error) -> bool {
    match e {
        zbus::Error::MethodError(name, ..) => {
            name.as_str() == "org.freedesktop.DBus.Error.InvalidArgs"
        }
        zbus::Error::FDO(f) => matches!(**f, zbus::fdo::Error::InvalidArgs(_)),
        _ => false,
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

pub async fn run(cmd: ClientCommand, conn: &Connection, now_ms: i64) -> zbus::Result<Output> {
    let proxy = ClipboardProxy::new(conn).await?;
    Ok(match cmd {
        ClientCommand::List(a) => {
            let kind = a.kind.map_or("", KindArg::as_str);
            let query = a.search.as_deref().unwrap_or("");
            let rows: Vec<Row> = proxy
                .list(query, kind, a.limit)
                .await?
                .into_iter()
                .map(Row::from)
                .collect();
            ok(format_list(&rows, now_ms, a.json))
        }
        ClientCommand::Copy { id } => match proxy.copy(id).await {
            Ok(()) => ok(""),
            Err(e) if is_invalid_args(&e) => missing(id),
            Err(e) => return Err(e),
        },
        ClientCommand::Pin { id } => pin(&proxy, id, true).await?,
        ClientCommand::Unpin { id } => pin(&proxy, id, false).await?,
        ClientCommand::Delete { id } => match proxy.delete(id).await? {
            true => ok(""),
            false => missing(id),
        },
        ClientCommand::Clear { keep_pinned } => {
            let removed = proxy.clear(keep_pinned).await?;
            ok(format!("removed {removed}\n"))
        }
        ClientCommand::Pause => {
            proxy.set_recording(false).await?;
            ok("")
        }
        ClientCommand::Resume => {
            proxy.set_recording(true).await?;
            ok("")
        }
        ClientCommand::Status { json } => {
            let recording = proxy.recording().await?;
            let available = proxy.available().await?;
            let count = proxy.count().await?;
            if json {
                let v = serde_json::json!({
                    "recording": recording,
                    "available": available,
                    "count": count,
                });
                ok(format!("{v}\n"))
            } else {
                ok(format!(
                    "recording: {recording}\navailable: {available}\ncount: {count}\n"
                ))
            }
        }
    })
}

async fn pin(proxy: &ClipboardProxy<'_>, id: i64, pinned: bool) -> zbus::Result<Output> {
    Ok(match proxy.pin(id, pinned).await? {
        true => ok(""),
        false => missing(id),
    })
}

fn failure(message: &str) -> Output {
    Output {
        stderr: format!("{message}\n"),
        code: 1,
        ..Output::default()
    }
}

fn daemon_down() -> Output {
    failure(daemon_down_message())
}

/// Maps a client error to its message and exit status 1.
pub fn finish(result: zbus::Result<Output>) -> Output {
    match result {
        Ok(out) => out,
        Err(e) if is_daemon_down(&e) => daemon_down(),
        Err(e) => failure(&format!("marka-clip: {e}")),
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Connects to the session bus, runs `cmd`, prints the result and returns the exit status.
pub fn execute(cmd: ClientCommand) -> ExitCode {
    let out = smol::block_on(async {
        match Connection::session().await {
            Ok(conn) => finish(run(cmd, &conn, now_ms()).await),
            Err(_) => daemon_down(),
        }
    });
    let _ = std::io::stdout().write_all(out.stdout.as_bytes());
    let _ = std::io::stderr().write_all(out.stderr.as_bytes());
    ExitCode::from(out.code)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use clap::Parser;

    use super::*;
    use crate::testbus::TestBus;
    use crate::wayland::{Event, Selection};
    use crate::{Item, Snapshot};

    #[derive(Parser, Debug)]
    struct Harness {
        #[command(subcommand)]
        command: ClientCommand,
    }

    fn parse(args: &[&str]) -> Result<ClientCommand, clap::Error> {
        let argv = ["marka-clip"].iter().chain(args);
        Harness::try_parse_from(argv).map(|h| h.command)
    }

    fn row(id: i64, pinned: bool, kind: &str, preview: &str, size: u64, created_at: i64) -> Row {
        Row {
            id,
            created_at,
            pinned,
            kind: kind.into(),
            preview: preview.into(),
            size,
        }
    }

    #[test]
    fn parse_list_flags() {
        let ClientCommand::List(a) = parse(&["list"]).unwrap() else {
            panic!("not list");
        };
        assert_eq!(
            a,
            ListArgs {
                search: None,
                kind: None,
                limit: 50,
                json: false
            }
        );
        let ClientCommand::List(a) = parse(&[
            "list", "--search", "foo bar", "--kind", "image", "--limit", "7", "--json",
        ])
        .unwrap() else {
            panic!("not list");
        };
        assert_eq!(a.search.as_deref(), Some("foo bar"));
        assert_eq!(a.kind, Some(KindArg::Image));
        assert_eq!((a.limit, a.json), (7, true));
        assert!(parse(&["list", "--kind", "bogus"]).is_err());
        assert!(parse(&["list", "--limit", "x"]).is_err());
    }

    #[test]
    fn kind_arg_maps_to_dbus_strings() {
        let all = [
            (KindArg::Text, "text"),
            (KindArg::Image, "image"),
            (KindArg::Rich, "rich"),
            (KindArg::Files, "files"),
        ];
        for (k, s) in all {
            assert_eq!(k.as_str(), s);
            assert!(crate::Kind::parse(s).is_some());
        }
    }

    #[test]
    fn parse_clear_keep_pinned() {
        assert_eq!(
            parse(&["clear"]).unwrap(),
            ClientCommand::Clear { keep_pinned: false }
        );
        assert_eq!(
            parse(&["clear", "--keep-pinned"]).unwrap(),
            ClientCommand::Clear { keep_pinned: true }
        );
    }

    #[test]
    fn parse_id_commands_and_status() {
        assert_eq!(
            parse(&["copy", "3"]).unwrap(),
            ClientCommand::Copy { id: 3 }
        );
        assert_eq!(parse(&["pin", "4"]).unwrap(), ClientCommand::Pin { id: 4 });
        assert_eq!(
            parse(&["unpin", "5"]).unwrap(),
            ClientCommand::Unpin { id: 5 }
        );
        assert_eq!(
            parse(&["delete", "6"]).unwrap(),
            ClientCommand::Delete { id: 6 }
        );
        assert_eq!(parse(&["pause"]).unwrap(), ClientCommand::Pause);
        assert_eq!(parse(&["resume"]).unwrap(), ClientCommand::Resume);
        assert_eq!(
            parse(&["status", "--json"]).unwrap(),
            ClientCommand::Status { json: true }
        );
        assert!(parse(&["pin"]).is_err());
        assert!(parse(&["pin", "x"]).is_err());
    }

    #[test]
    fn format_list_table_marks_pinned() {
        let rows = [
            row(12, true, "text", "hello world", 11, 100_000),
            row(7, false, "image", "png 4x4", 2048, 0),
        ];
        let out = format_list(&rows, 100_000 + 5_000, false);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("12"));
        assert!(lines[0].contains('*'));
        assert!(lines[0].contains("text"));
        assert!(lines[0].contains("11 B"));
        assert!(lines[0].contains("5s"));
        assert!(lines[0].ends_with("hello world"));
        assert!(!lines[1].contains('*'));
        assert!(lines[1].contains("2.0 KiB"));
        assert!(lines[1].contains("1m"));
        assert!(lines[1].ends_with("png 4x4"));
    }

    #[test]
    fn format_list_strips_control_chars() {
        let rows = [row(1, false, "text", "a\x1b[31mred\x07\nb\tc\u{9b}d", 5, 0)];
        let out = format_list(&rows, 0, false);
        assert!(!out.contains('\x1b'));
        assert!(!out.contains('\x07'));
        assert!(!out.contains('\u{9b}'));
        assert!(!out.contains('\t'));
        assert_eq!(out.lines().count(), 1);
        assert!(out.contains("a·[31mred··b·c·d"));
    }

    #[test]
    fn format_list_json_is_valid_array() {
        let rows = [
            row(1, true, "text", "q\"uote\x1b\n", 9, 42),
            row(2, false, "files", "x", 1, 43),
        ];
        let out = format_list(&rows, 1_000, true);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let arr = v.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["id"], 1);
        assert_eq!(arr[0]["pinned"], true);
        assert_eq!(arr[0]["preview"], "q\"uote\x1b\n");
        assert_eq!(arr[1]["kind"], "files");
        assert_eq!(arr[1]["size"], 1);
        assert_eq!(arr[1]["created_at"], 43);
        assert_eq!(format_list(&[], 0, true).trim(), "[]");
    }

    #[test]
    fn format_list_empty_table_is_empty() {
        assert_eq!(format_list(&[], 0, false), "");
    }

    #[test]
    fn daemon_down_message_names_unit() {
        assert!(daemon_down_message().contains("systemctl --user start marka-clip"));
    }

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

    fn list_args(search: Option<&str>, kind: Option<KindArg>, json: bool) -> ClientCommand {
        ClientCommand::List(ListArgs {
            search: search.map(Into::into),
            kind,
            limit: 50,
            json,
        })
    }

    #[test]
    fn cli_pin_and_list_through_bus() {
        let Some(bus) = TestBus::start() else {
            eprintln!("skipping cli_pin_and_list_through_bus: no dbus-daemon");
            return;
        };
        smol::block_on(within(async {
            let s = bus.serve_core().await;
            let conn = bus.connect().await.unwrap();
            let now = 60_000;

            for t in ["alpha", "beta"] {
                s.events.send(text(t)).await.unwrap();
            }
            while s.proxy.count().await.unwrap() < 2 {
                smol::Timer::after(Duration::from_millis(10)).await;
            }

            let out = run(list_args(None, None, true), &conn, now).await.unwrap();
            assert_eq!(out.code, 0);
            let rows: Vec<serde_json::Value> = serde_json::from_str(&out.stdout).unwrap();
            assert_eq!(rows.len(), 2);
            let alpha = rows.iter().find(|r| r["preview"] == "alpha").unwrap();
            let id = alpha["id"].as_i64().unwrap();
            assert_eq!(alpha["pinned"], false);

            let out = run(ClientCommand::Pin { id }, &conn, now).await.unwrap();
            assert_eq!(out.code, 0, "{out:?}");
            let out = run(list_args(None, None, false), &conn, now).await.unwrap();
            let pinned: Vec<&str> = out.stdout.lines().filter(|l| l.contains('*')).collect();
            assert_eq!(pinned.len(), 1);
            assert!(pinned[0].ends_with("alpha"));

            let out = run(
                list_args(Some("beta"), Some(KindArg::Text), false),
                &conn,
                now,
            )
            .await
            .unwrap();
            assert_eq!(out.stdout.lines().count(), 1);
            let out = run(list_args(None, Some(KindArg::Image), false), &conn, now)
                .await
                .unwrap();
            assert_eq!(out.stdout, "");

            let out = run(ClientCommand::Unpin { id }, &conn, now).await.unwrap();
            assert_eq!(out.code, 0);
            assert!(!s.proxy.list("", "", 10).await.unwrap().iter().any(|e| e.2));

            for cmd in [
                ClientCommand::Pin { id: 9999 },
                ClientCommand::Unpin { id: 9999 },
                ClientCommand::Delete { id: 9999 },
                ClientCommand::Copy { id: 9999 },
            ] {
                let out = run(cmd, &conn, now).await.unwrap();
                assert_eq!(out.code, 1);
                assert!(out.stderr.contains("9999"), "{out:?}");
            }

            let out = run(ClientCommand::Status { json: true }, &conn, now)
                .await
                .unwrap();
            let v: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
            assert_eq!(v["recording"], true);
            assert_eq!(v["available"], false);
            assert_eq!(v["count"], 2);
            let out = run(ClientCommand::Status { json: false }, &conn, now)
                .await
                .unwrap();
            assert!(out.stdout.contains("recording") && out.stdout.contains("count"));

            let out = run(ClientCommand::Pause, &conn, now).await.unwrap();
            assert_eq!(out.code, 0);
            assert!(!s.proxy.recording().await.unwrap());
            run(ClientCommand::Resume, &conn, now).await.unwrap();
            assert!(s.proxy.recording().await.unwrap());

            let out = run(ClientCommand::Delete { id }, &conn, now).await.unwrap();
            assert_eq!(out.code, 0);
            assert_eq!(s.proxy.count().await.unwrap(), 1);
            let out = run(ClientCommand::Clear { keep_pinned: false }, &conn, now)
                .await
                .unwrap();
            assert_eq!(out.code, 0);
            assert!(out.stdout.contains('1'));
            assert_eq!(s.proxy.count().await.unwrap(), 0);
        }));
    }

    #[test]
    fn cli_reports_daemon_down_on_empty_bus() {
        let Some(bus) = TestBus::start() else {
            eprintln!("skipping cli_reports_daemon_down_on_empty_bus: no dbus-daemon");
            return;
        };
        smol::block_on(within(async {
            let conn = bus.connect().await.unwrap();
            let out = finish(run(list_args(None, None, false), &conn, 0).await);
            assert_eq!(out.code, 1);
            assert_eq!(out.stderr.trim_end(), daemon_down_message());
            assert_eq!(out.stdout, "");
        }));
    }

    #[test]
    fn finish_maps_other_errors_to_exit_1() {
        let out = finish(Err(zbus::Error::Failure("boom".into())));
        assert_eq!(out.code, 1);
        assert!(out.stderr.contains("boom"));
        assert_ne!(out.stderr.trim_end(), daemon_down_message());
    }
}
