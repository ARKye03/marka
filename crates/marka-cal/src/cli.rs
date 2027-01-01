//! Client side of `marka-cal`: subcommands that talk to the daemon over D-Bus.

use crate::dbus::{Account, CalendarClientProxy, Event};
use crate::model::day_start;
use crate::provider::Secret;
use chrono::{DateTime, Days, Local, TimeZone, Utc};
use clap::{Args, Subcommand};
use rustix::termios::{LocalModes, OptionalActions, isatty, tcgetattr, tcsetattr};
use serde::{Deserialize, Serialize};
use smol::future::or;
use smol::stream::StreamExt;
use std::fmt::Write as _;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use zbus::Connection;
use zeroize::Zeroizing;

/// The only kind of account so far.
const PROVIDER: &str = "google";

#[derive(Args, Debug, PartialEq, Eq)]
pub struct ListArgs {
    /// How many days to list, today included
    #[arg(long, default_value_t = 7, value_parser = clap::value_parser!(u16).range(1..))]
    pub days: u16,
    /// Print JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum ClientCommand {
    /// Sign in to a Google account
    Login {
        /// The OAuth client, as the JSON file that Google Cloud offers for download.
        /// Without it, a client that isn't saved yet is asked for.
        #[arg(long, value_name = "PATH")]
        client_file: Option<PathBuf>,
    },
    /// Remove an account and its events
    Logout { account: String },
    /// List accounts and how they are doing
    Accounts,
    /// List upcoming events
    List(ListArgs),
    /// Fetch events now
    Sync,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub code: u8,
}

/// What a command needs from the terminal and the desktop.
pub struct Terminal<'a> {
    pub now: DateTime<Utc>,
    /// Shows a line at once.
    pub say: &'a mut dyn FnMut(&str),
    /// Reads a line from standard input after a prompt. The flag hides what is typed.
    pub ask: &'a mut dyn FnMut(&str, bool) -> io::Result<Zeroizing<String>>,
    pub open: &'a mut dyn FnMut(&str),
}

const DOWN_NAMES: [&str; 2] = [
    "org.freedesktop.DBus.Error.ServiceUnknown",
    "org.freedesktop.DBus.Error.NameHasNoOwner",
];

pub fn daemon_down_message() -> &'static str {
    "marka-cal daemon is not running; start it with: systemctl --user start marka-cal"
}

/// Event texts come from strangers; control characters (ESC, newline, ...) must not reach the
/// terminal.
fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { '·' } else { c })
        .collect()
}

#[derive(Serialize)]
struct Row<'a> {
    account: &'a str,
    calendar: &'a str,
    id: &'a str,
    start: i64,
    end: i64,
    all_day: bool,
    title: &'a str,
    location: &'a str,
    join_url: Option<&'a str>,
    page_url: Option<&'a str>,
}

fn link(text: &str) -> Option<&str> {
    Some(text).filter(|t| !t.is_empty())
}

fn json(events: &[Event]) -> String {
    let rows: Vec<Row> = events
        .iter()
        .map(
            |(account, calendar, id, start, end, all_day, title, location, join, page)| Row {
                account,
                calendar,
                id,
                start: *start,
                end: *end,
                all_day: *all_day,
                title,
                location,
                join_url: link(join),
                page_url: link(page),
            },
        )
        .collect();
    let text = serde_json::to_string(&rows).unwrap_or_else(|_| "[]".into());
    let mut out = String::with_capacity(text.len() + 1);
    for c in text.chars() {
        // JSON allows these as they are, but a terminal may act on them.
        if c.is_control() {
            let _ = write!(out, "\\u{:04x}", u32::from(c));
        } else {
            out.push(c);
        }
    }
    out.push('\n');
    out
}

pub fn format_list<Z: TimeZone>(events: &[Event], tz: &Z) -> String {
    let local = |ms: i64| {
        let time = DateTime::from_timestamp_millis(ms).unwrap_or_default();
        time.with_timezone(tz).naive_local()
    };
    let mut events: Vec<&Event> = events.iter().collect();
    // All-day events come first from the daemon, which suits one day but not several.
    events.sort_by_key(|e| e.3);
    let mut out = String::new();
    for (_, _, _, start, end, all_day, title, location, join, page) in events {
        let (start, end) = (local(*start), local(*end));
        let hours = match all_day {
            true => "all day".into(),
            false => format!("{}-{}", start.format("%H:%M"), end.format("%H:%M")),
        };
        let title = match title.as_str() {
            "" => "(no title)",
            title => title,
        };
        let _ = write!(out, "{}  {hours:<11}  ", start.format("%a %Y-%m-%d"));
        out.push_str(&sanitize(title));
        if !location.is_empty() {
            let _ = write!(out, "  ({})", sanitize(location));
        }
        if let Some(link) = link(join).or(link(page)) {
            let _ = write!(out, "  {}", sanitize(link));
        }
        out.push('\n');
    }
    out
}

