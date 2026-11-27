use std::time::Duration;

use marka_notifd::model::SoundReq;

pub(crate) const HIDE_AFTER: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq)]
pub enum Osd {
    Volume { level: f32, muted: bool },
    Brightness(f32),
    MicMute(bool),
    CapsLock(bool),
    Layout { name: String, code: String },
    Battery { percent: f64, event: BatteryEvent },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatteryEvent {
    Plugged,
    Unplugged,
    Low,
    Critical,
}

#[derive(Default)]
pub(crate) struct OsdState {
    card: Option<Osd>,
    volume_muted: Option<bool>,
}

impl OsdState {
    pub(crate) fn show(&mut self, osd: Osd) -> Option<SoundReq> {
        let sound = self.sound(&osd);
        if let Osd::Volume { muted, .. } = &osd {
            self.volume_muted = Some(*muted);
        }
        self.card = Some(osd);
        sound
    }

    pub(crate) fn card(&self) -> Option<&Osd> {
        self.card.as_ref()
    }

    pub(crate) fn hide(&mut self) {
        self.card = None;
    }

    fn sound(&self, osd: &Osd) -> Option<SoundReq> {
        let named = |n: &str| Some(SoundReq::Named(n.into()));
        match osd {
            Osd::Volume { muted: true, .. } => None,
            // Unmuting is a toggle, not a level change: stay silent.
            Osd::Volume { muted: false, .. } if self.volume_muted == Some(true) => None,
            // One level-change sound for both, distinct from the notification chime.
            Osd::Volume { .. } | Osd::Brightness(_) => named("audio-volume-change"),
            Osd::Battery { event, .. } => match event {
                BatteryEvent::Plugged => named("power-plug"),
                BatteryEvent::Unplugged => named("power-unplug"),
                BatteryEvent::Low | BatteryEvent::Critical => named("dialog-warning"),
            },
            Osd::MicMute(_) | Osd::CapsLock(_) | Osd::Layout { .. } => None,
        }
    }
}

pub(crate) fn should_show(from_ui: bool, baseline: bool) -> bool {
    !from_ui && !baseline
}

#[derive(Default)]
pub(crate) struct LevelTracker {
    last: Option<u32>,
}

impl LevelTracker {
    pub(crate) fn observe(&mut self, raw: u32, from_ui: bool) -> bool {
        let prev = self.last.replace(raw);
        prev != Some(raw) && should_show(from_ui, prev.is_none())
    }
}

#[derive(Default)]
pub(crate) struct BatteryTracker {
    on_battery: Option<bool>,
    fired: u32,
}

fn warning_rank(warning: u32) -> u32 {
    match warning {
        4.. => 2,
        3 => 1,
        _ => 0,
    }
}

impl BatteryTracker {
    pub(crate) fn observe(&mut self, on_battery: bool, warning: u32) -> Option<BatteryEvent> {
        let rank = warning_rank(warning);
        let Some(prev) = self.on_battery.replace(on_battery) else {
            self.fired = rank;
            return None;
        };
        if prev != on_battery {
            self.fired = rank;
            return Some(if on_battery {
                BatteryEvent::Unplugged
            } else {
                BatteryEvent::Plugged
            });
        }
        if rank <= self.fired {
            return None;
        }
        self.fired = rank;
        Some(if rank == 2 {
            BatteryEvent::Critical
        } else {
            BatteryEvent::Low
        })
    }
}

#[derive(Default)]
pub(crate) struct LayoutTracker {
    last: Option<String>,
}

impl LayoutTracker {
    pub(crate) fn rebaseline(&mut self, name: Option<String>) {
        self.last = name;
    }

