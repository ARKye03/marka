use std::collections::HashMap;
use std::time::Duration;

use marka_system::{BUS_TIMEOUT, bounded, next_burst};
use smol::channel::{Sender, unbounded};
use smol::stream::StreamExt;
use zbus::export::serde::Serialize;
use zbus::fdo::DBusProxy;
use zbus::message::Type;
use zbus::names::{BusName, OwnedUniqueName};
use zbus::proxy::{self, CacheProperties, MethodFlags};
use zbus::zvariant::{DynamicDeserialize, DynamicType, ObjectPath, OwnedValue, Structure};
use zbus::{Connection, MatchRule, Message, MessageStream};

use crate::model::{NAMESPACE, Props, position};
use crate::{Command, Event, Player};

pub(crate) const PATH: &str = "/org/mpris/MediaPlayer2";
pub(crate) const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// Mirrors another player, so it would only show up as a duplicate.
const PLAYERCTLD: &str = "org.mpris.MediaPlayer2.playerctld";
/// Waits after failed reads: a player may own its name before it answers, and never signal again.
const RETRIES: [Duration; 3] = [
    Duration::from_millis(250),
    Duration::from_secs(1),
    Duration::from_secs(3),
];

#[derive(Clone)]
pub struct Mpris {
    conn: Connection,
    limit: Duration,
}

impl Mpris {
    pub async fn connect() -> zbus::Result<Self> {
        Ok(Self {
            conn: Connection::session().await?,
            limit: BUS_TIMEOUT,
        })
    }

    /// Reports the players already running, then every change, until the future is dropped or
    /// the bus goes away.
    pub async fn watch(&self, mut on: impl FnMut(Event)) {
        if let Err(e) = self.run(&mut on).await {
            log::warn!("mpris: watch ended: {e}");
        }
    }

    async fn run(&self, on: &mut impl FnMut(Event)) -> Result<(), String> {
        // Subscribed before listing, so a player starting in between is not missed.
        let owners = bounded(self.limit, async {
            let rule = MatchRule::builder()
                .msg_type(Type::Signal)
                .sender("org.freedesktop.DBus")?
                .interface("org.freedesktop.DBus")?
                .member("NameOwnerChanged")?
                .arg0ns(NAMESPACE)?
                .build();
            MessageStream::for_match_rule(rule, &self.conn, None).await
        })
        .await?
        .filter_map(|msg| owner_change(&msg.ok()?));

        let (tx, reports) = unbounded();
        let mut players = Players {
            mpris: self,
            tx,
            known: HashMap::new(),
        };
        for (bus, owner) in self.running().await? {
            players.start(bus, owner);
        }

        let mut inputs = Box::pin(
            owners
                .map(Some)
                // `reports` never ends by itself, so the end of the bus has to be explicit.
                .chain(smol::stream::once(None))
                .map(|change| change.map(Input::Owner))
                .or(reports.map(|report| Some(Input::Report(Box::new(report))))),
        );
        while let Some(Some(input)) = inputs.next().await {
            match input {
                Input::Owner((bus, owner)) => {
                    if players.owner_changed(&bus, owner) {
                        on(Event::Removed(bus));
                    }
                }
                Input::Report(report) => {
                    if let Some(event) = players.accept(*report) {
                        on(event);
                    }
                }
            }
        }
        Ok(())
    }

    async fn running(&self) -> Result<Vec<(String, OwnedUniqueName)>, String> {
        bounded(self.limit, async {
            let dbus = DBusProxy::new(&self.conn).await?;
            let mut found = Vec::new();
            for name in dbus.list_names().await? {
                if is_player(&name)
                    && let Ok(owner) = dbus.get_name_owner(BusName::from(&name)).await
                {
                    found.push((name.to_string(), owner));
                }
            }
            Ok::<_, zbus::Error>(found)
        })
        .await
    }

