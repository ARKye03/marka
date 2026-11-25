use std::sync::Arc;

use gpui::SharedString;
use marka_apps::AppEntry;
use marka_hyprland::ClientInfo;

use crate::matcher::Matcher;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AppKey {
    Desktop(String),
    Class(String),
}

#[derive(Default)]
pub(crate) struct LaunchOrder(Vec<AppKey>);

impl LaunchOrder {
    pub(crate) fn sync(&mut self, present: &[AppKey]) {
        self.0.retain(|k| present.contains(k));
        for key in present {
            if !self.0.contains(key) {
                self.0.push(key.clone());
            }
        }
    }
}

#[derive(PartialEq)]
pub(crate) struct DockItem {
    pub(crate) key: AppKey,
    pub(crate) entry: Option<Arc<AppEntry>>,
    pub(crate) name: SharedString,
    pub(crate) pinned: bool,
    pub(crate) windows: Vec<ClientInfo>,
    pub(crate) focused: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Click {
    Launch,
    Focus(String),
}

fn key_for(client: &ClientInfo, matcher: &Matcher) -> (AppKey, Option<Arc<AppEntry>>) {
    match matcher.lookup(&client.class, &client.initial_class) {
        Some(entry) => (AppKey::Desktop(entry.id.clone()), Some(entry)),
        None => (AppKey::Class(client.class.to_lowercase()), None),
    }
}

pub(crate) fn build_items(
    pinned: &[String],
    clients: &[ClientInfo],
    focused: Option<&str>,
    matcher: &Matcher,
    order: &mut LaunchOrder,
) -> Vec<DockItem> {
    let mut sorted: Vec<&ClientInfo> = clients.iter().collect();
    sorted.sort_by_key(|c| c.stable_id);

    let mut running: Vec<(AppKey, Option<Arc<AppEntry>>, &ClientInfo)> = sorted
        .into_iter()
        .map(|c| {
            let (key, entry) = key_for(c, matcher);
            (key, entry, c)
        })
        .collect();

    let present: Vec<AppKey> = running.iter().map(|(k, ..)| k.clone()).collect();
    order.sync(&present);

    let mut items: Vec<DockItem> = Vec::new();
    for id in pinned {
        let Some(entry) = matcher.by_id(id) else {
            continue;
        };
        let key = AppKey::Desktop(entry.id.clone());
        if items.iter().any(|i| i.key == key) {
            continue;
        }
        items.push(DockItem {
            name: entry.name.clone().into(),
            key,
            entry: Some(entry),
            pinned: true,
            windows: Vec::new(),
            focused: false,
        });
    }

    for key in &order.0 {
        if items.iter().any(|i| &i.key == key) {
            continue;
        }
        let Some(pos) = running.iter().position(|(k, ..)| k == key) else {
            continue;
        };
        let (key, entry, first) = running[pos].clone();
        items.push(DockItem {
            name: entry
                .as_ref()
                .map_or_else(|| first.class.clone(), |e| e.name.clone())
                .into(),
            key,
            entry,
            pinned: false,
            windows: Vec::new(),
            focused: false,
        });
    }

    for (key, _, client) in running.drain(..) {
        if let Some(item) = items.iter_mut().find(|i| i.key == key) {
            item.windows.push(client.clone());
        }
    }
    for item in &mut items {
        item.focused = focused.is_some_and(|f| item.windows.iter().any(|w| w.addr == f));
    }

    items
}

fn most_recent(item: &DockItem) -> Option<usize> {
    item.windows
        .iter()
        .enumerate()
        .min_by_key(|(_, w)| w.focus_history)
        .map(|(i, _)| i)
}

fn focused_index(item: &DockItem, focused: Option<&str>) -> Option<usize> {
    let f = focused?;
    item.windows.iter().position(|w| w.addr == f)
}

pub(crate) fn click_target(item: &DockItem, focused: Option<&str>) -> Click {
    if item.windows.is_empty() {
        return Click::Launch;
    }
    match focused_index(item, focused) {
        Some(i) => Click::Focus(item.windows[(i + 1) % item.windows.len()].addr.clone()),
        None => Click::Focus(item.windows[most_recent(item).unwrap_or(0)].addr.clone()),
    }
}

pub(crate) fn cycle(item: &DockItem, focused: Option<&str>, forward: bool) -> Option<String> {
    let n = item.windows.len();
    if n == 0 {
        return None;
    }
    let start = focused_index(item, focused).or_else(|| most_recent(item))?;
    let next = if forward {
        (start + 1) % n
    } else {
        (start + n - 1) % n
    };
    Some(item.windows[next].addr.clone())
}

pub(crate) fn is_empty_dock(items: &[DockItem]) -> bool {
    items.is_empty()
}

/// Moves `pins[from]` so it ends at index `to`; out-of-range indices leave it unchanged.
pub(crate) fn reorder(pins: &[String], from: usize, to: usize) -> Vec<String> {
    let mut out = pins.to_vec();
    if from < out.len() && to < out.len() {
        let moved = out.remove(from);
        out.insert(to, moved);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use marka_apps::parse_entry;

    fn app(id: &str) -> Arc<AppEntry> {
        let src = format!("[Desktop Entry]\nType=Application\nName={id}\nExec={id}\n");
        Arc::new(parse_entry(id, &src, "Hyprland").unwrap())
    }

    fn client(addr: &str, class: &str, stable_id: u64, focus_history: i32) -> ClientInfo {
        ClientInfo {
            addr: addr.into(),
            class: class.into(),
            initial_class: class.into(),
            title: String::new(),
            workspace: 1,
            focus_history,
            stable_id,
        }
    }

    fn matcher() -> Matcher {
        Matcher::new(&[app("a"), app("b"), app("c"), app("d")])
    }

    fn keys(items: &[DockItem]) -> Vec<AppKey> {
        items.iter().map(|i| i.key.clone()).collect()
    }

    fn desktop(id: &str) -> AppKey {
        AppKey::Desktop(id.into())
    }

    fn item_with(windows: Vec<ClientInfo>) -> DockItem {
        DockItem {
            key: desktop("a"),
            entry: None,
            name: "a".into(),
            pinned: false,
            windows,
            focused: false,
        }
    }

    #[test]
    fn pinned_first_then_launch_order() {
        let m = matcher();
        let mut order = LaunchOrder::default();
        let pins = vec!["a".to_string()];
        let clients = vec![
            client("b1", "b", 2, 1),
            client("c1", "c", 1, 2),
            client("a1", "a", 3, 0),
        ];
        let items = build_items(&pins, &clients, None, &m, &mut order);
        assert_eq!(keys(&items), [desktop("a"), desktop("c"), desktop("b")]);

        let clients = vec![
            client("b1", "b", 2, 1),
            client("a1", "a", 3, 0),
            client("d1", "d", 4, 2),
        ];
        let items = build_items(&pins, &clients, None, &m, &mut order);
        assert_eq!(keys(&items), [desktop("a"), desktop("b"), desktop("d")]);
    }

    #[test]
    fn focus_does_not_reorder() {
        let m = matcher();
        let mut order = LaunchOrder::default();
        let mut clients = vec![client("b1", "b", 1, 0), client("c1", "c", 2, 1)];
        let first = keys(&build_items(&[], &clients, None, &m, &mut order));
        clients[0].focus_history = 5;
        clients[1].focus_history = 0;
        let second = keys(&build_items(&[], &clients, Some("c1"), &m, &mut order));
        assert_eq!(first, second);
    }

    #[test]
    fn missing_pin_skipped() {
        let m = matcher();
        let mut order = LaunchOrder::default();
        let pins = vec!["gone.desktop".to_string(), "a".to_string()];
        let items = build_items(&pins, &[], None, &m, &mut order);
        assert_eq!(keys(&items), [desktop("a")]);
    }

    #[test]
    fn unmatched_class_item() {
        let m = matcher();
        let mut order = LaunchOrder::default();
        let items = build_items(&[], &[client("x1", "Xyz", 1, 0)], None, &m, &mut order);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].key, AppKey::Class("xyz".into()));
        assert!(items[0].entry.is_none());
        assert_eq!(items[0].name.as_ref(), "Xyz");
        assert!(!items[0].pinned);
    }