    pub(crate) fn observe(&mut self, name: &str) -> bool {
        if self.last.as_deref() == Some(name) {
            return false;
        }
        self.last = Some(name.to_owned());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(n: &str) -> Option<SoundReq> {
        Some(SoundReq::Named(n.into()))
    }

    #[test]
    fn show_replaces_card() {
        let mut s = OsdState::default();
        s.show(Osd::Brightness(0.2));
        s.show(Osd::CapsLock(true));
        assert_eq!(s.card(), Some(&Osd::CapsLock(true)));
        s.hide();
        assert_eq!(s.card(), None);
    }

    #[test]
    fn sounds() {
        let layout = Osd::Layout {
            name: "English (US)".into(),
            code: "us".into(),
        };
        let battery = |event| Osd::Battery {
            percent: 50.0,
            event,
        };
        let rows = [
            (
                Osd::Volume {
                    level: 0.5,
                    muted: false,
                },
                named("audio-volume-change"),
            ),
            (
                Osd::Volume {
                    level: 1.3,
                    muted: false,
                },
                named("audio-volume-change"),
            ),
            (
                Osd::Volume {
                    level: 0.5,
                    muted: true,
                },
                None,
            ),
            (Osd::Brightness(0.5), named("audio-volume-change")),
            (battery(BatteryEvent::Plugged), named("power-plug")),
            (battery(BatteryEvent::Unplugged), named("power-unplug")),
            (battery(BatteryEvent::Low), named("dialog-warning")),
            (battery(BatteryEvent::Critical), named("dialog-warning")),
            (Osd::MicMute(true), None),
            (Osd::CapsLock(true), None),
            (layout, None),
        ];
        for (osd, want) in rows {
            assert_eq!(OsdState::default().show(osd.clone()), want, "{osd:?}");
        }
    }

    #[test]
    fn unmute_toggle_silent() {
        for hide_between in [false, true] {
            let mut s = OsdState::default();
            assert_eq!(
                s.show(Osd::Volume {
                    level: 0.5,
                    muted: true
                }),
                None
            );
            if hide_between {
                s.hide();
            }
            assert_eq!(
                s.show(Osd::Volume {
                    level: 0.5,
                    muted: false
                }),
                None
            );
            assert_eq!(
                s.show(Osd::Volume {
                    level: 0.55,
                    muted: false
                }),
                named("audio-volume-change")
            );
        }
    }

    #[test]
    fn origin_rule() {
        assert!(!should_show(true, false));
        assert!(!should_show(false, true));
        assert!(should_show(false, false));
    }

    #[test]
    fn same_value_ignored() {
        let mut t = LevelTracker::default();
        assert!(!t.observe(50, false));
        assert!(!t.observe(50, false));
        assert!(t.observe(60, false));
        assert!(!t.observe(70, true));
        assert!(!t.observe(70, false));
    }

    #[test]
    fn baseline_never_fires() {
        assert_eq!(BatteryTracker::default().observe(true, 4), None);
    }

    #[test]
    fn plug_unplug_fire_once() {
        let mut t = BatteryTracker::default();
        assert_eq!(t.observe(true, 1), None);
        assert_eq!(t.observe(false, 1), Some(BatteryEvent::Plugged));
        assert_eq!(t.observe(false, 1), None);
        assert_eq!(t.observe(true, 1), Some(BatteryEvent::Unplugged));
        assert_eq!(t.observe(true, 1), None);
    }

    #[test]
    fn low_once_per_descent_then_critical() {
        let mut t = BatteryTracker::default();
        assert_eq!(t.observe(true, 1), None);
        assert_eq!(t.observe(true, 3), Some(BatteryEvent::Low));
        assert_eq!(t.observe(true, 3), None);
        assert_eq!(t.observe(true, 1), None);
        assert_eq!(t.observe(true, 3), None);
        assert_eq!(t.observe(true, 4), Some(BatteryEvent::Critical));
        assert_eq!(t.observe(true, 5), None);
    }

    #[test]
    fn reset_on_plug() {
        let mut t = BatteryTracker::default();
        t.observe(true, 1);
        assert_eq!(t.observe(true, 3), Some(BatteryEvent::Low));
        assert_eq!(t.observe(false, 1), Some(BatteryEvent::Plugged));
        assert_eq!(t.observe(true, 1), Some(BatteryEvent::Unplugged));
        assert_eq!(t.observe(true, 3), Some(BatteryEvent::Low));
    }

    #[test]
    fn baseline_low_then_critical() {
        let mut t = BatteryTracker::default();
        assert_eq!(t.observe(true, 3), None);
        assert_eq!(t.observe(true, 3), None);
        assert_eq!(t.observe(true, 4), Some(BatteryEvent::Critical));
    }

    #[test]
    fn layout_once_and_reconnect_rebaselines() {
        let mut t = LayoutTracker::default();
        t.rebaseline(Some("English (US)".into()));
        assert!(!t.observe("English (US)"));
        assert!(t.observe("English (US, intl., with dead keys)"));
        assert!(!t.observe("English (US, intl., with dead keys)"));
        t.rebaseline(Some("English (US)".into()));
        assert!(!t.observe("English (US)"));
        t.rebaseline(None);
        assert!(t.observe("English (US)"));
    }
}