    pub async fn position(&self, bus: &str) -> Result<Duration, String> {
        let value: OwnedValue = self
            .call(bus, PROPERTIES, "Get", &(PLAYER, "Position"))
            .await?;
        position(&value).ok_or_else(|| "the player sent no usable position".into())
    }

    pub async fn send(&self, bus: &str, cmd: Command) -> Result<(), String> {
        log::debug!("mpris: {cmd:?} to {bus}");
        match cmd {
            Command::PlayPause => self.call(bus, PLAYER, "PlayPause", &()).await,
            Command::Previous => self.call(bus, PLAYER, "Previous", &()).await,
            Command::Next => self.call(bus, PLAYER, "Next", &()).await,
            Command::SetPosition { track, position } => {
                let track = ObjectPath::try_from(track).map_err(|e| e.to_string())?;
                let micros = i64::try_from(position.as_micros()).unwrap_or(i64::MAX);
                self.call(bus, PLAYER, "SetPosition", &(track, micros))
                    .await
            }
        }
    }

    /// Never starts a player that has quit: some have D-Bus activation files.
    async fn call<R>(
        &self,
        bus: &str,
        interface: &str,
        method: &str,
        body: &(impl Serialize + DynamicType),
    ) -> Result<R, String>
    where
        R: for<'d> DynamicDeserialize<'d>,
    {
        bounded(self.limit, async {
            let proxy: zbus::Proxy<'_> = proxy::Builder::new(&self.conn)
                .destination(bus)?
                .path(PATH)?
                .interface(interface)?
                .cache_properties(CacheProperties::No)
                .build()
                .await?;
            proxy
                .call_with_flags(method, MethodFlags::NoAutoStart.into(), body)
                .await?
                .ok_or(zbus::Error::InvalidReply)
        })
        .await
    }

    async fn fetch(&self, bus: &str, owner: &OwnedUniqueName) -> Result<Player, String> {
        let get_all = async |interface: &str| {
            self.call::<Props>(owner, PROPERTIES, "GetAll", &(interface,))
                .await
        };
        let (root, player) = smol::future::zip(get_all(NAMESPACE), get_all(PLAYER)).await;
        let root = root.unwrap_or_else(|e| {
            log::debug!("mpris: no app details from {bus}: {e}");
            Props::new()
        });
        Ok(Player::from_props(bus, &root, &player?))
    }
}

type OwnerChange = (String, Option<OwnedUniqueName>);

/// `owner` tells apart a late report of a player that has just been replaced.
struct Report {
    bus: String,
    owner: OwnedUniqueName,
    event: Event,
}

enum Input {
    Owner(OwnerChange),
    Report(Box<Report>),
}

fn is_player(name: &str) -> bool {
    name != PLAYERCTLD
        && name
            .strip_prefix(NAMESPACE)
            .is_some_and(|rest| rest.starts_with('.'))
}

fn owner_change(msg: &Message) -> Option<OwnerChange> {
    let body = msg.body();
    let (name, _, new): (&str, &str, &str) = body.deserialize().ok()?;
    is_player(name).then(|| (name.into(), OwnedUniqueName::try_from(new).ok()))
}

struct Known {
    owner: OwnedUniqueName,
    /// `Updated` was sent, so `Removed` has to follow.
    shown: bool,
    /// `None` when this is just another name of a player that is already followed.
    task: Option<smol::Task<()>>,
}

struct Players<'a> {
    mpris: &'a Mpris,
    tx: Sender<Report>,
    known: HashMap<String, Known>,
}

