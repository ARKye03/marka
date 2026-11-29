use smithay_client_toolkit::reexports::client::protocol::wl_output;
use tiny_skia::{Color, Paint, Pixmap, Rect, Transform};

const SCALE: u32 = 4;

pub fn backdrop(bgra: &[u8], width: u32, height: u32, blur: u8, dim: u8, bg: Color) -> Pixmap {
    let (dw, dh) = (width.div_ceil(SCALE).max(1), height.div_ceil(SCALE).max(1));
    let mut pm = Pixmap::new(dw, dh).expect("non-zero backdrop size");
    if bgra.len() as u64 >= width as u64 * height as u64 * 4 {
        downscale(
            bgra,
            width as usize,
            height as usize,
            pm.data_mut(),
            dw as usize,
        );
        let r = (blur as f32 * 0.12).round() as usize;
        if r > 0 {
            for _ in 0..3 {
                box_pass(pm.data_mut(), dw as usize, dh as usize, r, true);
                box_pass(pm.data_mut(), dw as usize, dh as usize, r, false);
            }
        }
    }
    let mut dimmed = bg;
    dimmed.set_alpha(dim.min(100) as f32 / 100.);
    let mut paint = Paint::default();
    paint.set_color(dimmed);
    if let Some(rect) = Rect::from_xywh(0., 0., dw as f32, dh as f32) {
        pm.fill_rect(rect, &paint, Transform::identity(), None);
    }
    pm
}

/// Captures arrive in buffer coordinates; turn them the way the output shows them (as grim does).
pub fn orient(src: &Pixmap, transform: wl_output::Transform) -> Pixmap {
    use wl_output::Transform as T;
    let (flip, quarter) = match transform {
        T::_90 => (false, 1),
        T::_180 => (false, 2),
        T::_270 => (false, 3),
        T::Flipped => (true, 0),
        T::Flipped90 => (true, 1),
        T::Flipped180 => (true, 2),
        T::Flipped270 => (true, 3),
        _ => (false, 0),
    };
    if !flip && quarter == 0 {
        return src.clone();
    }
    let (w, h) = (src.width(), src.height());
    let (dw, dh) = if quarter % 2 == 1 { (h, w) } else { (w, h) };
    let mut dst = Pixmap::new(dw, dh).expect("non-zero backdrop size");
    let from = src.pixels();
    for (i, out) in dst.pixels_mut().iter_mut().enumerate() {
        let (x, y) = (i as u32 % dw, i as u32 / dw);
        let (sx, sy) = match quarter {
            1 => (y, h - 1 - x),
            2 => (w - 1 - x, h - 1 - y),
            3 => (w - 1 - y, x),
            _ => (x, y),
        };
        let sx = if flip { w - 1 - sx } else { sx };
        *out = from[(sy * w + sx) as usize];
    }
    dst
}

fn downscale(src: &[u8], w: usize, h: usize, dst: &mut [u8], dw: usize) {
    let s = SCALE as usize;
    for (i, out) in dst.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x0, y0) = (i % dw * s, i / dw * s);
        let (x1, y1) = ((x0 + s).min(w), (y0 + s).min(h));
        let n = ((x1 - x0) * (y1 - y0)) as u32;
        let mut sum = [0u32; 3];
        for y in y0..y1 {
            for x in x0..x1 {
                let p = (y * w + x) * 4;
                sum[0] += src[p + 2] as u32;
                sum[1] += src[p + 1] as u32;
                sum[2] += src[p] as u32;
            }
        }
        // Captured frames are opaque; the X channel of Xrgb is not alpha.
        out[..3]
            .iter_mut()
            .zip(sum)
            .for_each(|(o, v)| *o = ((v + n / 2) / n) as u8);
        out[3] = 255;
    }
}

