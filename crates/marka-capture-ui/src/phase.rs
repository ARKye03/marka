use std::time::{Duration, Instant};

use marka_capture::record::format_elapsed;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Idle,
    Countdown { ends: Instant },
    Recording { since: Instant },
}

const SECOND_MS: u128 = 1000;

pub fn label(p: Phase, now: Instant) -> Option<String> {
    match p {
        Phase::Idle => None,
        Phase::Countdown { ends } => {
            let left = ends.saturating_duration_since(now).as_millis();
            Some(left.div_ceil(SECOND_MS).max(1).to_string())
        }
        Phase::Recording { since } => Some(format_elapsed(now.saturating_duration_since(since))),
    }
}

pub fn next_tick(p: Phase, now: Instant) -> Option<Duration> {
    let ms = |m: u128| Duration::from_millis(m as u64);
    match p {
        Phase::Idle => None,
        Phase::Countdown { ends } => {
            let left = ends.saturating_duration_since(now).as_millis();
            (left > 0).then(|| {
                ms(if left % SECOND_MS == 0 {
                    SECOND_MS
                } else {
                    left % SECOND_MS
                })
            })
        }
        Phase::Recording { since } => {
            let elapsed = now.saturating_duration_since(since).as_millis();
            Some(ms(SECOND_MS - elapsed % SECOND_MS))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn countdown_label_rounds_up() {
        let now = Instant::now();
        let ends = |d| Phase::Countdown { ends: d };
        assert_eq!(label(ends(now + ms(4200)), now).as_deref(), Some("5"));
        assert_eq!(label(ends(now + ms(100)), now).as_deref(), Some("1"));
        assert_eq!(label(ends(now - ms(100)), now).as_deref(), Some("1"));
    }

    #[test]
    fn recording_label() {
        let now = Instant::now();
        let rec = Phase::Recording {
            since: now - Duration::from_secs(65),
        };
        assert_eq!(label(rec, now).as_deref(), Some("01:05"));
        assert_eq!(label(Phase::Idle, now), None);
    }

    #[test]
    fn next_tick_aligns() {
        let now = Instant::now();
        let rec = Phase::Recording {
            since: now - ms(1300),
        };
        assert_eq!(next_tick(rec, now), Some(ms(700)));
        let count = Phase::Countdown {
            ends: now + ms(4200),
        };
        assert_eq!(next_tick(count, now), Some(ms(200)));
        assert_eq!(
            next_tick(
                Phase::Countdown {
                    ends: now + ms(3000)
                },
                now
            ),
            Some(ms(1000))
        );
        assert_eq!(next_tick(Phase::Countdown { ends: now }, now), None);
        assert_eq!(next_tick(Phase::Idle, now), None);
    }
}
