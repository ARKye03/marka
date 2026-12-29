use std::collections::HashMap;

use super::wire::{self, Event};
use crate::{Change, WORKSPACE_COUNT, model};

pub fn active_monitor(space: &wire::Space) -> Option<&wire::Monitor> {
    space.monitors.values().find(|m| m.active)
}

/// Outputs whose visible workspace shows a fullscreen window.
pub fn covered<'a>(
    space: &wire::Space,
    windows: impl Iterator<Item = &'a wire::Window>,
) -> Vec<String> {
    let full: Vec<usize> = windows
        .filter(|w| w.fullscreened)
        .map(|w| w.workspace_id)
        .collect();
    space
        .monitors
        .values()
        .filter(|m| {
            let visible = m.workspaces.get(m.active_workspace_idx);
            visible.is_some_and(|ws| full.contains(ws))
        })
        .map(|m| m.output.clone())
        .collect()
}

pub fn slot_of(space: &wire::Space, ws_id: usize) -> Option<i32> {
    let idx = active_monitor(space)?
        .workspaces
        .iter()
        .position(|&w| w == ws_id)?;
    Some(idx as i32 + 1)
}

pub fn workspace_id(space: &wire::Space, slot: i32) -> Option<usize> {
    let idx = usize::try_from(slot.checked_sub(1)?).ok()?;
    active_monitor(space)?.workspaces.get(idx).copied()
}

pub fn relative_target(current: i32, occupied: [bool; WORKSPACE_COUNT], up: bool) -> Option<i32> {
    let n = WORKSPACE_COUNT as i32;
    let dir = if up { 1 } else { -1 };
    (1..n)
        .map(|step| (current - 1 + dir * step).rem_euclid(n) + 1)
        .find(|&slot| slot != current && occupied[slot as usize - 1])
}

pub fn rank(mru: &[usize], w: &wire::Window) -> i32 {
    match mru.iter().position(|&i| i == w.id) {
        Some(p) => p as i32,
        None if w.focused => 0,
        None => (mru.len() + 1 + w.id) as i32,
    }
}

pub fn to_window(
    w: &wire::Window,
    space: &wire::Space,
    ws: &HashMap<usize, wire::Workspace>,
    outputs: &[wire::Output],
    mru: &[usize],
) -> model::Window {
    let origin = ws
        .get(&w.workspace_id)
        .and_then(|ws| outputs.iter().find(|o| o.name == ws.output))
        .map_or((0, 0), |o| o.position);
    let name = w.app_id.clone().unwrap_or_default();
    model::Window {
        id: w.id.to_string(),
        order: w.id as u64,
        class: name.clone(),
        initial_class: name,
        title: w.title.clone().unwrap_or_default(),
        workspace: slot_of(space, w.workspace_id).unwrap_or(0),
        at: (origin.0 + w.location.0, origin.1 + w.location.1),
        size: (w.size.0 as i32, w.size.1 as i32),
        floating: !w.tiled,
        fullscreen: w.fullscreened,
        hidden: false,
        focus_history: rank(mru, w),
        identifier: w.foreign_handle.clone(),
    }
}

pub fn to_output(o: &wire::Output, space: &wire::Space) -> model::Output {
    let monitor = space.monitors.get(&o.name);
    model::Output {
        name: o.name.clone(),
        x: o.position.0,
        y: o.position.1,
        width: o.size.0,
        height: o.size.1,
        scale: o.scale as f32,
        focused: monitor.is_some_and(|m| m.active),
        active_workspace: monitor.map_or(0, |m| m.active_workspace_idx as i32 + 1),
    }
}

#[derive(Debug, Default)]
pub struct Mirror {
    pub(crate) windows: HashMap<usize, wire::Window>,
    pub(crate) workspaces: HashMap<usize, wire::Workspace>,
    pub(crate) space: wire::Space,
    mru: Vec<usize>,
}

impl Mirror {
    pub fn mru(&self) -> &[usize] {
        &self.mru
    }

    // Occupancy depends on the active monitor, so Windows always goes with the slot.
    fn workspace_changes(&self) -> Vec<Change> {
        active_monitor(&self.space)
            .map(|m| Change::Workspace(m.active_workspace_idx as i32 + 1))
            .into_iter()
            .chain([Change::Windows])
            .collect()
    }

