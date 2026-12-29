use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::RenderImage;
use image::{Frame, RgbaImage};
use marka_notifd::thumb;

/// Sizes the art is drawn at, in logical pixels.
pub const PILL_ART: f32 = 20.;
pub const PANEL_ART: f32 = 96.;

#[derive(Clone)]
pub struct Art {
    pub pill: Arc<RenderImage>,
    pub panel: Arc<RenderImage>,
}

/// Blocks while it reads and decodes. The art is made at its size in device pixels, because GPUI
/// makes images jagged when it shrinks them a lot.
pub(crate) fn load(path: &Path, scale: f32) -> Option<Art> {
    let image = |side: f32| {
        let thumb = thumb::from_file_max(path, (side * scale).ceil() as u32)?;
        let pixels = RgbaImage::from_raw(thumb.width, thumb.height, thumb.bgra.to_vec())?;
        Some(Arc::new(RenderImage::new(vec![Frame::new(pixels)])))
    };
    Some(Art {
        pill: image(PILL_ART)?,
        panel: image(PANEL_ART)?,
    })
}

/// The file behind a local `file://` URL. Any other URL would mean using the network.
pub(crate) fn art_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    if !path.starts_with('/') {
        return None;
    }
    let mut bytes = path.bytes();
    let mut out = Vec::with_capacity(path.len());
    while let Some(byte) = bytes.next() {
        out.push(match byte {
            b'%' => hex(bytes.next()?)? << 4 | hex(bytes.next()?)?,
            _ => byte,
        });
    }
    (!out.contains(&0)).then(|| OsString::from_vec(out).into())
}

fn hex(digit: u8) -> Option<u8> {
    char::from(digit).to_digit(16).map(|d| d as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_file_urls_are_decoded() {
        let path = |url| art_path(url).map(|p| p.to_str().unwrap().to_owned());
        assert_eq!(
            path("file:///tmp/a%20b.png").as_deref(),
            Some("/tmp/a b.png")
        );
        assert_eq!(
            path("file://localhost/tmp/%C3%A9.png").as_deref(),
            Some("/tmp/é.png")
        );
    }

    #[test]
    fn other_urls_have_no_path() {
        for url in [
            "https://example.org/a.png",
            "data:image/png;base64,AAAA",
            "file://server/share/a.png",
            "file://tmp",
            "/tmp/a.png",
            "file:///tmp/a%2.png",
            "file:///tmp/a%zz.png",
            "file:///tmp/a%+1.png",
            "file:///tmp/a%é.png",
            "file:///tmp/a%",
            "file:///tmp/a%00.png",
            "",
        ] {
            assert_eq!(art_path(url), None, "{url}");
        }
    }
}
