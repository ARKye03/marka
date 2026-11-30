pub mod daemon;
pub mod dim;
pub mod engine;
pub mod wayland;

use std::time::Duration;

use engine::Step;
use marka_settings::IdleSettings;

pub fn steps(s: &IdleSettings) -> Vec<(Step, Duration)> {
    [
        (Step::Dim, s.dim),
        (Step::ScreenOff, s.screen_off),
        (Step::Lock, s.lock),
        (Step::Suspend, s.suspend),
    ]
    .into_iter()
    .filter(|(_, st)| st.enabled)
    .map(|(step, st)| (step, Duration::from_secs(u64::from(st.after) * 60)))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_skip_disabled() {
        let s = IdleSettings::default();
        let v = steps(&s);
        assert_eq!(v.len(), 3);
        assert_eq!(v[0], (Step::Dim, Duration::from_secs(240)));
        assert!(v.iter().all(|(st, _)| *st != Step::Suspend));
    }
}
