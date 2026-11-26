use crate::hints::strip_variants;
use crate::model::Thumb;
use image::imageops::{self, FilterType};
use image::{ImageFormat, ImageReader, Limits, RgbaImage};
use marka_apps::icons::pixels_to_bgra;
use std::io::{BufReader, Cursor, Read};
use std::os::unix::fs::OpenOptionsExt;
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

/// Cap on image files read from client-supplied paths.
pub const FILE_MAX: u64 = 16 * 1024 * 1024;
const SVG_MAX: u64 = 1024 * 1024;

/// Thumbnails an image file named by a client. Only regular files within `FILE_MAX` are read;
/// opened non-blocking so a FIFO can't stall the caller.
pub fn from_file(path: &Path) -> Option<Thumb> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > FILE_MAX {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(FILE_MAX + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > FILE_MAX {
        return None;
    }
    match image::guess_format(&bytes) {
        Ok(format) => from_encoded(&bytes, format),
        Err(_) if bytes.len() as u64 <= SVG_MAX => from_svg(&bytes),
        Err(_) => None,
    }
}

fn from_encoded(bytes: &[u8], format: ImageFormat) -> Option<Thumb> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(MAX_PIXELS * 4 * 2);
    reader.limits(limits);
    let img = reader.decode().ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    from_pixels(w, h, w * 4, true, img.as_raw())
}

fn from_svg(bytes: &[u8]) -> Option<Thumb> {
    use resvg::{tiny_skia, usvg};
    let opt = usvg::Options {
        // The default resolver reads any path an `<image>` names.
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_data(bytes, &opt).ok()?;
    let size = tree.size();
    let (sw, sh) = (size.width(), size.height());
    let longest = sw.max(sh);
    if !(longest.is_finite() && longest > 0.) {
        return None;
    }
    let scale = THUMB_MAX as f32 / longest;
    let px = |n: f32| ((n * scale).round() as u32).clamp(1, THUMB_MAX);
    let (w, h) = (px(sw), px(sh));
    let mut pixmap = tiny_skia::Pixmap::new(w, h)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let bgra: Vec<u8> = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.blue(), c.green(), c.red(), c.alpha()]
        })
        .collect();
    Some(Thumb {
        width: w,
        height: h,
        bgra: bgra.into(),
    })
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
    fn png(dir: &Path, name: &str, w: u32, h: u32) -> std::path::PathBuf {
        let path = dir.join(name);
        image::RgbaImage::new(w, h).save(&path).unwrap();
        path
    }

    #[test]
    fn file_png_is_thumbnailed() {
        let dir = tempfile::tempdir().unwrap();
        let t = from_file(&png(dir.path(), "a.png", 200, 100)).unwrap();
        assert_eq!((t.width, t.height), (64, 32));
    }

    #[test]
    fn file_jpeg_is_thumbnailed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg");
        image::RgbImage::new(10, 20).save(&path).unwrap();
        let t = from_file(&path).unwrap();
        assert_eq!((t.width, t.height), (10, 20));
    }

    #[test]
    fn file_svg_is_rasterized_small() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.svg");
        std::fs::write(
            &path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="100000" height="50000"><rect width="100000" height="50000" fill="red"/></svg>"#,
        )
        .unwrap();
        let t = from_file(&path).unwrap();
        assert_eq!((t.width, t.height), (64, 32));
        assert_eq!(&t.bgra[0..4], &[0, 0, 255, 255]);
    }

    fn mkfifo(path: &Path) {
        let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    }

    #[test]
    fn svg_never_opens_linked_files() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("fifo");
        mkfifo(&fifo);
        // Opening a FIFO for writing blocks until someone opens it for reading.
        let writer = std::thread::spawn({
            let fifo = fifo.clone();
            move || drop(std::fs::OpenOptions::new().write(true).open(fifo))
        });
        let path = dir.path().join("a.svg");
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="4" height="4"><image width="4" height="4" xlink:href="{}"/></svg>"#,
            fifo.display()
        );
        std::fs::write(&path, svg).unwrap();
        assert!(from_file(&path).is_some());
        std::thread::sleep(std::time::Duration::from_millis(50));
        let opened = writer.is_finished();
        let _unblock = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo);
        writer.join().unwrap();
        assert!(!opened, "the svg's linked file was opened");
    }

    #[test]
    fn special_files_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(from_file(Path::new("/dev/zero")), None);
        assert_eq!(from_file(dir.path()), None);
        assert_eq!(from_file(&dir.path().join("missing.png")), None);

        let fifo = dir.path().join("fifo");
        mkfifo(&fifo);
        // Would block forever if opened without O_NONBLOCK.
        assert_eq!(from_file(&fifo), None);
    }

    #[test]
    fn oversized_files_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.png");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(FILE_MAX + 1)
            .unwrap();
        assert_eq!(from_file(&big), None);
        assert_eq!(from_file(&png(dir.path(), "wide.png", 5000, 1)), None);
    }
}
