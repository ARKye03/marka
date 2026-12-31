use std::io;
use std::sync::Arc;

use gpui::{App, AppContext as _, Entity, Global};
use marka_apps::{AppEntry, AppKey, Matcher, unit_app_name};
use marka_compositor::{Action, Compositor, Kind, Window};
use marka_notifd::model::Notification;
use marka_runner::AppIndex;

use crate::store::Store;

struct Focuser(Arc<Compositor>);

impl Global for Focuser {}

pub(crate) fn init(cx: &mut App) {
    let Some(comp) = Compositor::detect().map(Arc::new) else {
        return log::error!("notifications: no compositor detected");
    };
    if comp.kind() == Kind::Fht {
        // fht does not report the focus order; `windows()` only knows it while a watch runs.
        let comp = comp.clone();
        cx.background_spawn(async move { comp.watch(|_| {}).await })
            .detach();
    }
    cx.set_global(Focuser(comp));
}

/// The window to focus for `n`: of the app that sent it, the active one or else the most recent.
fn target(
    n: &Notification,
    windows: &[Window],
    active: Option<&str>,
    apps: &[Arc<AppEntry>],
) -> Option<String> {
    let matcher = Matcher::new(apps);
    let entries = |name: &str| match matcher.lookup(name, "") {
        Some(e) => vec![e],
        None => apps
            .iter()
            .filter(|e| e.name.eq_ignore_ascii_case(name))
            .cloned()
            .collect(),
    };
    let window = |name: &str| {
        let (found, class) = (entries(name), name.to_lowercase());
        windows
            .iter()
            .filter(|w| match matcher.key(&w.class, &w.initial_class).0 {
                AppKey::Desktop(id) => found.iter().any(|e| e.id == id),
                AppKey::Class(c) => found.is_empty() && c == class,
            })
            .min_by_key(|w| (active != Some(w.id.as_str()), w.focus_history))
            .map(|w| w.id.clone())
    };

    // An id can itself end in `.desktop`, e.g. `org.telegram.desktop`, so the raw hint goes first.
    let hint = n.desktop_entry.as_deref().unwrap_or_default();
    let stem = hint.strip_suffix(".desktop").unwrap_or(hint);
    let sent_as = [hint, stem, &n.app_name];
    let names = || sent_as.into_iter().filter(|name| !name.is_empty());
    if let Some(id) = names().find_map(window) {
        return Some(id);
    }
    // An app started from a terminal can share the terminal's unit, so a known app never uses it,
    // unless it runs inside the terminal's window.
    if names().flat_map(entries).any(|e| !e.terminal) {
        return None;
    }
    window(&unit_app_name(n.sender_unit.as_deref()?)?)
}

/// `true` when the app has a window, which then has focus.
async fn focus(comp: &Compositor, n: &Notification, apps: &[Arc<AppEntry>]) -> io::Result<bool> {
    let windows = comp.windows().await?;
    // Read last: the default action can make the app raise the right window itself.
    let active = comp.bar_state().await?.active_id;
    let Some(id) = target(n, &windows, active.as_deref(), apps) else {
        return Ok(false);
    };
    if active.as_ref() != Some(&id) {
        comp.dispatch(&Action::FocusWindow(id)).await?;
    }
    Ok(true)
}