    pub fn apply(&mut self, ev: Event) -> Vec<Change> {
        match ev {
            Event::Windows(map) => {
                self.windows = map;
                vec![Change::Windows]
            }
            Event::FocusedWindowChanged(id) => {
                if let Some(id) = id {
                    self.mru.retain(|&i| i != id);
                    self.mru.insert(0, id);
                }
                let class = id
                    .and_then(|id| self.windows.get(&id))
                    .and_then(|w| w.app_id.clone());
                vec![
                    Change::ActiveWindow(id.map(|i| i.to_string())),
                    Change::ActiveClass(class),
                ]
            }
            Event::WindowChanged(w) => {
                let id = w.id;
                let title = w.title.clone().unwrap_or_default();
                let title_change = Change::WindowTitle {
                    id: id.to_string(),
                    title,
                };
                let old = self.windows.insert(id, w);
                let new = &self.windows[&id];
                let class_changed = old.as_ref().is_none_or(|old| old.app_id != new.app_id);
                let class_change =
                    (new.focused && class_changed).then(|| Change::ActiveClass(new.app_id.clone()));
                let mut changes = match old {
                    None => vec![Change::Windows, title_change],
                    Some(old) => {
                        if old.workspace_id != new.workspace_id
                            || old.tiled != new.tiled
                            || old.fullscreened != new.fullscreened
                            || old.app_id != new.app_id
                            || old.foreign_handle != new.foreign_handle
                        {
                            vec![Change::Windows, title_change]
                        } else if old.title != new.title {
                            vec![title_change]
                        } else {
                            vec![]
                        }
                    }
                };
                changes.extend(class_change);
                changes
            }
            Event::WindowClosed(id) => {
                self.windows.remove(&id);
                self.mru.retain(|&i| i != id);
                vec![Change::Windows]
            }
            Event::Workspaces(map) => {
                self.workspaces = map;
                vec![Change::Windows]
            }
            Event::WorkspaceChanged(ws) => {
                self.workspaces.insert(ws.id, ws);
                vec![Change::Windows]
            }
            Event::WorkspaceRemoved(id) => {
                self.workspaces.remove(&id);
                vec![Change::Windows]
            }
            Event::ActiveWorkspaceChanged(id) => {
                for m in self.space.monitors.values_mut() {
                    if let Some(idx) = m.workspaces.iter().position(|&w| w == id) {
                        m.active_workspace_idx = idx;
                    }
                }
                self.workspace_changes()
            }
            Event::Space(space) => {
                self.space = space;
                self.workspace_changes()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space() -> wire::Space {
        serde_json::from_str(
            r#"{"monitors":{"eDP-1":{"output":"eDP-1","workspaces":[10,11,12,13,14,15,16,17,18],"active-workspace-idx":2,"active":true}}}"#,
        )
        .unwrap()
    }

    fn window(id: usize, title: &str, ws: usize) -> wire::Window {
        serde_json::from_str(
            &include_str!("fixtures/window.json")
                .replace("\"id\":5", &format!("\"id\":{id}"))
                .replace("\"title\":\"t\"", &format!("\"title\":\"{title}\""))
                .replace("\"workspace-id\":7", &format!("\"workspace-id\":{ws}")),
        )
        .unwrap()
    }

    fn title(id: &str, t: &str) -> Change {
        Change::WindowTitle {
            id: id.into(),
            title: t.into(),
        }
    }

    fn class(c: Option<&str>) -> Change {
        Change::ActiveClass(c.map(Into::into))
    }

    fn occ(slots: &[usize]) -> [bool; WORKSPACE_COUNT] {
        let mut o = [false; WORKSPACE_COUNT];
        slots.iter().for_each(|s| o[s - 1] = true);
        o
    }

    #[test]
    fn covered_looks_at_each_monitors_own_workspace() {
        let space: wire::Space = serde_json::from_str(
            r#"{"monitors":{
                "A":{"output":"A","workspaces":[0,1,2,3,4,5,6,7,8],"active-workspace-idx":2,"active":true},
                "B":{"output":"B","workspaces":[9,10,11,12,13,14,15,16,17],"active-workspace-idx":0,"active":false}}}"#,
        )
        .unwrap();
        let on = |ws, fullscreened| {
            let mut w = window(5, "t", ws);
            w.fullscreened = fullscreened;
            covered(&space, [w].iter())
        };
        assert_eq!(on(9, true), ["B"]);
        assert_eq!(on(2, true), ["A"]);
        assert_eq!(on(2, false), [""; 0]);
        assert_eq!(on(10, true), [""; 0]);
    }

    #[test]
    fn slot_mapping() {
        let s = space();
        assert_eq!(slot_of(&s, 12), Some(3));
        assert_eq!(workspace_id(&s, 3), Some(12));
        assert_eq!(slot_of(&s, 99), None);
        assert_eq!(workspace_id(&s, 0), None);
        assert_eq!(workspace_id(&s, 10), None);
    }

    #[test]
    fn global_coords_add_output_position() {
        let out = wire::Output {
            name: "eDP-1".into(),
            position: (1920, 0),
            size: (1920, 1080),
            scale: 1,
        };
        let ws = wire::Workspace {
            id: 12,
            output: "eDP-1".into(),
            windows: vec![5],
        };
        let w = window(5, "t", 12);
        let n = to_window(&w, &space(), &HashMap::from([(12, ws)]), &[out], &[]);
        assert_eq!(n.at, (1930, 20));
        assert_eq!((n.workspace, n.floating, n.id.as_str()), (3, false, "5"));
        assert_eq!(n.identifier.as_deref(), Some("abc"));
    }

    #[test]
    fn relative_target_skips_empty_and_wraps() {
        let o = occ(&[1, 4, 9]);
        assert_eq!(relative_target(4, o, true), Some(9));
        assert_eq!(relative_target(4, o, false), Some(1));
        assert_eq!(relative_target(9, o, true), Some(1));
        assert_eq!(relative_target(1, o, false), Some(9));
    }

    #[test]
    fn relative_target_none_when_alone() {
        assert_eq!(relative_target(4, occ(&[4]), true), None);
        assert_eq!(relative_target(4, occ(&[]), false), None);
    }

    #[test]
    fn rank_orders_mru_then_focused_then_rest() {
        let (a, b) = (window(5, "a", 7), window(6, "b", 7));
        assert_eq!(rank(&[6, 5], &b), 0);
        assert_eq!(rank(&[6, 5], &a), 1);
        assert_eq!(rank(&[], &a), 0);
        let mut c = b.clone();
        c.focused = false;
        assert_eq!(rank(&[5], &c), 8);
    }

    #[test]
    fn to_output_marks_active_slot() {
        let o = wire::Output {
            name: "eDP-1".into(),
            position: (0, 0),
            size: (1920, 1080),
            scale: 2,
        };
        let n = to_output(&o, &space());
        assert!(n.focused);
        assert_eq!((n.active_workspace, n.scale, n.width), (3, 2.0, 1920));
    }

    #[test]
    fn mirror_focus_builds_mru() {
        let mut m = Mirror::default();
        m.apply(Event::FocusedWindowChanged(Some(5)));
        let ch = m.apply(Event::FocusedWindowChanged(Some(7)));
        assert_eq!(m.mru(), [7, 5]);
        assert_eq!(ch[0], Change::ActiveWindow(Some("7".into())));
        m.apply(Event::WindowClosed(7));
        assert_eq!(m.mru(), [5]);
    }

    #[test]
    fn mirror_focus_emits_window_then_class() {
        let mut m = Mirror::default();
        m.apply(Event::Windows(HashMap::from([(5, window(5, "a", 7))])));
        assert_eq!(
            m.apply(Event::FocusedWindowChanged(Some(5))),
            [Change::ActiveWindow(Some("5".into())), class(Some("foot"))]
        );
        assert_eq!(
            m.apply(Event::FocusedWindowChanged(None)),
            [Change::ActiveWindow(None), class(None)]
        );
    }

    #[test]
    fn mirror_unfocused_window_emits_no_class() {
        let mut m = Mirror::default();
        let mut w = window(5, "a", 7);
        w.focused = false;
        assert_eq!(
            m.apply(Event::WindowChanged(w.clone())),
            [Change::Windows, title("5", "a")]
        );
        w.app_id = Some("bar".into());
        assert_eq!(
            m.apply(Event::WindowChanged(w)),
            [Change::Windows, title("5", "a")]
        );
    }

    #[test]
    fn mirror_title_change_emits_window_title() {
        let mut m = Mirror::default();
        m.apply(Event::Windows(HashMap::from([(5, window(5, "a", 7))])));
        assert_eq!(
            m.apply(Event::WindowChanged(window(5, "b", 7))),
            [Change::WindowTitle {
                id: "5".into(),
                title: "b".into()
            }]
        );
        assert!(m.apply(Event::WindowChanged(window(5, "b", 7))).is_empty());
    }

    #[test]
    fn mirror_move_emits_windows() {
        let mut m = Mirror::default();
        assert_eq!(
            m.apply(Event::WindowChanged(window(5, "a", 7))),
            [Change::Windows, title("5", "a"), class(Some("foot"))]
        );
        assert_eq!(
            m.apply(Event::WindowChanged(window(5, "a", 8))),
            [Change::Windows, title("5", "a")]
        );
    }

    #[test]
    fn mirror_active_workspace_updates_space() {
        let mut m = Mirror::default();
        m.apply(Event::Space(space()));
        m.apply(Event::ActiveWorkspaceChanged(14));
        let o = wire::Output {
            name: "eDP-1".into(),
            position: (0, 0),
            size: (1, 1),
            scale: 1,
        };
        assert_eq!(to_output(&o, &m.space).active_workspace, 5);
        let occupied = occ(&[5, 8]);
        let acts = |m: &Mirror| {
            wire::action_json(
                &crate::Action::FocusRelative { up: true },
                &m.space,
                occupied,
            )
        };
        assert!(acts(&m)[0].contains(r#""workspace-idx":7"#));
        m.apply(Event::ActiveWorkspaceChanged(17));
        assert!(acts(&m)[0].contains(r#""workspace-idx":4"#));
    }

    #[test]
    fn mirror_app_id_change_emits_windows() {
        let mut m = Mirror::default();
        let mut w = window(5, "a", 7);
        w.app_id = None;
        m.apply(Event::WindowChanged(w));
        assert_eq!(
            m.apply(Event::WindowChanged(window(5, "a", 7))),
            [Change::Windows, title("5", "a"), class(Some("foot"))]
        );
        let mut h = window(5, "a", 7);
        h.foreign_handle = Some("zzz".into());
        assert_eq!(
            m.apply(Event::WindowChanged(h)),
            [Change::Windows, title("5", "a")]
        );
    }

    #[test]
    fn to_window_copies_fullscreened() {
        let mut w = window(5, "t", 12);
        let full = |w: &wire::Window| to_window(w, &space(), &HashMap::new(), &[], &[]).fullscreen;
        assert!(!full(&w));
        w.fullscreened = true;
        assert!(full(&w));
    }

    #[test]
    fn mirror_fullscreen_change_emits_windows() {
        let mut m = Mirror::default();
        m.apply(Event::WindowChanged(window(5, "a", 7)));
        let mut full = window(5, "a", 7);
        full.fullscreened = true;
        assert_eq!(
            m.apply(Event::WindowChanged(full)),
            [Change::Windows, title("5", "a")]
        );
        assert_eq!(
            m.apply(Event::WindowChanged(window(5, "a", 7))),
            [Change::Windows, title("5", "a")]
        );
    }

    #[test]
    fn mirror_active_workspace_emits_slot() {
        let mut m = Mirror::default();
        assert_eq!(
            m.apply(Event::ActiveWorkspaceChanged(12)),
            [Change::Windows]
        );
        assert_eq!(
            m.apply(Event::Space(space())),
            [Change::Workspace(3), Change::Windows]
        );
        assert_eq!(
            m.apply(Event::ActiveWorkspaceChanged(14)),
            [Change::Workspace(5), Change::Windows]
        );
        // not on the active monitor: current slot is re-emitted, occupancy refreshed
        assert_eq!(
            m.apply(Event::ActiveWorkspaceChanged(99)),
            [Change::Workspace(5), Change::Windows]
        );
    }
}
