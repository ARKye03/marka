use std::fmt;
use std::io;
use std::path::Path;

use image::{DynamicImage, ImageDecoder, ImageError, ImageReader, Limits};
use jxl_oxide::JxlImage;
use resvg::{tiny_skia, usvg};

pub const MAX_SIDE: u32 = 16384;
pub const MAX_PIXELS: u64 = 100_000_000;

fn too_many_pixels(width: u32, height: u32) -> bool {
    u64::from(width) * u64::from(height) > MAX_PIXELS
}

#[derive(Debug)]
pub struct Source {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub vector: bool,
}

#[derive(Debug)]
pub enum DecodeError {
    Io(io::Error),
    Format(String),
    TooLarge,
}

impl DecodeError {
    pub fn message(&self, path: &Path) -> String {
        match self {
            DecodeError::Io(e) => format!("cannot read {}: {e}", path.display()),
            _ => format!("{}: {self}", path.display()),
        }
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::Io(e) => e.fmt(f),
            DecodeError::Format(detail) => write!(f, "not a supported image ({detail})"),
            DecodeError::TooLarge => f.write_str("image too large"),
        }
    }
}

impl std::error::Error for DecodeError {}

fn format_err(e: impl fmt::Display) -> DecodeError {
    DecodeError::Format(e.to_string())
}

const JXL_CODESTREAM: &[u8] = &[0xFF, 0x0A];
const JXL_CONTAINER: &[u8] = &[0x00, 0x00, 0x00, 0x0C, 0x4A, 0x58, 0x4C, 0x20];

pub fn decode(path: &Path, target: (u32, u32)) -> Result<Source, DecodeError> {
    let bytes = std::fs::read(path).map_err(DecodeError::Io)?;
    if bytes.starts_with(JXL_CODESTREAM) || bytes.starts_with(JXL_CONTAINER) {
        return decode_jxl(&bytes);
    }
    let svg_ext = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("svg") || e.eq_ignore_ascii_case("svgz"));
    if svg_ext || bytes.trim_ascii_start().first() == Some(&b'<') {
        return decode_svg(&bytes, target);
    }
    decode_raster(&bytes)
}

