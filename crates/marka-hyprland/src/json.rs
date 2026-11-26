use serde::{Deserialize, Deserializer};

use crate::normalize_addr;

#[derive(Debug, Clone, Deserialize)]
pub struct WorkspaceInfo {
    pub id: i32,
    pub windows: u32,
}

#[derive(Deserialize)]
struct ActiveWindow {
    address: Option<String>,
    title: Option<String>,
}

#[derive(Deserialize)]
struct ActiveWorkspace {
    id: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientInfo {
    pub addr: String,
    pub class: String,
    pub initial_class: String,
    pub title: String,
    pub workspace: i32,
    pub focus_history: i32,
    pub stable_id: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawClient {
    address: String,
    mapped: bool,
    #[serde(default, deserialize_with = "null_as_empty")]
    class: String,
    #[serde(default, deserialize_with = "null_as_empty")]
    initial_class: String,
    #[serde(default, deserialize_with = "null_as_empty")]
    title: String,
    workspace: ActiveWorkspace,
    #[serde(rename = "focusHistoryID")]
    focus_history: i32,
    stable_id: String,
}

fn null_as_empty<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Option::<String>::deserialize(d).map(Option::unwrap_or_default)
}

pub fn parse_clients(json: &str) -> serde_json::Result<Vec<ClientInfo>> {
    let raw: Vec<RawClient> = serde_json::from_str(json)?;
    raw.into_iter()
        .filter(|c| c.mapped)
        .map(|c| {
            let stable_id = u64::from_str_radix(normalize_addr(&c.stable_id), 16)
                .map_err(serde::de::Error::custom)?;
            Ok(ClientInfo {
                addr: normalize_addr(&c.address).to_owned(),
                class: c.class,
                initial_class: c.initial_class,
                title: c.title,
                workspace: c.workspace.id,
                focus_history: c.focus_history,
                stable_id,
            })
        })
        .collect()
}

pub fn parse_workspaces(json: &str) -> serde_json::Result<Vec<WorkspaceInfo>> {
    serde_json::from_str(json)
}

pub fn parse_active_workspace(json: &str) -> serde_json::Result<i32> {
    serde_json::from_str::<ActiveWorkspace>(json).map(|w| w.id)
}

pub fn parse_active_window(json: &str) -> serde_json::Result<Option<(String, Option<String>)>> {
    let w: ActiveWindow = serde_json::from_str(json)?;
    Ok(w.address.map(|a| {
        let title = w.title.filter(|t| !t.is_empty());
        (normalize_addr(&a).to_owned(), title)
    }))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct KeyboardInfo {
    pub name: String,
    pub layout: String,
    pub variant: String,
    pub active_layout_index: usize,
    pub active_keymap: String,
    #[serde(rename = "capsLock")]
    pub caps_lock: bool,
    pub main: bool,
}

impl KeyboardInfo {
    /// Short code of the active layout: "us", or "us · intl" with a variant.
    pub fn code(&self) -> String {
        let at = |s: &str| {
            s.split(',')
                .nth(self.active_layout_index)
                .unwrap_or("")
                .to_owned()
        };
        let (layout, variant) = (at(&self.layout), at(&self.variant));
        match (layout.is_empty(), variant.is_empty()) {
            (true, _) => String::new(),
            (false, true) => layout,
            (false, false) => format!("{layout} · {variant}"),
        }
    }
}

#[derive(Deserialize)]
struct Devices {
    #[serde(default)]
    keyboards: Vec<KeyboardInfo>,
}

pub fn parse_devices(json: &str) -> serde_json::Result<Vec<KeyboardInfo>> {
    serde_json::from_str::<Devices>(json).map(|d| d.keyboards)
}

pub fn main_keyboard(kbs: &[KeyboardInfo]) -> Option<&KeyboardInfo> {
    kbs.iter().find(|k| k.main).or(kbs.first())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_window_json() {
        assert_eq!(
            parse_active_window(r#"{"address":"0x562d","title":"Install Update"}"#).unwrap(),
            Some(("562d".into(), Some("Install Update".into())))
        );
        assert_eq!(parse_active_window("{}").unwrap(), None);
        assert_eq!(parse_active_workspace(r#"{"id":3,"name":"3"}"#).unwrap(), 3);
    }
    #[test]
    fn active_window_empty_title_is_none() {
        assert_eq!(
            parse_active_window(r#"{"address":"0x1","title":""}"#).unwrap(),
            Some(("1".into(), None))
        );
    }
    fn kb(main: bool) -> KeyboardInfo {
        KeyboardInfo {
            main,
            ..Default::default()
        }
    }
    #[test]
    fn devices_json() {
        let json = r#"{"mice":[{"address":"0x1","name":"m"}],"keyboards":[
            {"address":"0x2","name":"kb0","rules":"","model":"","layout":"us,us","variant":",intl","options":"",
             "active_layout_index":0,"active_keymap":"English (US)","capsLock":false,"numLock":true,"main":false},
            {"address":"0x3","name":"kb1","layout":"us,us","variant":",intl",
             "active_layout_index":1,"active_keymap":"English (US, intl., with dead keys)","capsLock":true,"main":true}]}"#;
        let kbs = parse_devices(json).unwrap();
        assert_eq!(kbs.len(), 2);
        let main = main_keyboard(&kbs).unwrap();
        assert_eq!(main.name, "kb1");
        assert_eq!(main.code(), "us · intl");
        assert!(main.caps_lock);
        assert_eq!(kbs[0].code(), "us");
    }
    #[test]
    fn main_keyboard_falls_back() {
        let kbs = [
            KeyboardInfo {
                name: "a".into(),
                ..kb(false)
            },
            KeyboardInfo {
                name: "b".into(),
                ..kb(false)
            },
        ];
        assert_eq!(main_keyboard(&kbs).unwrap().name, "a");
        assert!(main_keyboard(&[]).is_none());
    }
    #[test]
    fn code_out_of_range() {
        let k = KeyboardInfo {
            layout: "us".into(),
            active_layout_index: 3,
            ..kb(false)
        };
        assert_eq!(k.code(), "");
    }
    #[test]
    fn clients_json() {
        let json = r#"[
            {"address":"0x5654eb146620","mapped":true,"class":"Alacritty","initialClass":"Alacritty","title":"term",
             "workspace":{"id":3,"name":"3"},"focusHistoryID":1,"stableId":"18000004"},
            {"address":"0x1","mapped":false,"class":"x","initialClass":"x","title":"",
             "workspace":{"id":1,"name":"1"},"focusHistoryID":-1,"stableId":"18000005"}]"#;
        assert_eq!(
            parse_clients(json).unwrap(),
            vec![ClientInfo {
                addr: "5654eb146620".into(),
                class: "Alacritty".into(),
                initial_class: "Alacritty".into(),
                title: "term".into(),
                workspace: 3,
                focus_history: 1,
                stable_id: 0x18000004,
            }]
        );
    }
    #[test]
    fn clients_missing_or_null_strings() {
        let json = r#"[
            {"address":"0x1","mapped":true,"initialClass":"x","workspace":{"id":1,"name":"1"},"focusHistoryID":0,"stableId":"1"},
            {"address":"0x2","mapped":true,"class":null,"initialClass":null,"title":null,
             "workspace":{"id":1,"name":"1"},"focusHistoryID":1,"stableId":"2"}]"#;
        let clients = parse_clients(json).unwrap();
        assert_eq!(clients.len(), 2);
        assert_eq!(
            (clients[0].class.as_str(), clients[0].title.as_str()),
            ("", "")
        );
        assert_eq!(
            (
                clients[1].class.as_str(),
                clients[1].initial_class.as_str(),
                clients[1].title.as_str()
            ),
            ("", "", "")
        );
    }
}
