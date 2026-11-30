use marka_capture::frame::Frame;

pub fn pixel(frame: &Frame, x: i32, y: i32) -> [u8; 3] {
    if frame.width == 0 || frame.height == 0 {
        return [0; 3];
    }
    let x = x.clamp(0, frame.width as i32 - 1) as usize;
    let y = y.clamp(0, frame.height as i32 - 1) as usize;
    let i = y * frame.stride as usize + x * 4;
    match frame.bytes.get(i..i + 3) {
        Some(&[b, g, r]) => [r, g, b],
        _ => [0; 3],
    }
}

pub fn grid(frame: &Frame, cx: i32, cy: i32) -> [[[u8; 3]; 11]; 11] {
    std::array::from_fn(|row| {
        std::array::from_fn(|col| pixel(frame, cx + col as i32 - 5, cy + row as i32 - 5))
    })
}

pub fn to_physical(pos: (f32, f32), frame_w: u32, logical_w: f32) -> (i32, i32) {
    if !logical_w.is_finite() || logical_w <= 0.0 {
        return (0, 0);
    }
    let scale = frame_w as f32 / logical_w;
    (
        (pos.0 * scale).floor() as i32,
        (pos.1 * scale).floor() as i32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use marka_capture::frame::Format;

    fn frame(width: u32, height: u32, stride: u32, bytes: Vec<u8>) -> Frame {
        Frame {
            width,
            height,
            stride,
            format: Format::Xrgb8888,
            bytes: bytes.into(),
        }
    }

    fn numbered(w: u32, h: u32) -> Frame {
        let bytes = (0..w * h)
            .flat_map(|i| [i as u8, 0, 0, 0])
            .collect::<Vec<_>>();
        frame(w, h, w * 4, bytes)
    }

    #[test]
    fn sample_clamps_at_edges() {
        let f = numbered(4, 4);
        assert_eq!(pixel(&f, -3, -3), pixel(&f, 0, 0));
        assert_eq!(pixel(&f, 9, 9), pixel(&f, 3, 3));
        assert_eq!(grid(&f, 0, 0)[0][0], pixel(&f, 0, 0));
        assert_eq!(grid(&f, 0, 0)[5][5], pixel(&f, 0, 0));
        assert_eq!(grid(&f, 8, 8)[5][5], pixel(&f, 3, 3));
    }

    #[test]
    fn grid_is_centred_top_to_bottom() {
        let f = numbered(16, 16);
        let g = grid(&f, 8, 8);
        assert_eq!(g[5][5], pixel(&f, 8, 8));
        assert_eq!(g[0][0], pixel(&f, 3, 3));
        assert_eq!(g[10][10], pixel(&f, 13, 13));
        assert_eq!(g[0][10], pixel(&f, 13, 3));
    }

    #[test]
    fn sample_ignores_alpha_byte() {
        let f = frame(1, 1, 4, vec![10, 20, 30, 0]);
        assert_eq!(pixel(&f, 0, 0), [30, 20, 10]);
    }

    #[test]
    fn sample_ignores_opaque_alpha_byte() {
        let f = frame(1, 1, 4, vec![10, 20, 30, 255]);
        assert_eq!(pixel(&f, 0, 0), [30, 20, 10]);
    }

    #[test]
    fn empty_or_short_frame_is_black() {
        let empty = frame(0, 0, 0, vec![]);
        assert_eq!(pixel(&empty, 0, 0), [0; 3]);
        assert_eq!(grid(&empty, 3, 3), [[[0; 3]; 11]; 11]);
        let short = frame(2, 2, 8, vec![1; 8]);
        assert_eq!(pixel(&short, 1, 1), [0; 3]);
        assert_eq!(grid(&short, 1, 1)[5][5], [0; 3]);
    }

    #[test]
    fn sample_respects_stride() {
        let mut bytes = vec![0; 24];
        bytes[16..20].copy_from_slice(&[1, 2, 3, 255]);
        let f = frame(2, 2, 12, bytes);
        assert_eq!(pixel(&f, 1, 1), [3, 2, 1]);
    }

    #[test]
    fn non_positive_logical_width_maps_to_origin() {
        assert_eq!(to_physical((100.0, 10.0), 3840, 0.0), (0, 0));
        assert_eq!(to_physical((100.0, 10.0), 3840, -5.0), (0, 0));
        assert_eq!(to_physical((100.0, 10.0), 3840, f32::NAN), (0, 0));
    }

    #[test]
    fn logical_to_physical_maps_scale() {
        assert_eq!(to_physical((100.5, 10.0), 3840, 2560.0), (150, 15));
    }
}
