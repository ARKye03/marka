use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{SharedString, TouchPhase};
use marka_apps::{AppEntry, AppKey, Matcher, unit_app_name};
use marka_compositor::Window;
use marka_tray::TrayApp;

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
    pub(crate) windows: Vec<Window>,
    pub(crate) focused: bool,
    /// In the tray with no window open.
    pub(crate) background: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Click {
    Launch,
    Focus(String),
}

/// The installed apps behind the tray items.
///
/// The item's own name goes first: an app started from a terminal can share the terminal's unit.
/// The title is free text, so it counts only when the ID matches nothing.
pub(crate) fn background_apps(apps: &[TrayApp], matcher: &Matcher) -> Vec<Arc<AppEntry>> {
    apps.iter()
        .filter_map(|app| {
            matcher
                .lookup(&app.app_id, "")
                .or_else(|| matcher.lookup(&app.title, ""))
                .or_else(|| {
                    let name = unit_app_name(app.unit.as_deref()?)?;
                    matcher.lookup(&name, "")
                })
        })
        .collect()
}

pub(crate) fn build_items(
    pinned: &[String],
    clients: &[Window],
    background: &[Arc<AppEntry>],
    focused: Option<&str>,
    matcher: &Matcher,
    order: &mut LaunchOrder,
) -> Vec<DockItem> {
    let mut sorted: Vec<&Window> = clients.iter().collect();
    sorted.sort_by_key(|c| c.order);

    let mut running: Vec<(AppKey, Option<Arc<AppEntry>>, &Window)> = sorted
        .into_iter()
        .map(|c| {
            let (key, entry) = matcher.key(&c.class, &c.initial_class);
            (key, entry, c)
        })
        .collect();

    let background: Vec<(AppKey, &Arc<AppEntry>)> = background
        .iter()
        .map(|e| (AppKey::Desktop(e.id.clone()), e))
        .collect();

    let present: Vec<AppKey> = running
        .iter()
        .map(|(k, ..)| k)
        .chain(background.iter().map(|(k, _)| k))
        .cloned()
        .collect();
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
            background: false,
        });
    }

    for key in &order.0 {
        if items.iter().any(|i| &i.key == key) {
            continue;
        }
        let (entry, name) = if let Some((_, entry, first)) = running.iter().find(|(k, ..)| k == key)
        {
            let name = entry.as_ref().map_or(&first.class, |e| &e.name);
            (entry.clone(), name.clone())
        } else if let Some((_, entry)) = background.iter().find(|(k, _)| k == key) {
            (Some((*entry).clone()), entry.name.clone())
        } else {
            continue;
        };
        items.push(DockItem {
            name: name.into(),
            key: key.clone(),
            entry,
            pinned: false,
            windows: Vec::new(),
            focused: false,
            background: false,
        });
    }

    for (key, _, client) in running.drain(..) {
        if let Some(item) = items.iter_mut().find(|i| i.key == key) {
            item.windows.push(client.clone());
        }
    }
    for item in &mut items {
        item.focused = focused.is_some_and(|f| item.windows.iter().any(|w| w.id == f));
        item.background = item.windows.is_empty() && background.iter().any(|(k, _)| *k == item.key);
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
    item.windows.iter().position(|w| w.id == f)
}

