use gpui::App;
use marka_audio::{Change, Origin, Target};
use marka_volume::changes;

use crate::show;
use crate::state::Osd;

pub(crate) fn to_osd(c: &Change, mic_muted: &mut Option<bool>) -> Option<Osd> {
    let prev_mic = (c.target == Target::Mic)
        .then(|| mic_muted.replace(c.muted))
        .flatten();
    if c.origin != Origin::Command || c.baseline {
        return None;
    }
    match c.target {
        Target::Speaker => Some(Osd::Volume {
            level: c.volume,
            muted: c.muted,
        }),
        Target::Mic => (prev_mic? != c.muted).then_some(Osd::MicMute(c.muted)),
    }
}

pub(crate) fn spawn(cx: &mut App) {
    let rx = changes(cx);
    cx.spawn(async move |cx| {
        let mut mic_muted = None;
        while let Ok(c) = rx.recv().await {
            if let Some(osd) = to_osd(&c, &mut mic_muted) {
                cx.update(|cx| show(osd, cx));
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(target: Target, volume: f32, muted: bool, origin: Origin, baseline: bool) -> Change {
        Change {
            target,
            volume,
            muted,
            origin,
            baseline,
        }
    }

    fn speaker(volume: f32, origin: Origin, baseline: bool) -> Change {
        change(Target::Speaker, volume, false, origin, baseline)
    }

    fn mic(muted: bool, origin: Origin, baseline: bool) -> Change {
        change(Target::Mic, 0.8, muted, origin, baseline)
    }

    #[test]
    fn speaker_shows_volume() {
        for level in [0.62, 1.3] {
            assert_eq!(
                to_osd(&speaker(level, Origin::Command, false), &mut None),
                Some(Osd::Volume {
                    level,
                    muted: false
                })
            );
        }
    }

    #[test]
    fn only_key_commands_show() {
        for origin in [Origin::Ui, Origin::External] {
            assert_eq!(to_osd(&speaker(0.5, origin, false), &mut None), None);
        }
        assert_eq!(
            to_osd(&speaker(0.5, Origin::Command, true), &mut None),
            None
        );
    }

    #[test]
    fn mic_only_on_mute_change() {
        let mut known = None;
        assert_eq!(
            to_osd(&mic(false, Origin::External, true), &mut known),
            None
        );
        assert_eq!(
            to_osd(&mic(false, Origin::External, false), &mut known),
            None
        );
        assert_eq!(
            to_osd(&mic(true, Origin::Command, false), &mut known),
            Some(Osd::MicMute(true))
        );
        assert_eq!(to_osd(&mic(true, Origin::Command, false), &mut known), None);

        let mut known = None;
        assert_eq!(to_osd(&mic(false, Origin::Ui, false), &mut known), None);
        assert_eq!(
            to_osd(&mic(false, Origin::Command, false), &mut known),
            None
        );
        assert_eq!(
            to_osd(&mic(true, Origin::External, false), &mut known),
            None
        );
    }
}