fn decode_raster(bytes: &[u8]) -> Result<Source, DecodeError> {
    let mut reader = ImageReader::new(io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(DecodeError::Io)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(1 << 30);
    reader.limits(limits);
    let limit_err = |e| match e {
        ImageError::Limits(_) => DecodeError::TooLarge,
        e => format_err(e),
    };
    let decoder = reader.into_decoder().map_err(limit_err)?;
    let (width, height) = decoder.dimensions();
    if too_many_pixels(width, height) {
        return Err(DecodeError::TooLarge);
    }
    let img = DynamicImage::from_decoder(decoder).map_err(limit_err)?;
    let rgba = img.into_rgba8();
    let (width, height) = rgba.dimensions();
    checked(Source {
        width,
        height,
        rgba: rgba.into_raw(),
        vector: false,
    })
}

fn decode_jxl(bytes: &[u8]) -> Result<Source, DecodeError> {
    let image = JxlImage::builder().read(bytes).map_err(format_err)?;
    if image.width() > MAX_SIDE
        || image.height() > MAX_SIDE
        || too_many_pixels(image.width(), image.height())
    {
        return Err(DecodeError::TooLarge);
    }
    let format = image.pixel_format();
    if format.has_black() {
        return Err(DecodeError::Format("CMYK is not supported".into()));
    }
    let render = image.render_frame(0).map_err(format_err)?;
    let mut stream = render.stream();
    let (width, height, channels) = (stream.width(), stream.height(), stream.channels() as usize);
    let mut samples = vec![0u8; width as usize * height as usize * channels];
    stream.write_to_buffer(&mut samples);
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for px in samples.chunks_exact(channels) {
        rgba.extend_from_slice(&match *px {
            [g] => [g, g, g, 0xFF],
            [g, a] => [g, g, g, a],
            [r, g, b] => [r, g, b, 0xFF],
            [r, g, b, a] => [r, g, b, a],
            _ => return Err(DecodeError::Format(format!("{channels} channels"))),
        });
    }
    checked(Source {
        width,
        height,
        rgba,
        vector: false,
    })
}

fn decode_svg(bytes: &[u8], target: (u32, u32)) -> Result<Source, DecodeError> {
    let tree = usvg::Tree::from_data(bytes, &usvg::Options::default()).map_err(format_err)?;
    let size = tree.size();
    let scale = (target.0 as f32 / size.width()).max(target.1 as f32 / size.height());
    let (w, h) = (
        (size.width() * scale).ceil(),
        (size.height() * scale).ceil(),
    );
    if w > MAX_SIDE as f32 || h > MAX_SIDE as f32 || w * h > MAX_PIXELS as f32 {
        return Err(DecodeError::TooLarge);
    }
    let mut pixmap = tiny_skia::Pixmap::new(w as u32, h as u32)
        .ok_or_else(|| DecodeError::Format("empty image".into()))?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let rgba = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    checked(Source {
        width: pixmap.width(),
        height: pixmap.height(),
        rgba,
        vector: true,
    })
}

fn checked(src: Source) -> Result<Source, DecodeError> {
    if src.width == 0 || src.height == 0 {
        Err(DecodeError::Format("empty image".into()))
    } else if src.width > MAX_SIDE
        || src.height > MAX_SIDE
        || too_many_pixels(src.width, src.height)
    {
        Err(DecodeError::TooLarge)
    } else {
        Ok(src)
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::time::Instant;

    use image::{DynamicImage, ImageFormat, RgbaImage};

    use super::*;

    const PIXELS: [[u8; 4]; 4] = [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255; 4],
    ];

    fn write(dir: &Path, name: &str, format: ImageFormat) -> std::path::PathBuf {
        let rgba = RgbaImage::from_raw(2, 2, PIXELS.concat()).unwrap();
        let img = match format {
            ImageFormat::Jpeg => DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(rgba).to_rgb8()),
            _ => DynamicImage::ImageRgba8(rgba),
        };
        let path = dir.join(name);
        img.save_with_format(&path, format).unwrap();
        path
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut chunk = b"IHDR".to_vec();
        chunk.extend(width.to_be_bytes());
        chunk.extend(height.to_be_bytes());
        chunk.extend([8, 6, 0, 0, 0]);
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        out.extend(13u32.to_be_bytes());
        out.extend(&chunk);
        out.extend(crc32(&chunk).to_be_bytes());
        let idat = b"IDAT\x78\x9c";
        out.extend(2u32.to_be_bytes());
        out.extend(idat);
        out.extend(crc32(idat).to_be_bytes());
        out
    }

    #[test]
    fn decodes_png_jpeg_webp_gif() {
        let dir = tempfile::tempdir().unwrap();
        for (name, format) in [
            ("a.png", ImageFormat::Png),
            ("a.jpg", ImageFormat::Jpeg),
            ("a.webp", ImageFormat::WebP),
            ("a.gif", ImageFormat::Gif),
        ] {
            let src = decode(&write(dir.path(), name, format), (100, 100)).unwrap();
            assert_eq!((src.width, src.height), (2, 2), "{name}");
            assert!(!src.vector);
            if format == ImageFormat::Jpeg {
                assert!(src.rgba[0] > 200, "{name}");
            } else {
                assert_eq!(src.rgba[..4], [255, 0, 0, 255], "{name}");
            }
        }
    }

    #[test]
    fn detects_by_content() {
        let dir = tempfile::tempdir().unwrap();
        let src = decode(&write(dir.path(), "x.jpg", ImageFormat::Png), (1, 1)).unwrap();
        assert_eq!((src.width, src.height), (2, 2));
    }

    #[test]
    fn decodes_svg_at_target() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.svg");
        std::fs::write(
            &path,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="5"><rect width="10" height="5" fill="#f00"/></svg>"##,
        )
        .unwrap();
        let src = decode(&path, (100, 100)).unwrap();
        assert_eq!((src.width, src.height), (200, 100));
        assert!(src.vector);
        let mid = (50 * 200 + 100) * 4;
        assert_eq!(src.rgba[mid..mid + 4], [255, 0, 0, 255]);
    }

    #[test]
    fn decodes_jxl() {
        let dir = tempfile::tempdir().unwrap();
        let png = write(dir.path(), "a.png", ImageFormat::Png);
        let jxl = dir.path().join("a.jxl");
        let status = Command::new("cjxl")
            .arg("-d")
            .arg("0")
            .arg(&png)
            .arg(&jxl)
            .output();
        if !status.is_ok_and(|o| o.status.success()) {
            eprintln!("skipping decodes_jxl: cjxl not found");
            return;
        }
        let src = decode(&jxl, (100, 100)).unwrap();
        assert_eq!((src.width, src.height), (2, 2));
        assert_eq!(src.rgba[..4], [255, 0, 0, 255]);
    }

    #[test]
    fn jxl_over_pixel_cap_is_too_large() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("big.png");
        image::GrayImage::new(11000, 11000).save(&png).unwrap();
        let jxl = dir.path().join("big.jxl");
        let made = Command::new("cjxl")
            .args(["-d", "0", "-e", "1"])
            .arg(&png)
            .arg(&jxl)
            .output();
        if !made.is_ok_and(|o| o.status.success()) {
            eprintln!("skipping jxl_over_pixel_cap_is_too_large: cjxl not found");
            return;
        }
        assert!(matches!(
            decode(&jxl, (100, 100)),
            Err(DecodeError::TooLarge)
        ));
    }

    #[test]
    fn garbage_is_format_error() {
        let dir = tempfile::tempdir().unwrap();
        let png = std::fs::read(write(dir.path(), "a.png", ImageFormat::Png)).unwrap();
        for (name, bytes) in [
            ("garbage", b"not an image".to_vec()),
            ("empty", Vec::new()),
            ("truncated", png[..40.min(png.len())].to_vec()),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            assert!(
                matches!(decode(&path, (1, 1)), Err(DecodeError::Format(_))),
                "{name}"
            );
        }
    }

    #[test]
    fn missing_is_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nope.png");
        let err = decode(&path, (1, 1)).unwrap_err();
        assert!(matches!(err, DecodeError::Io(_)));
        assert!(
            err.message(&path)
                .starts_with(&format!("cannot read {}: ", path.display()))
        );
    }

    #[test]
    fn messages_name_the_path() {
        let path = Path::new("/w/a.png");
        assert_eq!(
            DecodeError::TooLarge.message(path),
            "/w/a.png: image too large"
        );
        assert_eq!(
            DecodeError::Format("bad".into()).message(path),
            "/w/a.png: not a supported image (bad)"
        );
        assert_eq!(DecodeError::TooLarge.to_string(), "image too large");
    }

    #[test]
    fn rejects_oversized_dimensions() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("big.png");
        std::fs::write(&png, png_header(40000, 40000)).unwrap();
        let svg = dir.path().join("big.svg");
        std::fs::write(
            &svg,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="100000" height="100"><rect width="1" height="1"/></svg>"##,
        )
        .unwrap();
        let area_png = dir.path().join("area.png");
        std::fs::write(&area_png, png_header(12000, 12000)).unwrap();
        let area_svg = dir.path().join("area.svg");
        std::fs::write(
            &area_svg,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="12000" height="12000"><rect width="1" height="1"/></svg>"##,
        )
        .unwrap();
        assert!(matches!(
            decode(&area_png, (100, 100)),
            Err(DecodeError::TooLarge)
        ));
        assert!(matches!(
            decode(&area_svg, (12000, 12000)),
            Err(DecodeError::TooLarge)
        ));
        let start = Instant::now();
        assert!(matches!(
            decode(&png, (100, 100)),
            Err(DecodeError::TooLarge)
        ));
        assert!(matches!(
            decode(&svg, (100, 100)),
            Err(DecodeError::TooLarge)
        ));
        assert!(start.elapsed().as_secs() < 1);
    }
}