impl Players<'_> {
    fn start(&mut self, bus: String, owner: OwnedUniqueName) {
        // Every player sits at the same path, so one connection has only one, whatever its names.
        let followed = |k: &Known| k.owner == owner && k.task.is_some();
        let task = (!self.known.values().any(followed)).then(|| {
            smol::spawn(follow(
                self.mpris.clone(),
                bus.clone(),
                owner.clone(),
                self.tx.clone(),
            ))
        });
        let known = Known {
            owner,
            shown: false,
            task,
        };
        self.known.insert(bus, known);
    }

    /// `true` when the player shown under this name is gone.
    fn owner_changed(&mut self, bus: &str, owner: Option<OwnedUniqueName>) -> bool {
        // The listing at startup may already have seen this owner.
        if owner.is_some() && owner.as_ref() == self.known.get(bus).map(|k| &k.owner) {
            return false;
        }
        let old = self.known.remove(bus);
        let shown = old.as_ref().is_some_and(|k| k.shown);
        if let Some(old) = old.filter(|k| k.task.is_some()) {
            let other = self.known.iter().find(|(_, k)| k.owner == old.owner);
            if let Some(other) = other.map(|(name, _)| name.clone()) {
                self.start(other, old.owner);
            }
        }
        if let Some(owner) = owner {
            self.start(bus.into(), owner);
        }
        shown
    }

    fn accept(&mut self, report: Report) -> Option<Event> {
        let known = self.known.get_mut(&report.bus)?;
        if known.owner != report.owner {
            return None;
        }
        known.shown = true;
        Some(report.event)
    }
}

enum Signal {
    Changed,
    Seeked(Duration),
}

fn player_signal(msg: &Message) -> Option<Signal> {
    let header = msg.header();
    match (header.interface()?.as_str(), header.member()?.as_str()) {
        (PROPERTIES, "PropertiesChanged") => Some(Signal::Changed),
        (PLAYER, "Seeked") => {
            let body = msg.body();
            let args: Structure = body.deserialize().ok()?;
            position(args.fields().first()?).map(Signal::Seeked)
        }
        _ => None,
    }
}

async fn follow(mpris: Mpris, bus: String, owner: OwnedUniqueName, tx: Sender<Report>) {
    let signals = bounded(mpris.limit, async {
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(&owner)?
            .path(PATH)?
            .build();
        MessageStream::for_match_rule(rule, &mpris.conn, None).await
    })
    .await;
    let mut signals = match signals {
        Ok(stream) => stream.filter_map(|msg| player_signal(&msg.ok()?)),
        Err(e) => return log::warn!("mpris: no signals from {bus}: {e}"),
    };
    let report = |event| {
        let _ = tx.try_send(Report {
            bus: bus.clone(),
            owner: owner.clone(),
            event,
        });
    };
    let seeked = |position| {
        report(Event::Seeked {
            bus: bus.clone(),
            position,
        });
    };

    let mut shown = None;
    let mut stale = true;
    // A seek that follows a change belongs to the new state, so it waits for that.
    let mut seek = None;
    let mut failed = 0;
    loop {
        if !stale {
            let mut noted = (&mut signals).map(|signal| match signal {
                Signal::Changed => stale = true,
                Signal::Seeked(to) if stale => seek = Some(to),
                Signal::Seeked(to) if shown.is_some() => seeked(to),
                Signal::Seeked(_) => {}
            });
            if !next_burst(&mut noted).await {
                return;
            }
        }
        if !stale {
            continue;
        }
        stale = false;
        let mut later_seek = None;
        // Signals are read during the call: a full queue would stall the whole connection.
        let fetched = smol::future::or(mpris.fetch(&bus, &owner), async {
            while let Some(signal) = signals.next().await {
                match signal {
                    Signal::Changed => stale = true,
                    Signal::Seeked(to) if stale => later_seek = Some(to),
                    Signal::Seeked(to) => seek = Some(to),
                }
            }
            std::future::pending().await
        })
        .await;
        if let Err(e) = &fetched {
            log::debug!("mpris: reading {bus}: {e}");
            if let Some(&delay) = RETRIES.get(failed) {
                failed += 1;
                stale = true;
                smol::future::or(async { _ = smol::Timer::after(delay).await }, async {
                    while let Some(signal) = signals.next().await {
                        if let Signal::Seeked(to) = signal {
                            later_seek = Some(to);
                        }
                    }
                    std::future::pending().await
                })
                .await;
                seek = later_seek.or(seek);
                continue;
            }
        }
        failed = 0;
        match fetched {
            Ok(player) if shown.as_ref() != Some(&player) => {
                report(Event::Updated(player.clone()));
                shown = Some(player);
            }
            Ok(_) | Err(_) => {}
        }
        if let Some(to) = seek
            && shown.is_some()
        {
            seeked(to);
        }
        seek = later_seek;
    }
}