fn box_pass(data: &mut [u8], w: usize, h: usize, r: usize, horizontal: bool) {
    let (n, lines) = if horizontal { (w, h) } else { (h, w) };
    let at = |line: usize, k: usize| {
        if horizontal {
            (line * w + k) * 4
        } else {
            (k * w + line) * 4
        }
    };
    let clamp = |k: isize| k.clamp(0, n as isize - 1) as usize;
    let (r, win) = (r as isize, 2 * r as u32 + 1);
    let mut line = vec![[0u32; 3]; n];
    for l in 0..lines {
        for (k, px) in line.iter_mut().enumerate() {
            let p = at(l, k);
            *px = [data[p] as u32, data[p + 1] as u32, data[p + 2] as u32];
        }
        let mut sum = [0u32; 3];
        for j in -r..=r {
            (0..3).for_each(|c| sum[c] += line[clamp(j)][c]);
        }
        for k in 0..n {
            let p = at(l, k);
            for c in 0..3 {
                data[p + c] = ((sum[c] + win / 2) / win) as u8;
            }
            let (add, sub) = (clamp(k as isize + 1 + r), clamp(k as isize - r));
            for c in 0..3 {
                sum[c] = sum[c] + line[add][c] - line[sub][c];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, bgra: [u8; 4]) -> Vec<u8> {
        bgra.repeat((w * h) as usize)
    }

    fn px(pm: &Pixmap, x: u32, y: u32) -> [u8; 4] {
        let c = pm.pixel(x, y).unwrap().demultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    }

    fn near(a: [u8; 4], b: [u8; 4]) -> bool {
        a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 1)
    }

    #[test]
    fn backdrop_dim_full_is_background() {
        let pm = backdrop(&solid(8, 8, [255; 4]), 8, 8, 0, 100, Color::BLACK);
        assert_eq!((pm.width(), pm.height()), (2, 2));
        for y in 0..2 {
            for x in 0..2 {
                assert!(near(px(&pm, x, y), [0, 0, 0, 255]), "{:?}", px(&pm, x, y));
            }
        }
    }

    #[test]
    fn backdrop_no_blur_no_dim_keeps_colour() {
        // BGRA red
        let pm = backdrop(&solid(8, 8, [0, 0, 255, 255]), 8, 8, 0, 0, Color::BLACK);
        assert!(near(px(&pm, 1, 1), [255, 0, 0, 255]), "{:?}", px(&pm, 1, 1));
    }

    #[test]
    fn dim_blends_background_over_capture() {
        let pm = backdrop(&solid(8, 8, [255; 4]), 8, 8, 0, 50, Color::BLACK);
        let [r, ..] = px(&pm, 0, 0);
        assert!((120..=135).contains(&r), "{r}");
    }

    // 2x1 image: red, green
    fn pair() -> Pixmap {
        let mut pm = Pixmap::new(2, 1).unwrap();
        pm.pixels_mut()[0] = tiny_skia::ColorU8::from_rgba(255, 0, 0, 255).premultiply();
        pm.pixels_mut()[1] = tiny_skia::ColorU8::from_rgba(0, 255, 0, 255).premultiply();
        pm
    }

    fn red_at(pm: &Pixmap) -> (u32, u32, (u32, u32)) {
        let at = (0..pm.height())
            .flat_map(|y| (0..pm.width()).map(move |x| (x, y)))
            .find(|&(x, y)| px(pm, x, y)[0] == 255)
            .unwrap();
        (pm.width(), pm.height(), at)
    }

    #[test]
    fn orient_rotates_buffer_into_view() {
        use wl_output::Transform as T;
        assert_eq!(red_at(&orient(&pair(), T::Normal)), (2, 1, (0, 0)));
        assert_eq!(red_at(&orient(&pair(), T::_90)), (1, 2, (0, 0)));
        assert_eq!(red_at(&orient(&pair(), T::_180)), (2, 1, (1, 0)));
        assert_eq!(red_at(&orient(&pair(), T::_270)), (1, 2, (0, 1)));
        assert_eq!(red_at(&orient(&pair(), T::Flipped)), (2, 1, (1, 0)));
    }

    #[test]
    fn blur_spreads_a_bright_pixel() {
        let (w, h) = (64u32, 64u32);
        let mut img = solid(w, h, [0, 0, 0, 255]);
        for y in 30..34 {
            for x in 30..34 {
                img[((y * w + x) * 4) as usize..][..3].fill(255);
            }
        }
        let sharp = backdrop(&img, w, h, 0, 0, Color::BLACK);
        let soft = backdrop(&img, w, h, 50, 0, Color::BLACK);
        // 8 px from the block at full resolution is 2 px at 1/4 scale
        assert_eq!(px(&sharp, 10, 8)[0], 0);
        assert!(px(&soft, 10, 8)[0] > 0);
    }
}
