//! Shows reminders as notifications and opens the links of their Join buttons.

use crate::model::{Event, When};
use crate::remind::Due;
use crate::secrets::Secrets;
use crate::sync::Engine;
use chrono::{DateTime, Datelike, Local, TimeDelta, TimeZone, Utc};
use marka_i18n::{Msg, month, tr, trf, weekday};
use smol::future::or;
use smol::process::{Command, Stdio};
use smol::stream::StreamExt;
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use zbus::Connection;
use zbus::zvariant::Value;

const JOIN: &str = "join";
/// About 24 days. Zero should mean never, but Marka's own server gives it the default 5 seconds.
const STAYS: i32 = i32::MAX;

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
}

/// The links of the notifications on screen.
type Links = Mutex<HashMap<u32, String>>;

/// Shows reminders when they are due, and calls `open` with the link of a pressed button.
/// Returns only if the bus is lost. `language` is called before any text is made.
pub async fn run<S: Secrets>(
    conn: &Connection,
    engine: &Engine<S>,
    language: fn(),
    open: impl Fn(&str),
) -> zbus::Result<()> {
    let proxy = NotificationsProxy::new(conn).await?;
    // In one stream, so that a press is seen before the closing that follows it.
    let mut signals = proxy.inner().receive_all_signals().await?;
    let links = Links::default();
    let buttons = async {
        while let Some(signal) = signals.next().await {
            on_signal(&signal, &links, &open);
        }
    };
    let reminders = async {
        loop {
            show_due(&proxy, engine, &links, language).await;
            engine.until_reminder().await;
        }
    };
    or(buttons, reminders).await;
    Ok(())
}

fn on_signal(signal: &zbus::Message, links: &Links, open: impl Fn(&str)) {
    let header = signal.header();
    let body = signal.body();
    let mut links = links.lock().unwrap_or_else(PoisonError::into_inner);
    match header.member().map(|m| m.as_str()) {
        Some("ActionInvoked") => {
            if let Ok((id, JOIN)) = body.deserialize::<(u32, &str)>()
                && let Some(link) = links.get(&id)
            {
                open(link);
            }
        }
        Some("NotificationClosed") => {
            if let Ok((id, _)) = body.deserialize::<(u32, u32)>() {
                links.remove(&id);
            }
        }
        _ => {}
    }
}

/// Those that fail stay due.
async fn show_due<S: Secrets>(
    proxy: &NotificationsProxy<'_>,
    engine: &Engine<S>,
    links: &Links,
    language: fn(),
) {
    let mut failed = 0;
    // Asked again each time: the server can take long, and the event be over by then.
    while let Some(due) = engine.due_reminders().into_iter().nth(failed) {
        language();
        match post(proxy, &due, engine.now(), links).await {
            Ok(()) => engine.mark_shown(due.keys),
            Err(e) => {
                log::warn!("cannot show a reminder: {}", reason(&e));
                failed += 1;
            }
        }
    }
}

/// Without the text a server may add, which could quote the event.
fn reason(e: &zbus::Error) -> String {
    match e {
        zbus::Error::MethodError(name, ..) => name.to_string(),
        e => e.to_string(),
    }
}

async fn post(
    proxy: &NotificationsProxy<'_>,
    due: &Due,
    now: DateTime<Utc>,
    links: &Links,
) -> zbus::Result<()> {
    let event = &due.event;
    let link = event.join_url.as_deref().filter(|l| is_safe(l));
    let actions: &[&str] = match link {
        Some(_) => &[JOIN, tr(Msg::CalendarJoin)],
        None => &[],
    };
    let (title, body) = text(event, now, &Local);
    // No time limit: a slow server may still show it, and another try would repeat it. If the
    // server goes away, the bus answers with an error.
    let notify = proxy.notify(
        "Marka",
        0,
        "x-office-calendar",
        &title,
        &body,
        actions,
        HashMap::new(),
        STAYS,
    );
    let id = notify.await?;
    if let Some(link) = link {
        let mut links = links.lock().unwrap_or_else(PoisonError::into_inner);
        links.insert(id, link.to_owned());
    }
    Ok(())
}

/// The title, which is plain text, and the body, which is markup.
fn text<Z: TimeZone>(event: &Event, now: DateTime<Utc>, tz: &Z) -> (String, String) {
    let title = match plain(&event.title) {
        title if title.is_empty() => tr(Msg::CalendarNoTitle).into(),
        title => title,
    };
    let mut body = when(event, now, tz);
    let location = plain(&event.location);
    if !location.is_empty() {
        body.push('\n');
        body.push_str(&escape(&location));
    }
    (title, body)
}