#[cfg(test)]
mod tests {
    use smol::channel::{Receiver, unbounded};

    use super::*;
    use crate::fake::FakePlayer;
    use crate::testbus::{TestBus, within};
    use crate::{Player, Status};

    const LIMIT: Duration = Duration::from_millis(300);
    const WAIT: Duration = Duration::from_secs(2);
    const ONE: &str = "org.mpris.MediaPlayer2.one";

    async fn client(bus: &TestBus, limit: Duration) -> Mpris {
        let conn = bus.connect().await.unwrap();
        Mpris { conn, limit }
    }

    fn watch(mpris: &Mpris) -> (smol::Task<()>, Receiver<Event>) {
        let (tx, rx) = unbounded();
        let mpris = mpris.clone();
        let task = smol::spawn(async move {
            mpris.watch(|event| drop(tx.try_send(event))).await;
        });
        (task, rx)
    }

    async fn fake(bus: &TestBus, name: &str) -> FakePlayer {
        FakePlayer::start(bus.connect().await.unwrap(), name, false).await
    }

    async fn next(rx: &Receiver<Event>) -> Event {
        within(WAIT, rx.recv()).await.expect("an event").unwrap()
    }

    async fn updated(rx: &Receiver<Event>) -> Player {
        match next(rx).await {
            Event::Updated(player) => player,
            e => panic!("expected Updated, got {e:?}"),
        }
    }

    async fn quiet(rx: &Receiver<Event>) {
        if let Some(event) = within(LIMIT, rx.recv()).await {
            panic!("unexpected {event:?}");
        }
    }

    #[test]
    fn failed_reads_are_retried_without_a_signal() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let mpris = client(&bus, LIMIT).await;
            let (_task, rx) = watch(&mpris);
            let one = FakePlayer::start(bus.connect().await.unwrap(), "one", true).await;
            quiet(&rx).await;
            one.set(|s| s.hang = false);
            assert_eq!(updated(&rx).await.status, Status::Playing);

