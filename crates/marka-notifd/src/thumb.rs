use crate::hints::strip_variants;
use crate::model::Thumb;
use image::imageops::{self, FilterType};
use image::{ImageFormat, ImageReader, Limits, RgbaImage};
use marka_apps::icons::pixels_to_bgra;
use std::io::BufReader;
use std::path::Path;
use zbus::zvariant::Value;

pub const THUMB_MAX: u32 = 64;
const MAX_PIXELS: u64 = 4096 * 4096;

/// `None` when the buffer doesn't match the dimensions or the image is absurdly large.
pub fn from_pixels(w: u32, h: u32, stride: u32, alpha: bool, data: &[u8]) -> Option<Thumb> {
    if u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    let bgra = pixels_to_bgra(w, h, stride, alpha, data)?;
    let (nw, nh) = fit(w, h);
    let bgra = if (nw, nh) == (w, h) {
        bgra
    } else {
        // Resizing is channel-agnostic, so BGRA can go through an RGBA buffer.
        let src = RgbaImage::from_raw(w, h, bgra)?;
        imageops::resize(&src, nw, nh, FilterType::Triangle).into_raw()
    };
    Some(Thumb {
        width: nw,
        height: nh,
        bgra: bgra.into(),
    })
}

fn fit(w: u32, h: u32) -> (u32, u32) {
    let longest = w.max(h);
    if longest <= THUMB_MAX {
        return (w, h);
    }
    let scale = |n: u32| (u64::from(n) * u64::from(THUMB_MAX) / u64::from(longest)).max(1) as u32;
    (scale(w), scale(h))
}

/// Parses the `(iiibiiay)` image-data struct.
pub fn from_value(v: &Value<'_>) -> Option<Thumb> {
    let Value::Structure(st) = strip_variants(v) else {
        return None;
    };
    let [w, h, stride, alpha, bits, channels, data] = st.fields() else {
        return None;
    };
    let int = |v: &Value<'_>| match strip_variants(v) {
        Value::I32(n) => u32::try_from(*n).ok(),
        _ => None,
    };
    let Value::Bool(alpha) = strip_variants(alpha) else {
        return None;
    };
    let (w, h, stride) = (int(w)?, int(h)?, int(stride)?);
    if int(bits)? != 8 || int(channels)? != if *alpha { 4 } else { 3 } {
        return None;
    }
    if u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    let Value::Array(data) = strip_variants(data) else {
        return None;
    };
    let data = data
        .inner()
        .iter()
        .map(|b| match strip_variants(b) {
            Value::U8(b) => Some(*b),
            _ => None,
        })
        .collect::<Option<Vec<u8>>>()?;
    from_pixels(w, h, stride, *alpha, &data)
}

fn swap_rb(px: &[u8]) -> Vec<u8> {
    px.as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[2], p[1], p[0], p[3]])
        .collect()
}

pub fn save_png(t: &Thumb, path: &Path) -> std::io::Result<()> {
    let rgba = swap_rb(&t.bgra);
    image::save_buffer_with_format(
        path,
        &rgba,
        t.width,
        t.height,
        image::ColorType::Rgba8,
        ImageFormat::Png,
    )
    .map_err(std::io::Error::other)
}

