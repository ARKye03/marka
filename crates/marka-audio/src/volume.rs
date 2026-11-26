use libpulse_binding::volume::{ChannelVolumes, Volume};

pub const MAX_NORMAL: f32 = 1.0;
pub const MAX_BOOST: f32 = 1.5;

pub(crate) fn fraction(cv: &ChannelVolumes) -> f32 {
    cv.max().0 as f32 / Volume::NORMAL.0 as f32
}

pub(crate) fn to_volume(f: f32) -> Volume {
    Volume((f.max(0.0) * Volume::NORMAL.0 as f32).round() as u32)
}

pub(crate) fn scaled(mut cv: ChannelVolumes, target: f32, max: f32) -> ChannelVolumes {
    cv.scale(to_volume(target.clamp(0.0, max)));
    cv
}

pub(crate) fn stepped(mut cv: ChannelVolumes, delta: f32, max: f32) -> ChannelVolumes {
    if delta > 0.0 {
        if fraction(&cv) < max {
            cv.inc_clamp(to_volume(delta), to_volume(max));
        }
    } else if delta < 0.0 {
        cv.decrease(to_volume(-delta));
    }
    cv
}

pub fn display_fraction(volume: f32, max: f32) -> f32 {
    if max <= 0.0 {
        0.0
    } else {
        (volume / max).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cv(levels: &[f32]) -> ChannelVolumes {
        let mut cv = ChannelVolumes::default();
        cv.set_len(levels.len() as u8);
        for (slot, l) in cv.get_mut().iter_mut().zip(levels) {
            *slot = to_volume(*l);
        }
        cv
    }

    fn levels(cv: &ChannelVolumes) -> Vec<f32> {
        cv.get()
            .iter()
            .map(|v| v.0 as f32 / Volume::NORMAL.0 as f32)
            .collect()
    }

    fn close(a: &[f32], b: &[f32]) {
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b) {
            assert!((x - y).abs() < 1e-3, "{a:?} != {b:?}");
        }
    }

    #[test]
    fn fraction_round_trip() {
        assert!((fraction(&cv(&[0.42, 0.42])) - 0.42).abs() < 1e-3);
        assert_eq!(to_volume(1.0), Volume::NORMAL);
    }

    #[test]
    fn scaled_keeps_balance() {
        close(&levels(&scaled(cv(&[0.5, 1.0]), 0.5, 1.0)), &[0.25, 0.5]);
        close(&levels(&scaled(cv(&[0.0, 0.0]), 0.3, 1.0)), &[0.3, 0.3]);
    }

    #[test]
    fn scaled_clamps_to_max() {
        close(&levels(&scaled(cv(&[0.5, 0.5]), 1.3, 1.0)), &[1.0, 1.0]);
        close(&levels(&scaled(cv(&[0.5, 0.5]), 1.3, 1.5)), &[1.3, 1.3]);
        close(&levels(&scaled(cv(&[0.5, 0.5]), -0.2, 1.0)), &[0.0, 0.0]);
    }

    #[test]
    fn step_at_bounds() {
        close(&levels(&stepped(cv(&[0.98]), 0.05, 1.0)), &[1.0]);
        close(&levels(&stepped(cv(&[0.02]), -0.05, 1.0)), &[0.0]);
        close(&levels(&stepped(cv(&[0.5]), 0.10, 1.0)), &[0.6]);
        close(&levels(&stepped(cv(&[1.45]), 0.10, 1.5)), &[1.5]);
    }

    #[test]
    fn step_up_above_max_keeps_level() {
        close(&levels(&stepped(cv(&[1.4]), 0.05, 1.0)), &[1.4]);
        close(&levels(&stepped(cv(&[1.4]), -0.05, 1.0)), &[1.35]);
    }

    #[test]
    fn display_pinned() {
        assert_eq!(display_fraction(1.4, 1.0), 1.0);
        assert_eq!(display_fraction(0.75, 1.5), 0.5);
        assert_eq!(display_fraction(0.3, 0.0), 0.0);
    }
}
