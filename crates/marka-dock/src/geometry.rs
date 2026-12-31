use gpui::{Pixels, Size, layer_shell::Anchor, px};
use marka_settings::{Position, Visibility};
use marka_ui::theme::Shape;

pub(crate) const ICON: f32 = 48.;
pub(crate) const HOVER_SCALE: f32 = 1.2;
pub(crate) const DOT: f32 = 4.;
/// Outer size of the hollow mark of a background app.
pub(crate) const RING: f32 = 6.;
/// Fixed box per icon, large enough for the hovered icon.
pub(crate) const SLOT: f32 = ICON * HOVER_SCALE;
/// The dot plus equal spacing from the icon slot.
pub(crate) const DOT_ROW: f32 = DOT * 2.;

pub(crate) fn divider_width(shape: &Shape) -> f32 {
    shape.border_width.max(1.)
}

fn chrome(shape: &Shape) -> f32 {
    2. * shape.padding + 2. * shape.border_width
}

pub(crate) fn thickness(shape: &Shape) -> f32 {
    SLOT + DOT_ROW + chrome(shape)
}

pub(crate) fn length(n_items: usize, has_divider: bool, shape: &Shape) -> f32 {
    let items = n_items as f32 * SLOT + n_items.saturating_sub(1) as f32 * shape.gap;
    let divider = if has_divider {
        shape.gap + divider_width(shape)
    } else {
        0.
    };
    items + divider + chrome(shape)
}

/// Autohide has no margin, so the surface reaches the screen edge (where the
/// reveal strip must be) and instead carries the gap inside its thickness.
pub(crate) fn surface_thickness(vis: Visibility, shape: &Shape) -> f32 {
    // Wayland truncates sizes to whole pixels; round up so nothing clips.
    let t = thickness(shape).ceil();
    match vis {
        Visibility::Always => t,
        Visibility::Autohide => t + shape.gap,
    }
}

pub(crate) fn surface_size(
    pos: Position,
    vis: Visibility,
    n_items: usize,
    has_divider: bool,
    shape: &Shape,
) -> Size<Pixels> {
    let t = px(surface_thickness(vis, shape));
    let l = px(length(n_items, has_divider, shape).ceil());
    match pos {
        Position::Bottom => Size::new(l, t),
        Position::Left | Position::Right => Size::new(t, l),
    }
}

/// A single edge, so the compositor centers the surface on the free axis.
pub(crate) fn anchor(pos: Position) -> Anchor {
    match pos {
        Position::Bottom => Anchor::BOTTOM,
        Position::Left => Anchor::LEFT,
        Position::Right => Anchor::RIGHT,
    }
}

/// Layer-shell margin (top, right, bottom, left) on the anchored edge only.
pub(crate) fn margin(
    pos: Position,
    vis: Visibility,
    shape: &Shape,
) -> (Pixels, Pixels, Pixels, Pixels) {
    let z = px(0.);
    let g = match vis {
        Visibility::Always => px(shape.gap),
        Visibility::Autohide => z,
    };
    match pos {
        Position::Bottom => (z, z, g, z),
        Position::Left => (z, z, z, g),
        Position::Right => (z, g, z, z),
    }
}

/// The protocol counts the margin inside the exclusive zone.
pub(crate) fn exclusive(vis: Visibility, _pos: Position, shape: &Shape) -> Pixels {
    match vis {
        Visibility::Always => px(thickness(shape).ceil() + shape.gap),
        Visibility::Autohide => px(0.),
    }
}

/// What the layer surface should currently look like.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Surface {
    pub(crate) size: Size<Pixels>,
    pub(crate) exclusive: Pixels,
    pub(crate) empty: bool,
}

impl Surface {
    /// Nothing to show: a 1×1 surface that reserves no space and takes no input.
    pub(crate) const COLLAPSED: Surface = Surface {
        size: Size {
            width: px(1.),
            height: px(1.),
        },
        exclusive: px(0.),
        empty: true,
    };

    pub(crate) fn new(
        pos: Position,
        vis: Visibility,
        n_items: usize,
        has_divider: bool,
        shape: &Shape,
    ) -> Self {
        Self {
            size: surface_size(pos, vis, n_items, has_divider, shape),
            exclusive: exclusive(vis, pos, shape),
            empty: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHAPE: Shape = Shape {
        radius: 12.,
        padding: 6.,
        gap: 4.,
        border_width: 1.,
    };

    #[test]
    fn ring_is_hollow_and_fits_the_dot_row() {
        const { assert!(RING > DOT && RING <= DOT_ROW) };
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn length_grows_per_item() {
        let d = length(4, false, &SHAPE) - length(3, false, &SHAPE);
        assert!(close(d, ICON * HOVER_SCALE + SHAPE.gap), "{d}");
    }

    #[test]
    fn divider_adds_length() {
        let d = length(3, true, &SHAPE) - length(3, false, &SHAPE);
        assert!(close(d, SHAPE.gap + divider_width(&SHAPE)), "{d}");
    }

    #[test]
    fn anchor_per_position() {
        assert_eq!(anchor(Position::Bottom), Anchor::BOTTOM);
        assert_eq!(anchor(Position::Left), Anchor::LEFT);
        assert_eq!(anchor(Position::Right), Anchor::RIGHT);
    }

    #[test]
    fn exclusive_zero_for_autohide() {
        for pos in [Position::Left, Position::Bottom, Position::Right] {
            assert_eq!(exclusive(Visibility::Autohide, pos, &SHAPE), px(0.));
            let always = f32::from(exclusive(Visibility::Always, pos, &SHAPE));
            assert!(close(always, thickness(&SHAPE).ceil() + SHAPE.gap));
        }
    }

    #[test]
    fn size_axes_swap_for_sides() {
        let t = px(thickness(&SHAPE).ceil());
        let l = px(length(3, true, &SHAPE).ceil());
        assert_eq!(
            surface_size(Position::Left, Visibility::Always, 3, true, &SHAPE),
            Size::new(t, l)
        );
        assert_eq!(
            surface_size(Position::Right, Visibility::Always, 3, true, &SHAPE),
            Size::new(t, l)
        );
        assert_eq!(
            surface_size(Position::Bottom, Visibility::Always, 3, true, &SHAPE),
            Size::new(l, t)
        );
    }

    #[test]
    fn margin_only_on_anchored_edge() {
        let (g, z) = (px(SHAPE.gap), px(0.));
        let a = Visibility::Always;
        assert_eq!(margin(Position::Bottom, a, &SHAPE), (z, z, g, z));
        assert_eq!(margin(Position::Left, a, &SHAPE), (z, z, z, g));
        assert_eq!(margin(Position::Right, a, &SHAPE), (z, g, z, z));
    }

    #[test]
    fn autohide_moves_gap_inside_surface() {
        let z = px(0.);
        let t = thickness(&SHAPE).ceil();
        for pos in [Position::Left, Position::Bottom, Position::Right] {
            assert_eq!(margin(pos, Visibility::Autohide, &SHAPE), (z, z, z, z));
        }
        let size = surface_size(Position::Bottom, Visibility::Autohide, 3, true, &SHAPE);
        assert_eq!(size.height, px(t + SHAPE.gap));
        let size = surface_size(Position::Left, Visibility::Autohide, 3, true, &SHAPE);
        assert_eq!(size.width, px(t + SHAPE.gap));
    }

    #[test]
    fn thickness_fits_hovered_icon_and_dot() {
        assert!(thickness(&SHAPE) >= ICON * HOVER_SCALE + DOT + chrome(&SHAPE));
    }
}
