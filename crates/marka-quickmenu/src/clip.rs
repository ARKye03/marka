use marka_system::ClipState;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ClipUi {
    pub state: Option<ClipState>,
    pub busy: bool,
    pub failed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TileView {
    pub status: &'static str,
    pub active: bool,
    pub disabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Toggle {
    Pause,
    Resume,
    Start,
}

pub(crate) fn apply_read(ui: &mut ClipUi, read: Result<ClipState, ()>) {
    match read {
        Ok(s) => {
            ui.state = Some(s);
            ui.failed = false;
        }
        Err(()) => ui.failed = true,
    }
}

pub(crate) fn tile_view(ui: &ClipUi) -> TileView {
    let (status, active, disabled) = match ui.state {
        _ if ui.busy => ("…", false, true),
        _ if ui.failed => ("Error", false, false),
        None => ("…", false, true),
        Some(ClipState::Recording) => ("On", true, false),
        Some(ClipState::Paused) => ("Paused", false, false),
        Some(ClipState::Unavailable) => ("Unavailable", false, true),
        Some(ClipState::NotRunning) => ("Not running", false, false),
    };
    TileView {
        status,
        active,
        disabled,
    }
}

pub(crate) fn toggle_action(ui: &ClipUi) -> Option<Toggle> {
    if ui.busy {
        return None;
    }
    if ui.failed {
        return Some(Toggle::Start);
    }
    match ui.state? {
        ClipState::Recording => Some(Toggle::Pause),
        ClipState::Paused => Some(Toggle::Resume),
        ClipState::NotRunning => Some(Toggle::Start),
        ClipState::Unavailable => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ClipState::*;

    fn ui(state: Option<ClipState>, busy: bool, failed: bool) -> ClipUi {
        ClipUi {
            state,
            busy,
            failed,
        }
    }

    #[test]
    fn tile_table() {
        let table = [
            (ui(None, false, false), "…", false, true),
            (ui(Some(Recording), true, false), "…", false, true),
            (ui(None, true, false), "…", false, true),
            (ui(Some(Recording), false, true), "Error", false, false),
            (ui(Some(NotRunning), false, true), "Error", false, false),
            (ui(None, false, true), "Error", false, false),
            (ui(None, true, true), "…", false, true),
            (ui(Some(Recording), false, false), "On", true, false),
            (ui(Some(Paused), false, false), "Paused", false, false),
            (
                ui(Some(Unavailable), false, false),
                "Unavailable",
                false,
                true,
            ),
            (
                ui(Some(NotRunning), false, false),
                "Not running",
                false,
                false,
            ),
        ];
        for (ui, status, active, disabled) in table {
            let want = TileView {
                status,
                active,
                disabled,
            };
            assert_eq!(tile_view(&ui), want, "{ui:?}");
        }
    }

    #[test]
    fn successful_read_clears_failed() {
        let mut u = ui(Some(NotRunning), false, true);
        apply_read(&mut u, Ok(Recording));
        assert_eq!(u, ui(Some(Recording), false, false));
    }

    #[test]
    fn failed_read_keeps_state_and_marks_failed() {
        let mut u = ui(Some(Paused), false, false);
        apply_read(&mut u, Err(()));
        assert_eq!(u, ui(Some(Paused), false, true));
    }

    #[test]
    fn tile_unavailable_without_bus() {
        let v = tile_view(&ui(Some(Unavailable), false, false));
        assert_eq!(v.status, "Unavailable");
        assert!(v.disabled);
    }

    #[test]
    fn toggle_recording_pauses() {
        let a = toggle_action(&ui(Some(Recording), false, false));
        assert_eq!(a, Some(Toggle::Pause));
    }

    #[test]
    fn toggle_paused_resumes() {
        let a = toggle_action(&ui(Some(Paused), false, false));
        assert_eq!(a, Some(Toggle::Resume));
    }

    #[test]
    fn toggle_not_running_starts() {
        let a = toggle_action(&ui(Some(NotRunning), false, false));
        assert_eq!(a, Some(Toggle::Start));
    }

    #[test]
    fn toggle_ignored_while_busy() {
        for s in [None, Some(Recording), Some(Paused), Some(NotRunning)] {
            assert_eq!(toggle_action(&ui(s, true, false)), None, "{s:?}");
            assert_eq!(toggle_action(&ui(s, true, true)), None, "{s:?}");
        }
    }

    #[test]
    fn toggle_retries_after_failure() {
        for s in [None, Some(Recording), Some(Paused), Some(Unavailable)] {
            let a = toggle_action(&ui(s, false, true));
            assert_eq!(a, Some(Toggle::Start), "{s:?}");
        }
    }

    #[test]
    fn toggle_none_for_unavailable_and_unknown() {
        assert_eq!(toggle_action(&ui(Some(Unavailable), false, false)), None);
        assert_eq!(toggle_action(&ui(None, false, false)), None);
    }
}