pub(crate) fn click_target(item: &DockItem, focused: Option<&str>) -> Click {
    if item.windows.is_empty() {
        return Click::Launch;
    }
    match focused_index(item, focused) {
        Some(i) => Click::Focus(item.windows[(i + 1) % item.windows.len()].id.clone()),
        None => Click::Focus(item.windows[most_recent(item).unwrap_or(0)].id.clone()),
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
    Some(item.windows[next].id.clone())
}

/// Touchpad pixels per window step. GPUI scales Wayland axis values by 3, so this
/// is about 20 libinput units: a short swipe steps once, a long one a few times.
pub(crate) const SCROLL_STEP_PX: f32 = 60.;
/// A pause longer than this starts a new gesture (Wayland reports no touch phase).
pub(crate) const SCROLL_IDLE: Duration = Duration::from_millis(200);

/// Turns scroll events into window-cycle steps; `Some(true)` cycles forward
/// (wheel down). Wheel notches step once each; touchpad pixels accumulate.
#[derive(Default)]
pub(crate) struct ScrollAccum {
    ix: usize,
    acc: f32,
    last: Option<Instant>,
}

impl ScrollAccum {
    pub(crate) fn feed(
        &mut self,
        ix: usize,
        y: f32,
        precise: bool,
        phase: TouchPhase,
        now: Instant,
    ) -> Option<bool> {
        let fresh = self.ix != ix
            || phase == TouchPhase::Started
            || self
                .last
                .is_none_or(|t| now.duration_since(t) > SCROLL_IDLE)
            || self.acc * y < 0.;
        self.ix = ix;
        self.last = Some(now);
        if fresh || !precise {
            self.acc = 0.;
        }
        if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            self.last = None;
            return None;
        }
        if !precise {
            return (y != 0.).then_some(y < 0.);
        }
        self.acc += y;
        if self.acc.abs() < SCROLL_STEP_PX {
            return None;
        }
        let forward = self.acc < 0.;
        // One step per event; the remainder carries but never queues a backlog.
        self.acc %= SCROLL_STEP_PX;
        Some(forward)
    }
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
pub(crate) fn test_window(id: &str, class: &str) -> Window {
    Window {
        id: id.into(),
        order: 1,
        class: class.into(),
        initial_class: class.into(),
        title: String::new(),
        workspace: 1,
        at: (0, 0),
        size: (0, 0),
        floating: false,
        fullscreen: false,
        hidden: false,
        focus_history: 0,
        identifier: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use marka_apps::parse_entry;

    fn app(id: &str) -> Arc<AppEntry> {
        let src = format!("[Desktop Entry]\nType=Application\nName={id}\nExec={id}\n");
        Arc::new(parse_entry(id, &src, "Hyprland").unwrap())
    }

    fn client(id: &str, class: &str, order: u64, focus_history: i32) -> Window {
        Window {
            focus_history,
            order,
            ..test_window(id, class)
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

    fn item_with(windows: Vec<Window>) -> DockItem {
        DockItem {
            key: desktop("a"),
            entry: None,
            name: "a".into(),
            pinned: false,
            windows,
            focused: false,
            background: false,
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
        let items = build_items(&pins, &clients, &[], None, &m, &mut order);
        assert_eq!(keys(&items), [desktop("a"), desktop("c"), desktop("b")]);

        let clients = vec![
            client("b1", "b", 2, 1),
            client("a1", "a", 3, 0),
            client("d1", "d", 4, 2),
        ];
        let items = build_items(&pins, &clients, &[], None, &m, &mut order);
        assert_eq!(keys(&items), [desktop("a"), desktop("b"), desktop("d")]);
    }

    #[test]
    fn focus_does_not_reorder() {
        let m = matcher();
        let mut order = LaunchOrder::default();
        let mut clients = vec![client("b1", "b", 1, 0), client("c1", "c", 2, 1)];
        let first = keys(&build_items(&[], &clients, &[], None, &m, &mut order));
        clients[0].focus_history = 5;
        clients[1].focus_history = 0;
        let second = keys(&build_items(&[], &clients, &[], Some("c1"), &m, &mut order));
        assert_eq!(first, second);
    }

    #[test]
    fn missing_pin_skipped() {
        let m = matcher();
        let mut order = LaunchOrder::default();
        let pins = vec!["gone.desktop".to_string(), "a".to_string()];
        let items = build_items(&pins, &[], &[], None, &m, &mut order);
        assert_eq!(keys(&items), [desktop("a")]);
    }

    #[test]
    fn unmatched_class_item() {
        let m = matcher();
        let mut order = LaunchOrder::default();
        let items = build_items(&[], &[client("x1", "Xyz", 1, 0)], &[], None, &m, &mut order);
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
            &[],
            Some("a1"),
            &m,
            &mut order,
        );
        assert_eq!(items.len(), 1);
        assert!(items[0].pinned);
        assert!(items[0].focused);
        assert_eq!(items[0].windows.len(), 1);
    }

    fn in_background(items: &[DockItem]) -> Vec<AppKey> {
        let items = items.iter().filter(|i| i.background);
        items.map(|i| i.key.clone()).collect()
    }

    #[test]
    fn pinned_app_without_windows_is_marked() {
        let pins = vec!["a".to_string()];
        let mut order = LaunchOrder::default();
        let items = build_items(&pins, &[], &[app("a")], None, &matcher(), &mut order);
        assert_eq!(keys(&items), [desktop("a")]);
        assert!(items[0].background && items[0].pinned);
    }

    #[test]
    fn unpinned_app_keeps_its_place_in_the_background() {
        let m = matcher();
        let mut order = LaunchOrder::default();
        let clients = [client("b1", "b", 1, 0), client("c1", "c", 2, 1)];
        build_items(&[], &clients, &[app("b")], None, &m, &mut order);

        let left = &clients[1..];
        let items = build_items(&[], left, &[app("b")], None, &m, &mut order);
        assert_eq!(keys(&items), [desktop("b"), desktop("c")]);
        assert_eq!(in_background(&items), [desktop("b")]);

        let items = build_items(&[], left, &[], None, &m, &mut order);
        assert_eq!(keys(&items), [desktop("c")]);
    }

    #[test]
    fn app_with_a_window_is_not_in_the_background() {
        let mut order = LaunchOrder::default();
        let clients = [client("a1", "a", 1, 0)];
        let items = build_items(&[], &clients, &[app("a")], None, &matcher(), &mut order);
        assert_eq!(keys(&items), [desktop("a")]);
        assert_eq!(in_background(&items), []);
    }

    #[test]
    fn app_with_two_tray_items_appears_once() {
        let mut order = LaunchOrder::default();
        let twice = [app("a"), app("a")];
        let items = build_items(&[], &[], &twice, None, &matcher(), &mut order);
        assert_eq!(keys(&items), [desktop("a")]);
    }

    #[test]
    fn background_app_that_never_had_a_window_appears() {
        let mut order = LaunchOrder::default();
        let items = build_items(&[], &[], &[app("d")], None, &matcher(), &mut order);
        assert_eq!(in_background(&items), [desktop("d")]);
        assert_eq!(items[0].entry.as_ref().unwrap().id, "d");
        assert_eq!(items[0].name.as_ref(), "d");
        assert!(!items[0].pinned);
    }

    #[test]
    fn background_apps_match_by_name_then_unit() {
        let ids = ["discord.desktop", "telegram.desktop", "zellij.desktop"];
        let m = Matcher::new(&ids.map(app));
        let tray = |app_id: &str, unit: Option<&str>| TrayApp {
            app_id: app_id.into(),
            title: app_id.into(),
            unit: unit.map(Into::into),
        };
        let found = |t: TrayApp| -> Vec<String> {
            let apps = background_apps(&[t], &m);
            apps.iter().map(|a| a.id.clone()).collect()
        };
        let terminal = Some(r"app-fht\x2dcompositor-zellij-d495c4b7.scope");
        assert_eq!(
            found(tray(
                "discord_status_icon_1",
                Some("app-discord-97609.scope")
            )),
            ["discord.desktop"]
        );
        assert_eq!(found(tray("telegram", terminal)), ["telegram.desktop"]);
        assert!(found(tray("unknown", Some("app-other-1.scope"))).is_empty());
        assert!(found(tray("unknown", None)).is_empty());
    }

    #[test]
    fn tray_title_never_outranks_the_app_id() {
        let m = Matcher::new(&["org.example.Player", "discord"].map(app));
        let found = |app_id: &str, title: &str| -> Vec<String> {
            let tray = TrayApp {
                app_id: app_id.into(),
                title: title.into(),
                unit: None,
            };
            let apps = background_apps(&[tray], &m);
            apps.iter().map(|a| a.id.clone()).collect()
        };
        assert_eq!(found("player", "Discord"), ["org.example.Player"]);
        assert_eq!(found("status_icon_1", "Discord"), ["discord"]);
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
                w.focus_history = if w.id == next { 0 } else { w.focus_history + 1 };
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

    fn feed_all(acc: &mut ScrollAccum, t0: Instant, deltas: &[(u64, f32)]) -> Vec<bool> {
        deltas
            .iter()
            .filter_map(|&(ms, y)| {
                acc.feed(
                    0,
                    y,
                    true,
                    TouchPhase::Moved,
                    t0 + Duration::from_millis(ms),
                )
            })
            .collect()
    }

    #[test]
    fn scroll_pixels_step_once_per_threshold() {
        let mut acc = ScrollAccum::default();
        let t0 = Instant::now();
        let small: Vec<(u64, f32)> = (0..12).map(|i| (i * 10, -10.)).collect();
        assert_eq!(feed_all(&mut acc, t0, &small), vec![true, true]);
    }

    #[test]
    fn scroll_remainder_carries() {
        let mut acc = ScrollAccum::default();
        let t0 = Instant::now();
        assert_eq!(feed_all(&mut acc, t0, &[(0, 50.), (10, 50.)]), vec![false]);
        // 40 left over: 20 more crosses again.
        assert_eq!(feed_all(&mut acc, t0, &[(20, 20.)]), vec![false]);
    }

    #[test]
    fn scroll_large_delta_steps_once() {
        let mut acc = ScrollAccum::default();
        let t0 = Instant::now();
        assert_eq!(feed_all(&mut acc, t0, &[(0, 500.), (10, 1.)]), vec![false]);
    }

    #[test]
    fn scroll_direction_change_resets() {
        let mut acc = ScrollAccum::default();
        let t0 = Instant::now();
        assert!(feed_all(&mut acc, t0, &[(0, 50.), (10, -50.), (20, 50.)]).is_empty());
    }

    #[test]
    fn scroll_idle_gap_resets() {
        let mut acc = ScrollAccum::default();
        let t0 = Instant::now();
        assert!(feed_all(&mut acc, t0, &[(0, 50.), (500, 50.)]).is_empty());
    }

    #[test]
    fn scroll_item_change_resets() {
        let mut acc = ScrollAccum::default();
        let t0 = Instant::now();
        assert_eq!(acc.feed(0, 50., true, TouchPhase::Moved, t0), None);
        assert_eq!(acc.feed(1, 50., true, TouchPhase::Moved, t0), None);
    }

    #[test]
    fn scroll_phase_end_resets() {
        let mut acc = ScrollAccum::default();
        let t0 = Instant::now();
        assert_eq!(acc.feed(0, 50., true, TouchPhase::Moved, t0), None);
        assert_eq!(acc.feed(0, 0., true, TouchPhase::Ended, t0), None);
        assert_eq!(acc.feed(0, 50., true, TouchPhase::Moved, t0), None);
    }

    #[test]
    fn scroll_lines_step_immediately() {
        let mut acc = ScrollAccum::default();
        let t0 = Instant::now();
        assert_eq!(acc.feed(0, -1., false, TouchPhase::Moved, t0), Some(true));
        assert_eq!(acc.feed(0, -1., false, TouchPhase::Moved, t0), Some(true));
        assert_eq!(acc.feed(0, 3., false, TouchPhase::Moved, t0), Some(false));
        assert_eq!(acc.feed(0, 0., false, TouchPhase::Moved, t0), None);
    }
}
