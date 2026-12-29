use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Twice the size most icons are drawn at, for outputs at scale 2.
const SIZE: u16 = 64;

pub fn resolve(icon_name: &str) -> Option<PathBuf> {
    resolve_sized(icon_name, SIZE)
}

/// Prefers the file made for `size`, then the closest one.
pub fn resolve_sized(icon_name: &str, size: u16) -> Option<PathBuf> {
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
        .with_size(size)
        .with_theme(theme)
        .find()
}

/// GdkPixbuf-style 8-bit RGB(A) rows (with `rowstride` padding) to tightly packed BGRA,
/// which `RenderImage` expects. `None` when the dimensions don't fit `data`.
pub fn pixels_to_bgra(
    width: u32,
    height: u32,
    rowstride: u32,
    has_alpha: bool,
    data: &[u8],
) -> Option<Vec<u8>> {
    let channels = if has_alpha { 4 } else { 3 };
    let (w, h, stride) = (width as usize, height as usize, rowstride as usize);
    if w == 0 || h == 0 {
        return None;
    }
    let row_bytes = w.checked_mul(channels)?;
    if stride < row_bytes {
        return None;
    }
    let needed = stride.checked_mul(h - 1)?.checked_add(row_bytes)?;
    if data.len() < needed {
        return None;
    }
    let mut out = Vec::with_capacity(w.checked_mul(h)?.checked_mul(4)?);
    for y in 0..h {
        let row = &data[y * stride..y * stride + row_bytes];
        for px in row.chunks_exact(channels) {
            out.extend_from_slice(&[px[2], px[1], px[0], if has_alpha { px[3] } else { 255 }]);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn missing_absolute_path_is_none() {
        assert!(resolve("/nonexistent/marka/icon.png").is_none());
    }

    #[test]
    fn absolute_path_used_as_is() {
        let exe = std::env::current_exe().unwrap();
        assert_eq!(resolve(exe.to_str().unwrap()), Some(exe));
    }

    /// Theme directories are read from the environment once per process, so this runs itself
    /// again with its own.
    #[test]
    fn sized_lookup_picks_the_matching_file() {
        const DIR: &str = "MARKA_TEST_ICON_DIR";
        if let Some(dir) = std::env::var_os(DIR) {
            let file = |size| Path::new(&dir).join(format!("icons/hicolor/{size}/apps/app.png"));
            assert_eq!(resolve("app"), Some(file("64x64")));
            assert_eq!(resolve_sized("app", 32), Some(file("32x32")));
            assert_eq!(resolve_sized("app", 128), Some(file("128x128")));
            return;
        }
        let dir = TempDir::new("icon-size");
        let theme = dir.path().join("icons/hicolor");
        let mut index =
            "[Icon Theme]\nName=Hicolor\nDirectories=32x32/apps,64x64/apps,128x128/apps\n"
                .to_owned();
        for size in [32, 64, 128] {
            let apps = theme.join(format!("{size}x{size}/apps"));
            std::fs::create_dir_all(&apps).unwrap();
            std::fs::write(apps.join("app.png"), b"").unwrap();
            index += &format!("\n[{size}x{size}/apps]\nSize={size}\nType=Threshold\n");
        }
        std::fs::write(theme.join("index.theme"), index).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "icons::tests::sized_lookup_picks_the_matching_file",
            ])
            .env(DIR, dir.path())
            .env("HOME", dir.path())
            .env("XDG_DATA_HOME", dir.path())
            .env("XDG_DATA_DIRS", dir.path())
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
    }

    #[test]
    fn rgba_with_padding_to_bgra() {
        // 2x2 RGBA, rowstride 12 (4 bytes padding per row).
        let data = [
            1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 0, //
            9, 10, 11, 12, 13, 14, 15, 16,
        ];
        assert_eq!(
            pixels_to_bgra(2, 2, 12, true, &data).unwrap(),
            vec![3, 2, 1, 4, 7, 6, 5, 8, 11, 10, 9, 12, 15, 14, 13, 16]
        );
    }

    #[test]
    fn rgb_gets_opaque_alpha() {
        let data = [1, 2, 3, 4, 5, 6];
        assert_eq!(
            pixels_to_bgra(1, 2, 3, false, &data).unwrap(),
            vec![3, 2, 1, 255, 6, 5, 4, 255]
        );
    }

    #[test]
    fn bad_pixel_data_rejected() {
        assert!(pixels_to_bgra(2, 2, 8, true, &[0; 15]).is_none());
        assert!(pixels_to_bgra(2, 2, 4, true, &[0; 64]).is_none());
        assert!(pixels_to_bgra(0, 2, 8, true, &[0; 64]).is_none());
        assert!(pixels_to_bgra(2, 0, 8, true, &[0; 64]).is_none());
        assert!(pixels_to_bgra(u32::MAX, u32::MAX, u32::MAX, true, &[0; 64]).is_none());
    }

    #[test]
    fn short_last_row_is_enough() {
        // Last row needs no padding.
        assert!(pixels_to_bgra(2, 2, 12, true, &[0; 20]).is_some());
    }
}
