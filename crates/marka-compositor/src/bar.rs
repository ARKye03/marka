use crate::{Change, WORKSPACE_COUNT};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BarState {
    pub focused_ws: i32,
    pub occupied: [bool; WORKSPACE_COUNT],
    pub active_title: Option<String>,
    pub active_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Effect {
    pub changed: bool,
    pub refetch: bool,
}

fn non_empty(s: &Option<String>) -> Option<String> {
    s.clone().filter(|t| !t.is_empty())
}

impl BarState {
    pub fn apply(&mut self, c: &Change) -> Effect {
        let mut fx = Effect::default();
        match c {
            Change::Workspace(id) => {
                fx.changed = replace(&mut self.focused_ws, *id);
            }
            Change::ActiveTitle(t) => {
                fx.changed = replace(&mut self.active_title, non_empty(t));
            }
            Change::ActiveWindow(a) => {
                fx.changed = replace(&mut self.active_id, a.clone());
                if a.is_none() {
                    fx.changed |= replace(&mut self.active_title, None);
                }
            }
            Change::WindowTitle { id, title } => {
                if self.active_id.as_ref() == Some(id) {
                    fx.changed = replace(&mut self.active_title, non_empty(&Some(title.clone())));
                }
            }
            Change::Windows | Change::Connected => fx.refetch = true,
            Change::Layout { .. } => {}
        }
        fx
    }

    pub fn apply_batch<'a>(&mut self, cs: impl IntoIterator<Item = &'a Change>) -> Effect {
        cs.into_iter().fold(Effect::default(), |acc, c| {
            let fx = self.apply(c);
            Effect {
                changed: acc.changed | fx.changed,
                refetch: acc.refetch | fx.refetch,
            }
        })
    }

    pub fn set_occupied(&mut self, occ: [bool; WORKSPACE_COUNT]) -> bool {
        replace(&mut self.occupied, occ)
    }

    pub fn focused_index(&self) -> Option<usize> {
        index_of(self.focused_ws)
    }
}

pub fn occupied_slots(slots: impl IntoIterator<Item = i32>) -> [bool; WORKSPACE_COUNT] {
    let mut occ = [false; WORKSPACE_COUNT];
    for i in slots.into_iter().filter_map(index_of) {
        occ[i] = true;
    }
    occ
}

fn index_of(id: i32) -> Option<usize> {
    (1..=WORKSPACE_COUNT as i32)
        .contains(&id)
        .then(|| (id - 1) as usize)
}

fn replace<T: PartialEq>(slot: &mut T, new: T) -> bool {
    let changed = *slot != new;
    *slot = new;
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title(id: &str, t: &str) -> Change {
        Change::WindowTitle {
            id: id.into(),
            title: t.into(),
        }
    }

    #[test]
    fn workspace_event_changes_focus() {
        let mut s = BarState::default();
        assert_eq!(
            s.apply(&Change::Workspace(3)),
            Effect {
                changed: true,
                refetch: false
            }
        );
        assert_eq!(s.focused_ws, 3);
        assert!(!s.apply(&Change::Workspace(3)).changed);
    }
    #[test]
    fn title_follows_active_addr() {
        let mut s = BarState::default();
        s.apply(&Change::ActiveWindow(Some("a1".into())));
        assert!(s.apply(&title("a1", "new")).changed);
        assert_eq!(s.active_title.as_deref(), Some("new"));
        assert!(!s.apply(&title("zz", "other")).changed);
    }
    #[test]
    fn batch_requests_single_refetch() {
        let mut s = BarState::default();
        let cs = vec![Change::Windows; 50];
        assert_eq!(
            s.apply_batch(&cs),
            Effect {
                changed: false,
                refetch: true
            }
        );
    }
    #[test]
    fn occupied_slots_ignores_out_of_range() {
        let mut s = BarState::default();
        let occ = occupied_slots([3, 12, -98, 0]);
        assert!(s.set_occupied(occ));
        assert_eq!(
            s.occupied,
            [false, false, true, false, false, false, false, false, false]
        );
        assert!(!s.set_occupied(occ));
    }
    #[test]
    fn focused_index_outside_range_is_none() {
        for id in [0, -98, 10] {
            let s = BarState {
                focused_ws: id,
                ..Default::default()
            };
            assert_eq!(s.focused_index(), None, "{id}");
        }
        assert_eq!(
            BarState {
                focused_ws: 9,
                ..Default::default()
            }
            .focused_index(),
            Some(8)
        );
    }
    #[test]
    fn empty_titles_become_none() {
        let mut s = BarState::default();
        s.apply(&Change::ActiveWindow(Some("a1".into())));
        s.apply(&Change::ActiveTitle(Some("t".into())));
        assert!(s.apply(&title("a1", "")).changed);
        assert_eq!(s.active_title, None);
        s.apply(&Change::ActiveTitle(Some("t".into())));
        assert!(s.apply(&Change::ActiveTitle(Some("".into()))).changed);
        assert_eq!(s.active_title, None);
    }
    #[test]
    fn clearing_addr_clears_title() {
        let mut s = BarState::default();
        s.apply(&Change::ActiveWindow(Some("a1".into())));
        s.apply(&Change::ActiveTitle(Some("t".into())));
        assert!(s.apply(&Change::ActiveWindow(None)).changed);
        assert_eq!((s.active_id, s.active_title), (None, None));
    }
}
