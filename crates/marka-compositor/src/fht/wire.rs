use std::collections::HashMap;
use std::io;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::mirror::{active_monitor, relative_target, workspace_id};
use crate::{Action, WORKSPACE_COUNT};

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Window {
    pub id: usize,
    pub title: Option<String>,
    pub app_id: Option<String>,
    pub workspace_id: usize,
    pub size: (u32, u32),
    pub location: (i32, i32),
    pub fullscreened: bool,
    pub tiled: bool,
    pub focused: bool,
    pub foreign_handle: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Workspace {
    pub id: usize,
    pub output: String,
    pub windows: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Monitor {
    pub output: String,
    pub workspaces: [usize; WORKSPACE_COUNT],
    pub active_workspace_idx: usize,
    pub active: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Space {
    pub monitors: HashMap<String, Monitor>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Output {
    pub name: String,
    pub position: (i32, i32),
    pub size: (u32, u32),
    pub scale: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Windows(HashMap<usize, Window>),
    FocusedWindowChanged(Option<usize>),
    WindowChanged(Window),
    WindowClosed(usize),
    Workspaces(HashMap<usize, Workspace>),
    WorkspaceChanged(Workspace),
    WorkspaceRemoved(usize),
    ActiveWorkspaceChanged(usize),
    Space(Space),
}

#[derive(Deserialize)]
struct Id {
    id: Option<usize>,
}

pub fn parse_event(line: &str) -> Option<Event> {
    let mut v: Value = serde_json::from_str(line).ok()?;
    let tag = v.get("event")?.as_str()?.to_owned();
    let data = v.get_mut("data")?.take();
    let id = |d: Value| serde_json::from_value::<Id>(d).ok().map(|i| i.id);
    Some(match tag.as_str() {
        "windows" => Event::Windows(serde_json::from_value(data).ok()?),
        "focused-window-changed" => Event::FocusedWindowChanged(id(data)?),
        "window-changed" => Event::WindowChanged(serde_json::from_value(data).ok()?),
        "window-closed" => Event::WindowClosed(id(data)??),
        "workspaces" => Event::Workspaces(serde_json::from_value(data).ok()?),
        "workspace-changed" => Event::WorkspaceChanged(serde_json::from_value(data).ok()?),
        "workspace-removed" => Event::WorkspaceRemoved(id(data)??),
        "active-workspace-changed" => Event::ActiveWorkspaceChanged(id(data)??),
        "space" => Event::Space(serde_json::from_value(data).ok()?),
        _ => return None,
    })
}

pub fn action_json(a: &Action, space: &Space, occupied: [bool; WORKSPACE_COUNT]) -> Vec<String> {
    let by_index = |slot: i32| json!({"action": {"focus-workspace-by-index": {"workspace-idx": slot - 1, "output": null}}});
    let send = |window: Option<usize>, ws: usize| json!({"action": {"send-window-to-workspace": {"window-id": window, "workspace-id": ws}}});
    let slot_ws = |slot: i32| workspace_id(space, slot);
    let reqs: Vec<Value> = match a {
        Action::FocusWorkspace(n) => slot_ws(*n).map(|_| by_index(*n)).into_iter().collect(),
        Action::FocusRelative { up } => {
            let current = active_monitor(space).map_or(0, |m| m.active_workspace_idx as i32 + 1);
            relative_target(current, occupied, *up)
                .map(by_index)
                .into_iter()
                .collect()
        }
        Action::MoveFocused { slot, follow } => slot_ws(*slot)
            .into_iter()
            .flat_map(|ws| {
                let focus = json!({"action": {"focus-workspace": {"workspace-id": ws}}});
                [Some(send(None, ws)), follow.then_some(focus)]
            })
            .flatten()
            .collect(),
        Action::MoveWindow { id, slot } => id
            .parse()
            .ok()
            .zip(slot_ws(*slot))
            .map(|(w, ws)| send(Some(w), ws))
            .into_iter()
            .collect(),
        Action::FocusWindow(id) => id
            .parse::<usize>()
            .map(|w| json!({"action": {"focus-window": {"window-id": w}}}))
            .into_iter()
            .collect(),
        Action::CloseWindow(id) => id
            .parse::<usize>()
            .map(|w| json!({"action": {"close-window": {"window-id": w, "kill": false}}}))
            .into_iter()
            .collect(),
        Action::SetFullscreen { id, on } => id
            .parse::<usize>()
            .map(|w| json!({"action": {"fullscreen-window": {"window-id": w, "state": on}}}))
            .into_iter()
            .collect(),
        Action::SetFloating { id, on } => id
            .parse::<usize>()
            .map(|w| json!({"action": {"float-window": {"window-id": w, "state": on}}}))
            .into_iter()
            .collect(),
    };
    reqs.iter().map(Value::to_string).collect()
}

pub fn parse_response<T: DeserializeOwned>(line: &str, key: &str) -> io::Result<T> {
    let bad = |e: serde_json::Error| io::Error::new(io::ErrorKind::InvalidData, e);
    let v: Value = serde_json::from_str(line).map_err(bad)?;
    if let Some(msg) = v.get("error") {
        return Err(io::Error::other(msg.to_string()));
    }
    let data = v.get(key).cloned().unwrap_or(Value::Null);
    serde_json::from_value(data).map_err(bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) const WINDOW: &str = include_str!("fixtures/window.json");
    pub(crate) const SPACE: &str = include_str!("fixtures/space.json");
    const EVENTS: &str = include_str!("fixtures/events.json");

    fn space() -> Space {
        let mut s: Space = serde_json::from_str(SPACE).unwrap();
        s.monitors.get_mut("eDP-1").unwrap().workspaces = [10, 11, 12, 13, 14, 15, 16, 17, 18];
        s
    }

    #[test]
    fn parses_every_event_fixture() {
        let events: Vec<Value> = serde_json::from_str(EVENTS).unwrap();
        assert_eq!(events.len(), 10);
        for e in events {
            assert!(parse_event(&e.to_string()).is_some(), "{e}");
        }
        assert_eq!(
            parse_event(r#"{"event":"focused-window-changed","data":{"id":null}}"#),
            Some(Event::FocusedWindowChanged(None))
        );
    }

    #[test]
    fn parse_event_ignores_unknown_kind() {
        assert_eq!(parse_event(r#"{"event":"layer-shells","data":[]}"#), None);
        assert_eq!(parse_event(r#"{"event":"future","data":1}"#), None);
        assert_eq!(parse_event("not json"), None);
    }

    #[test]
    fn window_with_extra_field_parses() {
        let line = WINDOW.replace("\"pid\":42", "\"pid\":42,\"brand-new\":{\"x\":1}");
        let w: Window = serde_json::from_str(&line).unwrap();
        assert_eq!(w.id, 5);
        assert_eq!(w.foreign_handle.as_deref(), Some("abc"));
    }

    #[test]
    fn null_title_and_app_id_become_empty() {
        let line = WINDOW
            .replace("\"title\":\"t\"", "\"title\":null")
            .replace("\"app-id\":\"foot\"", "\"app-id\":null");
        let w: Window = serde_json::from_str(&line).unwrap();
        assert_eq!((w.title.clone(), w.app_id.clone()), (None, None));
        let n = super::super::mirror::to_window(&w, &space(), &HashMap::new(), &[], &[]);
        assert_eq!((n.title.as_str(), n.class.as_str()), ("", ""));
    }

    #[test]
    fn error_response_is_err() {
        let r: io::Result<Window> = parse_response(r#"{"error":"boom"}"#, "window");
        assert!(r.unwrap_err().to_string().contains("boom"));
    }

    #[test]
    fn noop_response_ok() {
        parse_response::<()>("\"noop\"", "").unwrap();
        let w: Option<Window> = parse_response(r#"{"window":null}"#, "window").unwrap();
        assert_eq!(w, None);
        let w: Window = parse_response(&format!(r#"{{"window":{WINDOW}}}"#), "window").unwrap();
        assert_eq!(w.id, 5);
    }

    fn reqs(a: Action, occupied: &[usize]) -> Vec<Value> {
        let mut occ = [false; WORKSPACE_COUNT];
        occupied.iter().for_each(|s| occ[s - 1] = true);
        action_json(&a, &space(), occ)
            .iter()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn action_json_maps() {
        assert_eq!(
            reqs(Action::FocusWorkspace(3), &[]),
            [json!({"action":{"focus-workspace-by-index":{"workspace-idx":2,"output":null}}})]
        );
        let send =
            json!({"action":{"send-window-to-workspace":{"window-id":null,"workspace-id":12}}});
        let focus = json!({"action":{"focus-workspace":{"workspace-id":12}}});
        assert_eq!(
            reqs(
                Action::MoveFocused {
                    slot: 3,
                    follow: true
                },
                &[]
            ),
            [send.clone(), focus]
        );
        assert_eq!(
            reqs(
                Action::MoveFocused {
                    slot: 3,
                    follow: false
                },
                &[]
            ),
            [send]
        );
        assert_eq!(
            reqs(
                Action::MoveWindow {
                    id: "5".into(),
                    slot: 3
                },
                &[]
            )[0]["action"]["send-window-to-workspace"]["window-id"],
            5
        );
        assert_eq!(
            reqs(Action::FocusWindow("5".into()), &[]),
            [json!({"action":{"focus-window":{"window-id":5}}})]
        );
        assert_eq!(
            reqs(Action::CloseWindow("5".into()), &[]),
            [json!({"action":{"close-window":{"window-id":5,"kill":false}}})]
        );
        for on in [true, false] {
            let id = || "5".to_owned();
            assert_eq!(
                reqs(Action::SetFullscreen { id: id(), on }, &[]),
                [json!({"action":{"fullscreen-window":{"window-id":5,"state":on}}})]
            );
            assert_eq!(
                reqs(Action::SetFloating { id: id(), on }, &[]),
                [json!({"action":{"float-window":{"window-id":5,"state":on}}})]
            );
            let bad = || "x".to_owned();
            assert!(reqs(Action::SetFullscreen { id: bad(), on }, &[]).is_empty());
            assert!(reqs(Action::SetFloating { id: bad(), on }, &[]).is_empty());
        }
        // active slot is 3 (idx 2)
        assert_eq!(
            reqs(Action::FocusRelative { up: true }, &[3, 6])[0]["action"]["focus-workspace-by-index"]
                ["workspace-idx"],
            5
        );
        assert!(reqs(Action::FocusRelative { up: true }, &[3]).is_empty());
        assert!(reqs(Action::FocusWorkspace(0), &[]).is_empty());
        assert!(reqs(Action::FocusWindow("x".into()), &[]).is_empty());
    }
}
