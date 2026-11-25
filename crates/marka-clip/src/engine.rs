use crate::Snapshot;
use crate::wayland::Selection;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Nothing,
    Record(Snapshot),
    Reoffer(i64),
}

/// Selection-ownership rules. `current` is the entry matching the selection last seen.
#[derive(Debug)]
pub struct Engine {
    recording: bool,
    current: Option<i64>,
}

impl Engine {
    pub fn new(recording: bool) -> Engine {
        Engine {
            recording,
            current: None,
        }
    }

    pub fn on_selection(&mut self, sel: Selection) -> Step {
        match sel {
            Selection::Own => Step::Nothing,
            Selection::Skipped => {
                self.current = None;
                Step::Nothing
            }
            // `current` is set again once the entry is stored, so a failed insert leaves none.
            Selection::Captured(s) => {
                self.current = None;
                if self.recording {
                    Step::Record(s)
                } else {
                    Step::Nothing
                }
            }
            Selection::Empty => match self.current {
                Some(id) if self.recording => Step::Reoffer(id),
                _ => Step::Nothing,
            },
        }
    }

    pub fn recorded(&mut self, id: i64) {
        self.current = Some(id);
    }

    pub fn offered(&mut self, id: i64) {
        self.current = Some(id);
    }

    pub fn deleted(&mut self, id: i64) {
        if self.current == Some(id) {
            self.current = None;
        }
    }

    pub fn set_recording(&mut self, on: bool) {
        self.recording = on;
        if !on {
            self.current = None;
        }
    }

    pub fn recording(&self) -> bool {
        self.recording
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Item;

    fn snap(s: &str) -> Snapshot {
        Snapshot::new(vec![Item {
            mime: "text/plain".into(),
            data: s.as_bytes().to_vec(),
        }])
        .unwrap()
    }

    #[test]
    fn captured_records_and_empty_reoffers_current() {
        let mut e = Engine::new(true);
        assert_eq!(
            e.on_selection(Selection::Captured(snap("a"))),
            Step::Record(snap("a"))
        );
        e.recorded(7);
        assert_eq!(e.on_selection(Selection::Empty), Step::Reoffer(7));
        assert_eq!(e.on_selection(Selection::Empty), Step::Reoffer(7));
    }

    #[test]
    fn empty_at_start_does_nothing() {
        let mut e = Engine::new(true);
        assert_eq!(e.on_selection(Selection::Empty), Step::Nothing);
    }

    #[test]
    fn empty_after_skipped_does_nothing() {
        let mut e = Engine::new(true);
        e.on_selection(Selection::Captured(snap("a")));
        e.recorded(1);
        assert_eq!(e.on_selection(Selection::Skipped), Step::Nothing);
        assert_eq!(e.on_selection(Selection::Empty), Step::Nothing);
    }

    #[test]
    fn own_selection_ignored() {
        let mut e = Engine::new(true);
        e.recorded(3);
        assert_eq!(e.on_selection(Selection::Own), Step::Nothing);
        assert_eq!(e.on_selection(Selection::Empty), Step::Reoffer(3));
    }

    #[test]
    fn paused_captured_records_nothing_and_clears_current() {
        let mut e = Engine::new(true);
        e.recorded(3);
        e.set_recording(false);
        assert!(!e.recording());
        assert_eq!(
            e.on_selection(Selection::Captured(snap("a"))),
            Step::Nothing
        );
        e.set_recording(true);
        assert_eq!(e.on_selection(Selection::Empty), Step::Nothing);
    }

    #[test]
    fn paused_empty_does_not_reoffer() {
        let mut e = Engine::new(false);
        e.offered(3);
        assert_eq!(e.on_selection(Selection::Empty), Step::Nothing);
    }

    #[test]
    fn deleted_current_stops_reoffer() {
        let mut e = Engine::new(true);
        e.recorded(3);
        e.deleted(4);
        assert_eq!(e.on_selection(Selection::Empty), Step::Reoffer(3));
        e.deleted(3);
        assert_eq!(e.on_selection(Selection::Empty), Step::Nothing);
    }

    #[test]
    fn offered_sets_current() {
        let mut e = Engine::new(true);
        e.recorded(1);
        e.offered(2);
        assert_eq!(e.on_selection(Selection::Own), Step::Nothing);
        assert_eq!(e.on_selection(Selection::Empty), Step::Reoffer(2));
    }

    #[test]
    fn failed_record_leaves_no_current() {
        let mut e = Engine::new(true);
        e.recorded(1);
        e.on_selection(Selection::Captured(snap("b")));
        assert_eq!(e.on_selection(Selection::Empty), Step::Nothing);
    }
}
