use gpui::{
    AnimationExt, AnyElement, App, ElementId, Pixels, SpringAnimation, SpringConfig, Window, div,
    prelude::*,
};

/// Critically damped, and settled within 200 ms even over a full 0 to 9 roll.
const ROLL_SPRING: SpringConfig = SpringConfig::new(2500., 100., 1.);
/// In digits, a fraction of a pixel: stops asking for frames once nothing visibly moves.
const EPSILON: f32 = 0.01;
/// The second 0 lets a 9 roll on to 0 without going back through the column.
const DIGITS: [&str; 11] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];
/// Beyond this many digits rolled one way, `f32` positions would get too coarse.
const MAX_ROLLED: i32 = 10_000;

/// Where a column rolls to, counting every digit it passed: 0 after 9 is 10.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Reel {
    target: i32,
    /// Changes when the count starts again, which gives the column a new spring at rest.
    round: usize,
}

impl Reel {
    fn new(value: u8) -> Self {
        Self {
            target: value.into(),
            round: 0,
        }
    }

    /// Takes the shorter way round to `value`.
    fn roll_to(&mut self, value: u8) {
        let ahead = (i32::from(value) - self.target).rem_euclid(10);
        self.target += if ahead > 5 { ahead - 10 } else { ahead };
        if self.target.abs() > MAX_ROLLED {
            *self = Self {
                target: value.into(),
                round: self.round + 1,
            };
        }
    }
}

#[derive(Debug, PartialEq)]
enum Cell {
    /// `place` counts digits from the right, so gaining one doesn't move the others.
    Digit {
        place: usize,
        value: u8,
    },
    Text(String),
}

fn cells(text: &str) -> Vec<Cell> {
    let mut digits = text.bytes().filter(u8::is_ascii_digit).count();
    let mut cells = Vec::new();
    for c in text.chars() {
        if c.is_ascii_digit() {
            digits -= 1;
            cells.push(Cell::Digit {
                place: digits,
                value: c as u8 - b'0',
            });
        } else if let Some(Cell::Text(run)) = cells.last_mut() {
            run.push(c);
        } else {
            cells.push(Cell::Text(c.into()));
        }
    }
    cells
}

/// One line of text whose digits roll when they change. Use a different `id` for each quantity
/// shown in the same spot, or one rolls into the other.
pub fn rolling(id: impl Into<ElementId>, text: &str, line_height: Pixels) -> Rolling {
    Rolling {
        id: id.into(),
        cells: cells(text),
        line_height,
    }
}

#[derive(IntoElement)]
pub struct Rolling {
    id: ElementId,
    cells: Vec<Cell>,
    line_height: Pixels,
}

impl RenderOnce for Rolling {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // GPUI rounds each row to device pixels, so an unsnapped offset drifts from the rows.
        let line_height = window.pixel_snap(self.line_height);
        let cells: Vec<_> = self
            .cells
            .into_iter()
            .map(|cell| match cell {
                Cell::Digit { place, value } => {
                    let id = (self.id.clone(), format!("reel-{place}"));
                    let reel = window.use_keyed_state(id, cx, |_, _| Reel::new(value));
                    let reel = reel.update(cx, |reel, _| {
                        reel.roll_to(value);
                        *reel
                    });
                    digit_column(place, reel, line_height)
                }
                Cell::Text(text) => div().flex_none().child(text).into_any_element(),
            })
            .collect();
        div()
            .id(self.id)
            .flex()
            .flex_none()
            .h(line_height)
            .line_height(line_height)
            .whitespace_nowrap()
            .children(cells)
    }
}

