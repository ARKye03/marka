use marka_audio::{MAX_BOOST, MAX_NORMAL, Snapshot, Status, Target};

pub(crate) fn max_for(boost: bool) -> f32 {
    if boost { MAX_BOOST } else { MAX_NORMAL }
}

pub(crate) fn percent(volume: f32) -> String {
    format!("{}%", (volume * 100.0).round())
}

pub(crate) fn degraded(s: &Snapshot) -> bool {
    s.status != Status::Ready
}

pub(crate) fn tile_status(s: &Snapshot) -> String {
    if degraded(s) {
        return "Unavailable".into();
    }
    match s.default_device(Target::Speaker) {
        None => "No output".into(),
        Some(d) if d.muted => "Muted".into(),
        Some(d) => percent(d.volume),
    }
}

pub(crate) fn tile_active(s: &Snapshot) -> bool {
    !degraded(s) && s.default_device(Target::Speaker).is_some_and(|d| !d.muted)
}

pub(crate) fn tooltip(s: &Snapshot) -> String {
    if degraded(s) {
        return "Audio unavailable".into();
    }
    match s.default_device(Target::Speaker) {
        None => "No output".into(),
        Some(d) if d.muted => "Muted".into(),
        Some(d) => format!("Volume {}", percent(d.volume)),
    }
}

pub(crate) fn level_icon(s: &Snapshot) -> &'static str {
    let sink = s.default_device(Target::Speaker).filter(|_| !degraded(s));
    match sink {
        Some(d) if !d.muted && d.volume > 0.0 => {
            if d.volume < 0.5 {
                "icons/volume-low.svg"
            } else {
                "icons/volume.svg"
            }
        }
        _ => "icons/volume-mute.svg",
    }
}

#[cfg(test)]
mod tests {
    use marka_audio::Device;

    use super::*;

    fn snap(status: Status, sink: Option<(f32, bool)>) -> Snapshot {
        Snapshot {
            status,
            sinks: sink
                .map(|(volume, muted)| Device {
                    index: 1,
                    name: "out".into(),
                    description: String::new(),
                    icon: None,
                    volume,
                    muted,
                    channels: 2,
                })
                .into_iter()
                .collect(),
            default_sink: sink.map(|_| "out".into()),
            ..Snapshot::default()
        }
    }

    #[test]
    fn tile_status_text() {
        assert_eq!(tile_status(&snap(Status::Connecting, None)), "Unavailable");
        assert_eq!(
            tile_status(&snap(Status::Unavailable, Some((0.5, false)))),
            "Unavailable"
        );
        assert_eq!(
            tile_status(&snap(Status::Ready, Some((0.64, false)))),
            "64%"
        );
        assert_eq!(
            tile_status(&snap(Status::Ready, Some((0.64, true)))),
            "Muted"
        );
        assert_eq!(tile_status(&snap(Status::Ready, None)), "No output");
        assert!(tile_active(&snap(Status::Ready, Some((0.64, false)))));
        assert!(!tile_active(&snap(Status::Ready, Some((0.64, true)))));
        assert!(!tile_active(&snap(Status::Ready, None)));
        assert!(!tile_active(&snap(Status::Connecting, Some((0.64, false)))));
    }

    #[test]
    fn tooltip_text() {
        assert_eq!(
            tooltip(&snap(Status::Ready, Some((0.42, false)))),
            "Volume 42%"
        );
        assert_eq!(tooltip(&snap(Status::Ready, Some((0.42, true)))), "Muted");
        assert_eq!(
            tooltip(&snap(Status::Unavailable, None)),
            "Audio unavailable"
        );
        assert_eq!(tooltip(&snap(Status::Ready, None)), "No output");
    }

    #[test]
    fn icon_by_level() {
        let icon = |status, sink| level_icon(&snap(status, sink));
        assert_eq!(
            icon(Status::Ready, Some((0.0, false))),
            "icons/volume-mute.svg"
        );
        assert_eq!(
            icon(Status::Ready, Some((0.3, false))),
            "icons/volume-low.svg"
        );
        assert_eq!(icon(Status::Ready, Some((0.8, false))), "icons/volume.svg");
        assert_eq!(
            icon(Status::Ready, Some((0.8, true))),
            "icons/volume-mute.svg"
        );
        assert_eq!(
            icon(Status::Unavailable, Some((0.8, false))),
            "icons/volume-mute.svg"
        );
        assert_eq!(icon(Status::Ready, None), "icons/volume-mute.svg");
    }

    #[test]
    fn max_for_boost() {
        assert_eq!(max_for(false), 1.0);
        assert_eq!(max_for(true), 1.5);
    }
}