            one.set(|s| (s.status, s.hang) = ("Paused", true));
            one.announce().await;
            quiet(&rx).await;
            one.set(|s| s.hang = false);
            assert_eq!(updated(&rx).await.status, Status::Paused);
        });
    }

    #[test]
    fn reports_running_and_later_players() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let _one = fake(&bus, "one").await;
            let mpris = client(&bus, LIMIT).await;
            let (_task, rx) = watch(&mpris);
            let player = updated(&rx).await;
            assert_eq!(player.bus, ONE);
            assert_eq!(player.identity, "Fake");
            assert_eq!(player.desktop_entry.as_deref(), Some("org.test.Fake"));
            assert_eq!(player.status, Status::Playing);
            assert_eq!(player.track.title.as_deref(), Some("One"));
            assert!(player.can.seek);

            let _two = fake(&bus, "two").await;
            assert_eq!(updated(&rx).await.bus, "org.mpris.MediaPlayer2.two");
            quiet(&rx).await;
        });
    }

    #[test]
    fn change_rereads_everything_and_reports_once() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let one = fake(&bus, "one").await;
            let mpris = client(&bus, LIMIT).await;
            let (_task, rx) = watch(&mpris);
            updated(&rx).await;
            one.set(|s| (s.status, s.title) = ("Paused", "Two"));
            for _ in 0..5 {
                one.announce().await;
            }
            let player = updated(&rx).await;
            assert_eq!(player.status, Status::Paused);
            assert_eq!(player.track.title.as_deref(), Some("Two"));
            quiet(&rx).await;
        });
    }

    #[test]
    fn forwards_seeks_in_order() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let one = fake(&bus, "one").await;
            let mpris = client(&bus, LIMIT).await;
            let (_task, rx) = watch(&mpris);
            updated(&rx).await;
            let seeked = |secs| Event::Seeked {
                bus: ONE.into(),
                position: Duration::from_secs(secs),
            };
            one.emit_seeked(7_000_000).await;
            assert_eq!(next(&rx).await, seeked(7));

            one.set(|s| s.title = "Two");
            one.announce().await;
            one.emit_seeked(0).await;
            assert_eq!(updated(&rx).await.track.title.as_deref(), Some("Two"));
            assert_eq!(next(&rx).await, seeked(0));
            quiet(&rx).await;
        });
    }

    #[test]
    fn seek_during_a_read_waits_for_its_own_change() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let one = fake(&bus, "one").await;
            let mpris = client(&bus, WAIT).await;
            let (_task, rx) = watch(&mpris);
            updated(&rx).await;
            one.set(|s| (s.status, s.delay) = ("Paused", LIMIT));
            one.announce().await;
            smol::Timer::after(LIMIT / 3).await;
            one.set(|s| s.status = "Playing");
            one.announce().await;
            one.emit_seeked(0).await;
            assert_eq!(updated(&rx).await.status, Status::Paused);
            assert_eq!(updated(&rx).await.status, Status::Playing);
            let seeked = Event::Seeked {
                bus: ONE.into(),
                position: Duration::ZERO,
            };
            assert_eq!(next(&rx).await, seeked);
            quiet(&rx).await;
        });
    }

    #[test]
    fn quitting_removes_the_player() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let one = fake(&bus, "one").await;
            let mpris = client(&bus, LIMIT).await;
            let (_task, rx) = watch(&mpris);
            updated(&rx).await;
            one.conn.close().await.unwrap();
            assert_eq!(next(&rx).await, Event::Removed(ONE.into()));
            quiet(&rx).await;
        });
    }

    #[test]
    fn a_new_owner_is_a_new_player() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let _old = fake(&bus, "one").await;
            let mpris = client(&bus, LIMIT).await;
            let (_task, rx) = watch(&mpris);
            updated(&rx).await;
            let new = fake(&bus, "one").await;
            assert_eq!(next(&rx).await, Event::Removed(ONE.into()));
            assert_eq!(updated(&rx).await.bus, ONE);
            new.set(|s| s.status = "Paused");
            new.announce().await;
            assert_eq!(updated(&rx).await.status, Status::Paused);
        });
    }

    #[test]
    fn late_report_of_a_replaced_player_is_dropped() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let mpris = client(&bus, LIMIT).await;
            let owner = |name: &str| OwnedUniqueName::try_from(name).unwrap();
            let report = |name| Report {
                bus: ONE.into(),
                owner: owner(name),
                event: Event::Updated(Player::from_props(ONE, &Props::new(), &Props::new())),
            };
            let mut players = Players {
                mpris: &mpris,
                tx: unbounded().0,
                known: HashMap::new(),
            };
            players.start(ONE.into(), owner(":1.900"));
            assert!(players.accept(report(":1.900")).is_some());
            assert!(players.owner_changed(ONE, Some(owner(":1.901"))));
            assert!(players.accept(report(":1.900")).is_none());
            assert!(players.accept(report(":1.901")).is_some());
        });
    }

    #[test]
    fn playerctld_is_never_reported() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let _running = fake(&bus, "playerctld").await;
            let mpris = client(&bus, LIMIT).await;
            let (_task, rx) = watch(&mpris);
            let _one = fake(&bus, "one").await;
            assert_eq!(updated(&rx).await.bus, ONE);
            let _later = fake(&bus, "playerctld").await;
            quiet(&rx).await;
        });
    }

    #[test]
    fn hung_player_does_not_delay_others() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let conn = bus.connect().await.unwrap();
            let hung = FakePlayer::start(conn, "hung", true).await;
            let one = fake(&bus, "one").await;
            let mpris = client(&bus, WAIT * 5).await;
            let (_task, rx) = watch(&mpris);
            assert_eq!(updated(&rx).await.bus, ONE);

            // More than one signal queue holds: a full queue stalls the whole connection.
            for _ in 0..200 {
                hung.announce().await;
            }
            one.set(|s| s.status = "Paused");
            one.announce().await;
            assert_eq!(updated(&rx).await.status, Status::Paused);

            hung.conn.close().await.unwrap();
            quiet(&rx).await;
        });
    }

    #[test]
    fn unanswered_player_is_retried_on_its_next_signal() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let conn = bus.connect().await.unwrap();
            let slow = FakePlayer::start(conn, "one", true).await;
            let mpris = client(&bus, LIMIT).await;
            let (_task, rx) = watch(&mpris);
            assert!(within(LIMIT * 2, rx.recv()).await.is_none());
            slow.set(|s| s.hang = false);
            slow.announce().await;
            assert_eq!(updated(&rx).await.bus, ONE);
        });
    }

    #[test]
    fn commands_reach_the_player() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let one = fake(&bus, "one").await;
            let mpris = client(&bus, LIMIT).await;
            let seek = |track: &str| Command::SetPosition {
                track: track.into(),
                position: Duration::from_millis(2500),
            };
            for cmd in [Command::PlayPause, Command::Previous, Command::Next] {
                mpris.send(ONE, cmd).await.unwrap();
            }
            mpris.send(ONE, seek("/track/1")).await.unwrap();
            assert!(mpris.send(ONE, seek("bad id")).await.is_err());
            assert_eq!(
                one.calls(),
                [
                    "PlayPause",
                    "Previous",
                    "Next",
                    "SetPosition /track/1 2500000"
                ]
            );
            let position = mpris.position(ONE).await;
            assert_eq!(position, Ok(Duration::from_millis(1500)));
        });
    }

    #[test]
    fn second_name_of_a_player_is_not_another_player() {
        const TWO: &str = "org.mpris.MediaPlayer2.two";
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let mpris = client(&bus, LIMIT).await;
            let (_task, rx) = watch(&mpris);
            let one = fake(&bus, "one").await;
            assert_eq!(updated(&rx).await.bus, ONE);
            one.conn.request_name(TWO).await.unwrap();
            quiet(&rx).await;

            one.conn.release_name(ONE).await.unwrap();
            assert_eq!(next(&rx).await, Event::Removed(ONE.into()));
            assert_eq!(updated(&rx).await.bus, TWO);
            one.conn.release_name(TWO).await.unwrap();
            assert_eq!(next(&rx).await, Event::Removed(TWO.into()));
        });
    }

    #[test]
    fn calls_to_absent_or_hung_players_fail() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let mpris = client(&bus, LIMIT).await;
            assert!(mpris.send(ONE, Command::Next).await.is_err());
            assert!(mpris.position(ONE).await.is_err());
            // Owns the name but serves nothing, so calls get no reply.
            let mute = bus.connect().await.unwrap();
            mute.request_name(ONE).await.unwrap();
            let reply = within(WAIT, mpris.send(ONE, Command::Next)).await;
            assert!(reply.expect("a bounded call").is_err());
        });
    }

    #[test]
    fn no_players_means_no_traffic() {
        let Some(bus) = TestBus::start() else { return };
        smol::block_on(async {
            let mpris = client(&bus, LIMIT).await;
            let (_task, rx) = watch(&mpris);
            let one = fake(&bus, "one").await;
            updated(&rx).await;
            one.conn.close().await.unwrap();
            next(&rx).await;
            // Lets the finished player's match rule go away.
            smol::Timer::after(LIMIT).await;

            let activity = mpris.conn.monitor_activity();
            let other = bus.connect().await.unwrap();
            other.request_name("org.test.Unrelated").await.unwrap();
            assert!(within(LIMIT, activity).await.is_none());
        });
    }
}
