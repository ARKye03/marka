use marka_system::{ClipState, ClipUi};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TileView {
    pub status: &'static str,
    pub active: bool,
    pub disabled: bool,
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
    fn tile_unavailable_without_bus() {
        let v = tile_view(&ui(Some(Unavailable), false, false));
        assert_eq!(v.status, "Unavailable");
        assert!(v.disabled);
    }
}
