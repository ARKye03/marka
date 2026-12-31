use std::time::{Duration, SystemTime};

use marka_i18n::{Msg, tr, trf};
use marka_system::CaffeineStatus;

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

/// What the daemon last reported; `None` when it can't be reached.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CaffeineState(pub(crate) Option<CaffeineStatus>);

impl CaffeineState {
    pub(crate) fn is_available(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn is_active(&self) -> bool {
        self.0.is_some_and(|s| s.active)
    }

    pub(crate) fn until(&self) -> Option<SystemTime> {
        self.0.filter(|s| s.active)?.until
    }

    pub(crate) fn label(&self, now: SystemTime) -> String {
        if !self.is_active() {
            return tr(Msg::QuickmenuOff).into();
        }
        let Some(until) = self.until() else {
            return tr(Msg::QuickmenuOn).into();
        };
        let secs = until.duration_since(now).unwrap_or_default().as_secs_f64();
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
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    const MIN: Duration = Duration::from_secs(60);
    const NOW: SystemTime = UNIX_EPOCH;

    fn on(until: Option<SystemTime>) -> CaffeineState {
        CaffeineState(Some(CaffeineStatus {
            active: true,
            until,
        }))
    }

    #[test]
    fn reported_status_decides_what_shows() {
        let unreachable = CaffeineState::default();
        assert!(!unreachable.is_available());
        assert!(!unreachable.is_active());

        let off = CaffeineState(Some(CaffeineStatus {
            active: false,
            until: None,
        }));
        assert!(off.is_available());
        assert!(!off.is_active());

        let timed = on(Some(NOW + 15 * MIN));
        assert!(timed.is_available());
        assert!(timed.is_active());
        assert_eq!(timed.until(), Some(NOW + 15 * MIN));
    }

    #[test]
    fn label_edges() {
        assert_eq!(CaffeineState::default().label(NOW), "Off");
        assert_eq!(on(None).label(NOW), "On");

        let left = |d: Duration| on(Some(NOW + d)).label(NOW);
        assert_eq!(left(15 * MIN), "Off in 15 min");
        assert_eq!(left(42 * MIN), "Off in 42 min");
        assert_eq!(left(42 * MIN + Duration::from_secs(1)), "Off in 43 min");
        assert_eq!(left(Duration::from_secs(59)), "Off in <1 min");
        assert_eq!(left(120 * MIN), "Off in 2 h");
        assert_eq!(left(65 * MIN), "Off in 1 h 5 min");
        assert_eq!(on(Some(NOW)).label(NOW + 5 * MIN), "Off in <1 min");
    }

    #[test]
    fn labels_spanish() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(CaffeineState::default().label(NOW), "Desactivado");
            let left = |d: Duration| on(Some(NOW + d)).label(NOW);
            assert_eq!(left(65 * MIN), "Se apaga en 1 h 5 min");
            assert_eq!(left(Duration::from_secs(59)), "Se apaga en <1 min");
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