fn format_accounts(accounts: &[Account]) -> String {
    let mut out = String::new();
    for (id, provider, state, message) in accounts {
        let line = format!("{id}  {provider}  {state}  {message}");
        out.push_str(&sanitize(line.trim_end()));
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

struct OAuthClient {
    id: String,
    secret: Secret,
}

/// Reads the file Google offers for a client of type "Desktop app".
fn read_client(path: &Path) -> Result<OAuthClient, String> {
    #[derive(Deserialize)]
    struct File {
        installed: Installed,
    }
    #[derive(Deserialize)]
    struct Installed {
        client_id: String,
        client_secret: Secret,
    }
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let bytes = Zeroizing::new(bytes);
    // The parser's own error can quote the secret.
    let file: File = serde_json::from_slice(&bytes).map_err(|_| {
        format!(
            "{} isn't the file of an OAuth client of type \"Desktop app\"",
            path.display()
        )
    })?;
    Ok(OAuthClient {
        id: file.installed.client_id,
        secret: file.installed.client_secret,
    })
}

fn ask_client(terminal: &mut Terminal) -> io::Result<OAuthClient> {
    let id = (terminal.ask)("Client ID: ", false)?;
    let secret = (terminal.ask)("Client secret: ", true)?;
    Ok(OAuthClient {
        id: id.trim().to_owned(),
        secret: Secret::new(secret.trim().to_owned()),
    })
}

async fn login(
    proxy: &CalendarClientProxy<'_>,
    client_file: Option<&Path>,
    terminal: &mut Terminal<'_>,
) -> zbus::Result<Output> {
    let client = match client_file {
        Some(path) => match read_client(path) {
            Ok(client) => Some(client),
            Err(e) => return Ok(failure(&e)),
        },
        None if proxy.has_client(PROVIDER).await? => None,
        None => match ask_client(terminal) {
            Ok(client) => Some(client),
            Err(e) => return Ok(failure(&format!("cannot read the OAuth client: {e}"))),
        },
    };
    if let Some(OAuthClient { id, secret }) = client {
        proxy.set_client(PROVIDER, &id, secret.reveal()).await?;
    }
    let mut finished = proxy.receive_login_finished().await?;
    let mut owners = proxy.inner().receive_owner_changed().await?;
    let url = proxy.login(PROVIDER).await?;
    (terminal.say)(&format!(
        "Sign in with your browser. If it doesn't open, go to:\n{}",
        sanitize(&url)
    ));
    (terminal.open)(&url);
    let answered = async {
        let signal = finished.next().await;
        let signal = signal.ok_or_else(|| zbus::Error::Failure("the bus is gone".into()))?;
        let args = signal.args()?;
        let message = sanitize(&args.message);
        Ok(match args.ok {
            true => ok(format!("signed in to {message}\n")),
            false => failure(&message),
        })
    };
    let stopped = async {
        while let Some(Some(_)) = owners.next().await {}
        Ok(daemon_down())
    };
    or(answered, stopped).await
}

pub async fn run(
    command: ClientCommand,
    conn: &Connection,
    terminal: &mut Terminal<'_>,
) -> zbus::Result<Output> {
    let proxy = CalendarClientProxy::new(conn).await?;
    Ok(match command {
        ClientCommand::Login { client_file } => {
            login(&proxy, client_file.as_deref(), terminal).await?
        }
        ClientCommand::Logout { account } => {
            proxy.remove_account(&account).await?;
            ok("")
        }
        ClientCommand::Accounts => ok(format_accounts(&proxy.accounts().await?)),
        ClientCommand::List(ListArgs {
            days,
            json: as_json,
        }) => {
            let today = terminal.now.with_timezone(&Local).date_naive();
            let end = today.checked_add_days(Days::new(days.into()));
            let end = day_start(end.unwrap_or(today), &Local);
            let (from, to) = (terminal.now.timestamp_millis(), end.timestamp_millis());
            let events = proxy.events(from, to).await?;
            ok(match as_json {
                true => json(&events),
                false => format_list(&events, &Local),
            })
        }
        ClientCommand::Sync => {
            proxy.sync().await?;
            ok("")
        }
    })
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
        // The daemon's own words.
        Err(zbus::Error::MethodError(_, Some(why), _)) => failure(&sanitize(&why)),
        Err(e) => failure(&format!("marka-cal: {}", sanitize(&e.to_string()))),
    }
}

/// Turns the terminal's echo off until dropped.
struct Hidden(rustix::termios::Termios);

impl Hidden {
    fn new() -> Option<Self> {
        let stdin = rustix::stdio::stdin();
        if !isatty(stdin) {
            return None;
        }
        let before = tcgetattr(stdin).ok()?;
        let mut hidden = before.clone();
        hidden.local_modes.remove(LocalModes::ECHO);
        hidden.local_modes.insert(LocalModes::ECHONL);
        tcsetattr(stdin, OptionalActions::Flush, &hidden).ok()?;
        Some(Self(before))
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        let _ = tcsetattr(rustix::stdio::stdin(), OptionalActions::Now, &self.0);
    }
}

fn ask(prompt: &str, hide: bool) -> io::Result<Zeroizing<String>> {
    let _hidden = if hide { Hidden::new() } else { None };
    // Not on stdout, which may be redirected.
    eprint!("{prompt}");
    let mut line = Zeroizing::new(String::new());
    match io::stdin().lock().read_line(&mut line)? {
        0 => Err(io::ErrorKind::UnexpectedEof.into()),
        _ => Ok(line),
    }
}

fn open(url: &str) {
    let spawned = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Err(e) = spawned {
        eprintln!("cannot run xdg-open: {e}");
    }
}

/// Connects to the session bus, runs `command`, prints the result and returns the exit status.
pub fn execute(command: ClientCommand) -> ExitCode {
    let mut terminal = Terminal {
        now: Utc::now(),
        say: &mut |line| eprintln!("{line}"),
        ask: &mut ask,
        open: &mut open,
    };
    let out = smol::block_on(async {
        match Connection::session().await {
            Ok(conn) => finish(run(command, &conn, &mut terminal).await),
            Err(_) => daemon_down(),
        }
    });
    let _ = io::stdout().write_all(out.stdout.as_bytes());
    let _ = io::stderr().write_all(out.stderr.as_bytes());
    ExitCode::from(out.code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dbus::tests::{builder, start};
    use crate::fake::{ANA, BEN, World, event, now, settle, within};
    use crate::secrets::{Secrets, SecretsError};
    use crate::testbus::TestBus;
    use chrono::{FixedOffset, TimeDelta};
    use clap::Parser;
    use smol::block_on;

    #[derive(Parser, Debug)]
    struct Harness {
        #[command(subcommand)]
        command: ClientCommand,
    }

    fn parse(args: &[&str]) -> Result<ClientCommand, clap::Error> {
        let argv = ["marka-cal"].iter().chain(args);
        Harness::try_parse_from(argv).map(|h| h.command)
    }

    fn row(title: &str, start: &str, hours: i64, all_day: bool) -> Event {
        let start = start.parse::<DateTime<Utc>>().unwrap();
        (
            ANA.into(),
            "work".into(),
            "id-1".into(),
            start.timestamp_millis(),
            (start + TimeDelta::hours(hours)).timestamp_millis(),
            all_day,
            title.into(),
            String::new(),
            String::new(),
            String::new(),
        )
    }

    /// What a command did outside its output.
    #[derive(Default)]
    struct Seen {
        said: Vec<String>,
        asked: Vec<(String, bool)>,
        opened: Vec<String>,
    }

    async fn command(conn: &Connection, args: &[&str], answers: &[&str]) -> (Output, Seen) {
        let (mut said, mut asked, mut opened) = (vec![], vec![], vec![]);
        let mut answers = answers.iter();
        let mut terminal = Terminal {
            now: now(),
            say: &mut |line| said.push(line.to_owned()),
            ask: &mut |prompt, hide| {
                asked.push((prompt.to_owned(), hide));
                let answer = answers.next().ok_or(io::ErrorKind::UnexpectedEof)?;
                Ok(Zeroizing::new(format!("{answer}\n")))
            },
            open: &mut |url| opened.push(url.to_owned()),
        };
        let result = run(parse(args).unwrap(), conn, &mut terminal).await;
        let seen = Seen {
            said,
            asked,
            opened,
        };
        (finish(result), seen)
    }

    #[test]
    fn arguments() {
        let list = |days, json| ClientCommand::List(ListArgs { days, json });
        assert_eq!(parse(&["list"]).unwrap(), list(7, false));
        assert_eq!(
            parse(&["list", "--days", "2", "--json"]).unwrap(),
            list(2, true)
        );
        assert!(parse(&["list", "--days", "0"]).is_err());
        assert!(parse(&["logout"]).is_err());
        assert!(parse(&["login", "--client-secret", "s3cret"]).is_err());
        assert!(parse(&["login", "s3cret"]).is_err());
    }

    #[test]
    fn list_is_sorted_and_in_local_time() {
        let tz = FixedOffset::west_opt(3 * 3600).unwrap();
        let mut call = row("Call", "2026-01-06T02:30:00Z", 1, false);
        call.7 = "Room 1".into();
        call.8 = "https://meet.example.com/1".into();
        call.9 = "https://calendar.example.com/1".into();
        let mut untitled = row("", "2026-01-07T12:00:00Z", 1, false);
        untitled.9 = "https://calendar.example.com/2".into();
        let trip = row("Trip", "2026-01-06T03:00:00Z", 48, true);
        assert_eq!(
            format_list(&[trip, call, untitled], &tz),
            "Mon 2026-01-05  23:30-00:30  Call  (Room 1)  https://meet.example.com/1\n\
             Tue 2026-01-06  all day      Trip\n\
             Wed 2026-01-07  09:00-10:00  (no title)  https://calendar.example.com/2\n"
        );
    }

    #[test]
    fn control_characters_never_reach_the_terminal() {
        let nasty = "a\x1b[31mred\x07\nb\tc\u{9b}d\x7f";
        let mut event = row(nasty, "2026-01-06T12:00:00Z", 1, false);
        (event.7, event.8) = (nasty.into(), nasty.into());
        let events = [event];
        let account = (nasty.into(), nasty.into(), "ok".into(), nasty.into());
        for text in [
            format_list(&events, &Utc),
            json(&events),
            format_accounts(&[account]),
        ] {
            assert_eq!(text.lines().count(), 1, "{text:?}");
            assert!(!text.trim_end().contains(char::is_control), "{text:?}");
        }
        let back: serde_json::Value = serde_json::from_str(&json(&events)).unwrap();
        assert_eq!(back[0]["title"], nasty, "JSON keeps the text");
        assert_eq!(back[0]["page_url"], serde_json::Value::Null);
    }

    #[test]
    fn a_stopped_daemon_gives_the_start_command() {
        let Some(bus) = TestBus::start() else { return };
        block_on(within(async {
            let conn = builder(&bus).build().await.unwrap();
            for args in [
                &["accounts"][..],
                &["list"],
                &["sync"],
                &["login"],
                &["logout", ANA],
            ] {
                let (out, seen) = command(&conn, args, &[]).await;
                assert_eq!(out.stderr.trim_end(), daemon_down_message());
                assert_eq!((out.code, seen.opened.len()), (1, 0));
            }
        }));
        assert!(daemon_down_message().contains("systemctl --user start marka-cal"));
    }

    #[test]
    fn lists_events_and_accounts_through_the_bus() {
        let Some(bus) = TestBus::start() else { return };
        block_on(within(async {
            let w = World::new(&[ANA]);
            let mut later = event("later");
            later.when = crate::model::When::Timed {
                start: now() + TimeDelta::days(3),
                end: now() + TimeDelta::days(3),
            };
            w.server.fill(ANA, Ok(vec![event("soon"), later]));
            let (_run, conn) = start(&bus, &w).await;
            settle().await;

            let (out, _) = command(&conn, &["accounts"], &[]).await;
            assert_eq!(out.stdout, format!("{ANA}  google  ok\n"));
            let (out, _) = command(&conn, &["list"], &[]).await;
            assert_eq!(out.stdout.lines().count(), 2, "{out:?}");
            let (out, _) = command(&conn, &["list", "--days", "1", "--json"], &[]).await;
            let rows: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
            assert_eq!(rows.as_array().unwrap().len(), 1);
            assert_eq!(rows[0]["title"], "soon");

            let (out, _) = command(&conn, &["logout", BEN], &[]).await;
            let unknown = "There is no such account\n";
            assert_eq!((out.code, out.stderr.as_str()), (1, unknown));
            let (out, _) = command(&conn, &["logout", ANA], &[]).await;
            assert_eq!(out, Output::default());
            assert_eq!(w.engine.accounts(), []);
        }));
    }

    #[test]
    fn login_asks_for_a_client_only_if_there_is_none() {
        let Some(bus) = TestBus::start() else { return };
        block_on(within(async {
            let w = World::new(&[]);
            w.secrets.inner.forget_client("google");
            w.server.list("r-1", Ok((ANA.into(), vec![])));
            let (_run, conn) = start(&bus, &w).await;
            let answer = async |n, answer| {
                crate::fake::until(|| w.server.sign_ins() > n).await;
                w.server.answer(n, answer);
            };

            let login = command(&conn, &["login"], &["id-7", "s3cret"]);
            let ((out, seen), ()) = smol::future::zip(login, answer(0, Ok("r-1"))).await;
            assert_eq!(out.stdout, format!("signed in to {ANA}\n"));
            let asked = [
                ("Client ID: ".into(), false),
                ("Client secret: ".into(), true),
            ];
            assert_eq!(seen.asked, asked);
            assert_eq!(seen.opened, ["https://accounts.example.com/1"]);
            assert!(seen.said[0].contains("https://accounts.example.com/1"));
            let saved = w.secrets.inner.client("google").await.unwrap().unwrap();
            assert_eq!(saved.id, "id-7");
            assert_eq!(saved.secret.unwrap().reveal(), "s3cret");

            let login = command(&conn, &["login"], &[]);
            let refused = answer(1, Err(crate::provider::LoginError::Refused));
            let ((out, seen), ()) = smol::future::zip(login, refused).await;
            assert_eq!(out.code, 1);
            assert_eq!(out.stderr, "Access to the calendar was refused\n");
            assert_eq!(seen.asked, []);

            w.secrets.fail(SecretsError::Unavailable);
            let (out, seen) = command(&conn, &["login"], &[]).await;
            assert!(out.stderr.starts_with("No keyring is available"), "{out:?}");
            assert_eq!(seen.opened, [""; 0]);
        }));
    }

    #[test]
    fn login_reads_the_file_from_google() {
        let Some(bus) = TestBus::start() else { return };
        block_on(within(async {
            let w = World::new(&[]);
            w.server.list("r-1", Ok((ANA.into(), vec![])));
            let (_run, conn) = start(&bus, &w).await;
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("client.json");
            let args = ["login", "--client-file", path.to_str().unwrap()];

            for bad in [
                r#"{"web":{"client_id":"id-8","client_secret":"s3cret"}}"#,
                r#"{"installed":{"client_id":"id-8","client_secret":["s3cret"]}}"#,
            ] {
                std::fs::write(&path, bad).unwrap();
                let (out, seen) = command(&conn, &args, &[]).await;
                assert!(out.stderr.contains("Desktop app"), "{out:?}");
                assert!(!out.stderr.contains("s3cret"), "{out:?}");
                assert_eq!((out.code, seen.opened.len()), (1, 0));
            }

            std::fs::write(
                &path,
                r#"{"installed":{"client_id":"id-8","project_id":"x","client_secret":"s3cret"}}"#,
            )
            .unwrap();
            let answer = async {
                crate::fake::until(|| w.server.sign_ins() == 1).await;
                w.server.answer(0, Ok("r-1"));
            };
            let login = command(&conn, &args, &[]);
            let ((out, seen), ()) = smol::future::zip(login, answer).await;
            assert_eq!((out.code, seen.asked.len()), (0, 0));
            let saved = w.secrets.inner.client("google").await.unwrap().unwrap();
            assert_eq!(saved.id, "id-8");
            assert_eq!(saved.secret.unwrap().reveal(), "s3cret");
        }));
    }

    #[test]
    fn login_ends_if_the_daemon_stops() {
        let Some(bus) = TestBus::start() else { return };
        block_on(within(async {
            let w = World::new(&[]);
            let (run, _) = start(&bus, &w).await;
            let conn = builder(&bus).build().await.unwrap();
            let stop = async {
                crate::fake::until(|| w.server.sign_ins() == 1).await;
                settle().await;
                run.cancel().await;
            };
            let login = command(&conn, &["login"], &[]);
            let ((out, _), _) = smol::future::zip(login, stop).await;
            assert_eq!(out.stderr.trim_end(), daemon_down_message());
        }));
    }
}
