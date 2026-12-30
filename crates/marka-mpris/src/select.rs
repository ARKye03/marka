use std::time::{Duration, Instant};

use crate::{Event, Player, Status};

/// How long a paused player stays shown.
pub const PAUSED_FOR: Duration = Duration::from_secs(5 * 60);
/// How long a player stays shown after it stops or quits. Browsers do that between two tracks.
pub const LINGER: Duration = Duration::from_secs(2);

/// Decides which player the bar shows. It never reads the clock: call `tick` at `expires_at`.
#[derive(Debug, Default)]
pub struct Selector {
    entries: Vec<Entry>,
    /// The player picked by the user, by bus name.
    choice: Option<String>,
    turns: u64,
    lingering: Option<Lingering>,
}

/// The shown player as it was before it stopped or quit.
#[derive(Debug)]
struct Lingering {
    player: Player,
    until: Instant,
}

#[derive(Debug)]
struct Entry {
    player: Player,
    /// Higher means it started or paused later.
    turn: u64,
    /// Set only for a paused player whose time has not run out.
    expires: Option<Instant>,
}

impl Selector {
    pub fn apply(&mut self, e: &Event, now: Instant) {
        self.tick(now);
        let before = self.shown_entry().map(|e| e.player.clone());
        match e {
            Event::Updated(player) => self.update(player, now),
            Event::Removed(bus) => {
                self.entries.retain(|e| e.player.bus != *bus);
                self.unchoose(bus);
            }
            Event::Seeked { .. } => {}
        }
        self.linger(before, now);
    }

    /// Keeps a player that just stopped or quit, unless another one plays or it came back.
    fn linger(&mut self, before: Option<Player>, now: Instant) {
        let active = |bus: &str| self.players().any(|p| p.bus == bus);
        let playing = self
            .shown_entry()
            .is_some_and(|e| e.player.status == Status::Playing);
        if playing
            || self
                .lingering
                .as_ref()
                .is_some_and(|l| active(&l.player.bus))
        {
            self.lingering = None;
        } else if self.lingering.is_none()
            && let Some(player) = before.filter(|p| !active(&p.bus))
        {
            self.lingering = Some(Lingering {
                player,
                until: now + LINGER,
            });
        }
    }

    fn update(&mut self, player: &Player, now: Instant) {
        let known = self.entries.iter().position(|e| e.player.bus == player.bus);
        let before = known.map(|i| self.entries[i].player.status);
        let i = known.unwrap_or_else(|| {
            self.entries.push(Entry {
                player: player.clone(),
                turn: 0,
                expires: None,
            });
            self.entries.len() - 1
        });
        self.entries[i].player.clone_from(player);
        if before == Some(player.status) {
            return;
        }
        self.restart(i, now);
        match player.status {
            Status::Playing if self.choice.as_ref() != Some(&player.bus) => self.choice = None,
            Status::Stopped => self.unchoose(&player.bus),
            Status::Playing | Status::Paused => {}
        }
    }

    /// Shows this player until it stops, quits or runs out of paused time, or another one starts.
    pub fn choose(&mut self, bus: &str, now: Instant) {
        self.tick(now);
        let Some(i) = self.entries.iter().position(|e| e.player.bus == bus) else {
            return;
        };
        match self.entries[i].player.status {
            Status::Stopped => return,
            Status::Paused => self.restart(i, now),
            Status::Playing => {}
        }
        self.choice = Some(bus.into());
        self.lingering = None;
    }

    /// Drops paused and lingering players whose time has run out.
    pub fn tick(&mut self, now: Instant) {
        self.lingering.take_if(|l| l.until <= now);
        for entry in &mut self.entries {
            if entry.expires.is_some_and(|at| at <= now) {
                entry.expires = None;
                self.choice.take_if(|bus| *bus == entry.player.bus);
            }
        }
    }

    pub fn shown(&self) -> Option<&Player> {
        match &self.lingering {
            Some(l) => Some(&l.player),
            None => self.shown_entry().map(|e| &e.player),
        }
    }

    /// Every player that is not stopped, in the order they appeared.
    pub fn players(&self) -> impl Iterator<Item = &Player> {
        self.entries
            .iter()
            .map(|e| &e.player)
            .filter(|p| p.status != Status::Stopped)
    }

    /// When to call `tick`, or `None` when the shown player cannot run out of time.
    pub fn expires_at(&self) -> Option<Instant> {
        match &self.lingering {
            Some(l) => Some(l.until),
            None => self.shown_entry()?.expires,
        }
    }