/// A click on the card: runs the default action, then focuses the app that sent it.
pub(crate) fn activate(id: u32, store: &Entity<Store>, cx: &mut App) {
    let Some(n) = store.read(cx).get(id).cloned() else {
        return;
    };
    store.update(cx, |s, cx| {
        if n.actions.iter().any(|(key, _)| key == "default") {
            s.invoke(id, "default", cx);
        } else {
            s.hide_popup(id, cx);
        }
    });

    let Some(comp) = cx.try_global::<Focuser>().map(|f| f.0.clone()) else {
        return;
    };
    let apps = cx
        .try_global::<AppIndex>()
        .map_or_else(Vec::new, |i| i.apps.clone());
    let focused = cx.background_spawn(async move { focus(&comp, &n, &apps).await });
    cx.spawn(async move |cx| match focused.await {
        Ok(true) => cx.update(crate::close),
        Ok(false) => {}
        Err(e) => log::error!("notifications: focus the sender: {e}"),
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use marka_apps::parse_entry;
    use marka_notifd::model::Urgency;

    use super::*;
    use crate::popups::ANIM;
    use crate::store::tests::{feed, history_ids, note, notified, setup, visible};

    const ZELLIJ_UNIT: &str = r"app-fht\x2dcompositor-zellij-d495c4b7.scope";

    fn app(id: &str, name: &str) -> Arc<AppEntry> {
        let src = format!("[Desktop Entry]\nType=Application\nName={name}\nExec=/bin/x-{id}\n");
        Arc::new(parse_entry(id, &src, "fht").unwrap())
    }

    fn apps() -> Vec<Arc<AppEntry>> {
        vec![
            app("brave-browser.desktop", "Brave"),
            app("org.telegram.desktop.desktop", "Telegram Desktop"),
            app("dev.zellij.Zellij.desktop", "Zellij"),
        ]
    }

    fn window(id: &str, class: &str, focus_history: i32) -> Window {
        Window {
            id: id.into(),
            order: 0,
            class: class.into(),
            initial_class: class.into(),
            title: String::new(),
            workspace: 1,
            at: (0, 0),
            size: (1, 1),
            floating: false,
            fullscreen: false,
            hidden: false,
            focus_history,
            identifier: None,
        }
    }

    fn windows() -> Vec<Window> {
        vec![
            window("brave", "brave-browser", 2),
            window("telegram", "org.telegram.desktop", 1),
            window("terminal", "dev.zellij.Zellij", 0),
        ]
    }

    fn sent(hint: Option<&str>, name: &str, unit: Option<&str>) -> Notification {
        let mut n = note(1, Urgency::Normal);
        n.desktop_entry = hint.map(Into::into);
        n.app_name = name.into();
        n.sender_unit = unit.map(Into::into);
        n
    }

    fn found(n: Notification, windows: &[Window]) -> Option<String> {
        target(&n, windows, None, &apps())
    }

    #[test]
    fn hint_finds_the_window() {
        for hint in ["brave-browser", "brave-browser.desktop"] {
            let got = found(sent(Some(hint), "whatever", None), &windows());
            assert_eq!(got.as_deref(), Some("brave"), "{hint}");
        }
    }

    #[test]
    fn name_finds_the_window() {
        for (name, id) in [
            ("Brave-Browser", "brave"),
            ("brave", "brave"),
            ("telegram DESKTOP", "telegram"),
        ] {
            let got = found(sent(None, name, None), &windows());
            assert_eq!(got.as_deref(), Some(id), "{name}");
        }
    }

    #[test]
    fn name_is_tried_when_the_hinted_app_has_no_window() {
        let open = [window("telegram", "org.telegram.desktop", 0)];
        let n = sent(Some("brave-browser"), "Telegram Desktop", None);
        assert_eq!(found(n, &open).as_deref(), Some("telegram"));
    }

    #[test]
    fn unit_finds_the_terminal() {
        let n = sent(None, "notify-send", Some(ZELLIJ_UNIT));
        assert_eq!(found(n, &windows()).as_deref(), Some("terminal"));
    }

    #[test]
    fn unit_is_ignored_when_the_app_is_known() {
        let open = [window("terminal", "dev.zellij.Zellij", 0)];
        let n = sent(None, "Telegram Desktop", Some(ZELLIJ_UNIT));
        assert_eq!(found(n, &open), None);
    }

    #[test]
    fn unit_finds_the_terminal_of_a_terminal_app() {
        let src = "[Desktop Entry]\nType=Application\nName=ncspot\nExec=ncspot\nTerminal=true\n";
        let mut apps = apps();
        apps.push(Arc::new(parse_entry("ncspot", src, "fht").unwrap()));
        let n = sent(None, "ncspot", Some(ZELLIJ_UNIT));
        assert_eq!(
            target(&n, &windows(), None, &apps).as_deref(),
            Some("terminal")
        );
    }

    #[test]
    fn hint_ending_in_desktop_matches_by_class() {
        let open = [window("telegram", "org.telegram.desktop", 0)];
        let n = sent(Some("org.telegram.desktop"), "whatever", None);
        assert_eq!(target(&n, &open, None, &[]).as_deref(), Some("telegram"));
    }

    #[test]
    fn every_app_with_the_name_is_tried() {
        let apps = [
            app("code", "Visual Studio Code"),
            app("com.visualstudio.code-oss", "Visual Studio Code"),
        ];
        let n = sent(None, "Visual Studio Code", None);
        for class in ["code", "com.visualstudio.code-oss"] {
            let open = [window("editor", class, 0)];
            let got = target(&n, &open, None, &apps);
            assert_eq!(got.as_deref(), Some("editor"), "{class}");
        }
    }

    #[test]
    fn window_without_a_desktop_entry_matches_by_class() {
        let open = [window("game", "MyGame", 0)];
        let n = sent(None, "mygame", None);
        assert_eq!(found(n, &open).as_deref(), Some("game"));
    }

    #[test]
    fn most_recent_window_wins() {
        let open = [
            window("old", "brave-browser", 3),
            window("recent", "brave-browser", 1),
            window("oldest", "brave-browser", 7),
            window("other", "dev.zellij.Zellij", 0),
        ];
        let n = sent(Some("brave-browser"), "Brave", None);
        assert_eq!(found(n, &open).as_deref(), Some("recent"));
    }

    #[test]
    fn focused_window_of_the_app_is_kept() {
        let open = [
            window("recent", "brave-browser", 0),
            window("raised", "brave-browser", 1),
            window("terminal", "dev.zellij.Zellij", 2),
        ];
        let n = sent(Some("brave-browser"), "Brave", None);
        let got = |active| target(&n, &open, Some(active), &apps());
        assert_eq!(got("raised").as_deref(), Some("raised"));
        assert_eq!(got("terminal").as_deref(), Some("recent"));
    }

    #[test]
    fn no_match_is_none() {
        let open = [
            window("nameless", "", 0),
            window("brave", "brave-browser", 1),
        ];
        for n in [
            sent(None, "", None),
            sent(Some(""), "", Some("")),
            sent(Some("nope"), "nothing", Some("session-1.scope")),
            sent(None, "nothing", Some("app-gone-1.scope")),
        ] {
            assert_eq!(found(n.clone(), &open), None, "{n:?}");
        }
    }

    #[gpui::test]
    fn click_without_default_hides_the_popup_and_keeps_history(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        feed(&store, cx, notified(note(1, Urgency::Normal)));
        cx.update(|cx| activate(1, &store, cx));
        assert!(visible(&store, cx).is_empty());
        cx.advance_clock(ANIM);
        cx.run_until_parked();
        assert_eq!(history_ids(&store, cx), [1]);
    }

    #[gpui::test]
    fn click_with_default_invokes_it(cx: &mut TestAppContext) {
        let (store, _dir) = setup(cx);
        let mut n = note(1, Urgency::Normal);
        n.actions = vec![("default".into(), "Open".into())];
        feed(&store, cx, notified(n));
        cx.update(|cx| activate(1, &store, cx));
        cx.run_until_parked();
        assert!(history_ids(&store, cx).is_empty());
        assert!(visible(&store, cx).is_empty());
    }
}