pub fn load_png(path: &Path) -> Option<Thumb> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = ImageReader::with_format(BufReader::new(file), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(THUMB_MAX);
    limits.max_image_height = Some(THUMB_MAX);
    limits.max_alloc = Some(u64::from(THUMB_MAX) * u64::from(THUMB_MAX) * 8);
    reader.limits(limits);
    let img = reader.decode().ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(Thumb {
        width,
        height,
        bgra: swap_rb(img.as_raw()).into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::{Array, Structure};

    fn image_value(
        w: i32,
        h: i32,
        stride: i32,
        alpha: bool,
        bits: i32,
        channels: i32,
        data: &[u8],
    ) -> Value<'static> {
        let arr = Array::from(data.to_vec());
        Value::Structure(Structure::from((
            w,
            h,
            stride,
            alpha,
            bits,
            channels,
            Value::Array(arr),
        )))
    }

    #[test]
    fn small_image_kept() {
        let data = [
            1, 2, 3, 4, 5, 6, 7, 8, //
            9, 10, 11, 12, 13, 14, 15, 16,
        ];
        let t = from_pixels(2, 2, 8, true, &data).unwrap();
        assert_eq!((t.width, t.height), (2, 2));
        assert_eq!(&t.bgra[0..4], &[3, 2, 1, 4]);
        assert_eq!(t.bgra.len(), 16);
    }

    #[test]
    fn huge_image_is_downscaled() {
        let data = vec![200u8; 640 * 320 * 3];
        let t = from_pixels(640, 320, 640 * 3, false, &data).unwrap();
        assert_eq!((t.width, t.height), (64, 32));
        assert_eq!(t.bgra.len(), 64 * 32 * 4);
    }

    #[test]
    fn extreme_aspect_keeps_one_pixel() {
        let data = vec![0u8; 1000 * 4];
        let t = from_pixels(1000, 1, 1000 * 4, true, &data).unwrap();
        assert_eq!((t.width, t.height), (64, 1));
    }

    #[test]
    fn bad_image_data_is_none() {
        assert!(from_pixels(2, 2, 4, true, &[0; 64]).is_none());
        assert!(from_pixels(2, 2, 8, true, &[0; 15]).is_none());
        assert!(from_pixels(0, 0, 0, true, &[]).is_none());
        assert!(from_pixels(0, 4, 16, true, &[0; 64]).is_none());
        assert!(from_pixels(5000, 5000, 20000, true, &[0; 64]).is_none());
        assert!(from_pixels(10000, 10000, 40000, true, &[]).is_none());
        assert!(from_pixels(u32::MAX, u32::MAX, u32::MAX, true, &[0; 64]).is_none());
        assert!(from_pixels(1, u32::MAX, u32::MAX, true, &[0; 64]).is_none());
        assert!(from_pixels(2, 2, 8, true, &[]).is_none());
    }

    #[test]
    fn bad_image_value_is_none() {
        let px = [0u8; 16];
        assert!(from_value(&image_value(2, 2, 8, true, 8, 4, &px)).is_some());
        assert!(from_value(&image_value(-2, 2, 8, true, 8, 4, &px)).is_none());
        assert!(from_value(&image_value(2, -2, 8, true, 8, 4, &px)).is_none());
        assert!(from_value(&image_value(2, 2, -8, true, 8, 4, &px)).is_none());
        assert!(from_value(&image_value(2, 2, 8, true, 16, 4, &px)).is_none());
        assert!(from_value(&image_value(2, 2, 8, true, 8, 3, &px)).is_none());
        assert!(from_value(&image_value(2, 2, 8, false, 8, 4, &px)).is_none());
        assert!(from_value(&image_value(2, 2, 8, true, 8, 4, &px[..10])).is_none());
        assert!(from_value(&image_value(i32::MAX, i32::MAX, i32::MAX, true, 8, 4, &px)).is_none());
        assert!(from_value(&Value::from(5i32)).is_none());
    }

    #[test]
    fn png_round_trip() {
        let data = [
            1, 2, 3, 4, 5, 6, 7, 8, //
            9, 10, 11, 12, 13, 14, 15, 16,
        ];
        let t = from_pixels(2, 2, 8, true, &data).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.png");
        save_png(&t, &path).unwrap();
        let back = load_png(&path).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn png_stores_rgba_order() {
        let t = from_pixels(1, 1, 4, true, &[10, 20, 30, 255]).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.png");
        save_png(&t, &path).unwrap();
        let img = image::open(&path).unwrap().to_rgba8();
        assert_eq!(img.as_raw(), &[10, 20, 30, 255]);
    }

    #[test]
    fn missing_thumb_is_none() {
        assert_eq!(load_png(Path::new("/nonexistent.png")), None);
    }

    #[test]
    fn oversized_png_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.png");
        image::RgbaImage::new(200, 200).save(&path).unwrap();
        assert_eq!(load_png(&path), None);
    }
}
