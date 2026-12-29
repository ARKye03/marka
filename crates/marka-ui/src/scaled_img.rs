use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    App, Asset, AssetLogger, ImageAssetLoader, ImageCacheError, ImageDecodeLimits, Img, Pixels,
    RenderImage, Resource, SMOOTH_SVG_SCALE_FACTOR, Window, img,
};
use image::imageops::{self, FilterType};
use image::{Frame, ImageBuffer, Rgba, RgbaImage};

const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;

/// An image file shrunk off-thread to the size it is drawn at. GPUI's own `img(path)` leaves
/// that to the GPU, which skips source pixels and makes large icons jagged.
///
/// `side` is the largest size the image will be drawn at.
pub fn scaled_img(path: PathBuf, side: Pixels) -> Img {
    let path: Arc<Path> = path.into();
    img(move |window: &mut Window, cx: &mut App| {
        let key = Key {
            path: path.clone(),
            side: (f32::from(side) * window.scale_factor()).ceil().max(1.) as u32,
        };
        window.use_asset::<AssetLogger<Loader>>(&key, cx)
    })
}

#[derive(Clone, Hash)]
struct Key {
    path: Arc<Path>,
    /// Device pixels.
    side: u32,
}

type Loaded = Result<Arc<RenderImage>, ImageCacheError>;

enum Loader {}

impl Asset for Loader {
    type Source = Key;
    type Output = Loaded;

    fn load(
        Key { path, side }: Key,
        cx: &mut App,
    ) -> impl Future<Output = Loaded> + Send + 'static {
        let svg = cx.svg_renderer();
        let decoder = cx.image_decoder().clone();
        // Only this can load the files an SVG links to, but at the SVG's own size.
        let linked = ImageAssetLoader::load(Resource::Path(path.clone()), cx);
        async move {
            let bytes = read(&path)?;
            if let Some(image) = decoder.decode(&bytes, None, ImageDecodeLimits::default())? {
                return Ok(shrink_image(image, side));
            }
            if links_to_files(&bytes) {
                return linked.await;
            }
            let size = svg.parse_svg(&bytes)?.intrinsic_size();
            // The margins keep float error from truncating the raster to one pixel less, and a
            // side shorter than one pixel is an error.
            let scale = ((side as f32 + 0.01) / size.width.max(size.height))
                .max(1.01 / size.width.min(size.height));
            // Unlike `render_parsed`, this lets GPUI redraw the SVG at each size it is painted at.
            Ok(svg.render_single_frame(&bytes, scale / SMOOTH_SVG_SCALE_FACTOR)?)
        }
    }
}

/// Whether an SVG shows images from other files, instead of embedded ones.
fn links_to_files(svg: &[u8]) -> bool {
    let svg = String::from_utf8_lossy(svg);
    svg.split("<image").skip(1).any(|rest| {
        let tag = rest.split('>').next().unwrap_or_default();
        tag.split("href=").skip(1).any(|value| {
            let link = value.trim_start_matches(['"', '\'']).trim_start();
            !link.starts_with("data:") && !link.starts_with('#')
        })
    })
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    // Opening a FIFO blocks, so check first.
    if !std::fs::metadata(path)?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(bytes)
}

fn shrink_image(image: RenderImage, side: u32) -> Arc<RenderImage> {
    let size = image.size(0);
    let (w, h) = (size.width.0 as u32, size.height.0 as u32);
    if w.max(h) <= side {
        return Arc::new(image);
    }
    // `shrink` treats the colour channels alike, so BGRA can pass through as RGBA.
    let pixels = image.as_bytes(0).map(<[u8]>::to_vec).unwrap_or_default();
    match RgbaImage::from_raw(w, h, pixels) {
        Some(pixels) => Arc::new(RenderImage::new(vec![Frame::new(shrink(pixels, side))])),
        None => Arc::new(image),
    }
}

