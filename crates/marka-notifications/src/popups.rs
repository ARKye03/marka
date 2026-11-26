use std::time::{Duration, Instant};

use marka_notifd::model::{SoundReq, Urgency};

pub const MAX_VISIBLE: usize = 5;
pub const ANIM: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Entering(Instant),
    Shown,
    Leaving(Instant),
}

#[derive(Clone, Debug)]
pub struct Popup {
    pub id: u32,
    /// Unique per insertion: a stable element key even when an id repeats.
    pub seq: u64,
    pub phase: Phase,
    deadline: Option<Instant>,
    remaining: Option<Duration>,
    hovered: bool,
}

impl Popup {
    fn is_leaving(&self) -> bool {
        matches!(self.phase, Phase::Leaving(_))
    }

    fn leave(&mut self, now: Instant) {
        self.phase = Phase::Leaving(now);
        self.deadline = None;
        self.remaining = None;
        self.hovered = false;
    }

    fn wake(&self) -> Option<Instant> {
        let anim_end = match self.phase {
            Phase::Entering(t) | Phase::Leaving(t) => t.checked_add(ANIM),
            Phase::Shown => None,
        };
        [anim_end, self.deadline].into_iter().flatten().min()
    }
}

fn anim_running(since: Instant, now: Instant) -> bool {
    now.saturating_duration_since(since) < ANIM
}

#[derive(Default)]
pub struct Popups {
    items: Vec<Popup>,
    next_seq: u64,
}

impl Popups {
    pub fn show(&mut self, id: u32, timeout: Option<Duration>, now: Instant) {
        if let Some(p) = self
            .items
            .iter_mut()
            .find(|p| p.id == id && !p.is_leaving())
        {
            if p.hovered {
                p.remaining = timeout;
            } else {
                p.deadline = timeout.and_then(|t| now.checked_add(t));
            }
            return;
        }

        self.items.retain(|p| p.id != id);
        self.next_seq += 1;
        self.items.insert(
            0,
            Popup {
                id,
                seq: self.next_seq,
                phase: Phase::Entering(now),
                deadline: timeout.and_then(|t| now.checked_add(t)),
                remaining: None,
                hovered: false,
            },
        );

        let mut visible = self.items.iter().filter(|p| !p.is_leaving()).count();
        for p in self.items.iter_mut().rev() {
            if visible <= MAX_VISIBLE {
                break;
            }
            if !p.is_leaving() {
                p.leave(now);
                visible -= 1;
            }
        }
    }

    pub fn hover(&mut self, id: u32, hovered: bool, now: Instant) {
        let Some(p) = self
            .items
            .iter_mut()
            .find(|p| p.id == id && !p.is_leaving())
        else {
            return;
        };
        if p.hovered == hovered {
            return;
        }
        p.hovered = hovered;
        if hovered {
            p.remaining = p.deadline.map(|d| d.saturating_duration_since(now));
            p.deadline = None;
        } else {
            p.deadline = p.remaining.take().and_then(|r| now.checked_add(r));
        }
    }