    #[test]
    fn pinned_and_running_merge() {
        let m = matcher();
        let mut order = LaunchOrder::default();
        let pins = vec!["a".to_string()];
        let items = build_items(
            &pins,
            &[client("a1", "a", 1, 0)],
            Some("a1"),
            &m,
            &mut order,
        );
        assert_eq!(items.len(), 1);
        assert!(items[0].pinned);
        assert!(items[0].focused);
        assert_eq!(items[0].windows.len(), 1);
    }

    #[test]
    fn click_launch_focus_cycle() {
        assert_eq!(click_target(&item_with(vec![]), None), Click::Launch);

        let item = item_with(vec![client("w1", "a", 1, 3), client("w2", "a", 2, 1)]);
        assert_eq!(
            click_target(&item, Some("other")),
            Click::Focus("w2".into())
        );
        assert_eq!(click_target(&item, Some("w1")), Click::Focus("w2".into()));
    }

    #[test]
    fn cycle_visits_all_windows() {
        let mut item = item_with(vec![
            client("w1", "a", 1, 0),
            client("w2", "a", 2, 1),
            client("w3", "a", 3, 2),
        ]);
        let mut focused = "w1".to_string();
        let mut visited = Vec::new();
        for _ in 0..6 {
            let Click::Focus(next) = click_target(&item, Some(&focused)) else {
                panic!("expected focus");
            };
            for w in &mut item.windows {
                w.focus_history = if w.addr == next {
                    0
                } else {
                    w.focus_history + 1
                };
            }
            visited.push(next.clone());
            focused = next;
        }
        assert_eq!(visited, ["w2", "w3", "w1", "w2", "w3", "w1"]);
    }

    #[test]
    fn scroll_cycle_backward() {
        let item = item_with(vec![
            client("w1", "a", 1, 0),
            client("w2", "a", 2, 1),
            client("w3", "a", 3, 2),
        ]);
        assert_eq!(cycle(&item, Some("w1"), false), Some("w3".into()));
        assert_eq!(cycle(&item, Some("w1"), true), Some("w2".into()));
        assert_eq!(cycle(&item_with(vec![]), None, true), None);
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn reorder_moves() {
        let pins = strings(&["a", "b", "c"]);
        assert_eq!(reorder(&pins, 0, 2), strings(&["b", "c", "a"]));
        assert_eq!(reorder(&pins, 2, 0), strings(&["c", "a", "b"]));
    }

    #[test]
    fn reorder_noop_out_of_range() {
        let pins = strings(&["a", "b", "c"]);
        assert_eq!(reorder(&pins, 3, 0), pins);
        assert_eq!(reorder(&pins, 0, 3), pins);
        assert_eq!(reorder(&[], 0, 0), Vec::<String>::new());
    }
}
