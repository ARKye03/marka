use crate::model::Thumb;

// Filled in by the thumbnail task.
pub(crate) fn from_pixels(
    _width: i32,
    _height: i32,
    _rowstride: i32,
    _has_alpha: bool,
    _bits: i32,
    _channels: i32,
    _data: &[u8],
) -> Option<Thumb> {
    None
}
