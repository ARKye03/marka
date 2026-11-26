use std::sync::Arc;

use crate::geom::PxRect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Xrgb8888,
    Argb8888,
}

impl Format {
    pub fn from_shm(code: u32) -> Option<Format> {
        match code {
            0 => Some(Format::Argb8888),
            1 => Some(Format::Xrgb8888),
            _ => None,
        }
    }
}

/// Physical pixels; 32-bit little-endian words, so BGRA in memory.
#[derive(Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: Format,
    pub bytes: Arc<[u8]>,
}

impl Frame {
    fn rows(&self) -> impl DoubleEndedIterator<Item = &[u8]> {
        let row = self.width as usize * 4;
        self.bytes
            .chunks(self.stride as usize)
            .take(self.height as usize)
            .map(move |r| &r[..row])
    }

    pub fn bgra_packed(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.width as usize * self.height as usize * 4);
        for row in self.rows() {
            out.extend_from_slice(row);
        }
        if self.format == Format::Xrgb8888 {
            out.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
        }
        out
    }

    pub fn crop(&self, r: PxRect) -> Frame {
        let w = r.w.min(self.width.saturating_sub(r.x));
        let h = r.h.min(self.height.saturating_sub(r.y));
        let (x0, x1) = (r.x as usize * 4, (r.x + w) as usize * 4);
        let bytes = self
            .rows()
            .skip(r.y as usize)
            .take(h as usize)
            .flat_map(|row| row[x0..x1].iter().copied())
            .collect::<Vec<u8>>();
        Frame {
            width: w,
            height: h,
            stride: w * 4,
            format: self.format,
            bytes: bytes.into(),
        }
    }

    pub fn flip_y(&mut self) {
        let bytes = self.rows().rev().flatten().copied().collect::<Vec<u8>>();
        self.stride = self.width * 4;
        self.bytes = bytes.into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u32, height: u32, stride: u32, format: Format, bytes: Vec<u8>) -> Frame {
        Frame {
            width,
            height,
            stride,
            format,
            bytes: bytes.into(),
        }
    }

    #[test]
    fn from_shm_codes() {
        assert_eq!(Format::from_shm(0), Some(Format::Argb8888));
        assert_eq!(Format::from_shm(1), Some(Format::Xrgb8888));
        assert_eq!(Format::from_shm(2), None);
    }

    #[test]
    fn xrgb_forced_opaque() {
        let px = [1, 2, 3, 0];
        let x = frame(1, 1, 4, Format::Xrgb8888, px.to_vec());
        assert_eq!(x.bgra_packed(), [1, 2, 3, 255]);
        let a = frame(1, 1, 4, Format::Argb8888, [1, 2, 3, 7].to_vec());
        assert_eq!(a.bgra_packed(), [1, 2, 3, 7]);
    }

    #[test]
    fn packed_drops_stride_padding() {
        let f = frame(2, 2, 12, Format::Argb8888, vec![9; 24]);
        assert_eq!(f.bgra_packed().len(), 16);
    }

    fn numbered(w: u32, h: u32) -> Frame {
        let bytes = (0..w * h)
            .flat_map(|i| [i as u8, 0, 0, 255])
            .collect::<Vec<_>>();
        frame(w, h, w * 4, Format::Argb8888, bytes)
    }

    fn firsts(f: &Frame) -> Vec<u8> {
        f.bgra_packed().chunks(4).map(|p| p[0]).collect()
    }

    #[test]
    fn crop_takes_sub_rect() {
        let c = numbered(3, 3).crop(PxRect {
            x: 1,
            y: 1,
            w: 2,
            h: 2,
        });
        assert_eq!((c.width, c.height, c.stride), (2, 2, 8));
        assert_eq!(firsts(&c), [4, 5, 7, 8]);
    }

    #[test]
    fn flip_y_swaps_rows() {
        let mut f = numbered(2, 3);
        f.flip_y();
        assert_eq!(firsts(&f), [4, 5, 2, 3, 0, 1]);
    }
}