    pub fn dismiss(&mut self, id: u32, now: Instant) {
        if let Some(p) = self
            .items
            .iter_mut()
            .find(|p| p.id == id && !p.is_leaving())
        {
            p.leave(now);
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn tick(&mut self, now: Instant) {
        self.items.retain(|p| match p.phase {
            Phase::Leaving(t) => anim_running(t, now),
            _ => true,
        });
        for p in &mut self.items {
            if let Phase::Entering(t) = p.phase
                && !anim_running(t, now)
            {
                p.phase = Phase::Shown;
            }
            if p.deadline.is_some_and(|d| d <= now) {
                p.leave(now);
            }
        }
    }

    pub fn next_wake(&self, now: Instant) -> Option<Instant> {
        self.items
            .iter()
            .filter_map(Popup::wake)
            .min()
            .map(|t| t.max(now))
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.items.iter().any(|p| match p.phase {
            Phase::Entering(t) | Phase::Leaving(t) => anim_running(t, now),
            Phase::Shown => false,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Popup> {
        self.items.iter()
    }

    /// On screen and not leaving.
    pub fn is_shown(&self, id: u32) -> bool {
        self.items.iter().any(|p| p.id == id && !p.is_leaving())
    }

    pub fn ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.items.iter().map(|p| p.id)
    }
}

pub fn should_popup(urgency: Urgency, dnd: bool, center_open: bool) -> bool {
    !center_open && (!dnd || urgency == Urgency::Critical)
}

/// `updating`: an in-place replace of a popup still on screen, e.g. an OSD-style `-r` update.
pub fn should_sound(sound: &SoundReq, dnd: bool, updating: bool) -> bool {
    !dnd && !updating && !matches!(sound, SoundReq::Suppressed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: fn(u64) -> Duration = Duration::from_secs;
    const MS: fn(u64) -> Duration = Duration::from_millis;

    fn phase_of(p: &Popups, id: u32) -> Option<Phase> {
        p.iter().find(|x| x.id == id).map(|x| x.phase)
    }

    fn is_leaving(p: &Popups, id: u32) -> bool {
        matches!(phase_of(p, id), Some(Phase::Leaving(_)))
    }

    #[test]
    fn expires_after_timeout() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, Some(S(5)), t0);
        p.tick(t0 + S(5));
        assert!(is_leaving(&p, 1));
        p.tick(t0 + S(5) + MS(200));
        assert!(p.is_empty());
    }

    #[test]
    fn never_expires_when_none() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, None, t0);
        p.tick(t0 + S(3600));
        assert_eq!(phase_of(&p, 1), Some(Phase::Shown));
    }

    #[test]
    fn hover_pauses() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, Some(S(5)), t0);
        p.hover(1, true, t0 + S(4));
        p.tick(t0 + S(10));
        assert_eq!(phase_of(&p, 1), Some(Phase::Shown));
        p.hover(1, false, t0 + S(10));
        p.tick(t0 + S(10) + MS(900));
        assert_eq!(phase_of(&p, 1), Some(Phase::Shown));
        p.tick(t0 + S(11) + MS(100));
        assert!(is_leaving(&p, 1));
    }

    #[test]
    fn max_five_visible() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        for id in 1..=7 {
            p.show(id, Some(S(5)), t0);
        }
        let visible = p
            .iter()
            .filter(|x| !matches!(x.phase, Phase::Leaving(_)))
            .count();
        assert_eq!(visible, 5);
        assert!(is_leaving(&p, 1));
        assert!(is_leaving(&p, 2));
        assert!(!is_leaving(&p, 3));
    }

    #[test]
    fn burst_of_fifty_keeps_five() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        for id in 1..=50 {
            p.show(id, Some(S(5)), t0);
        }
        let visible: Vec<u32> = p
            .iter()
            .filter(|x| !matches!(x.phase, Phase::Leaving(_)))
            .map(|x| x.id)
            .collect();
        assert_eq!(visible, vec![50, 49, 48, 47, 46]);
        p.tick(t0 + ANIM);
        assert_eq!(p.ids().count(), 5);
    }

    #[test]
    fn replace_visible_resets_timer() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, Some(S(5)), t0);
        p.tick(t0 + S(1));
        p.show(1, Some(S(5)), t0 + S(4));
        p.tick(t0 + S(6));
        assert_eq!(phase_of(&p, 1), Some(Phase::Shown));
        assert_eq!(p.ids().count(), 1);
        p.tick(t0 + S(9));
        assert!(is_leaving(&p, 1));
    }

    #[test]
    fn replace_visible_keeps_entering_phase_start() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, Some(S(5)), t0);
        p.show(1, Some(S(5)), t0 + MS(100));
        assert_eq!(phase_of(&p, 1), Some(Phase::Entering(t0)));
    }

    #[test]
    fn replace_while_hovered_resets_remaining() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, Some(S(5)), t0);
        p.hover(1, true, t0 + S(4));
        p.show(1, Some(S(5)), t0 + S(5));
        p.hover(1, false, t0 + S(6));
        p.tick(t0 + S(10));
        assert_eq!(phase_of(&p, 1), Some(Phase::Shown));
        p.tick(t0 + S(11));
        assert!(is_leaving(&p, 1));
    }

    #[test]
    fn replace_after_expiry_shows_again() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, Some(S(1)), t0);
        p.tick(t0 + S(1));
        p.tick(t0 + S(2));
        assert!(p.is_empty());
        p.show(1, Some(S(1)), t0 + S(3));
        assert_eq!(phase_of(&p, 1), Some(Phase::Entering(t0 + S(3))));
    }

    #[test]
    fn show_while_leaving_is_fresh() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, Some(S(5)), t0);
        p.dismiss(1, t0 + S(1));
        assert!(is_leaving(&p, 1));
        p.show(1, Some(S(5)), t0 + S(1) + MS(50));
        assert_eq!(p.ids().count(), 1);
        assert_eq!(phase_of(&p, 1), Some(Phase::Entering(t0 + S(1) + MS(50))));
        p.tick(t0 + S(2));
        assert_eq!(phase_of(&p, 1), Some(Phase::Shown));
    }

    #[test]
    fn next_wake_none_when_idle() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        assert_eq!(p.next_wake(t0), None);
        p.show(1, None, t0);
        p.tick(t0 + ANIM);
        assert_eq!(p.next_wake(t0 + ANIM), None);
        assert!(!p.animating(t0 + ANIM));
    }

    #[test]
    fn next_wake_reports_earliest() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, Some(S(5)), t0);
        assert_eq!(p.next_wake(t0), Some(t0 + ANIM));
        assert!(p.animating(t0));
        p.tick(t0 + ANIM);
        assert_eq!(p.next_wake(t0 + ANIM), Some(t0 + S(5)));
    }

    #[test]
    fn next_wake_none_while_hovered_shown() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, Some(S(5)), t0);
        p.tick(t0 + ANIM);
        p.hover(1, true, t0 + S(1));
        assert_eq!(p.next_wake(t0 + S(1)), None);
    }

    #[test]
    fn next_wake_never_before_now() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, Some(S(1)), t0);
        assert_eq!(p.next_wake(t0 + S(10)), Some(t0 + S(10)));
    }

    #[test]
    fn leaving_removed_after_anim() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, None, t0);
        p.tick(t0 + S(1));
        p.dismiss(1, t0 + S(1));
        assert!(p.animating(t0 + S(1)));
        assert_eq!(p.next_wake(t0 + S(1)), Some(t0 + S(1) + ANIM));
        p.tick(t0 + S(1) + MS(199));
        assert!(!p.is_empty());
        p.tick(t0 + S(1) + ANIM);
        assert!(p.is_empty());
        assert_eq!(p.next_wake(t0 + S(2)), None);
    }

    #[test]
    fn dismiss_unknown_is_noop() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.dismiss(9, t0);
        assert!(p.is_empty());
        p.show(1, None, t0);
        p.dismiss(9, t0);
        assert!(!is_leaving(&p, 1));
    }

    #[test]
    fn dismiss_leaving_does_not_restart_anim() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, None, t0);
        p.dismiss(1, t0 + S(1));
        p.dismiss(1, t0 + S(1) + MS(150));
        assert_eq!(phase_of(&p, 1), Some(Phase::Leaving(t0 + S(1))));
    }

    #[test]
    fn unhover_after_remaining_elapsed_expires_promptly() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, Some(S(5)), t0);
        p.hover(1, true, t0 + S(5) + MS(1));
        p.hover(1, false, t0 + S(20));
        p.tick(t0 + S(20));
        assert!(is_leaving(&p, 1));
    }

    #[test]
    fn hover_is_idempotent() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, Some(S(5)), t0);
        p.hover(1, true, t0 + S(1));
        p.hover(1, true, t0 + S(3));
        p.hover(1, false, t0 + S(10));
        p.tick(t0 + S(13));
        assert_eq!(phase_of(&p, 1), Some(Phase::Shown));
        p.tick(t0 + S(14));
        assert!(is_leaving(&p, 1));
    }

    #[test]
    fn hover_unknown_is_noop() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.hover(3, true, t0);
        p.hover(3, false, t0);
        assert!(p.is_empty());
    }

    #[test]
    fn hover_with_no_timeout_stays() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, None, t0);
        p.hover(1, true, t0);
        p.hover(1, false, t0 + S(1));
        p.tick(t0 + S(100));
        assert_eq!(phase_of(&p, 1), Some(Phase::Shown));
    }

    #[test]
    fn tick_with_earlier_instant_does_not_panic() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, Some(S(5)), t0 + S(10));
        p.tick(t0);
        p.hover(1, true, t0);
        p.hover(1, false, t0);
        assert_eq!(p.ids().count(), 1);
        assert!(p.next_wake(t0).is_some());
    }

    #[test]
    fn huge_timeout_does_not_panic() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, Some(Duration::MAX), t0);
        p.tick(t0 + S(1));
        p.hover(1, true, t0 + S(1));
        p.hover(1, false, t0 + S(2));
        p.tick(t0 + S(3));
        assert_eq!(phase_of(&p, 1), Some(Phase::Shown));
    }

    #[test]
    fn clear_drops_all() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, None, t0);
        p.show(2, None, t0);
        p.clear();
        assert!(p.is_empty());
        assert_eq!(p.next_wake(t0), None);
    }

    #[test]
    fn seq_is_unique_per_insertion() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, None, t0);
        let first = p.iter().next().unwrap().seq;
        p.show(1, None, t0);
        assert_eq!(
            p.iter().next().unwrap().seq,
            first,
            "in-place replace keeps seq"
        );
        p.dismiss(1, t0);
        p.show(1, None, t0);
        p.show(2, None, t0);
        let seqs: Vec<u64> = p.iter().map(|x| x.seq).collect();
        assert_eq!(seqs.len(), 2);
        assert!(seqs.iter().all(|&s| s != first) && seqs[0] != seqs[1]);
    }

    #[test]
    fn newest_first_order() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        p.show(1, None, t0);
        p.show(2, None, t0);
        p.show(3, None, t0);
        assert_eq!(p.ids().collect::<Vec<_>>(), vec![3, 2, 1]);
    }

    #[test]
    fn leaving_does_not_count_toward_max() {
        let t0 = Instant::now();
        let mut p = Popups::default();
        for id in 1..=5 {
            p.show(id, None, t0);
        }
        p.dismiss(5, t0);
        p.show(6, None, t0);
        let leaving = p
            .iter()
            .filter(|x| matches!(x.phase, Phase::Leaving(_)))
            .count();
        assert_eq!(leaving, 1);
        assert!(is_leaving(&p, 5));
        assert!(!is_leaving(&p, 1));
    }

    #[test]
    fn gating() {
        assert!(!should_popup(Urgency::Normal, true, false));
        assert!(should_popup(Urgency::Critical, true, false));
        assert!(!should_popup(Urgency::Critical, false, true));
        assert!(should_popup(Urgency::Low, false, false));
        assert!(!should_sound(&SoundReq::Default, true, false));
        assert!(!should_sound(&SoundReq::Suppressed, false, false));
        assert!(should_sound(&SoundReq::Default, false, false));
        assert!(should_sound(&SoundReq::Named("x".into()), false, false));
        assert!(!should_sound(&SoundReq::Default, false, true));
    }
}