/// Fits `img` in a `side` square by averaging, on premultiplied alpha so that transparent
/// pixels don't darken the edges. Never enlarges.
fn shrink(img: RgbaImage, side: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    let longest = w.max(h);
    if longest <= side {
        return img;
    }
    let fit = |n: u32| {
        let (n, side, longest) = (u64::from(n), u64::from(side), u64::from(longest));
        ((n * side + longest / 2) / longest).max(1) as u32
    };
    // `channel * alpha` fits in 16 bits, so nothing is rounded before averaging.
    let premultiplied = ImageBuffer::from_fn(w, h, |x, y| {
        let [r, g, b, a] = img.get_pixel(x, y).0.map(u16::from);
        Rgba([r * a, g * a, b * a, 255 * a])
    });
    let small = imageops::resize(&premultiplied, fit(w), fit(h), FilterType::Triangle);
    RgbaImage::from_fn(small.width(), small.height(), |x, y| {
        let [r, g, b, a] = small.get_pixel(x, y).0.map(u32::from);
        if a == 0 {
            return Rgba([0; 4]);
        }
        let straight = |c: u32| ((c * 255 + a / 2) / a).min(255) as u8;
        Rgba([
            straight(r),
            straight(g),
            straight(b),
            ((a + 127) / 255) as u8,
        ])
    })
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;

    use gpui::{Context, Render, TestAppContext, div, prelude::*, px};
    use image::{DynamicImage, ImageFormat};

    use super::*;

    #[test]
    fn checkerboard_averages_to_grey() {
        let img = RgbaImage::from_fn(480, 480, |x, y| {
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            Rgba([v, v, v, 255])
        });
        let out = shrink(img, 48);
        assert_eq!(out.dimensions(), (48, 48));
        for p in out.pixels() {
            assert!(p.0[..3].iter().all(|c| c.abs_diff(127) <= 2), "{p:?}");
            assert_eq!(p.0[3], 255);
        }
    }

    #[test]
    fn transparent_edge_has_no_dark_rim() {
        let img = RgbaImage::from_fn(100, 100, |x, _| {
            if x < 45 {
                Rgba([255, 0, 0, 255])
            } else {
                Rgba([0, 0, 0, 0])
            }
        });
        let out = shrink(img, 10);
        let mut partial = 0;
        for p in out.pixels().filter(|p| p.0[3] > 0) {
            assert_eq!(p.0[..3], [255, 0, 0], "{p:?}");
            partial += usize::from(p.0[3] < 255);
        }
        assert!(partial > 0);
    }

    #[test]
    fn shrinking_keeps_the_aspect_ratio() {
        assert_eq!(
            shrink(RgbaImage::new(2269, 2620), 48).dimensions(),
            (42, 48)
        );
        assert_eq!(shrink(RgbaImage::new(1000, 1), 48).dimensions(), (48, 1));
    }

    #[test]
    fn small_images_are_never_enlarged() {
        let img = RgbaImage::from_fn(32, 32, |x, y| Rgba([x as u8, y as u8, 9, 100]));
        assert_eq!(shrink(img.clone(), 48), img);
    }

    async fn load(path: &Path, side: u32, cx: &mut TestAppContext) -> Loaded {
        let key = Key {
            path: path.into(),
            side,
        };
        let loading: Pin<Box<dyn Future<Output = Loaded>>> =
            cx.update(|cx| Box::pin(Loader::load(key, cx)) as _);
        loading.await
    }

    fn dimensions(image: &RenderImage) -> (i32, i32) {
        let size = image.size(0);
        (size.width.0, size.height.0)
    }

    #[gpui::test]
    async fn every_icon_format_loads_shrunk(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        for format in [
            ImageFormat::Png,
            ImageFormat::Jpeg,
            ImageFormat::WebP,
            ImageFormat::Gif,
            ImageFormat::Bmp,
            ImageFormat::Ico,
        ] {
            let path = dir.path().join("icon");
            let mut icon: DynamicImage =
                RgbaImage::from_pixel(256, 128, Rgba([250, 0, 0, 255])).into();
            if format == ImageFormat::Jpeg {
                icon = icon.into_rgb8().into();
            }
            icon.save_with_format(&path, format).unwrap();
            let image = load(&path, 48, cx).await.unwrap();
            assert_eq!(dimensions(&image), (48, 24), "{format:?}");
            let [b, g, r, a] = *image.as_bytes(0).unwrap().first_chunk().unwrap();
            assert!(
                b < 5 && g < 5 && r > 245 && a == 255,
                "{format:?}: {:?}",
                [b, g, r, a]
            );
        }
    }

    #[gpui::test]
    async fn svg_is_drawn_at_the_target_size(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("icon.svg");
        for (view_box, expected) in [
            ("0 0 1024 1024", (48, 48)),
            ("0 0 16 16", (48, 48)),
            ("0 0 300 900", (16, 48)),
            ("0 0 1000 1", (1010, 1)),
        ] {
            std::fs::write(
                &path,
                format!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{view_box}"><rect width="100%" height="100%" fill="red"/></svg>"#
                ),
            )
            .unwrap();
            let image = load(&path, 48, cx).await.unwrap();
            assert_eq!(dimensions(&image), expected, "{view_box}");
        }
    }

    #[gpui::test]
    async fn svg_shows_an_image_from_another_file(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let red = RgbaImage::from_pixel(8, 8, Rgba([255, 0, 0, 255]));
        red.save(dir.path().join("logo.png")).unwrap();
        let path = dir.path().join("icon.svg");
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" width="48" height="48"><image width="48" height="48" href="logo.png"/></svg>"#;
        std::fs::write(&path, svg).unwrap();
        let image = load(&path, 48, cx).await.unwrap();
        let (w, h) = dimensions(&image);
        let middle = 4 * (h / 2 * w + w / 2) as usize;
        assert_eq!(image.as_bytes(0).unwrap()[middle..][..4], [0, 0, 255, 255]);
    }

    #[test]
    fn embedded_images_are_not_links() {
        assert!(links_to_files(b"<image xlink:href='a.png'/>"));
        assert!(!links_to_files(
            b"<image href=\"data:image/png;base64,AA\"/>"
        ));
        assert!(!links_to_files(b"<use href=\"#a\"/><a href=\"x\"/>"));
    }

    #[gpui::test]
    async fn unreadable_files_are_errors(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("broken.png");
        std::fs::write(&broken, b"\x89PNG\r\n\x1a\nnope").unwrap();
        let text = dir.path().join("text.svg");
        std::fs::write(&text, b"not an image").unwrap();
        for path in [
            &broken,
            &text,
            &dir.path().join("missing.png"),
            dir.path(),
            Path::new("/dev/zero"),
        ] as [&Path; 5]
        {
            assert!(load(path, 48, cx).await.is_err(), "{}", path.display());
        }
    }

    struct Icon(PathBuf);

    impl Render for Icon {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            scaled_img(self.0.clone(), px(57.6))
                .size(px(48.))
                .with_fallback(|| {
                    div()
                        .size_full()
                        .debug_selector(|| "fallback".into())
                        .into_any_element()
                })
        }
    }

    #[gpui::test]
    fn target_follows_the_window_scale(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("icon.png");
        RgbaImage::new(256, 256).save(&path).unwrap();
        let (_, mut cx) = cx.add_window_view(|_, _| Icon(path.clone()));
        cx.run_until_parked_with_frame();
        let scale = cx.update(|window, _| window.scale_factor());
        let key = Key {
            path: path.into(),
            side: (57.6 * scale).ceil() as u32,
        };
        assert!(cx.update(|_, cx| cx.has_asset::<AssetLogger<Loader>>(&key)));
        assert!(cx.debug_bounds("fallback").is_none());
    }

    #[gpui::test]
    fn missing_file_shows_the_fallback(cx: &mut TestAppContext) {
        let (_, mut cx) = cx.add_window_view(|_, _| Icon("/nonexistent/icon.png".into()));
        cx.run_until_parked_with_frame();
        assert!(cx.debug_bounds("fallback").is_some());
    }
}
