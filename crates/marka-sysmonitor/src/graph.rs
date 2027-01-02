use gpui::{Bounds, Hsla, IntoElement, PathBuilder, Pixels, Window, canvas, point, prelude::*, px};
use marka_sysmonitor::POINTS;

const STROKE: f32 = 1.5;
const FILL_OPACITY: f32 = 0.15;

/// One point per second, with the newest at the right edge.
pub fn points(values: &[f32], max: f32, size: (f32, f32)) -> Vec<(f32, f32)> {
    let (width, height) = size;
    let step = width / (POINTS - 1) as f32;
    let y = |value: f32| {
        let part = if max > 0. {
            (value / max).clamp(0., 1.)
        } else {
            0.
        };
        height * (1. - part)
    };
    let ages = (0..values.len()).rev();
    let points = ages.zip(values);
    points
        .map(|(age, value)| (width - age as f32 * step, y(*value)))
        .collect()
}

/// Later lines are drawn over earlier ones.
pub fn graph(lines: Vec<(Vec<f32>, Hsla)>, max: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for (values, color) in &lines {
                paint(window, bounds, values, max, *color);
            }
        },
    )
    .size_full()
}

fn paint(window: &mut Window, bounds: Bounds<Pixels>, values: &[f32], max: f32, color: Hsla) {
    let size = (bounds.size.width.into(), bounds.size.height.into());
    let points = points(values, max, size);
    let [first, .., last] = points[..] else {
        return;
    };
    let at = |(x, y): (f32, f32)| bounds.origin + point(px(x), px(y));

    let mut area = PathBuilder::fill();
    area.move_to(at((first.0, size.1)));
    let mut line = PathBuilder::stroke(px(STROKE));
    line.move_to(at(first));
    for p in &points {
        area.line_to(at(*p));
    }
    for p in &points[1..] {
        line.line_to(at(*p));
    }
    area.line_to(at((last.0, size.1)));
    area.close();

    for (path, color) in [(area, color.opacity(FILL_OPACITY)), (line, color)] {
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (f32, f32) = (120., 50.);

    #[test]
    fn newest_value_is_at_the_right_edge() {
        assert_eq!(points(&[0., 1.], 1., SIZE), [(118., 50.), (120., 0.)]);
    }

    #[test]
    fn a_full_history_reaches_the_left_edge() {
        let points = points(&[0.5; 61], 1., SIZE);
        assert_eq!(points.len(), 61);
        assert_eq!(points[0], (0., 25.));
    }

    #[test]
    fn a_short_history_leaves_the_left_empty() {
        assert_eq!(points(&[1.; 31], 1., SIZE)[0].0, 60.);
        assert!(points(&[], 1., SIZE).is_empty());
    }

    #[test]
    fn values_out_of_range_stay_inside() {
        assert_eq!(points(&[-1., 5.], 2., SIZE), [(118., 50.), (120., 0.)]);
    }

    #[test]
    fn no_maximum_draws_a_flat_line() {
        assert_eq!(points(&[0., 3.], 0., SIZE), [(118., 50.), (120., 50.)]);
    }
}
