use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{AnyElement, Hsla, IntoElement, RenderImage, div, img, prelude::*, px, svg};
use image::{Frame, ImageFormat, RgbaImage};
use marka_apps::icons;
use marka_sni::{Icon, Item, Pixmap, argb_to_bgra, best};
use marka_ui::scaled_img::scaled_img;

pub(crate) const ICON_PX: i32 = 22;

#[derive(Clone)]
pub(crate) enum TrayIcon {
    Path(PathBuf),
    Image(Arc<RenderImage>),
    Fallback,
}

pub(crate) struct Resolved {
    pub icon: TrayIcon,
    pub attention: Option<TrayIcon>,
    pub overlay: Option<TrayIcon>,
}

/// Size directories, largest first; `scalable` leads.
fn size_dirs(hicolor: &Path) -> Vec<PathBuf> {
    let rank = |p: &Path| {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        match name.split('x').next().and_then(|n| n.parse::<u32>().ok()) {
            Some(n) => n,
            None if name == "scalable" => u32::MAX,
            None => 0,
        }
    };
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(hicolor)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort_by_key(|p| std::cmp::Reverse(rank(p)));
    dirs
}

fn in_theme_dir(name: &str, dir: &Path) -> Option<PathBuf> {
    let exts = ["svg", "png"];
    let direct = exts.iter().map(|e| dir.join(format!("{name}.{e}")));
    let nested = size_dirs(&dir.join("hicolor"))
        .into_iter()
        .flat_map(|size| {
            ["apps", "status"]
                .into_iter()
                .flat_map(move |ctx| exts.map(|e| size.join(ctx).join(format!("{name}.{e}"))))
        });
    direct.chain(nested).find(|p| p.is_file())
}

pub(crate) fn lookup_name(name: &str, theme_path: Option<&Path>) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    if name.starts_with('/') {
        return Path::new(name).exists().then(|| PathBuf::from(name));
    }
    if name.contains('/') || name.contains("..") {
        return None;
    }
    theme_path
        .and_then(|dir| in_theme_dir(name, dir))
        .or_else(|| icons::resolve(name))
}

fn pixmap_image(pixmaps: &[Pixmap]) -> TrayIcon {
    let Some(p) = best(pixmaps, ICON_PX) else {
        return TrayIcon::Fallback;
    };
    RgbaImage::from_raw(p.w as u32, p.h as u32, argb_to_bgra(p)).map_or(TrayIcon::Fallback, |buf| {
        TrayIcon::Image(Arc::new(RenderImage::new(vec![Frame::new(buf)])))
    })
}

pub(crate) fn resolve_icon(icon: &Icon, theme_path: Option<&Path>) -> TrayIcon {
    let named = |name: &str| lookup_name(name, theme_path).map(TrayIcon::Path);
    match icon {
        Icon::Name(name) => named(name).unwrap_or(TrayIcon::Fallback),
        Icon::Pixmaps(p) => pixmap_image(p),
        Icon::Both(name, p) => named(name).unwrap_or_else(|| pixmap_image(p)),
    }
}

pub(crate) fn resolve(item: &Item) -> Resolved {
    let theme = item.theme_path.as_deref();
    let extra = |icon: &Option<Icon>| {
        icon.as_ref()
            .map(|i| resolve_icon(i, theme))
            .filter(|i| !matches!(i, TrayIcon::Fallback))
    };
    Resolved {
        icon: resolve_icon(&item.icon, theme),
        attention: extra(&item.attention),
        overlay: extra(&item.overlay),
    }
}

pub(crate) fn icon_element(icon: &TrayIcon, side: f32, color: Hsla) -> AnyElement {
    let generic = move || {
        svg()
            .path("icons/tray.svg")
            .size_full()
            .text_color(color)
            .into_any_element()
    };
    let inner = match icon {
        TrayIcon::Path(p) => scaled_img(p.clone(), px(side))
            .size_full()
            .with_fallback(generic)
            .into_any_element(),
        TrayIcon::Image(i) => img(i.clone()).size_full().into_any_element(),
        TrayIcon::Fallback => generic(),
    };
    div()
        .size(px(side))
        .flex_none()
        .child(inner)
        .into_any_element()
}