    fn shown_entry(&self) -> Option<&Entry> {
        let newest = |keep: fn(&Entry) -> bool| {
            self.entries
                .iter()
                .filter(|e| keep(e))
                .max_by_key(|e| e.turn)
        };
        self.choice
            .as_ref()
            .and_then(|bus| self.entries.iter().find(|e| e.player.bus == *bus))
            .or_else(|| newest(|e| e.player.status == Status::Playing))
            .or_else(|| newest(|e| e.expires.is_some()))
    }

    fn restart(&mut self, i: usize, now: Instant) {
        self.turns += 1;
        let entry = &mut self.entries[i];
        entry.turn = self.turns;
        entry.expires = (entry.player.status == Status::Paused).then(|| now + PAUSED_FOR);
    }

    fn unchoose(&mut self, bus: &str) {
        self.choice.take_if(|chosen| chosen == bus);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Can, Track};
    use Status::{Paused, Playing, Stopped};

    const SEC: Duration = Duration::from_secs(1);
    const MIN: Duration = Duration::from_secs(60);

    struct Bench {
        selector: Selector,
        start: Instant,
    }

    impl Bench {
        fn new() -> Self {
            Self {
                selector: Selector::default(),
                start: Instant::now(),
            }
        }

        fn set(&mut self, at: Duration, bus: &str, status: Status) {
            self.set_track(at, bus, status, "Song");
        }

        fn set_track(&mut self, at: Duration, bus: &str, status: Status, title: &str) {
            let player = Player {
                bus: bus.into(),
                identity: bus.into(),
                desktop_entry: None,
                status,
                track: Track {
                    title: Some(title.into()),
                    ..Track::default()
                },
                can: Can::default(),
            };
            let event = Event::Updated(player);
            self.selector.apply(&event, self.start + at);
        }

        fn quit(&mut self, at: Duration, bus: &str) {
            let event = Event::Removed(bus.into());
            self.selector.apply(&event, self.start + at);
        }

        fn choose(&mut self, at: Duration, bus: &str) {
            self.selector.choose(bus, self.start + at);
        }

        fn tick(&mut self, at: Duration) {
            self.selector.tick(self.start + at);
        }

        fn shown(&self) -> Option<&str> {
            self.selector.shown().map(|p| p.bus.as_str())
        }

        fn shown_at(&mut self, at: Duration) -> Option<&str> {
            self.tick(at);
            self.shown()
        }

        fn expires_at(&self) -> Option<Duration> {
            self.selector.expires_at().map(|at| at - self.start)
        }

        fn players(&self) -> Vec<&str> {
            self.selector.players().map(|p| p.bus.as_str()).collect()
        }
    }

    /// A and B play, B started last.
    fn both_playing() -> Bench {
        let mut b = Bench::new();
        b.set(SEC, "a", Playing);
        b.set(2 * SEC, "b", Playing);
        b
    }

    /// As `both_playing`, with A picked by the user.
    fn a_chosen() -> Bench {
        let mut b = both_playing();
        b.choose(3 * SEC, "a");
        assert_eq!(b.shown(), Some("a"));
        b
    }

    #[test]
    fn nothing_shown_without_players() {
        let mut b = Bench::new();
        assert_eq!(b.shown(), None);
        b.set(SEC, "a", Stopped);
        assert_eq!(b.shown(), None);
        assert_eq!(b.expires_at(), None);
    }

    #[test]
    fn newest_playing_wins() {
        let mut b = both_playing();
        assert_eq!(b.shown(), Some("b"));
        b.set(3 * SEC, "a", Paused);
        b.set(4 * SEC, "a", Playing);
        assert_eq!(b.shown(), Some("a"));
    }

    #[test]
    fn newest_playing_wins_within_one_instant() {
        let mut b = both_playing();
        b.set(3 * SEC, "a", Paused);
        b.set(3 * SEC, "b", Paused);
        b.set(3 * SEC, "b", Playing);
        b.set(3 * SEC, "a", Playing);
        assert_eq!(b.shown(), Some("a"));
    }

    #[test]
    fn playing_beats_paused() {
        let mut b = Bench::new();
        b.set(SEC, "a", Playing);
        b.set(2 * SEC, "b", Paused);
        assert_eq!(b.shown(), Some("a"));
    }

    #[test]
    fn falls_back_when_shown_pauses() {
        let mut b = both_playing();
        b.set(3 * SEC, "b", Paused);
        assert_eq!(b.shown(), Some("a"));
    }

    #[test]
    fn falls_back_when_shown_stops() {
        let mut b = both_playing();
        b.set(3 * SEC, "b", Stopped);
        assert_eq!(b.shown(), Some("a"));
    }

