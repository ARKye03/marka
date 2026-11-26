use crate::{Event, WorkspaceInfo};

pub const WORKSPACE_COUNT: usize = 9;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HyprState {
    pub focused_ws: i32,
    pub occupied: [bool; WORKSPACE_COUNT],
    pub active_title: Option<String>,
    pub active_addr: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Effect {
    pub changed: bool,
    pub refetch_workspaces: bool,
}

fn non_empty(s: &Option<String>) -> Option<String> {
    s.clone().filter(|t| !t.is_empty())
}

impl HyprState {
    pub fn apply(&mut self, ev: &Event) -> Effect {
        let mut fx = Effect::default();
        match ev {
            Event::Workspace(id) => {
                fx.changed = replace(&mut self.focused_ws, *id);
            }
            Event::ActiveWindowTitle(t) => {
                fx.changed = replace(&mut self.active_title, non_empty(t));
            }
            Event::ActiveWindowAddr(a) => {
                fx.changed = replace(&mut self.active_addr, a.clone());
                if a.is_none() {
                    fx.changed |= replace(&mut self.active_title, None);
                }
            }
            Event::WindowTitle { addr, title } => {
                if self.active_addr.as_ref() == Some(addr) {
                    fx.changed = replace(&mut self.active_title, non_empty(&Some(title.clone())));
                }
            }
            Event::OccupancyChanged => fx.refetch_workspaces = true,
        }
        fx
    }

    pub fn apply_batch<'a>(&mut self, evs: impl IntoIterator<Item = &'a Event>) -> Effect {
        evs.into_iter().fold(Effect::default(), |acc, ev| {
            let fx = self.apply(ev);
            Effect {
                changed: acc.changed | fx.changed,
                refetch_workspaces: acc.refetch_workspaces | fx.refetch_workspaces,
            }
        })
    }

    pub fn set_occupancy(&mut self, ws: &[WorkspaceInfo]) -> bool {
        let mut occupied = [false; WORKSPACE_COUNT];
        for w in ws.iter().filter(|w| w.windows > 0) {
            if let Some(i) = index_of(w.id) {
                occupied[i] = true;
            }
        }
        replace(&mut self.occupied, occupied)
    }

    pub fn focused_index(&self) -> Option<usize> {
        index_of(self.focused_ws)
    }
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
    use crate::{Event, parse_workspaces};

    #[test]
    fn workspace_event_changes_focus() {
        let mut s = HyprState::default();
        assert_eq!(
            s.apply(&Event::Workspace(3)),
            Effect {
                changed: true,
                refetch_workspaces: false
            }
        );
        assert_eq!(s.focused_ws, 3);
        assert!(!s.apply(&Event::Workspace(3)).changed);
    }
    #[test]
    fn title_follows_active_addr() {
        let mut s = HyprState::default();
        s.apply(&Event::ActiveWindowAddr(Some("a1".into())));
        assert!(
            s.apply(&Event::WindowTitle {
                addr: "a1".into(),
                title: "new".into()
            })
            .changed
        );
        assert_eq!(s.active_title.as_deref(), Some("new"));
        assert!(
            !s.apply(&Event::WindowTitle {
                addr: "zz".into(),
                title: "other".into()
            })
            .changed
        );
    }
    #[test]
    fn batch_requests_single_refetch() {
        let mut s = HyprState::default();
        let evs = vec![Event::OccupancyChanged; 50];
        assert_eq!(
            s.apply_batch(&evs),
            Effect {
                changed: false,
                refetch_workspaces: true
            }
        );
    }
    #[test]
    fn occupancy_from_workspaces() {
        let mut s = HyprState::default();
        let ws = parse_workspaces(r#"[{"id":3,"windows":1},{"id":2,"windows":0},{"id":12,"windows":4},{"id":-98,"windows":1}]"#).unwrap();
        assert!(s.set_occupancy(&ws));
        assert_eq!(
            s.occupied,
            [false, false, true, false, false, false, false, false, false]
        );
        assert!(!s.set_occupancy(&ws));
    }
    #[test]
    fn focused_index_outside_range_is_none() {
        for id in [0, -98, 10] {
            let s = HyprState {
                focused_ws: id,
                ..Default::default()
            };
            assert_eq!(s.focused_index(), None, "{id}");
        }
        assert_eq!(
            HyprState {
                focused_ws: 9,
                ..Default::default()
            }
            .focused_index(),
            Some(8)
        );
    }
    #[test]
    fn empty_titles_become_none() {
        let mut s = HyprState::default();
        s.apply(&Event::ActiveWindowAddr(Some("a1".into())));
        s.apply(&Event::ActiveWindowTitle(Some("t".into())));
        assert!(
            s.apply(&Event::WindowTitle {
                addr: "a1".into(),
                title: "".into()
            })
            .changed
        );
        assert_eq!(s.active_title, None);
        s.apply(&Event::ActiveWindowTitle(Some("t".into())));
        assert!(s.apply(&Event::ActiveWindowTitle(Some("".into()))).changed);
        assert_eq!(s.active_title, None);
    }
    #[test]
    fn clearing_addr_clears_title() {
        let mut s = HyprState::default();
        s.apply(&Event::ActiveWindowAddr(Some("a1".into())));
        s.apply(&Event::ActiveWindowTitle(Some("t".into())));
        assert!(s.apply(&Event::ActiveWindowAddr(None)).changed);
        assert_eq!((s.active_addr, s.active_title), (None, None));
    }
}
