use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn from_corners(a: (f32, f32), b: (f32, f32)) -> Rect {
        Rect {
            x: a.0.min(b.0),
            y: a.1.min(b.1),
            w: (a.0 - b.0).abs(),
            h: (a.1 - b.1).abs(),
        }
    }

    pub fn contains(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 <= self.x + self.w && p.1 >= self.y && p.1 <= self.y + self.h
    }

    /// Intersection with `bounds`; zero-sized when disjoint.
    pub fn clamp_to(self, bounds: Rect) -> Rect {
        let x0 = self.x.max(bounds.x);
        let y0 = self.y.max(bounds.y);
        let x1 = (self.x + self.w).min(bounds.x + bounds.w);
        let y1 = (self.y + self.h).min(bounds.y + bounds.h);
        Rect {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0.0),
            h: (y1 - y0).max(0.0),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.w < 1.0 || self.h < 1.0
    }

    fn right(&self) -> f32 {
        self.x + self.w
    }

    fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    N,
    S,
    E,
    W,
    NE,
    NW,
    SE,
    SW,
}

impl Handle {
    pub const ALL: [Handle; 8] = [
        Handle::N,
        Handle::S,
        Handle::E,
        Handle::W,
        Handle::NE,
        Handle::NW,
        Handle::SE,
        Handle::SW,
    ];

    fn moves_left(self) -> bool {
        matches!(self, Handle::W | Handle::NW | Handle::SW)
    }

    fn moves_right(self) -> bool {
        matches!(self, Handle::E | Handle::NE | Handle::SE)
    }

    fn moves_top(self) -> bool {
        matches!(self, Handle::N | Handle::NW | Handle::NE)
    }

    fn moves_bottom(self) -> bool {
        matches!(self, Handle::S | Handle::SW | Handle::SE)
    }
}

/// Corners win over edges when the slop zones overlap.
pub fn handle_at(r: Rect, p: (f32, f32), slop: f32) -> Option<Handle> {
    let near = |a: f32, b: f32| (a - b).abs() <= slop;
    let (l, rt, t, b) = (r.x, r.right(), r.y, r.bottom());
    let corners = [
        (Handle::NW, l, t),
        (Handle::NE, rt, t),
        (Handle::SW, l, b),
        (Handle::SE, rt, b),
    ];
    if let Some((h, _, _)) = corners
        .iter()
        .find(|(_, cx, cy)| near(p.0, *cx) && near(p.1, *cy))
    {
        return Some(*h);
    }
    let in_x = p.0 >= l && p.0 <= rt;
    let in_y = p.1 >= t && p.1 <= b;
    if in_x && near(p.1, t) {
        Some(Handle::N)
    } else if in_x && near(p.1, b) {
        Some(Handle::S)
    } else if in_y && near(p.0, rt) {
        Some(Handle::E)
    } else if in_y && near(p.0, l) {
        Some(Handle::W)
    } else {
        None
    }
}

pub enum Drag {
    New { anchor: (f32, f32) },
    Move { grab: (f32, f32), start: Rect },
    Resize { handle: Handle, start: Rect },
}

