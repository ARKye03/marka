use serde::Deserialize;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test] fn active_window_json() {
        assert_eq!(parse_active_window(r#"{"address":"0x562d","title":"Install Update"}"#).unwrap(),
                   Some(("562d".into(), Some("Install Update".into()))));
        assert_eq!(parse_active_window("{}").unwrap(), None);
        assert_eq!(parse_active_workspace(r#"{"id":3,"name":"3"}"#).unwrap(), 3);
    }
    #[test] fn active_window_empty_title_is_none() {
        assert_eq!(parse_active_window(r#"{"address":"0x1","title":""}"#).unwrap(), Some(("1".into(), None)));
    }
}