    #[test]
    fn falls_back_when_shown_quits() {
        let mut b = both_playing();
        b.quit(3 * SEC, "b");
        assert_eq!(b.shown(), Some("a"));
    }

    #[test]
    fn all_paused_keeps_latest_for_five_minutes() {
        let mut b = both_playing();
        b.set(MIN, "b", Paused);
        b.set(2 * MIN, "a", Paused);
        assert_eq!(b.shown_at(7 * MIN - SEC), Some("a"));
        assert_eq!(b.shown_at(7 * MIN), None);
        assert_eq!(b.expires_at(), None);
    }

    #[test]
    fn track_change_while_paused_does_not_extend_it() {
        let mut b = Bench::new();
        b.set(Duration::ZERO, "a", Paused);
        b.set_track(4 * MIN, "a", Paused, "Next");
        assert_eq!(b.shown_at(5 * MIN), None);
        b.set_track(6 * MIN, "a", Paused, "Another");
        assert_eq!(b.shown(), None);
    }

    #[test]
    fn older_paused_player_expires_on_its_own_time() {
        let mut b = Bench::new();
        b.set(Duration::ZERO, "a", Paused);
        b.set(3 * MIN, "b", Paused);
        b.quit(6 * MIN, "b");
        assert_eq!(b.shown_at(6 * MIN + LINGER), None);
    }

    #[test]
    fn resume_brings_it_back() {
        let mut b = Bench::new();
        b.set(Duration::ZERO, "a", Playing);
        b.set(MIN, "a", Paused);
        assert_eq!(b.shown_at(6 * MIN), None);
        b.set(10 * MIN, "a", Playing);
        assert_eq!(b.shown_at(60 * MIN), Some("a"));
    }

    #[test]
    fn track_change_is_not_a_start() {
        let mut b = both_playing();
        b.set_track(3 * SEC, "a", Playing, "Next");
        assert_eq!(b.shown(), Some("b"));
    }

    #[test]
    fn shown_player_has_its_latest_state() {
        let mut b = both_playing();
        b.set_track(3 * SEC, "b", Playing, "Next");
        let shown = b.selector.shown().unwrap();
        assert_eq!(shown.track.title.as_deref(), Some("Next"));
    }

    #[test]
    fn choice_holds() {
        let mut b = a_chosen();
        b.set_track(4 * SEC, "b", Playing, "Next");
        assert_eq!(b.shown(), Some("a"));
        b.set(5 * SEC, "b", Paused);
        assert_eq!(b.shown(), Some("a"));
    }

    #[test]
    fn choice_holds_while_it_pauses_and_resumes() {
        let mut b = a_chosen();
        b.set(MIN, "a", Paused);
        assert_eq!(b.shown(), Some("a"));
        b.set(2 * MIN, "a", Playing);
        assert_eq!(b.shown_at(60 * MIN), Some("a"));
    }

    #[test]
    fn choice_ends_when_it_stops() {
        let mut b = a_chosen();
        b.set(4 * SEC, "a", Stopped);
        assert_eq!(b.shown(), Some("b"));
        b.set(5 * SEC, "a", Paused);
        assert_eq!(b.shown(), Some("b"));
    }

    #[test]
    fn choice_ends_when_it_quits() {
        let mut b = a_chosen();
        b.quit(4 * SEC, "a");
        assert_eq!(b.shown(), Some("b"));
        b.set(5 * SEC, "a", Paused);
        assert_eq!(b.shown(), Some("b"));
    }

    #[test]
    fn choice_ends_after_five_paused_minutes() {
        let mut b = a_chosen();
        b.set(MIN, "a", Paused);
        assert_eq!(b.shown_at(6 * MIN - SEC), Some("a"));
        assert_eq!(b.shown_at(6 * MIN), Some("b"));
    }

    #[test]
    fn choice_ends_on_time_without_a_tick() {
        let mut b = a_chosen();
        b.set(MIN, "a", Paused);
        b.set(7 * MIN, "a", Playing);
        b.set(8 * MIN, "a", Paused);
        assert_eq!(b.shown(), Some("b"));
    }

    #[test]
    fn choice_ends_when_another_starts() {
        let mut b = a_chosen();
        b.set(4 * SEC, "c", Playing);
        assert_eq!(b.shown(), Some("c"));

        let mut b = a_chosen();
        b.set(4 * SEC, "b", Paused);
        b.set(5 * SEC, "b", Playing);
        assert_eq!(b.shown(), Some("b"));
    }

