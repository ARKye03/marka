use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::{Global, RenderImage};
use image::{ImageBuffer, Rgba, imageops};
use marka_capture::frame::{Format, Frame};

pub(crate) const MAX_WIDTH: u32 = 320;

#[derive(Default)]
pub(crate) struct Thumbs {
    images: HashMap<String, Arc<RenderImage>>,
}

impl Global for Thumbs {}

impl Thumbs {
    pub(crate) fn get(&self, addr: &str) -> Option<Arc<RenderImage>> {
        self.images.get(addr).cloned()
    }

    /// Returns the replaced picture so the caller can release it from the window.
    pub(crate) fn put(&mut self, addr: String, img: Arc<RenderImage>) -> Option<Arc<RenderImage>> {
        self.images.insert(addr, img)
    }

    pub(crate) fn retain(&mut self, live: &HashSet<String>) -> Vec<Arc<RenderImage>> {
        let gone: Vec<String> = self
            .images
            .keys()
            .filter(|a| !live.contains(*a))
            .cloned()
            .collect();
        gone.iter().filter_map(|a| self.images.remove(a)).collect()
    }
}

/// Keeps the aspect ratio and never upscales.
pub(crate) fn downscale(frame: &Frame, max_w: u32) -> Frame {
    if frame.width <= max_w {
        return frame.clone();
    }
    let h = (u64::from(frame.height) * u64::from(max_w) / u64::from(frame.width)).max(1) as u32;
    let Some(buf) =
        ImageBuffer::<Rgba<u8>, _>::from_raw(frame.width, frame.height, frame.bgra_packed())
    else {
        return frame.clone();
    };
    // Channel order is irrelevant to a linear resize, so BGRA goes through as RGBA.
    let small = imageops::thumbnail(&buf, max_w, h);
    Frame {
        width: max_w,
        height: h,
        stride: max_w * 4,
        format: Format::Argb8888,
        bytes: small.into_raw().into(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;

    use gpui::RenderImage;
    use image::{ImageBuffer, Rgba};
    use marka_capture::frame::Format;

    use super::*;

    fn frame(width: u32, height: u32) -> Frame {
        Frame {
            width,
            height,
            stride: width * 4,
            format: Format::Argb8888,
            bytes: vec![7; (width * height * 4) as usize].into(),
        }
    }

    fn pic() -> Arc<RenderImage> {
        let buf = ImageBuffer::<Rgba<u8>, _>::from_pixel(1, 1, Rgba([0, 0, 0, 255]));
        Arc::new(RenderImage::new(vec![image::Frame::new(buf)]))
    }

    #[test]
    fn downscale_keeps_aspect() {
        let f = downscale(&frame(1906, 1026), 320);
        assert_eq!((f.width, f.height), (320, 172));
        assert_eq!(f.stride, 320 * 4);
        assert_eq!(f.bytes.len(), 320 * 172 * 4);
    }

    #[test]
    fn downscale_never_upscales() {
        let f = downscale(&frame(200, 100), 320);
        assert_eq!((f.width, f.height), (200, 100));
    }

    #[test]
    fn retain_drops_gone_windows() {
        let mut t = Thumbs::default();
        let (a, b) = (pic(), pic());
        t.put("a".into(), a.clone());
        t.put("b".into(), b.clone());
        let live = HashSet::from(["a".to_owned()]);
        let dropped = t.retain(&live);
        assert!(t.get("a").is_some() && t.get("b").is_none());
        assert_eq!(dropped.len(), 1);
        assert!(Arc::ptr_eq(&dropped[0], &b));
    }

    #[test]
    fn put_replaces_and_returns_old() {
        let mut t = Thumbs::default();
        let (first, second) = (pic(), pic());
        assert!(t.put("a".into(), first.clone()).is_none());
        let old = t.put("a".into(), second.clone()).unwrap();
        assert!(Arc::ptr_eq(&old, &first));
        assert!(Arc::ptr_eq(&t.get("a").unwrap(), &second));
    }
}
