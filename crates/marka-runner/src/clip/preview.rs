use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use gpui::{RenderImage, SharedString};
use image::{Frame, RgbaImage, imageops::FilterType};
use marka_system::clipboard::EntryKind;

pub(crate) const TEXT_MAX_BYTES: usize = 64 * 1024;
pub(crate) const TEXT_MAX_LINES: usize = 500;
pub(crate) const CACHE_LEN: usize = 8;
pub(crate) const DEBOUNCE: Duration = Duration::from_millis(60);
const NO_IMAGE: &str = "Can't preview this image";

#[derive(Clone)]
pub(crate) enum Body {
    Text(SharedString),
    Image(Arc<RenderImage>),
    Message(&'static str),
}

pub(crate) fn text_body(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut end = text.len();
    let mut cut = false;
    if end > TEXT_MAX_BYTES {
        end = TEXT_MAX_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        cut = true;
    }
    if let Some((ix, _)) = text[..end].match_indices('\n').nth(TEXT_MAX_LINES - 1) {
        end = ix;
        cut = true;
    }
    let mut out = text[..end].to_owned();
    if cut {
        out.push('…');
    }
    out
}

pub(crate) fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut chars = html.chars();
    while let Some(c) = chars.next() {
        if c != '<' {
            out.push(c);
            continue;
        }
        let mut tag = String::new();
        for t in chars.by_ref() {
            if t == '>' {
                break;
            }
            tag.push(t);
        }
        let name = tag
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(name.as_str(), "br" | "p" | "div" | "li" | "tr") {
            out.push('\n');
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%')
            .then(|| b.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(crate) fn file_lines(list: &str) -> String {
    list.lines()
        .filter_map(|l| l.trim().strip_prefix("file://"))
        .map(percent_decode)
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn decode_image(bytes: &[u8], max_w: u32, max_h: u32) -> Option<RgbaImage> {
    let img = image::load_from_memory(bytes).ok()?;
    let img = if img.width() > max_w || img.height() > max_h {
        img.resize(max_w, max_h, FilterType::Triangle)
    } else {
        img
    };
    let mut rgba = img.into_rgba8();
    for px in rgba.pixels_mut() {
        px.0.swap(0, 2);
    }
    Some(rgba)
}

pub(crate) fn body(kind: EntryKind, mime: &str, bytes: &[u8], max_w: u32, max_h: u32) -> Body {
    match kind {
        EntryKind::Image => decode_image(bytes, max_w, max_h)
            .map_or(Body::Message(NO_IMAGE), |i| {
                Body::Image(Arc::new(RenderImage::new(vec![Frame::new(i)])))
            }),
        EntryKind::Files => Body::Text(file_lines(&String::from_utf8_lossy(bytes)).into()),
        _ if mime == "text/html" => {
            Body::Text(text_body(strip_tags(&String::from_utf8_lossy(bytes)).as_bytes()).into())
        }
        _ => Body::Text(text_body(bytes).into()),
    }
}

#[derive(Default)]
pub(crate) struct PreviewCache(VecDeque<(i64, Body)>);

impl PreviewCache {
    pub(crate) fn get(&mut self, id: i64) -> Option<Body> {
        let ix = self.0.iter().position(|(i, _)| *i == id)?;
        let item = self.0.remove(ix)?;
        let body = item.1.clone();
        self.0.push_back(item);
        Some(body)
    }

    pub(crate) fn insert(&mut self, id: i64, body: Body) -> Option<Body> {
        self.0.retain(|(i, _)| *i != id);
        self.0.push_back((id, body));
        (self.0.len() > CACHE_LEN)
            .then(|| self.0.pop_front().map(|(_, b)| b))
            .flatten()
    }

    pub(crate) fn drain(&mut self) -> Vec<Body> {
        self.0.drain(..).map(|(_, b)| b).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba};
    use std::io::Cursor;

    fn png(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, Rgba(px));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn text_cut_on_char_boundary() {
        let t = text_body("é".repeat(40_000).as_bytes());
        assert!(t.len() <= TEXT_MAX_BYTES + '…'.len_utf8());
        assert!(t.ends_with('…'));
        let lines = (0..600)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let t = text_body(lines.as_bytes());
        assert_eq!(t.lines().count(), 500);
        assert!(t.ends_with('…'));
        assert_eq!(text_body(b"short"), "short");
    }

    #[test]
    fn text_invalid_utf8_is_lossy() {
        assert_eq!(text_body(&[0x66, 0xff, 0x6f]), "f\u{FFFD}o");
    }

    #[test]
    fn strip_tags_keeps_text() {
        let s = strip_tags("<p>a &amp; b</p><br>c");
        assert!(s.contains("a & b") && s.contains('c') && !s.contains('<'));
    }

    #[test]
    fn file_lines_decode_and_skip() {
        let s = "copy\nfile:///home/u/My%20Doc.txt\n# c\nhttps://x\nfile:///tmp/a\n";
        assert_eq!(file_lines(s), "/home/u/My Doc.txt\n/tmp/a");
    }

    #[test]
    fn decode_downscales_never_upscales() {
        let big = decode_image(&png(2000, 1000, [255, 0, 0, 255]), 500, 500).unwrap();
        assert_eq!(big.dimensions(), (500, 250));
        assert_eq!(big.get_pixel(0, 0).0, [0, 0, 255, 255]);
        let small = decode_image(&png(10, 10, [1, 2, 3, 255]), 500, 500).unwrap();
        assert_eq!(small.dimensions(), (10, 10));
    }

    #[test]
    fn decode_rejects_garbage() {
        assert!(decode_image(b"not an image", 10, 10).is_none());
        let p = png(20, 20, [9, 9, 9, 255]);
        assert!(decode_image(&p[..p.len() / 2], 10, 10).is_none());
        assert!(matches!(
            body(EntryKind::Image, "image/png", b"nope", 10, 10),
            Body::Message("Can't preview this image")
        ));
    }

    #[test]
    fn body_by_kind() {
        let list = b"copy\nfile:///a%20b\n";
        let Body::Text(t) = body(EntryKind::Files, "x-special/gnome-copied-files", list, 1, 1)
        else {
            panic!()
        };
        assert_eq!(&*t, "/a b");
        let Body::Text(t) = body(EntryKind::Rich, "text/html", b"<b>x</b>", 1, 1) else {
            panic!()
        };
        assert_eq!(&*t, "x");
    }

    #[test]
    fn cache_evicts_oldest_and_drains() {
        let mut c = PreviewCache::default();
        let b = |s: &'static str| Body::Message(s);
        for id in 1..=8 {
            assert!(c.insert(id, b("x")).is_none());
        }
        assert!(c.insert(9, b("nine")).is_some());
        assert!(c.get(1).is_none());
        assert!(c.get(2).is_some());
        c.insert(10, b("x"));
        assert!(c.get(3).is_none());
        assert!(c.get(2).is_some());
        assert_eq!(c.drain().len(), 8);
        assert!(c.drain().is_empty());
    }
}