    #[test]
    fn choosing_restarts_the_five_minutes() {
        let mut b = Bench::new();
        b.set(Duration::ZERO, "a", Paused);
        b.set(MIN, "b", Playing);
        b.choose(10 * MIN, "a");
        assert_eq!(b.shown(), Some("a"));
        assert_eq!(b.expires_at(), Some(15 * MIN));
        assert_eq!(b.shown_at(15 * MIN - SEC), Some("a"));
        assert_eq!(b.shown_at(15 * MIN), Some("b"));
    }

    #[test]
    fn choosing_a_missing_or_stopped_player_changes_nothing() {
        let mut b = a_chosen();
        b.set(4 * SEC, "c", Stopped);
        b.choose(5 * SEC, "c");
        assert_eq!(b.shown(), Some("a"));
        b.choose(6 * SEC, "gone");
        assert_eq!(b.shown(), Some("a"));
    }

    #[test]
    fn paused_at_startup() {
        let mut b = Bench::new();
        b.set(MIN, "a", Paused);
        assert_eq!(b.shown(), Some("a"));
        assert_eq!(b.shown_at(6 * MIN - SEC), Some("a"));
        assert_eq!(b.shown_at(6 * MIN), None);
    }

    #[test]
    fn expires_at_only_when_paused() {
        let mut b = both_playing();
        b.set(3 * SEC, "b", Paused);
        assert_eq!(b.shown(), Some("a"));
        assert_eq!(b.expires_at(), None);
        b.set(MIN, "a", Paused);
        assert_eq!(b.expires_at(), Some(6 * MIN));
    }

    #[test]
    fn players_keep_their_order_and_leave_out_stopped_ones() {
        let mut b = both_playing();
        b.set(3 * SEC, "c", Paused);
        b.set(4 * SEC, "a", Stopped);
        assert_eq!(b.players(), ["b", "c"]);
        b.set(5 * SEC, "a", Playing);
        assert_eq!(b.players(), ["a", "b", "c"]);
        b.quit(6 * SEC, "b");
        assert_eq!(b.players(), ["a", "c"]);
        // Expired players can still be picked.
        b.set(7 * SEC, "a", Stopped);
        b.tick(60 * MIN);
        assert_eq!(b.shown(), None);
        assert_eq!(b.players(), ["c"]);
    }

    #[test]
    fn gap_between_tracks_is_bridged() {
        for quits in [false, true] {
            let mut b = Bench::new();
            b.set(Duration::ZERO, "old", Paused);
            b.set(SEC, "a", Playing);
            if quits {
                b.quit(2 * SEC, "a");
            } else {
                b.set(2 * SEC, "a", Stopped);
            }
            assert_eq!(b.shown(), Some("a"));
            assert_eq!(b.expires_at(), Some(2 * SEC + LINGER));
            b.set_track(3 * SEC, "a", Playing, "Next");
            let shown = b.selector.shown().unwrap();
            assert_eq!(shown.track.title.as_deref(), Some("Next"));
            assert_eq!(b.expires_at(), None);
        }
    }

    #[test]
    fn stopping_then_quitting_lingers_once() {
        let mut b = Bench::new();
        b.set(Duration::ZERO, "a", Playing);
        b.set(SEC, "a", Stopped);
        b.quit(2 * SEC, "a");
        assert_eq!(b.shown(), Some("a"));
        assert_eq!(b.shown_at(SEC + LINGER), None);
        assert_eq!(b.expires_at(), None);
    }

    #[test]
    fn paused_player_waits_for_the_lingering_one() {
        let mut b = Bench::new();
        b.set(Duration::ZERO, "a", Paused);
        b.set(SEC, "b", Playing);
        b.quit(2 * SEC, "b");
        assert_eq!(b.shown(), Some("b"));
        assert_eq!(b.shown_at(2 * SEC + LINGER), Some("a"));
        assert_eq!(b.expires_at(), Some(5 * MIN));
    }

    #[test]
    fn start_or_choice_ends_the_lingering() {
        let gap = || {
            let mut b = Bench::new();
            b.set(Duration::ZERO, "a", Paused);
            b.set(SEC, "b", Playing);
            b.set(2 * SEC, "b", Stopped);
            b
        };
        let mut b = gap();
        b.set(3 * SEC, "c", Playing);
        assert_eq!(b.shown(), Some("c"));
        b.set(3 * SEC, "c", Paused);
        assert_eq!(b.shown(), Some("c"));

        let mut b = gap();
        b.choose(3 * SEC, "a");
        assert_eq!(b.shown(), Some("a"));
    }

    #[test]
    fn seeking_changes_nothing() {
        let mut b = both_playing();
        let event = Event::Seeked {
            bus: "a".into(),
            position: SEC,
        };
        b.selector.apply(&event, b.start + 3 * SEC);
        assert_eq!(b.shown(), Some("b"));
    }
}
