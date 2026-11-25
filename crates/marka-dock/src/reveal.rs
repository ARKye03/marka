use std::time::{Duration, Instant};

use gpui::ease_in_out;

pub(crate) const SLIDE_MS: u64 = 320;
/// Pointer must dwell on the edge this long before the dock slides in.
pub(crate) const SHOW_DELAY_MS: u64 = 150;
pub(crate) const HIDE_DELAY_MS: u64 = 800;

/// Autohide state. Each `leave` returns an epoch; a later `enter` or `leave`
/// makes it stale so its delayed `hide_if` does nothing.
#[derive(Debug, Default)]
pub(crate) struct Reveal {
    shown: bool,
    menu_open: bool,
    dragging: bool,
    epoch: u64,
}

impl Reveal {
    /// True when this enter revealed a hidden dock.
    pub(crate) fn enter(&mut self) -> bool {
        self.epoch += 1;
        !std::mem::replace(&mut self.shown, true)
    }

    pub(crate) fn leave(&mut self) -> u64 {
        self.epoch += 1;
        self.epoch
    }

    /// True when this call hid the dock.
    pub(crate) fn hide_if(&mut self, epoch: u64) -> bool {
        if epoch != self.epoch || self.menu_open || self.dragging || !self.shown {
            return false;
        }
        self.shown = false;
        true
    }

    pub(crate) fn set_menu(&mut self, open: bool) {
        self.menu_open = open;
    }

    pub(crate) fn set_drag(&mut self, dragging: bool) {
        self.dragging = dragging;
    }

    pub(crate) fn dragging(&self) -> bool {
        self.dragging
    }

    pub(crate) fn shown(&self) -> bool {
        self.shown
    }
}

/// Eased slide between shown (0) and hidden (1). Retargeting starts from the
/// current value, so reversing mid-slide does not jump.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Slide {
    from: f32,
    to: f32,
    start: Instant,
}

impl Slide {
    const DURATION: Duration = Duration::from_millis(SLIDE_MS);

    pub(crate) fn at_rest(hidden: f32, now: Instant) -> Self {
        Self {
            from: hidden,
            to: hidden,
            start: now,
        }
    }

    pub(crate) fn retarget(&mut self, hidden: f32, now: Instant) {
        *self = Self {
            from: self.value(now),
            to: hidden,
            start: now,
        };
    }

    pub(crate) fn snap(&mut self, now: Instant) {
        *self = Self::at_rest(self.to, now);
    }

    fn progress(&self, now: Instant) -> f32 {
        let t = now.saturating_duration_since(self.start).as_secs_f32();
        (t / Self::DURATION.as_secs_f32()).min(1.)
    }

    pub(crate) fn value(&self, now: Instant) -> f32 {
        self.from + (self.to - self.from) * ease_in_out(self.progress(now))
    }

    pub(crate) fn done(&self, now: Instant) -> bool {
        self.from == self.to || self.progress(now) >= 1.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slide_reverses_from_current_value() {
        let t0 = Instant::now();
        let mut s = Slide::at_rest(0., t0);
        s.retarget(1., t0);
        let mid = t0 + Slide::DURATION / 4;
        let v = s.value(mid);
        assert!(v > 0. && v < 1., "{v}");
        s.retarget(0., mid);
        assert!((s.value(mid) - v).abs() < 1e-6);
        assert!(!s.done(mid));
        let end = mid + Slide::DURATION;
        assert!(s.done(end));
        assert_eq!(s.value(end), 0.);
    }

    #[test]
    fn hide_after_leave() {
        let mut r = Reveal::default();
        assert!(r.enter());
        let epoch = r.leave();
        assert!(r.shown());
        assert!(r.hide_if(epoch));
        assert!(!r.shown());
    }

    #[test]
    fn leave_then_enter_cancels_hide() {
        let mut r = Reveal::default();
        r.enter();
        let epoch = r.leave();
        r.enter();
        assert!(!r.hide_if(epoch));
        assert!(r.shown());
    }

    #[test]
    fn menu_blocks_hide() {
        let mut r = Reveal::default();
        r.enter();
        r.set_menu(true);
        let epoch = r.leave();
        assert!(!r.hide_if(epoch));
        assert!(r.shown());
        r.set_menu(false);
        let epoch = r.leave();
        assert!(r.hide_if(epoch));
    }

    #[test]
    fn drag_blocks_hide() {
        let mut r = Reveal::default();
        r.enter();
        r.set_drag(true);
        let epoch = r.leave();
        assert!(!r.hide_if(epoch));
        assert!(r.shown());
        r.set_drag(false);
        let epoch = r.leave();
        assert!(r.hide_if(epoch));
    }
}
