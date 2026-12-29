use marka_hyprland::{
    ClientEvent, ClientRect, Event, MonitorInfo, dsp, normalize_addr, parse_client_event,
    parse_event, parse_layout_event,
};

use crate::{Action, Change, Output, Window};

pub(crate) fn change(line: Option<&str>) -> Option<Change> {
    let Some(line) = line else {
        return Some(Change::Connected);
    };
    if let Some(e) = parse_event(line) {
        return Some(match e {
            Event::Workspace(n) => Change::Workspace(n),
            Event::ActiveWindowClass(c) => Change::ActiveClass(c),
            Event::ActiveWindowAddr(a) => {
                Change::ActiveWindow(a.map(|a| normalize_addr(&a).to_owned()))
            }
            Event::WindowTitle { addr, title } => Change::WindowTitle { id: addr, title },
            Event::OccupancyChanged => Change::Windows,
        });
    }
    if parse_client_event(line) == Some(ClientEvent::Refetch) {
        return Some(Change::Windows);
    }
    parse_layout_event(line).map(|l| Change::Layout {
        keyboard: l.keyboard,
        layout: l.layout,
    })
}

pub(crate) fn lua(a: &Action) -> Option<String> {
    Some(match a {
        Action::FocusWorkspace(n) => dsp::focus_workspace(*n),
        Action::FocusRelative { up } => dsp::focus_relative(*up),
        Action::MoveFocused { slot, follow } => dsp::move_window(*slot, *follow),
        Action::MoveWindow { id, slot } => dsp::move_window_to(id, *slot),
        Action::FocusWindow(id) => dsp::focus_window(id),
        Action::CloseWindow(id) => dsp::close_window(id),
        Action::SetFullscreen { id, on } => dsp::fullscreen_window(id, *on),
        Action::SetFloating { id, on } => dsp::float_window(id, *on),
    })
}

pub(crate) fn window(c: ClientRect) -> Window {
    Window {
        id: c.addr,
        order: c.stable_id,
        class: c.class,
        initial_class: c.initial_class,
        title: c.title,
        workspace: c.workspace,
        at: c.at,
        size: c.size,
        floating: c.floating,
        fullscreen: c.fullscreen,
        hidden: c.hidden,
        focus_history: c.focus_history,
        identifier: Some(format!("{:x}", c.stable_id)),
    }
}

pub(crate) fn covered(windows: &[Window], outputs: Vec<Output>) -> Vec<String> {
    let full = |ws| windows.iter().any(|w| w.fullscreen && w.workspace == ws);
    outputs
        .into_iter()
        .filter(|o| full(o.active_workspace))
        .map(|o| o.name)
        .collect()
}

pub(crate) fn output(m: MonitorInfo) -> Output {
    Output {
        name: m.name,
        x: m.x,
        y: m.y,
        width: m.width,
        height: m.height,
        scale: m.scale,
        focused: m.focused,
        active_workspace: m.active_workspace,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(stable_id: u64) -> ClientRect {
        ClientRect {
            addr: "5654eb146620".into(),
            class: "foot".into(),
            initial_class: "Foot".into(),
            title: "term".into(),
            workspace: 3,
            at: (1, 2),
            size: (30, 40),
            floating: true,
            fullscreen: true,
            hidden: false,
            focus_history: 1,
            stable_id,
        }
    }

    #[test]
    fn covered_outputs_show_a_fullscreen_window() {
        let output = |name: &str, active_workspace| Output {
            name: name.into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale: 1.,
            focused: false,
            active_workspace,
        };
        let outputs = |a, b| vec![output("A", a), output("B", b)];
        let full = window(rect(1));
        let tiled = Window {
            workspace: 4,
            fullscreen: false,
            ..full.clone()
        };
        let windows = [full, tiled];
        assert_eq!(covered(&windows, outputs(4, 3)), ["B"]);
        assert_eq!(covered(&windows, outputs(4, 5)), [""; 0]);
    }

    #[test]
    fn change_maps_hyprland_lines() {
        assert_eq!(change(None), Some(Change::Connected));
        assert_eq!(change(Some("workspacev2>>3,3")), Some(Change::Workspace(3)));
        assert_eq!(
            change(Some("activewindow>>brave-browser,Claude, a, b")),
            Some(Change::ActiveClass(Some("brave-browser".into())))
        );
        assert_eq!(
            change(Some("activewindow>>,")),
            Some(Change::ActiveClass(None))
        );
        assert_eq!(
            change(Some("activewindowv2>>0x5654eb146620")),
            Some(Change::ActiveWindow(Some("5654eb146620".into())))
        );
        assert_eq!(
            change(Some("activewindowv2>>")),
            Some(Change::ActiveWindow(None))
        );
        assert_eq!(
            change(Some("windowtitlev2>>abc,t")),
            Some(Change::WindowTitle {
                id: "abc".into(),
                title: "t".into()
            })
        );
        for l in [
            "openwindow>>abc,3,kitty,kitty",
            "closewindow>>abc",
            "movewindowv2>>abc,2,2",
            "createworkspacev2>>4,4",
            "destroyworkspacev2>>4,4",
            "changefloatingmode>>abc,1",
            "fullscreen>>1",
        ] {
            assert_eq!(change(Some(l)), Some(Change::Windows), "{l}");
        }
        assert_eq!(
            change(Some("activelayout>>kb,English (US)")),
            Some(Change::Layout {
                keyboard: "kb".into(),
                layout: "English (US)".into()
            })
        );
        assert_eq!(change(Some("focusedmon>>eDP-1,3")), None);
    }

    #[test]
    fn lua_matches_dsp() {
        let cases = [
            (Action::FocusWorkspace(3), dsp::focus_workspace(3)),
            (
                Action::FocusRelative { up: true },
                dsp::focus_relative(true),
            ),
            (
                Action::MoveFocused {
                    slot: 4,
                    follow: true,
                },
                dsp::move_window(4, true),
            ),
            (
                Action::MoveWindow {
                    id: "abc".into(),
                    slot: 4,
                },
                dsp::move_window_to("abc", 4),
            ),
            (Action::FocusWindow("abc".into()), dsp::focus_window("abc")),
            (Action::CloseWindow("abc".into()), dsp::close_window("abc")),
            (
                Action::SetFullscreen {
                    id: "abc".into(),
                    on: true,
                },
                dsp::fullscreen_window("abc", true),
            ),
            (
                Action::SetFloating {
                    id: "abc".into(),
                    on: false,
                },
                dsp::float_window("abc", false),
            ),
        ];
        for (a, want) in cases {
            assert_eq!(lua(&a), Some(want), "{a:?}");
        }
    }

    #[test]
    fn window_copies_fullscreen() {
        assert!(window(rect(1)).fullscreen);
        let tiled = ClientRect {
            fullscreen: false,
            ..rect(1)
        };
        assert!(!window(tiled).fullscreen);
    }

    #[test]
    fn window_identifier_is_stable_id_hex() {
        let w = window(rect(0x10));
        assert_eq!(w.identifier.as_deref(), Some("10"));
        assert_eq!(
            (w.order, w.id.as_str(), w.initial_class.as_str()),
            (0x10, "5654eb146620", "Foot")
        );
    }
}