fn digit_column(place: usize, reel: Reel, line_height: Pixels) -> AnyElement {
    let column = div()
        .debug_selector(|| format!("digit-{place}"))
        .relative()
        .children(DIGITS.map(|d| div().h(line_height).child(d)))
        .with_spring(
            ElementId::from(format!("digit-{place}-{}", reel.round)),
            SpringAnimation::new(ROLL_SPRING)
                .to(reel.target as f32)
                .with_epsilon(EPSILON),
            move |column, position| column.top(-line_height * position.rem_euclid(10.)),
        );
    div()
        .debug_selector(|| format!("digit-window-{place}"))
        .flex_none()
        .h(line_height)
        .overflow_hidden()
        .child(column)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{Context, Entity, Render, SpringState, TestAppContext, VisualTestContext, px};

    use super::*;

    const LINE: Pixels = px(20.);

    fn digit(place: usize, value: u8) -> Cell {
        Cell::Digit { place, value }
    }

    fn text(s: &str) -> Cell {
        Cell::Text(s.into())
    }

    #[test]
    fn splits_digits_from_text() {
        assert_eq!(cells("62%"), [digit(1, 6), digit(0, 2), text("%")]);
        assert_eq!(cells(""), []);
    }

    #[test]
    fn ones_digit_keeps_its_place_when_a_digit_is_gained() {
        assert_eq!(cells("9%"), [digit(0, 9), text("%")]);
        assert_eq!(cells("10%"), [digit(1, 1), digit(0, 0), text("%")]);
    }

    #[test]
    fn keeps_clock_text_whole() {
        assert_eq!(
            cells("12:34 Nov 23"),
            [
                digit(5, 1),
                digit(4, 2),
                text(":"),
                digit(3, 3),
                digit(2, 4),
                text(" Nov "),
                digit(1, 2),
                digit(0, 3),
            ]
        );
    }

    #[test]
    fn reel_takes_the_shorter_way() {
        let mut reel = Reel::new(9);
        let mut to = |value| {
            reel.roll_to(value);
            reel.target
        };
        assert_eq!(to(0), 10);
        assert_eq!(to(0), 10);
        assert_eq!(to(9), 9);
        assert_eq!(to(4), 14);
        assert_eq!(to(2), 12);
    }

    #[test]
    fn reel_starts_again_before_positions_get_coarse() {
        let mut reel = Reel::new(0);
        for i in 1..=MAX_ROLLED + 1 {
            reel.roll_to((i % 10) as u8);
        }
        assert_eq!(
            reel,
            Reel {
                target: 1,
                round: 1
            }
        );
    }

    fn at_rest(position: f32) -> SpringState {
        SpringState {
            position,
            velocity: 0.,
        }
    }

    #[test]
    fn spring_never_passes_its_target() {
        let mut state = at_rest(0.);
        for _ in 0..60 {
            state = ROLL_SPRING.step(state, 9., 1. / 60.);
            assert!(state.position <= 9.001, "{state:?}");
        }
        assert!((state.position - 9.).abs() < 0.01, "{state:?}");
    }

    #[test]
    fn spring_retargets_without_a_jump() {
        let rolling = ROLL_SPRING.step(at_rest(2.), 7., 0.03);
        assert!(
            rolling.position > 2. && rolling.position < 7.,
            "{rolling:?}"
        );
        let retargeted = ROLL_SPRING.step(rolling, 3., 0.);
        assert_eq!(retargeted, rolling);
        let settled = ROLL_SPRING.step(retargeted, 3., 0.5);
        assert!((settled.position - 3.).abs() < 0.01, "{settled:?}");
    }

    struct Number(String, Pixels);

    impl Render for Number {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().child(rolling("number", &self.0, self.1))
        }
    }

    fn open(text: &str, cx: &mut TestAppContext) -> (Entity<Number>, VisualTestContext) {
        let (view, cx) = cx.add_window_view(|_, _| Number(text.into(), LINE));
        cx.run_until_parked_with_frame();
        (view, cx)
    }

    fn set(view: &Entity<Number>, text: &str, cx: &mut VisualTestContext) {
        view.update(cx, |number, cx| {
            number.0 = text.into();
            cx.notify();
        });
        cx.run_until_parked_with_frame();
    }

    fn pass(ms: u64, cx: &mut VisualTestContext) {
        cx.advance_clock(Duration::from_millis(ms));
        cx.run_until_parked_with_frame();
    }

    /// Digit shown by a column, fractional while it rolls.
    fn shown(column: &'static str, cx: &mut VisualTestContext) -> f32 {
        let bounds = cx.debug_bounds(column).unwrap();
        -(bounds.origin.y.as_f32() / LINE.as_f32())
    }

    fn requested_frames(cx: &mut VisualTestContext) -> usize {
        cx.update(|window, cx| window.run_next_frame_callbacks(cx))
    }

    #[gpui::test]
    fn starts_at_its_value_and_requests_no_frames(cx: &mut TestAppContext) {
        let (_, mut cx) = open("62%", cx);
        assert_eq!(shown("digit-1", &mut cx), 6.);
        assert_eq!(shown("digit-0", &mut cx), 2.);
        assert_eq!(requested_frames(&mut cx), 0);
    }

    #[gpui::test]
    fn only_changed_digits_roll_and_then_stop(cx: &mut TestAppContext) {
        let (view, mut cx) = open("62%", cx);
        set(&view, "67%", &mut cx);
        pass(30, &mut cx);
        let ones = shown("digit-0", &mut cx);
        assert!(ones > 2. && ones < 7., "{ones}");
        assert_eq!(shown("digit-1", &mut cx), 6.);

        assert_eq!(requested_frames(&mut cx), 1);

        pass(300, &mut cx);
        assert_eq!(shown("digit-0", &mut cx), 7.);
        assert_eq!(requested_frames(&mut cx), 0);
    }

    #[gpui::test]
    fn nine_rolls_on_to_zero(cx: &mut TestAppContext) {
        let (view, mut cx) = open("9%", cx);
        set(&view, "0%", &mut cx);
        pass(30, &mut cx);
        let rolling = shown("digit-0", &mut cx);
        assert!(rolling > 9. && rolling < 10., "{rolling}");
        pass(300, &mut cx);
        assert_eq!(shown("digit-0", &mut cx), 0.);
        assert_eq!(requested_frames(&mut cx), 0);
    }

    #[gpui::test]
    fn gained_digit_shows_at_once(cx: &mut TestAppContext) {
        let (view, mut cx) = open("9%", cx);
        set(&view, "10%", &mut cx);
        assert_eq!(shown("digit-1", &mut cx), 1.);
        assert!(shown("digit-0", &mut cx) > 8.);
    }

    #[gpui::test]
    fn held_key_settles_within_200_ms(cx: &mut TestAppContext) {
        let (view, mut cx) = open("0%", cx);
        for level in (5..=95).step_by(5) {
            set(&view, &format!("{level}%"), &mut cx);
            pass(30, &mut cx);
        }
        set(&view, "100%", &mut cx);
        for _ in 0..12 {
            pass(16, &mut cx);
        }
        assert_eq!(shown("digit-2", &mut cx), 1.);
        assert_eq!(shown("digit-1", &mut cx), 0.);
        assert_eq!(shown("digit-0", &mut cx), 0.);
        assert_eq!(requested_frames(&mut cx), 0);
    }

    #[gpui::test]
    fn digits_rest_in_line_when_the_line_height_is_not_whole_device_pixels(
        cx: &mut TestAppContext,
    ) {
        let (_, mut cx) = cx.add_window_view(|_, _| Number("9".into(), px(20.3)));
        cx.run_until_parked_with_frame();
        let column = cx.debug_bounds("digit-0").unwrap();
        let window = cx.debug_bounds("digit-window-0").unwrap();
        // Only the second 0 comes after the 9, so the column ends one row below its window.
        assert_eq!(column.bottom(), window.bottom() + window.size.height);
    }
}