pub fn apply(drag: &Drag, p: (f32, f32), bounds: Rect) -> Rect {
    let p = (
        p.0.clamp(bounds.x, bounds.right()),
        p.1.clamp(bounds.y, bounds.bottom()),
    );
    match *drag {
        Drag::New { anchor } => Rect::from_corners(anchor, p),
        Drag::Move { grab, start } => {
            let nx = start.x + (p.0 - grab.0);
            let ny = start.y + (p.1 - grab.1);
            Rect {
                x: nx.clamp(bounds.x, (bounds.right() - start.w).max(bounds.x)),
                y: ny.clamp(bounds.y, (bounds.bottom() - start.h).max(bounds.y)),
                ..start
            }
        }
        Drag::Resize { handle, start } => {
            let mut left = start.x;
            let mut right = start.right();
            let mut top = start.y;
            let mut bottom = start.bottom();
            if handle.moves_left() {
                left = p.0;
            }
            if handle.moves_right() {
                right = p.0;
            }
            if handle.moves_top() {
                top = p.1;
            }
            if handle.moves_bottom() {
                bottom = p.1;
            }
            Rect::from_corners((left, top), (right, bottom))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PxRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Floor origin, ceil far edge, so fractional scales never lose a pixel row.
pub fn to_buffer(r: Rect, ratio: f32, buf_w: u32, buf_h: u32) -> Option<PxRect> {
    let span = |o: f32, len: f32, max: u32| {
        let a = ((o * ratio).floor().max(0.0) as u32).min(max);
        let b = (((o + len) * ratio).ceil().max(0.0) as u32).min(max);
        (a, b)
    };
    let (x0, x1) = span(r.x, r.w, buf_w);
    let (y0, y1) = span(r.y, r.h, buf_h);
    (x1 > x0 && y1 > y0).then_some(PxRect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    })
}

pub fn ratio(buf_w: u32, logical_w: f32) -> f32 {
    buf_w as f32 / logical_w
}

pub fn to_global(r: Rect, monitor_origin: (i32, i32)) -> (i32, i32, i32, i32) {
    (
        monitor_origin.0 + r.x.round() as i32,
        monitor_origin.1 + r.y.round() as i32,
        r.w.round() as i32,
        r.h.round() as i32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 200.0,
        h: 200.0,
    };

    fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn from_corners_normalizes() {
        assert_eq!(
            Rect::from_corners((100.0, 80.0), (40.0, 20.0)),
            r(40.0, 20.0, 60.0, 60.0)
        );
    }

    #[test]
    fn move_clamps_to_bounds() {
        let d = Drag::Move {
            grab: (20.0, 20.0),
            start: r(10.0, 10.0, 50.0, 50.0),
        };
        assert_eq!(apply(&d, (-100.0, -100.0), B), r(0.0, 0.0, 50.0, 50.0));
        assert_eq!(apply(&d, (500.0, 500.0), B), r(150.0, 150.0, 50.0, 50.0));
    }

    #[test]
    fn resize_each_handle() {
        let start = r(50.0, 50.0, 100.0, 100.0);
        let go = |handle, p| apply(&Drag::Resize { handle, start }, p, B);
        assert_eq!(go(Handle::SE, (200.0, 180.0)), r(50.0, 50.0, 150.0, 130.0));
        assert_eq!(go(Handle::NW, (60.0, 70.0)), r(60.0, 70.0, 90.0, 80.0));
        assert_eq!(go(Handle::N, (0.0, 200.0)), r(50.0, 150.0, 100.0, 50.0));
        let e = go(Handle::E, (180.0, 5.0));
        assert_eq!((e.y, e.h), (50.0, 100.0));
        assert_eq!((e.x, e.w), (50.0, 130.0));
    }

    #[test]
    fn new_drag_clamped() {
        let d = Drag::New {
            anchor: (190.0, 190.0),
        };
        assert_eq!(apply(&d, (400.0, 400.0), B), r(190.0, 190.0, 10.0, 10.0));
    }

    #[test]
    fn handle_at_corners_win() {
        let rc = r(50.0, 50.0, 100.0, 100.0);
        assert_eq!(handle_at(rc, (153.0, 47.0), 8.0), Some(Handle::NE));
        assert_eq!(handle_at(rc, (150.0, 100.0), 8.0), Some(Handle::E));
        assert_eq!(handle_at(rc, (100.0, 100.0), 8.0), None);
    }

    #[test]
    fn crop_scale_1() {
        let px = to_buffer(r(10.0, 20.0, 30.0, 40.0), 1.0, 1000, 1000);
        assert_eq!(
            px,
            Some(PxRect {
                x: 10,
                y: 20,
                w: 30,
                h: 40
            })
        );
    }

    #[test]
    fn crop_scale_2() {
        let px = to_buffer(r(10.0, 20.0, 30.0, 40.0), 2.0, 1000, 1000);
        assert_eq!(
            px,
            Some(PxRect {
                x: 20,
                y: 40,
                w: 60,
                h: 80
            })
        );
    }

    #[test]
    fn crop_scale_1_25() {
        let px = to_buffer(r(10.5, 10.5, 100.0, 100.0), 1.25, 2400, 1500);
        assert_eq!(
            px,
            Some(PxRect {
                x: 13,
                y: 13,
                w: 126,
                h: 126
            })
        );
    }

    #[test]
    fn crop_clamps_to_buffer() {
        let px = to_buffer(r(1900.0, 1180.0, 100.0, 100.0), 1.25, 2400, 1500);
        assert_eq!(
            px,
            Some(PxRect {
                x: 2375,
                y: 1475,
                w: 25,
                h: 25
            })
        );
        assert_eq!(
            to_buffer(r(3000.0, 0.0, 10.0, 10.0), 1.25, 2400, 1500),
            None
        );
    }

    #[test]
    fn ratio_fractional() {
        assert_eq!(ratio(2400, 1920.0), 1.25);
    }

    #[test]
    fn global_offset() {
        assert_eq!(
            to_global(r(10.4, 20.6, 100.0, 50.0), (1920, 0)),
            (1930, 21, 100, 50)
        );
    }
}
