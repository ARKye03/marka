use std::sync::Arc;

use marka_apps::AppEntry;
use marka_compositor::Window;

#[derive(Debug, Clone, PartialEq)]
pub struct WindowEntry {
    pub window: Window,
    pub app: Option<Arc<AppEntry>>,
}

/// Most recently focused first. A negative history means the window never had focus.
pub(crate) fn order(mut windows: Vec<Window>) -> Vec<Window> {
    windows.sort_by_key(|w| (w.focus_history < 0, w.focus_history));
    windows
}

/// Whether every word of `query` is in the title, class or app name.
pub(crate) fn matches(window: &Window, app_name: Option<&str>, query: &str) -> bool {
    let fields =
        [&window.title, &window.class, app_name.unwrap_or_default()].map(str::to_lowercase);
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| fields.iter().any(|field| field.contains(word)))
}

/// The previous window until the user types, so that Enter switches back to it.
pub(crate) fn initial(len: usize, query: &str) -> usize {
    usize::from(len > 1 && query.trim().is_empty())
}

#[cfg(test)]
pub(crate) fn window(id: &str, class: &str, title: &str, focus_history: i32) -> Window {
    Window {
        id: id.into(),
        order: 0,
        class: class.into(),
        initial_class: class.into(),
        title: title.into(),
        workspace: 1,
        at: (0, 0),
        size: (0, 0),
        floating: false,
        fullscreen: false,
        hidden: false,
        focus_history,
        identifier: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_is_most_recent_first() {
        let history = |list: [i32; 4]| {
            let windows = list.map(|n| window("a", "", "", n)).to_vec();
            order(windows)
                .iter()
                .map(|w| w.focus_history)
                .collect::<Vec<_>>()
        };
        assert_eq!(history([2, 0, 3, 1]), [0, 1, 2, 3]);
        // Hyprland reports -1 for a window that never had focus.
        assert_eq!(history([-1, 1, 0, 2]), [0, 1, 2, -1]);
    }

    #[test]
    fn matches_title_class_and_app_name() {
        let w = window("a", "brave-browser", "Mail", 0);
        assert!(matches(&w, None, ""));
        assert!(matches(&w, None, "brave mail"));
        assert!(matches(&w, None, "MAIL"));
        assert!(!matches(&w, None, "brave foo"));
        assert!(!matches(&w, None, "web"));
        assert!(matches(&w, Some("Brave Web"), "web mail"));
    }

    #[test]
    fn starts_on_the_previous_window() {
        assert_eq!(initial(3, ""), 1);
        assert_eq!(initial(1, ""), 0);
        assert_eq!(initial(0, ""), 0);
        assert_eq!(initial(3, "x"), 0);
    }
}
