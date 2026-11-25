use super::def::{ThemeDef, builtins, parse};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub fn themes_dir_from(xdg: Option<OsString>, home: Option<OsString>) -> PathBuf {
    xdg.filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(home.unwrap_or_default()).join(".config"))
        .join("marka/themes")
}

pub fn themes_dir() -> PathBuf {
    themes_dir_from(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
}

pub fn discover_in(dir: &Path) -> Vec<ThemeDef> {
    let mut themes = builtins().to_vec();
    for path in theme_files(dir) {
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let parsed = std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|src| parse(id, &src).map_err(|e| e.to_string()));
        match parsed {
            Ok(theme) => match themes.iter_mut().find(|t| t.id == theme.id) {
                Some(slot) => *slot = theme,
                None => themes.push(theme),
            },
            Err(reason) => log::warn!("theme: skipping {}: {reason}", path.display()),
        }
    }
    themes.sort_by_cached_key(|t| (t.name.to_lowercase(), t.id.clone()));
    themes
}

fn theme_files(dir: &Path) -> Vec<PathBuf> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!("theme: cannot read {}: {e}", dir.display());
            }
            return Vec::new();
        }
    };
    entries
        .filter_map(|entry| match entry {
            Ok(entry) => Some(entry.path()),
            Err(e) => {
                log::warn!("theme: bad entry in {}: {e}", dir.display());
                None
            }
        })
        .filter(|p| p.extension().is_some_and(|e| e == "toml") && p.is_file())
        .collect()
}

pub fn discover() -> Vec<ThemeDef> {
    discover_in(&themes_dir())
}

pub fn find_in(themes: &[ThemeDef], id: &str) -> ThemeDef {
    if let Some(t) = themes.iter().find(|t| t.id == id) {
        return t.clone();
    }
    log::warn!("theme: unknown theme {id:?}, falling back to mocha");
    themes
        .iter()
        .find(|t| t.id == "mocha")
        .unwrap_or_else(|| super::def::builtin())
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Hsla, Rgba};
    use std::fs;

    fn os(s: &str) -> Option<OsString> {
        Some(s.into())
    }

    fn ids(list: &[ThemeDef]) -> Vec<String> {
        list.iter().map(|t| t.id.to_string()).collect()
    }

    fn red() -> Hsla {
        Rgba::try_from("#ff0000").unwrap().into()
    }

    #[test]
    fn dir_prefers_xdg() {
        assert_eq!(
            themes_dir_from(os("/x"), os("/h")),
            PathBuf::from("/x/marka/themes")
        );
    }

    #[test]
    fn dir_falls_back_to_home() {
        assert_eq!(
            themes_dir_from(None, os("/h")),
            PathBuf::from("/h/.config/marka/themes")
        );
    }

    #[test]
    fn empty_xdg_ignored() {
        assert_eq!(
            themes_dir_from(os(""), os("/h")),
            PathBuf::from("/h/.config/marka/themes")
        );
    }

    #[test]
    fn missing_dir_gives_builtins_only() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(discover_in(&d.path().join("nope")).len(), builtins().len());
    }

    #[test]
    fn junk_ignored() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("notes.txt"), "hi").unwrap();
        fs::create_dir(d.path().join("sub.toml")).unwrap();
        fs::write(d.path().join("broken.toml"), "[[[").unwrap();
        fs::write(d.path().join("nord.toml"), "[dark]\nprimary = \"#88c0d0\"").unwrap();
        let mut want: Vec<_> = builtins().iter().map(|t| t.id.to_string()).collect();
        want.push("nord".into());
        want.sort();
        let mut got = ids(&discover_in(d.path()));
        got.sort();
        assert_eq!(got, want);
    }

    #[test]
    fn user_mocha_overrides() {
        for id in ["mocha", "catppuccin"] {
            let d = tempfile::tempdir().unwrap();
            fs::write(
                d.path().join(format!("{id}.toml")),
                "[dark]\nprimary = \"#ff0000\"",
            )
            .unwrap();
            let list = discover_in(d.path());
            assert_eq!(list.len(), builtins().len());
            let t = list.iter().find(|t| t.id == id).unwrap();
            assert_eq!(t.dark.primary, red());
            assert_eq!(list.iter().filter(|t| t.id == id).count(), 1);
        }
    }

    #[test]
    fn sorted_by_name() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("b.toml"), "name = \"alpha\"").unwrap();
        fs::write(d.path().join("a.toml"), "name = \"Zed\"").unwrap();
        let names: Vec<_> = discover_in(d.path())
            .iter()
            .map(|t| t.name.to_string())
            .collect();
        let mut want: Vec<String> = builtins().iter().map(|t| t.name.to_string()).collect();
        want.extend(["alpha".into(), "Zed".into()]);
        want.sort_by_key(|n| n.to_lowercase());
        assert_eq!(names, want);
        assert_eq!(names[0], "alpha");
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
