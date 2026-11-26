use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{PixelType, ResizeOptions, Resizer};

use crate::Mode;
use crate::decode::Source;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub crop: Rect,
    pub dest: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scale {
    Fractional(u32),
    Integer(u32),
}

impl Scale {
    pub fn factor(self) -> f64 {
        match self {
            Scale::Fractional(s) => f64::from(s) / 120.0,
            Scale::Integer(n) => f64::from(n),
        }
    }
}

pub fn pixel_size(logical: (u32, u32), scale: Scale) -> (u32, u32) {
    match scale {
        Scale::Fractional(s) => ((logical.0 * s + 60) / 120, (logical.1 * s + 60) / 120),
        Scale::Integer(n) => (logical.0 * n, logical.1 * n),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FrameKey {
    pub path: PathBuf,
    pub mtime: Option<SystemTime>,
    pub mode: Mode,
    pub size: (u32, u32),
}

#[derive(Debug)]
pub struct Frame {
    pub key: FrameKey,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

pub const FADE: Duration = Duration::from_millis(300);

pub fn fade_alpha(elapsed: Duration) -> u32 {
    let t = (elapsed.as_secs_f64() / FADE.as_secs_f64()).clamp(0.0, 1.0);
    (t * t * (3.0 - 2.0 * t) * f64::from(u32::MAX)).round() as u32
}

fn scaled(a: u32, b: u32, c: u32) -> u32 {
    ((u64::from(a) * u64::from(b) + u64::from(c) / 2) / u64::from(c)) as u32
}

fn full(w: u32, h: u32) -> Rect {
    Rect { x: 0, y: 0, w, h }
}

pub fn layout(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32, mode: Mode) -> Placement {
    let src = full(src_w, src_h);
    let dst = full(dst_w, dst_h);
    let src_wider = u64::from(src_w) * u64::from(dst_h) > u64::from(dst_w) * u64::from(src_h);
    match mode {
        Mode::Fill => {
            let crop = if src_wider {
                let w = scaled(src_h, dst_w, dst_h).clamp(1, src_w);
                Rect {
                    x: (src_w - w) / 2,
                    y: 0,
                    w,
                    h: src_h,
                }
            } else {
                let h = scaled(src_w, dst_h, dst_w).clamp(1, src_h);
                Rect {
                    x: 0,
                    y: (src_h - h) / 2,
                    w: src_w,
                    h,
                }
            };
            Placement { crop, dest: dst }
        }
        Mode::Fit => {
            let dest = if src_wider {
                let h = scaled(dst_w, src_h, src_w).clamp(1, dst_h);
                Rect {
                    x: 0,
                    y: (dst_h - h) / 2,
                    w: dst_w,
                    h,
                }
            } else {
                let w = scaled(dst_h, src_w, src_h).clamp(1, dst_w);
                Rect {
                    x: (dst_w - w) / 2,
                    y: 0,
                    w,
                    h: dst_h,
                }
            };
            Placement { crop: src, dest }
        }
        Mode::Center => {
            let axis = |s: u32, d: u32| {
                if s < d {
                    (0, (d - s) / 2, s)
                } else {
                    ((s - d) / 2, 0, d)
                }
            };
            let (cx, dx, w) = axis(src_w, dst_w);
            let (cy, dy, h) = axis(src_h, dst_h);
            Placement {
                crop: Rect { x: cx, y: cy, w, h },
                dest: Rect { x: dx, y: dy, w, h },
            }
        }
        Mode::Tile => Placement {
            crop: src,
            dest: src,
        },
    }
}

pub fn tiles(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> (u32, u32) {
    (dst_w.div_ceil(src_w), dst_h.div_ceil(src_h))
}

// Crops the region and composites it over black, leaving opaque RGBA.
fn crop_over_black(src: &Source, r: Rect) -> Vec<u8> {
    let mut out = Vec::with_capacity(r.w as usize * r.h as usize * 4);
    for row in r.y..r.y + r.h {
        let start = (row as usize * src.width as usize + r.x as usize) * 4;
        for px in src.rgba[start..start + r.w as usize * 4].as_chunks::<4>().0 {
            let a = u32::from(px[3]);
            let c = |v: u8| ((u32::from(v) * a + 127) / 255) as u8;
            out.extend_from_slice(&[c(px[0]), c(px[1]), c(px[2]), 0xFF]);
        }
    }
    out
}

// Writes opaque RGBA as XRGB8888 at `at`, clipped to the buffer.
fn blit(rgba: &[u8], size: (u32, u32), buf: &mut [u8], buf_size: (u32, u32), at: (u32, u32)) {
    let ((w, h), (buf_w, buf_h), (ox, oy)) = (size, buf_size, at);
    if ox >= buf_w || oy >= buf_h {
        return;
    }
    let cols = w.min(buf_w - ox) as usize;
    for row in 0..h.min(buf_h - oy) as usize {
        let src = rgba[row * w as usize * 4..][..cols * 4].as_chunks::<4>().0;
        let dst_start = ((oy as usize + row) * buf_w as usize + ox as usize) * 4;
        let dst = buf[dst_start..][..cols * 4].as_chunks_mut::<4>().0;
        for (s, d) in src.iter().zip(dst) {
            *d = [s[2], s[1], s[0], 0xFF];
        }
    }
}

pub fn render(src: &Source, key: FrameKey) -> Frame {
    let (bw, bh) = key.size;
    let mut pixels = [0, 0, 0, 0xFF].repeat(bw as usize * bh as usize);
    if bw > 0 && bh > 0 && src.width > 0 && src.height > 0 {
        let Placement { crop, dest } = layout(src.width, src.height, bw, bh, key.mode);
        let cropped = crop_over_black(src, crop);
        if key.mode == Mode::Tile {
            let (cols, rows) = tiles(src.width, src.height, bw, bh);
            for j in 0..rows {
                for i in 0..cols {
                    let at = (i * src.width, j * src.height);
                    blit(&cropped, (crop.w, crop.h), &mut pixels, key.size, at);
                }
            }
        } else if (crop.w, crop.h) == (dest.w, dest.h) {
            blit(
                &cropped,
                (dest.w, dest.h),
                &mut pixels,
                key.size,
                (dest.x, dest.y),
            );
        } else {
            let from =
                ImageRef::new(crop.w, crop.h, &cropped, PixelType::U8x4).expect("sized buffer");
            let mut to = Image::new(dest.w, dest.h, PixelType::U8x4);
            Resizer::new()
                .resize(&from, &mut to, &ResizeOptions::new().use_alpha(false))
                .expect("matching pixel types");
            blit(
                to.buffer(),
                (dest.w, dest.h),
                &mut pixels,
                key.size,
                (dest.x, dest.y),
            );
        }
    }
    Frame {
        key,
        width: bw,
        height: bh,
        pixels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: u32, y: u32, w: u32, h: u32) -> Rect {
        Rect { x, y, w, h }
    }

    fn key(mode: Mode, size: (u32, u32)) -> FrameKey {
        FrameKey {
            path: "/x".into(),
            mtime: None,
            mode,
            size,
        }
    }

    fn solid(w: u32, h: u32, px: [u8; 4]) -> Source {
        Source {
            width: w,
            height: h,
            rgba: px.repeat((w * h) as usize),
            vector: false,
        }
    }

    #[test]
    fn fill_wider_crops_sides() {
        let p = layout(400, 200, 100, 100, Mode::Fill);
        assert_eq!(p.crop, rect(100, 0, 200, 200));
        assert_eq!(p.dest, rect(0, 0, 100, 100));
    }

    #[test]
    fn fill_taller_crops_top_bottom() {
        let p = layout(200, 400, 100, 100, Mode::Fill);
        assert_eq!(p.crop, rect(0, 100, 200, 200));
        assert_eq!(p.dest, rect(0, 0, 100, 100));
    }

    #[test]
    fn fit_wider_letterboxes() {
        let p = layout(400, 200, 100, 100, Mode::Fit);
        assert_eq!(p.crop, rect(0, 0, 400, 200));
        assert_eq!(p.dest, rect(0, 25, 100, 50));
        let p = layout(200, 400, 100, 100, Mode::Fit);
        assert_eq!(p.crop, rect(0, 0, 200, 400));
        assert_eq!(p.dest, rect(25, 0, 50, 100));
    }

    #[test]
    fn equal_aspect_is_full() {
        for mode in [Mode::Fill, Mode::Fit] {
            let p = layout(200, 100, 100, 50, mode);
            assert_eq!(p.crop, rect(0, 0, 200, 100));
            assert_eq!(p.dest, rect(0, 0, 100, 50));
        }
    }

    #[test]
    fn fit_upscales() {
        assert_eq!(
            layout(50, 25, 200, 200, Mode::Fit).dest,
            rect(0, 50, 200, 100)
        );
    }

    #[test]
    fn center_smaller_and_bigger() {
        let p = layout(50, 50, 100, 100, Mode::Center);
        assert_eq!((p.crop, p.dest), (rect(0, 0, 50, 50), rect(25, 25, 50, 50)));
        let p = layout(300, 300, 100, 100, Mode::Center);
        assert_eq!(
            (p.crop, p.dest),
            (rect(100, 100, 100, 100), rect(0, 0, 100, 100))
        );
        let p = layout(300, 50, 100, 100, Mode::Center);
        assert_eq!(
            (p.crop, p.dest),
            (rect(100, 0, 100, 50), rect(0, 25, 100, 50))
        );
    }

    #[test]
    fn tile_counts() {
        assert_eq!(tiles(30, 40, 100, 100), (4, 3));
        assert_eq!(tiles(50, 50, 100, 100), (2, 2));
        assert_eq!(
            layout(30, 40, 100, 100, Mode::Tile).dest,
            rect(0, 0, 30, 40)
        );
    }

    #[test]
    fn pixel_size_fractional_and_integer() {
        assert_eq!(
            pixel_size((1920, 1080), Scale::Fractional(150)),
            (2400, 1350)
        );
        assert_eq!(
            pixel_size((1366, 768), Scale::Fractional(180)),
            (2049, 1152)
        );
        assert_eq!(pixel_size((1280, 720), Scale::Integer(2)), (2560, 1440));
    }

    #[test]
    fn render_fit_has_black_bars() {
        let f = render(&solid(2, 1, [255, 0, 0, 255]), key(Mode::Fit, (4, 4)));
        assert_eq!(f.pixels.len(), 64);
        for (row, want) in [
            [0, 0, 0, 0xFF],
            [0, 0, 0xFF, 0xFF],
            [0, 0, 0xFF, 0xFF],
            [0, 0, 0, 0xFF],
        ]
        .into_iter()
        .enumerate()
        {
            for px in f.pixels[row * 16..][..16].as_chunks::<4>().0 {
                assert_eq!(*px, want, "row {row}");
            }
        }
    }

    #[test]
    fn render_transparent_is_black() {
        let f = render(&solid(1, 1, [255, 255, 255, 0]), key(Mode::Fill, (1, 1)));
        assert_eq!(f.pixels, [0, 0, 0, 0xFF]);
    }

    #[test]
    fn render_tile_repeats() {
        let f = render(&solid(1, 1, [0, 255, 0, 255]), key(Mode::Tile, (3, 2)));
        assert_eq!(f.pixels.len(), 24);
        for px in f.pixels.as_chunks::<4>().0 {
            assert_eq!(px, &[0, 0xFF, 0, 0xFF]);
        }
    }

    #[test]
    fn fade_alpha_ends() {
        assert_eq!(fade_alpha(Duration::ZERO), 0);
        assert_eq!(fade_alpha(FADE), u32::MAX);
        assert_eq!(fade_alpha(FADE * 2), u32::MAX);
        let a: Vec<u32> = [50, 150, 250]
            .map(|ms| fade_alpha(Duration::from_millis(ms)))
            .to_vec();
        assert!(0 < a[0] && a[0] < a[1] && a[1] < a[2] && a[2] < u32::MAX);
    }
}
