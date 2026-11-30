use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Step {
    Dim,
    ScreenOff,
    Lock,
    Suspend,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Dim,
    Undim,
    ScreensOff,
    ScreensOn,
    Lock,
    Suspend,
}

/// Pure idle state machine: maps idle/resume events to effects, deferring steps while inhibited.
#[derive(Debug, Default)]
pub struct Engine {
    pending: HashSet<Step>,
    dimmed: bool,
    screens_off: bool,
}

impl Engine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn idled(&mut self, step: Step, inhibited: bool) -> Vec<Effect> {
        if inhibited {
            self.pending.insert(step);
            return Vec::new();
        }
        self.pending.remove(&step);
        vec![match step {
            Step::Dim => {
                self.dimmed = true;
                Effect::Dim
            }
            Step::ScreenOff => {
                self.screens_off = true;
                Effect::ScreensOff
            }
            Step::Lock => Effect::Lock,
            Step::Suspend => Effect::Suspend,
        }]
    }

    pub fn resumed(&mut self, step: Step) -> Vec<Effect> {
        self.pending.remove(&step);
        match step {
            Step::Dim if std::mem::take(&mut self.dimmed) => vec![Effect::Undim],
            Step::ScreenOff => self.screens_on_after_sleep(),
            _ => Vec::new(),
        }
    }

    pub fn recheck(&mut self, inhibited: bool) -> Vec<Effect> {
        if inhibited {
            return Vec::new();
        }
        [Step::Dim, Step::ScreenOff, Step::Lock, Step::Suspend]
            .into_iter()
            .filter(|s| self.pending.contains(s))
            .collect::<Vec<_>>()
            .into_iter()
            .flat_map(|s| self.idled(s, false))
            .collect()
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn reset(&mut self) -> Vec<Effect> {
        let mut out = self.screens_on_after_sleep();
        if std::mem::take(&mut self.dimmed) {
            out.push(Effect::Undim);
        }
        self.pending.clear();
        out
    }

    pub fn screens_on_after_sleep(&mut self) -> Vec<Effect> {
        if std::mem::take(&mut self.screens_off) {
            vec![Effect::ScreensOn]
        } else {
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screens_on_after_sleep_only_once_and_only_if_off() {
        let mut e = Engine::new();
        assert!(e.screens_on_after_sleep().is_empty());
        e.idled(Step::ScreenOff, false);
        assert_eq!(e.screens_on_after_sleep(), vec![Effect::ScreensOn]);
        assert!(e.screens_on_after_sleep().is_empty());
    }

    #[test]
    fn idle_fires_effect() {
        let mut e = Engine::new();
        assert_eq!(e.idled(Step::Lock, false), vec![Effect::Lock]);
    }

    #[test]
    fn inhibited_step_is_pending_then_resume_clears() {
        let mut e = Engine::new();
        assert!(e.idled(Step::Dim, true).is_empty());
        assert!(e.has_pending());
        assert!(e.resumed(Step::Dim).is_empty());
        assert!(!e.has_pending());
    }

    #[test]
    fn pending_fires_after_inhibitor_clears() {
        let mut e = Engine::new();
        e.idled(Step::ScreenOff, true);
        e.idled(Step::Dim, true);
        assert!(e.recheck(true).is_empty());
        assert_eq!(e.recheck(false), vec![Effect::Dim, Effect::ScreensOff]);
        assert!(!e.has_pending());
    }

    #[test]
    fn resume_undoes_each_effect_once() {
        let mut e = Engine::new();
        e.idled(Step::Dim, false);
        e.idled(Step::ScreenOff, false);
        assert_eq!(e.resumed(Step::ScreenOff), vec![Effect::ScreensOn]);
        assert_eq!(e.resumed(Step::Dim), vec![Effect::Undim]);
        assert!(e.resumed(Step::Dim).is_empty());
    }

    #[test]
    fn reset_undoes_active_effects() {
        let mut e = Engine::new();
        e.idled(Step::Dim, false);
        e.idled(Step::ScreenOff, false);
        assert_eq!(e.reset(), vec![Effect::ScreensOn, Effect::Undim]);
        assert!(e.reset().is_empty());
    }

    #[test]
    fn lock_resume_is_noop() {
        let mut e = Engine::new();
        e.idled(Step::Lock, false);
        assert!(e.resumed(Step::Lock).is_empty());
    }
}
