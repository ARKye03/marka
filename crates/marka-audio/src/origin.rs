use std::time::{Duration, Instant};

use crate::model::{Origin, Target};

pub(crate) const WRITE_TTL: Duration = Duration::from_millis(500);

struct Write {
    target: Target,
    volume: f32,
    muted: bool,
    origin: Origin,
    at: Instant,
}

#[derive(Default)]
pub(crate) struct Pending(Vec<Write>);

impl Pending {
    pub(crate) fn record(
        &mut self,
        t: Target,
        volume: f32,
        muted: bool,
        origin: Origin,
        now: Instant,
    ) {
        self.0.push(Write {
            target: t,
            volume,
            muted,
            origin,
            at: now,
        });
    }

    pub(crate) fn take(&mut self, t: Target, volume: f32, muted: bool, now: Instant) -> Origin {
        self.0.retain(|w| now < w.at + WRITE_TTL);
        let hit = self
            .0
            .iter()
            .rposition(|w| w.target == t && w.muted == muted && (w.volume - volume).abs() < 0.005);
        let Some(hit) = hit else {
            return Origin::External;
        };
        let origin = self.0[hit].origin;
        let mut i = 0;
        self.0.retain(|w| {
            let drop = i <= hit && w.target == t;
            i += 1;
            !drop
        });
        origin
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn matches_recorded_write() {
        let now = Instant::now();
        let mut p = Pending::default();
        p.record(Target::Speaker, 0.5, false, Origin::Ui, now);
        assert_eq!(
            p.take(Target::Speaker, 0.5, false, now + MS(10)),
            Origin::Ui
        );
        assert_eq!(
            p.take(Target::Speaker, 0.5, false, now + MS(10)),
            Origin::External
        );
    }

    #[test]
    fn mismatch_is_external() {
        let now = Instant::now();
        let mut p = Pending::default();
        p.record(Target::Speaker, 0.5, false, Origin::Command, now);
        assert_eq!(
            p.take(Target::Speaker, 0.7, false, now + MS(10)),
            Origin::External
        );
        assert_eq!(
            p.take(Target::Speaker, 0.5, false, now + MS(10)),
            Origin::Command
        );
        assert_eq!(
            p.take(Target::Mic, 0.5, false, now + MS(10)),
            Origin::External
        );
    }

    #[test]
    fn write_expires() {
        let now = Instant::now();
        let mut p = Pending::default();
        p.record(Target::Speaker, 0.5, false, Origin::Ui, now);
        assert_eq!(
            p.take(Target::Speaker, 0.5, false, now + WRITE_TTL),
            Origin::External
        );
    }

    #[test]
    fn two_writes_in_flight() {
        let now = Instant::now();
        let later = now + MS(10);
        let mut p = Pending::default();
        p.record(Target::Speaker, 0.5, false, Origin::Ui, now);
        p.record(Target::Speaker, 0.55, false, Origin::Command, now);
        assert_eq!(p.take(Target::Speaker, 0.5, false, later), Origin::Ui);
        assert_eq!(p.take(Target::Speaker, 0.55, false, later), Origin::Command);

        p.record(Target::Speaker, 0.5, false, Origin::Ui, now);
        p.record(Target::Speaker, 0.55, false, Origin::Command, now);
        assert_eq!(p.take(Target::Speaker, 0.55, false, later), Origin::Command);
        assert_eq!(p.take(Target::Speaker, 0.5, false, later), Origin::External);
    }
}
