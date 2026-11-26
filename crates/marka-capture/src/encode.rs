use std::io;

use crate::frame::Frame;

pub const CLIPBOARD_MAX: usize = 10 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    File,
    Clipboard,
}

pub fn png(f: &Frame, level: Level) -> io::Result<Vec<u8>> {
    let mut rgba = f.bgra_packed();
    rgba.as_chunks_mut::<4>()
        .0
        .iter_mut()
        .for_each(|p| p.swap(0, 2));
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, f.width, f.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    match level {
        Level::File => enc.set_compression(png::Compression::Fast),
        Level::Clipboard => {
            enc.set_compression(png::Compression::High);
            enc.set_filter(png::Filter::Adaptive);
        }
    }
    let mut w = enc.write_header().map_err(io::Error::other)?;
    w.write_image_data(&rgba).map_err(io::Error::other)?;
    w.finish().map_err(io::Error::other)?;
    Ok(out)
}

pub fn fits_clipboard(len: usize) -> bool {
    len <= CLIPBOARD_MAX
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Format;

    fn frame() -> Frame {
        let px = [1, 2, 3, 0];
        Frame {
            width: 2,
            height: 2,
            stride: 8,
            format: Format::Xrgb8888,
            bytes: px.repeat(4).into(),
        }
    }

    #[test]
    fn png_round_trip() {
        for level in [Level::File, Level::Clipboard] {
            let data = png(&frame(), level).unwrap();
            let mut reader = png::Decoder::new(std::io::Cursor::new(data))
                .read_info()
                .unwrap();
            let mut buf = vec![0; reader.output_buffer_size().unwrap()];
            let info = reader.next_frame(&mut buf).unwrap();
            assert_eq!((info.width, info.height), (2, 2));
            assert_eq!(info.color_type, png::ColorType::Rgba);
            assert_eq!(&buf[..4], [3, 2, 1, 255]);
        }
    }

    #[test]
    fn clipboard_size_boundary() {
        assert!(fits_clipboard(CLIPBOARD_MAX));
        assert!(!fits_clipboard(CLIPBOARD_MAX + 1));
    }
}
