use std::f32::consts::{PI, TAU};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Border,
    Primary,
    Destructive,
}

#[derive(Default)]
pub struct Ring {
    caps: bool,
    checking: Option<Instant>,
    flash_from: Option<Instant>,
    wrong_from: Option<Instant>,
}

fn within(from: Option<Instant>, now: Instant, len: Duration) -> bool {
    from.is_some_and(|t| now.saturating_duration_since(t) < len)
}

impl Ring {
    pub const FLASH: Duration = Duration::from_millis(150);
    pub const SHAKE: Duration = Duration::from_millis(500);

    pub fn new() -> Self {
        Self::default()
    }

    pub fn key(&mut self, now: Instant) -> bool {
        if self.checking.is_some() {
            return false;
        }
        self.flash_from = Some(now);
        true
    }

    pub fn submit(&mut self) -> bool {
        if self.checking.is_some() {
            return false;
        }
        self.wrong_from = None;
        self.checking = Some(Instant::now());
        true
    }

    pub fn finish(&mut self, ok: bool, now: Instant) {
        self.checking = None;
        if !ok {
            self.wrong_from = Some(now);
        }
    }

    pub fn set_caps(&mut self, on: bool) {
        self.caps = on;
    }

    pub fn caps(&self) -> bool {
        self.caps
    }

    pub fn checking(&self) -> bool {
        self.checking.is_some()
    }

    pub fn tone(&self, now: Instant) -> Tone {
        if within(self.wrong_from, now, Self::SHAKE) {
            Tone::Destructive
        } else if self.checking.is_some() || within(self.flash_from, now, Self::FLASH) {
            Tone::Primary
        } else {
            Tone::Border
        }
    }

    pub fn shake(&self, now: Instant) -> f32 {
        let Some(from) = self
            .wrong_from
            .filter(|_| within(self.wrong_from, now, Self::SHAKE))
        else {
            return 0.;
        };
        let t = now.saturating_duration_since(from).as_secs_f32() / Self::SHAKE.as_secs_f32();
        12. * (t * 6. * PI).sin() * (1. - t)
    }

    pub fn spin(&self, now: Instant) -> Option<f32> {
        let from = self.checking?;
        Some(now.saturating_duration_since(from).as_secs_f32() * TAU)
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.checking.is_some()
            || within(self.flash_from, now, Self::FLASH)
            || within(self.wrong_from, now, Self::SHAKE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_flashes_then_returns_to_border() {
        let t = Instant::now();
        let mut r = Ring::new();
        assert!(r.key(t));
        assert_eq!(r.tone(t), Tone::Primary);
        assert_eq!(r.tone(t + Ring::FLASH), Tone::Border);
    }

    #[test]
    fn keys_ignored_while_checking() {
        let mut r = Ring::new();
        assert!(r.submit());
        assert!(!r.key(Instant::now()));
        assert!(!r.submit());
    }

    #[test]
    fn wrong_shakes_then_idles() {
        let t = Instant::now();
        let mut r = Ring::new();
        r.submit();
        r.finish(false, t);
        assert_eq!(r.tone(t), Tone::Destructive);
        assert_eq!(r.tone(t + Ring::SHAKE), Tone::Border);
        assert_eq!(r.shake(t + Ring::SHAKE), 0.);
        assert!(!r.animating(t + Ring::SHAKE + Ring::FLASH));
    }

    #[test]
    fn can_type_right_after_wrong() {
        let t = Instant::now();
        let mut r = Ring::new();
        r.submit();
        r.finish(false, t);
        assert!(r.key(t));
    }

    #[test]
    fn submit_ends_wrong_phase() {
        let t = Instant::now();
        let mut r = Ring::new();
        r.submit();
        r.finish(false, t);
        assert!(r.submit());
        assert_eq!(r.tone(t), Tone::Primary);
        assert_eq!(r.shake(t + Duration::from_millis(50)), 0.);
    }

    #[test]
    fn spin_only_while_checking() {
        let mut r = Ring::new();
        assert!(r.spin(Instant::now()).is_none());
        r.submit();
        assert!(r.spin(Instant::now()).is_some());
    }
}
