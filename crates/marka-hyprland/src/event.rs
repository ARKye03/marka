#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Workspace(i32),
    ActiveWindowTitle(Option<String>),
    ActiveWindowAddr(Option<String>),
    WindowTitle { addr: String, title: String },
    OccupancyChanged,
}

fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_owned())
}

pub fn parse_event(line: &str) -> Option<Event> {
    let line = line.trim_end_matches(['\n', '\r']);
    let (name, data) = line.split_once(">>")?;
    match name {
        "workspacev2" => {
            let (id, _name) = data.split_once(',')?;
            id.parse().ok().map(Event::Workspace)
        }
        // Titles may contain commas, so only the first comma separates the class.
        "activewindow" => {
            let (_class, title) = data.split_once(',')?;
            Some(Event::ActiveWindowTitle(non_empty(title)))
        }
        "activewindowv2" => Some(Event::ActiveWindowAddr(non_empty(data))),
        "windowtitlev2" => {
            let (addr, title) = data.split_once(',')?;
            Some(Event::WindowTitle {
                addr: addr.to_owned(),
                title: title.to_owned(),
            })
        }
        "openwindow" | "closewindow" | "movewindowv2" | "createworkspacev2"
        | "destroyworkspacev2" => Some(Event::OccupancyChanged),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutChange {
    pub keyboard: String,
    pub layout: String,
}

/// Layout names contain commas, so only the first comma separates the keyboard.
pub fn parse_layout_event(line: &str) -> Option<LayoutChange> {
    let line = line.trim_end_matches(['\n', '\r']);
    let data = line.strip_prefix("activelayout>>")?;
    let (keyboard, layout) = data.split_once(',')?;
    (!layout.is_empty()).then(|| LayoutChange {
        keyboard: keyboard.to_owned(),
        layout: layout.to_owned(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientEvent {
    Refetch,
    Focused(Option<String>),
}

pub fn parse_client_event(line: &str) -> Option<ClientEvent> {
    let line = line.trim_end_matches(['\n', '\r']);
    let (name, data) = line.split_once(">>")?;
    match name {
        "openwindow" | "closewindow" | "movewindowv2" | "windowtitlev2" | "changefloatingmode" => {
            Some(ClientEvent::Refetch)
        }
        "activewindowv2" => Some(ClientEvent::Focused(non_empty(normalize_addr(data)))),
        _ => None,
    }
}

/// `None` is a (re)connect: state may have drifted, so refetch.
pub fn line_event(line: Option<&str>) -> Option<ClientEvent> {
    match line {
        None => Some(ClientEvent::Refetch),
        Some(l) => parse_client_event(l),
    }
}

pub fn normalize_addr(addr: &str) -> &str {
    addr.strip_prefix("0x").unwrap_or(addr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_v2() {
        assert_eq!(parse_event("workspacev2>>3,3"), Some(Event::Workspace(3)));
    }
    #[test]
    fn special_workspace_negative() {
        assert_eq!(
            parse_event("workspacev2>>-98,special:magic"),
            Some(Event::Workspace(-98))
        );
    }
    #[test]
    fn active_window_title_keeps_commas() {
        assert_eq!(
            parse_event("activewindow>>brave-browser,Claude Code - Brave, a, b"),
            Some(Event::ActiveWindowTitle(Some(
                "Claude Code - Brave, a, b".into()
            )))
        );
    }
    #[test]
    fn empty_active_window_clears_title() {
        assert_eq!(
            parse_event("activewindow>>,"),
            Some(Event::ActiveWindowTitle(None))
        );
    }
    #[test]
    fn active_window_addr() {
        assert_eq!(
            parse_event("activewindowv2>>562de365a590"),
            Some(Event::ActiveWindowAddr(Some("562de365a590".into())))
        );
        assert_eq!(
            parse_event("activewindowv2>>"),
            Some(Event::ActiveWindowAddr(None))
        );
    }
    #[test]
    fn window_title_v2() {
        assert_eq!(
            parse_event("windowtitlev2>>abc123,vim — a,b"),
            Some(Event::WindowTitle {
                addr: "abc123".into(),
                title: "vim — a,b".into()
            })
        );
    }
    #[test]
    fn occupancy_events() {
        for l in [
            "openwindow>>abc,3,kitty,kitty",
            "closewindow>>abc",
            "movewindowv2>>abc,2,2",
            "createworkspacev2>>4,4",
            "destroyworkspacev2>>4,4",
        ] {
            assert_eq!(parse_event(l), Some(Event::OccupancyChanged), "{l}");
        }
    }
    #[test]
    fn ignored_and_malformed() {
        for l in [
            "workspace>>3",
            "focusedmon>>eDP-1,3",
            "garbage",
            "",
            "workspacev2>>x,y",
        ] {
            assert_eq!(parse_event(l), None, "{l}");
        }
    }
    #[test]
    fn layout_event_keeps_commas() {
        let want = Some(LayoutChange {
            keyboard: "at-translated-set-2-keyboard".into(),
            layout: "English (US, intl., with dead keys)".into(),
        });
        let line = "activelayout>>at-translated-set-2-keyboard,English (US, intl., with dead keys)";
        assert_eq!(parse_layout_event(line), want);
        assert_eq!(parse_layout_event(&format!("{line}\n")), want);
    }
    #[test]
    fn layout_event_rejects_others() {
        for l in [
            "activelayout>>kb",
            "activelayout>>kb,",
            "workspacev2>>1,1",
            "garbage",
        ] {
            assert_eq!(parse_layout_event(l), None, "{l}");
        }
        assert_eq!(parse_event("activelayout>>kb,us"), None);
    }
    #[test]
    fn normalize() {
        assert_eq!(normalize_addr("0x562de365a590"), "562de365a590");
        assert_eq!(normalize_addr("562d"), "562d");
    }
    #[test]
    fn client_events() {
        for l in [
            "openwindow>>abc,3,kitty,kitty",
            "closewindow>>abc",
            "movewindowv2>>abc,2,2",
            "windowtitlev2>>abc,t",
            "changefloatingmode>>abc,1",
        ] {
            assert_eq!(parse_client_event(l), Some(ClientEvent::Refetch), "{l}");
        }
        assert_eq!(
            parse_client_event("activewindowv2>>0x5654"),
            Some(ClientEvent::Focused(Some("5654".into())))
        );
        assert_eq!(
            parse_client_event("activewindowv2>>"),
            Some(ClientEvent::Focused(None))
        );
        assert_eq!(parse_client_event("workspacev2>>1,1"), None);
    }
    #[test]
    fn connect_triggers_refetch() {
        assert_eq!(line_event(None), Some(ClientEvent::Refetch));
        assert_eq!(
            line_event(Some("closewindow>>abc")),
            Some(ClientEvent::Refetch)
        );
        assert_eq!(line_event(Some("workspacev2>>1,1")), None);
    }
}
