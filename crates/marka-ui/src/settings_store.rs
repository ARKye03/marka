use std::path::PathBuf;

use gpui::{App, BorrowAppContext as _, Global};
use marka_settings::Settings;

pub struct SettingsStore {
    settings: Settings,
    path: PathBuf,
}

impl Global for SettingsStore {}

impl SettingsStore {
    pub fn in_memory(settings: Settings, path: PathBuf) -> Self {
        Self { settings, path }
    }

    fn save(&self) {
        if let Err(e) = self.settings.save(&self.path) {
            log::warn!("settings: save {}: {e}", self.path.display());
        }
    }
}

pub fn init(cx: &mut App, path: PathBuf) {
    cx.set_global(SettingsStore::in_memory(Settings::load(&path), path));
}

pub fn settings(cx: &App) -> &Settings {
    &cx.global::<SettingsStore>().settings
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
            init(cx, path.clone());
            update(cx, |s| s.theme = "nord".into());
            update(cx, |s| s.dock.pinned = Some(vec!["a.desktop".into()]));
        });
        let saved = Settings::load(&path);
        assert_eq!(saved.theme, "nord");
        assert_eq!(saved.dock.pinned, Some(vec!["a.desktop".to_string()]));
    }

    #[gpui::test]
    fn reload_reads_file_and_notifies(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let fired = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| {
            init(cx, path.clone());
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
            init(cx, path.clone());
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
            init(cx, dir.path().join("settings.toml"));
            let f = fired.clone();
            cx.observe_global::<SettingsStore>(move |_| f.set(f.get() + 1))
                .detach();
        });
        cx.update(|cx| update(cx, |s| s.dnd = true));
        assert_eq!(fired.get(), 1);
    }
}