fn when<Z: TimeZone>(event: &Event, now: DateTime<Utc>, tz: &Z) -> String {
    let (day, hours) = match event.when {
        When::AllDay { first, .. } => (first, tr(Msg::CalendarAllDay).into()),
        When::Timed { start, end } => {
            let day = start.with_timezone(tz).date_naive();
            let local = |t: DateTime<Utc>| t.with_timezone(tz).naive_local().format("%H:%M");
            let same_day = end > start && end - start < TimeDelta::days(1);
            let hours = match same_day {
                true => format!("{} – {}", local(start), local(end)),
                false => local(start).to_string(),
            };
            (day, hours)
        }
    };
    if day == now.with_timezone(tz).date_naive() {
        return hours;
    }
    let date = trf(
        Msg::DateWeekdayDayMonth,
        &[
            ("weekday", &weekday(day.weekday().num_days_from_monday())),
            ("day", &day.day()),
            ("month", &month(day.month())),
        ],
    );
    format!("{date}\n{hours}")
}

/// On one line and without control characters; the bus refuses some of them.
fn plain(text: &str) -> String {
    let text = text.replace(char::is_control, " ");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn is_safe(link: &str) -> bool {
    link.starts_with("https://")
}

fn opener(link: &str) -> Command {
    let mut command = Command::new("xdg-open");
    command.arg(link);
    command.stdin(Stdio::null());
    // It may print the link, which doesn't belong in the log.
    command.stdout(Stdio::null()).stderr(Stdio::null());
    command
}

/// Opens an `https` link in the browser.
pub fn open(link: &str) {
    if !is_safe(link) {
        return;
    }
    if let Err(e) = opener(link).spawn() {
        log::error!("cannot run xdg-open: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dbus::tests::builder;
    use crate::fake::{ANA, BEN, World, calendar, event, now, settle, until, within};
    use crate::testbus::TestBus;
    use chrono::FixedOffset;
    use marka_i18n::{Lang, with_lang};
    use smol::{Task, block_on};
    use std::sync::Arc;

    const SERVER: &str = "org.freedesktop.Notifications";
    const PATH: &str = "/org/freedesktop/Notifications";

    #[derive(Debug, Clone, PartialEq)]
    struct Note {
        summary: String,
        body: String,
        actions: Vec<String>,
        expire: i32,
    }

    type Notes = Arc<Mutex<Vec<Note>>>;

    struct FakeServer(Notes);

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl FakeServer {
        #[allow(clippy::too_many_arguments)]
        fn notify(
            &self,
            _app_name: &str,
            _replaces_id: u32,
            _app_icon: &str,
            summary: String,
            body: String,
            actions: Vec<String>,
            _hints: HashMap<String, Value<'_>>,
            expire: i32,
        ) -> u32 {
            let mut notes = self.0.lock().unwrap();
            notes.push(Note {
                summary,
                body,
                actions,
                expire,
            });
            notes.len() as u32
        }
    }

    /// The notification server of a private bus. Ids count from 1.
    struct Screen {
        conn: Connection,
        notes: Notes,
    }

    impl Screen {
        async fn start(bus: &TestBus) -> Self {
            let notes = Notes::default();
            let server = builder(bus).serve_at(PATH, FakeServer(notes.clone()));
            let conn = server.unwrap().name(SERVER).unwrap().build().await.unwrap();
            Self { conn, notes }
        }

        fn notes(&self) -> Vec<Note> {
            self.notes.lock().unwrap().clone()
        }

        fn titles(&self) -> Vec<String> {
            self.notes().into_iter().map(|n| n.summary).collect()
        }

        async fn emit(&self, name: &str, id: u32, body: impl Into<Value<'static>>) {
            let to = None::<&str>;
            let sent = match body.into() {
                Value::Str(key) => {
                    let body = (id, key.as_str());
                    self.conn.emit_signal(to, PATH, SERVER, name, &body).await
                }
                Value::U32(reason) => {
                    let body = (id, reason);
                    self.conn.emit_signal(to, PATH, SERVER, name, &body).await
                }
                other => panic!("{other:?}"),
            };
            sent.unwrap();
        }

        async fn press(&self, id: u32, key: &'static str) {
            self.emit("ActionInvoked", id, key).await;
        }

        async fn close(&self, id: u32) {
            self.emit("NotificationClosed", id, 2u32).await;
        }
    }

    type Opened = Arc<Mutex<Vec<String>>>;

    async fn start(bus: &TestBus, world: &World) -> (Task<()>, Opened) {
        let conn = builder(bus).build().await.unwrap();
        let opened = Opened::default();
        let (engine, links) = (world.engine.clone(), opened.clone());
        let task = smol::spawn(async move {
            let open = |link: &str| links.lock().unwrap().push(link.into());
            run(&conn, &engine, || (), open).await.unwrap();
        });
        (task, opened)
    }

    /// Starts in `minutes`, lasts an hour and reminds 10 minutes before.
    fn soon(title: &str, minutes: i64) -> Event {
        let start = now() + TimeDelta::minutes(minutes);
        Event {
            when: When::Timed {
                start,
                end: start + TimeDelta::hours(1),
            },
            ..event(title)
        }
    }

    async fn with_events(events: Vec<Event>) -> World {
        let world = World::new(&[ANA]);
        world.server.fill(ANA, Ok(events));
        world.engine.sync(true).await;
        world
    }

    #[test]
    fn a_reminder_shows_the_event_and_join_opens_its_link() {
        let Some(bus) = TestBus::start() else { return };
        block_on(within(async {
            let screen = Screen::start(&bus).await;
            let call = Event {
                title: "<b>Plan</b>".into(),
                location: "Room <i>1</i> & 2".into(),
                join_url: Some("https://meet.example.com/a?b=c&d=$(e)".into()),
                ..soon("call", 5)
            };
            let lunch = Event {
                join_url: None,
                ..soon("lunch", 6)
            };
            let odd = Event {
                join_url: Some("file:///etc/passwd".into()),
                ..soon("odd", 7)
            };
            let w = with_events(vec![call.clone(), lunch, odd]).await;
            let (_run, opened) = start(&bus, &w).await;
            until(|| screen.notes().len() == 3).await;

            let notes = screen.notes();
            assert_eq!(notes[0].summary, "<b>Plan</b>", "summaries aren't markup");
            let (from, to) = call.when.bounds(&Local);
            let local = |t: DateTime<Utc>| t.with_timezone(&Local).format("%H:%M").to_string();
            let hours = format!("{} – {}", local(from), local(to));
            assert!(notes[0].body.contains(&hours), "{}", notes[0].body);
            let location = "\nRoom &lt;i&gt;1&lt;/i&gt; &amp; 2";
            assert!(notes[0].body.ends_with(location), "{}", notes[0].body);
            assert_eq!(notes[0].actions, ["join", "Join"]);
            assert_eq!(notes[0].expire, STAYS);
            assert_eq!(notes[1].actions, [""; 0]);
            assert_eq!(notes[2].actions, [""; 0], "only https links");

            screen.press(1, "default").await;
            screen.press(2, "join").await;
            screen.press(9, "join").await;
            screen.press(1, "join").await;
            screen.close(1).await;
            screen.press(1, "join").await;
            until(|| !opened.lock().unwrap().is_empty()).await;
            settle().await;
            assert_eq!(*opened.lock().unwrap(), [call.join_url.unwrap()]);
        }));
    }

    #[test]
    fn failed_notification_is_retried() {
        let Some(bus) = TestBus::start() else { return };
        block_on(within(async {
            let w = with_events(vec![soon("call", 5)]).await;
            let (_run, opened) = start(&bus, &w).await;
            settle().await;
            assert!(w.saved().shown.is_empty());
            let screen = Screen::start(&bus).await;
            w.clock.advance(TimeDelta::seconds(59));
            settle().await;
            assert_eq!(screen.titles(), [""; 0]);
            w.clock.advance(TimeDelta::seconds(1));
            until(|| screen.titles() == ["call"]).await;
            until(|| w.saved().shown.len() == 1).await;
            screen.press(1, "join").await;
            until(|| opened.lock().unwrap().len() == 1).await;
            w.clock.advance(TimeDelta::minutes(1));
            settle().await;
            assert_eq!(screen.titles(), ["call"]);
        }));
    }

    #[test]
    fn a_restart_does_not_repeat_a_reminder() {
        let Some(bus) = TestBus::start() else { return };
        block_on(within(async {
            let screen = Screen::start(&bus).await;
            let w = with_events(vec![soon("call", 5)]).await;
            let (run, _) = start(&bus, &w).await;
            until(|| w.saved().shown.len() == 1).await;
            run.cancel().await;
            let w = w.restart();
            let (_run, _) = start(&bus, &w).await;
            settle().await;
            assert_eq!(screen.titles(), ["call"]);
        }));
    }

    #[test]
    fn a_cached_event_reminds_on_time_while_offline() {
        let Some(bus) = TestBus::start() else { return };
        block_on(within(async {
            let screen = Screen::start(&bus).await;
            let w = with_events(vec![soon("call", 30)]).await.restart();
            let offline = crate::provider::ProviderError::Offline;
            w.server.list(&format!("r-{ANA}"), Err(offline));
            let engine = w.engine.clone();
            let _sync = smol::spawn(async move { engine.run().await });
            let (_run, _) = start(&bus, &w).await;
            settle().await;
            w.clock.advance(TimeDelta::minutes(19));
            settle().await;
            assert_eq!(screen.titles(), [""; 0]);
            w.clock.advance(TimeDelta::minutes(1));
            until(|| screen.titles() == ["call"]).await;
        }));
    }

    #[test]
    fn a_sync_that_only_changes_reminders_is_noticed() {
        let Some(bus) = TestBus::start() else { return };
        block_on(within(async {
            let screen = Screen::start(&bus).await;
            let mut call = soon("call", 30);
            let w = with_events(vec![call.clone()]).await;
            let (_run, _) = start(&bus, &w).await;
            settle().await;
            call.reminders = vec![40];
            w.server.fill(ANA, Ok(vec![call]));
            // The clock stands still, so only the sync can cause it.
            w.engine.sync(true).await;
            until(|| screen.titles() == ["call"]).await;
        }));
    }

    #[test]
    fn hidden_calendars_do_not_remind() {
        block_on(async {
            let w = with_events(vec![soon("call", 5)]).await;
            assert_eq!(w.engine.due_reminders().len(), 1);
            w.engine.set_shown(ANA, ANA, false).unwrap();
            assert_eq!(w.engine.due_reminders(), []);
        });
    }

    #[test]
    fn sign_in_is_quiet() {
        block_on(async {
            let w = World::new(&[BEN]);
            w.server.fill(BEN, Ok(vec![soon("bens", 5)]));
            let listing = vec![calendar("work"), calendar("late")];
            w.server.list("r-new", Ok((ANA.into(), listing)));
            let mut call = soon("call", 8);
            call.reminders = vec![10, 2];
            w.server.fill("work", Ok(vec![call]));
            let down = crate::provider::ProviderError::Other("backendError".into());
            w.server.fill("late", Err(down));
            w.engine.login("google").await.unwrap();
            w.server.answer(0, Ok("r-new"));
            until(|| w.engine.accounts().len() == 2).await;
            w.engine.sync(true).await;
            let due = |w: &World| -> Vec<_> {
                let due = w.engine.due_reminders().into_iter();
                due.map(|d| d.event.title).collect()
            };
            assert_eq!(due(&w), ["bens"], "only the new account is quiet");

            // Its first sync can fail in part, and the daemon be restarted in between.
            let w = w.restart();
            w.server.fill("late", Ok(vec![soon("late", 5)]));
            w.engine.sync(true).await;
            assert_eq!(due(&w), ["bens"]);

            w.clock.advance(TimeDelta::minutes(6));
            assert_eq!(due(&w), ["bens", "call"], "the next one shows");
        });
    }

    #[test]
    fn times_are_local_and_name_another_day() {
        let tz = FixedOffset::west_opt(3 * 3600).unwrap();
        let text = |event: &Event| text(event, now(), &tz).1;
        let mut call = soon("call", 0);
        call.location.clear();
        let holiday = Event {
            when: When::AllDay {
                first: "2026-01-06".parse().unwrap(),
                end: "2026-01-07".parse().unwrap(),
            },
            ..call.clone()
        };
        let mut trip = call.clone();
        trip.when = When::Timed {
            start: now() + TimeDelta::days(1),
            end: now() + TimeDelta::days(4),
        };
        with_lang(Lang::En, || {
            assert_eq!(text(&call), "09:00 – 10:00");
            assert_eq!(text(&holiday), "Tuesday, 6 January\nAll day");
            assert_eq!(text(&trip), "Tuesday, 6 January\n09:00");
        });
        with_lang(Lang::Es, || {
            assert!(text(&holiday).ends_with("\nTodo el día"));
        });
    }

    #[test]
    fn odd_titles_become_one_line() {
        let title = |t: &str| text(&event(t), now(), &Utc).0;
        assert_eq!(title("a\0b\r\n c"), "a b c");
        with_lang(Lang::En, || assert_eq!(title(" \n"), "(No title)"));
    }

    #[test]
    fn a_link_is_one_argument() {
        let link = "https://meet.example.com/a b;c";
        let command = format!("{:?}", opener(link));
        assert!(
            command.contains(r#""xdg-open" "https://meet.example.com/a b;c""#),
            "{command}"
        );
        assert!(!is_safe("http://meet.example.com"));
        assert!(!is_safe("--help"));
    }
}
