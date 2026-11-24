use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const SIZE: u16 = 32;

pub fn resolve(icon_name: &str) -> Option<PathBuf> {
    if icon_name.starts_with('/') {
        let p = Path::new(icon_name);
        return p.exists().then(|| p.to_path_buf());
    }
    static THEME: OnceLock<String> = OnceLock::new();
    let theme = THEME
        .get_or_init(|| freedesktop_icons::default_theme_gtk().unwrap_or_else(|| "Adwaita".into()));
    // No `.with_cache()`: its process-global cache never expires, so rebuilds would go stale.
    // The library already falls back to hicolor.
    freedesktop_icons::lookup(icon_name)
        .with_size(SIZE)
        .with_theme(theme)
        .find()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_absolute_path_is_none() {
        assert!(resolve("/nonexistent/marka/icon.png").is_none());
    }

    #[test]
    fn absolute_path_used_as_is() {
        let exe = std::env::current_exe().unwrap();
        assert_eq!(resolve(exe.to_str().unwrap()), Some(exe));
    }
}