/// Menu icons arrive as PNG (RGBA); `RenderImage` wants BGRA.
pub(crate) fn png_image(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let mut buf = image::load_from_memory_with_format(bytes, ImageFormat::Png)
        .ok()?
        .into_rgba8();
    for px in buf.pixels_mut() {
        px.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![Frame::new(buf)])))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn pixmap(w: i32, h: i32) -> Pixmap {
        Pixmap {
            w,
            h,
            argb: vec![255; (w * h * 4) as usize],
        }
    }

    #[test]
    fn theme_path_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("hicolor/22x22/apps");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(dir.path().join("foo.png"), b"").unwrap();
        std::fs::write(apps.join("bar.svg"), b"").unwrap();
        let theme = Some(dir.path());
        assert_eq!(lookup_name("foo", theme), Some(dir.path().join("foo.png")));
        assert_eq!(lookup_name("bar", theme), Some(apps.join("bar.svg")));
        assert_eq!(lookup_name("/abs/missing.png", None), None);
    }

    #[test]
    fn traversal_names_rejected() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("secret.png"), b"").unwrap();
        std::fs::write(dir.path().join("sub/x.png"), b"").unwrap();
        let theme = Some(dir.path().join("sub"));
        assert_eq!(lookup_name("../secret", theme.as_deref()), None);
        assert_eq!(lookup_name("sub/x", Some(dir.path())), None);
        assert!(lookup_name("x", theme.as_deref()).is_some());
    }

    #[test]
    fn largest_size_dir_wins() {
        let dir = tempfile::tempdir().unwrap();
        for size in ["16x16", "48x48", "scalable"] {
            let apps = dir.path().join("hicolor").join(size).join("apps");
            std::fs::create_dir_all(&apps).unwrap();
            std::fs::write(apps.join("x.png"), b"").unwrap();
        }
        let found = lookup_name("x", Some(dir.path())).unwrap();
        assert!(found.ends_with("hicolor/scalable/apps/x.png"), "{found:?}");
        std::fs::remove_dir_all(dir.path().join("hicolor/scalable")).unwrap();
        let found = lookup_name("x", Some(dir.path())).unwrap();
        assert!(found.ends_with("hicolor/48x48/apps/x.png"), "{found:?}");
    }

    #[test]
    fn pixmap_to_image() {
        let icon = resolve_icon(&Icon::Pixmaps(vec![pixmap(2, 2)]), None);
        assert!(matches!(icon, TrayIcon::Image(_)));
        assert!(matches!(
            resolve_icon(&Icon::Name(String::new()), None),
            TrayIcon::Fallback
        ));
        assert!(matches!(
            resolve_icon(&Icon::Pixmaps(vec![]), None),
            TrayIcon::Fallback
        ));
    }

    #[test]
    fn name_miss_uses_pixmap() {
        let icon = Icon::Both("no-such-icon-xyzzy".into(), vec![pixmap(2, 2)]);
        assert!(matches!(resolve_icon(&icon, None), TrayIcon::Image(_)));
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("hit.png"), b"").unwrap();
        let icon = Icon::Both("hit".into(), vec![pixmap(2, 2)]);
        assert!(matches!(
            resolve_icon(&icon, Some(dir.path())),
            TrayIcon::Path(_)
        ));
    }

    #[test]
    fn png_decodes() {
        let mut bytes = Vec::new();
        RgbaImage::from_pixel(1, 1, image::Rgba([10, 20, 30, 255]))
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        let img = png_image(&bytes).expect("decodes");
        assert_eq!(img.as_bytes(0), Some(&[30u8, 20, 10, 255][..]));
        assert!(png_image(&[0, 1, 2]).is_none());
    }
}
