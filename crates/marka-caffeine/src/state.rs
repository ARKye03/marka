use std::time::{Duration, Instant};

use marka_i18n::{Msg, tr, trf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Preset {
    Min15,
    Min30,
    Hour1,
    Hour2,
    Indefinite,
}

impl Preset {
    pub(crate) const ALL: [Preset; 5] = [
        Preset::Min15,
        Preset::Min30,
        Preset::Hour1,
        Preset::Hour2,
        Preset::Indefinite,
    ];

    pub(crate) fn label(self) -> &'static str {
        tr(match self {
            Preset::Min15 => Msg::CaffeinePresetMin15,
            Preset::Min30 => Msg::CaffeinePresetMin30,
            Preset::Hour1 => Msg::CaffeinePresetHour1,
            Preset::Hour2 => Msg::CaffeinePresetHour2,
            Preset::Indefinite => Msg::CaffeinePresetIndefinite,
        })
    }

    pub(crate) fn duration(self) -> Option<Duration> {
        let mins = match self {
            Preset::Min15 => 15,
            Preset::Min30 => 30,
            Preset::Hour1 => 60,
            Preset::Hour2 => 120,
            Preset::Indefinite => return None,
        };
        Some(Duration::from_secs(mins * 60))
    }
}

/// `epoch` lets a late async result be discarded once a newer request or stop happened.
#[derive(Clone, Debug, Default)]
pub(crate) struct CaffeineState {
    epoch: u64,
    active: bool,
    until: Option<Instant>,
}

impl CaffeineState {
    pub(crate) fn request(&mut self) -> u64 {
        self.epoch += 1;
        self.epoch
    }

    pub(crate) fn activate(&mut self, epoch: u64, now: Instant, preset: Preset) -> bool {
        if epoch != self.epoch {
            return false;
        }
        self.active = true;
        self.until = preset.duration().map(|d| now + d);
        true
    }

    pub(crate) fn stop(&mut self) {
        self.active = false;
        self.until = None;
        self.epoch += 1;
    }

    pub(crate) fn expire_if_due(&mut self, now: Instant) -> bool {
        if self.active && self.until.is_some_and(|u| u <= now) {
            self.stop();
            return true;
        }
        false
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    pub(crate) fn until(&self) -> Option<Instant> {
        self.until
    }

    pub(crate) fn label(&self, now: Instant) -> String {
        if !self.active {
            return tr(Msg::QuickmenuOff).into();
        }
        let Some(until) = self.until else {
            return tr(Msg::QuickmenuOn).into();
        };
        let secs = until.saturating_duration_since(now).as_secs_f64();
        if secs < 60.0 {
            return tr(Msg::CaffeineOffInUnderMin).into();
        }
        let mins = (secs / 60.0).ceil() as u64;
        match (mins / 60, mins % 60) {
            (0, m) => trf(Msg::CaffeineOffInMin, &[("m", &m)]),
            (h, 0) => trf(Msg::CaffeineOffInH, &[("h", &h)]),
            (h, m) => trf(Msg::CaffeineOffInHMin, &[("h", &h), ("m", &m)]),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    fn active(preset: Preset, now: Instant) -> CaffeineState {
        let mut s = CaffeineState::default();
        let e = s.request();
        assert!(s.activate(e, now, preset));
        s
    }

    #[test]
    fn restart_replaces_epoch() {
        let now = Instant::now();
        let mut s = CaffeineState::default();
        let e1 = s.request();
        assert!(s.activate(e1, now, Preset::Min15));
        let e2 = s.request();
        assert!(s.activate(e2, now, Preset::Hour1));
        assert_eq!(s.until(), Some(now + 60 * MIN));
        assert_ne!(e1, e2);
    }

    #[test]
    fn stale_activate_ignored() {
        let now = Instant::now();
        let mut s = CaffeineState::default();
        let e = s.request();
        s.stop();
        assert!(!s.activate(e, now, Preset::Indefinite));
        assert!(!s.is_active());
    }

    #[test]
    fn expiry_turns_off() {
        let now = Instant::now();
        let mut s = active(Preset::Min15, now);
        assert!(!s.expire_if_due(now + 14 * MIN));
        assert!(s.is_active());
        assert!(s.expire_if_due(now + 15 * MIN));
        assert!(!s.is_active());

        let mut s = active(Preset::Indefinite, now);
        assert!(!s.expire_if_due(now + 1000 * 60 * MIN));
        assert!(s.is_active());
    }

    #[test]
    fn label_edges() {
        let now = Instant::now();
        assert_eq!(CaffeineState::default().label(now), "Off");
        assert_eq!(active(Preset::Indefinite, now).label(now), "On");

        let s = active(Preset::Min15, now);
        assert_eq!(s.label(now), "Off in 15 min");
        let until = s.until().unwrap();
        let left = |d: Duration| s.label(until - d);
        assert_eq!(left(42 * MIN), "Off in 42 min");
        assert_eq!(left(42 * MIN + Duration::from_secs(1)), "Off in 43 min");
        assert_eq!(left(Duration::from_secs(59)), "Off in <1 min");
        assert_eq!(left(120 * MIN), "Off in 2 h");
        assert_eq!(left(65 * MIN), "Off in 1 h 5 min");
        assert_eq!(s.label(until + 5 * MIN), "Off in <1 min");
    }

    #[test]
    fn labels_spanish() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            let now = Instant::now();
            assert_eq!(CaffeineState::default().label(now), "Desactivado");
            let s = active(Preset::Min15, now);
            let until = s.until().unwrap();
            assert_eq!(s.label(until - 65 * MIN), "Se apaga en 1 h 5 min");
            assert_eq!(
                s.label(until - Duration::from_secs(59)),
                "Se apaga en <1 min"
            );
            assert_eq!(Preset::Hour2.label(), "2 horas");
            assert_eq!(Preset::Indefinite.label(), "Indefinidamente");
        });
    }

    #[test]
    fn presets() {
        let labels: Vec<_> = Preset::ALL.iter().map(|p| p.label()).collect();
        assert_eq!(
            labels,
            ["15 min", "30 min", "1 hour", "2 hours", "Indefinitely"]
        );
        let durations: Vec<_> = Preset::ALL.iter().map(|p| p.duration()).collect();
        assert_eq!(
            durations,
            [
                Some(Duration::from_secs(15 * 60)),
                Some(Duration::from_secs(30 * 60)),
                Some(Duration::from_secs(3600)),
                Some(Duration::from_secs(7200)),
                None,
            ]
        );
    }
}
