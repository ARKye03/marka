use super::def::{ThemeDef, builtin, from_core};
use std::path::Path;

pub use marka_settings::theme::{themes_dir, themes_dir_from};

pub fn discover_in(dir: &Path) -> Vec<ThemeDef> {
    marka_settings::theme::discover_in(dir)
        .iter()
        .map(from_core)
        .collect()
}

pub fn discover() -> Vec<ThemeDef> {
    marka_settings::theme::discover()
        .iter()
        .map(from_core)
        .collect()
}

pub fn find_in(themes: &[ThemeDef], id: &str) -> ThemeDef {
    if let Some(t) = themes.iter().find(|t| t.id == id) {
        return t.clone();
    }
    log::warn!("theme: unknown theme {id:?}, falling back to mocha");
    themes
        .iter()
        .find(|t| t.id == "mocha")
        .unwrap_or_else(|| builtin())
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Hsla, Rgba};
    use std::fs;

    fn red() -> Hsla {
        Rgba::try_from("#ff0000").unwrap().into()
    }

    #[test]
    fn find_unknown_falls_back() {
        let list = discover_in(Path::new("/nonexistent-marka-dir"));
        assert_eq!(find_in(&list, "gone").id, "mocha");
        assert_eq!(find_in(&list, "catppuccin").id, "catppuccin");
    }

    #[test]
    fn find_fallback_uses_user_mocha() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("mocha.toml"), "[dark]\nprimary = \"#ff0000\"").unwrap();
        let list = discover_in(d.path());
        assert_eq!(find_in(&list, "gone").dark.primary, red());
    }
}
