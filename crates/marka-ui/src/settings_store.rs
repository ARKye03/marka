use std::path::PathBuf;

use gpui::{App, BorrowAppContext as _, Global};
use marka_settings::{Settings, load_pins, save_pins};

pub struct SettingsStore {
    settings: Settings,
    path: PathBuf,
    pins: Option<Vec<String>>,
    pins_path: PathBuf,
}

impl Global for SettingsStore {}

impl SettingsStore {
    pub fn in_memory(
        settings: Settings,
        path: PathBuf,
        pins: Option<Vec<String>>,
        pins_path: PathBuf,
    ) -> Self {
        Self {
            settings,
            path,
            pins,
            pins_path,
        }
    }

    fn save(&self) {
        if let Err(e) = self.settings.save(&self.path) {
            log::warn!("settings: save {}: {e}", self.path.display());
        }
    }
}

pub fn init(cx: &mut App, path: PathBuf, pins_path: PathBuf) {
    cx.set_global(SettingsStore::in_memory(
        Settings::load(&path),
        path,
        load_pins(&pins_path),
        pins_path,
    ));
}

/// Applies the configured language and keeps it in sync with later changes, refreshing windows.
/// Separate from `init` so tests never resolve `Auto` from the real environment.
pub fn init_language(cx: &mut App) {
    let mut language = settings(cx).language;
    marka_i18n::set(marka_i18n::system(language.choice()));
    cx.observe_global::<SettingsStore>(move |cx| {
        let now = settings(cx).language;
        if now != language {
            language = now;
            marka_i18n::set(marka_i18n::system(now.choice()));
            cx.refresh_windows();
        }
    })
    .detach();
}

pub fn settings(cx: &App) -> &Settings {
    &cx.global::<SettingsStore>().settings
}

/// Dock pins; `None` until first set, meaning defaults have not been seeded.
pub fn pins(cx: &App) -> Option<&[String]> {
    cx.global::<SettingsStore>().pins.as_deref()
}

/// Applies `f` to the pins (starting empty if unset), writes them and notifies observers.
pub fn update_pins(cx: &mut App, f: impl FnOnce(&mut Vec<String>)) {
    cx.update_global::<SettingsStore, _>(|store, _| {
        let pins = store.pins.get_or_insert_with(Vec::new);
        f(pins);
        if let Err(e) = save_pins(&store.pins_path, pins) {
            log::warn!("pins: save {}: {e}", store.pins_path.display());
        }
    });
}

/// Applies `f` and writes to disk. Observers of the global are notified.
pub fn update(cx: &mut App, f: impl FnOnce(&mut Settings)) {
    cx.update_global::<SettingsStore, _>(|store, _| {
        f(&mut store.settings);
        store.save();
    });
}

/// Applies `f` and notifies observers without writing, for live previews; follow with `save`.
pub fn preview(cx: &mut App, f: impl FnOnce(&mut Settings)) {
    cx.update_global::<SettingsStore, _>(|store, _| f(&mut store.settings));
}

/// Re-reads the settings file and notifies observers without writing. Keeps the current settings on error.
pub fn reload(cx: &mut App) -> Result<(), String> {
    let loaded = Settings::try_load(&cx.global::<SettingsStore>().path)
        .map_err(|e| format!("settings: {e}"))?;
    cx.update_global::<SettingsStore, _>(|store, _| store.settings = loaded);
    Ok(())
}

pub fn save(cx: &App) {
    cx.global::<SettingsStore>().save();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn updates_keep_other_fields(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        cx.update(|cx| {
            init(cx, path.clone(), dir.path().join("dock.json"));
            update(cx, |s| s.theme = "nord".into());
            update(cx, |s| s.dnd = true);
        });
        let saved = Settings::load(&path);
        assert_eq!(saved.theme, "nord");
        assert!(saved.dnd);
    }

    #[gpui::test]
    fn update_pins_saves_and_notifies(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let pins_path = dir.path().join("dock.json");
        let fired = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| {
            init(cx, dir.path().join("settings.toml"), pins_path.clone());
            assert_eq!(pins(cx), None);
            let f = fired.clone();
            cx.observe_global::<SettingsStore>(move |_| f.set(f.get() + 1))
                .detach();
        });
        cx.update(|cx| {
            update_pins(cx, |p| p.push("a.desktop".into()));
            assert_eq!(pins(cx), Some(&["a.desktop".to_string()][..]));
        });
        assert_eq!(fired.get(), 1);
        assert_eq!(load_pins(&pins_path), Some(vec!["a.desktop".to_string()]));
        cx.update(|cx| update_pins(cx, |p| p.clear()));
        assert_eq!(load_pins(&pins_path), Some(vec![]));
    }

    #[gpui::test]
    fn reload_reads_file_and_notifies(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let fired = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| {
            init(cx, path.clone(), dir.path().join("dock.json"));
            let f = fired.clone();
            cx.observe_global::<SettingsStore>(move |_| f.set(f.get() + 1))
                .detach();
        });
        Settings {
            theme: "nord".into(),
            ..Settings::default()
        }
        .save(&path)
        .unwrap();
        cx.update(|cx| {
            assert_eq!(reload(cx), Ok(()));
            assert_eq!(settings(cx).theme, "nord");
        });
        assert_eq!(fired.get(), 1);
    }

    #[gpui::test]
    fn reload_keeps_settings_on_parse_error(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        cx.update(|cx| {
            init(cx, path.clone(), dir.path().join("dock.json"));
            update(cx, |s| s.theme = "nord".into());
        });
        std::fs::write(&path, b"{").unwrap();
        cx.update(|cx| {
            let e = reload(cx).unwrap_err();
            assert!(e.starts_with("settings: "), "{e}");
            assert_eq!(settings(cx).theme, "nord");
        });
        assert_eq!(std::fs::read(&path).unwrap(), b"{");
    }

    #[gpui::test]
    fn update_notifies_observers(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fired = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| {
            init(
                cx,
                dir.path().join("settings.toml"),
                dir.path().join("dock.json"),
            );
            let f = fired.clone();
            cx.observe_global::<SettingsStore>(move |_| f.set(f.get() + 1))
                .detach();
        });
        cx.update(|cx| update(cx, |s| s.dnd = true));
        assert_eq!(fired.get(), 1);
    }
}
