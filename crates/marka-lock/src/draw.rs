use crate::look::Look;
use crate::ring::Tone;
use crate::text::Text;
use std::f32::consts::FRAC_PI_2;
use tiny_skia::{
    Color, FilterQuality, LineCap, Paint, PathBuilder, Pixmap, PixmapMut, PixmapPaint, Stroke,
    Transform,
};

const LOCK_ICON: &[u8] = include_bytes!("../../marka-ui/assets/icons/lock.svg");
const CAPS_ICON: &[u8] = include_bytes!("../../marka-ui/assets/icons/caps-lock.svg");

const RADIUS: f32 = 56.;
const RING: f32 = 4.;
const ICON: f32 = 40.;

pub struct Ui<'a> {
    pub clock: Option<(String, String)>,
    pub message: &'a str,
    pub tone: Tone,
    pub shake: f32,
    pub spin: Option<f32>,
    pub caps: bool,
}

fn paint(color: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(color);
    p.anti_alias = true;
    p
}

pub fn draw(
    pix: &mut PixmapMut,
    scale: f32,
    backdrop: Option<&Pixmap>,
    look: &Look,
    ui: &Ui,
    text: &mut Text,
) {
    match backdrop {
        Some(bd) => {
            pix.fill(look.background);
            let (sx, sy) = (
                pix.width() as f32 / bd.width() as f32,
                pix.height() as f32 / bd.height() as f32,
            );
            let stretch = PixmapPaint {
                quality: FilterQuality::Bilinear,
                ..Default::default()
            };
            pix.draw_pixmap(
                0,
                0,
                bd.as_ref(),
                &stretch,
                Transform::from_scale(sx, sy),
                None,
            );
        }
        None => pix.fill(look.background),
    }

    let (w, h) = (pix.width() as f32, pix.height() as f32);
    let (mid, cy) = (w / 2., h / 2.);
    let cx = mid + ui.shake * scale;

    if let Some((time, date)) = &ui.clock {
        text.draw_centered(
            pix,
            time,
            96. * scale,
            (mid, cy - 196. * scale),
            look.foreground,
        );
        text.draw_centered(pix, date, 22. * scale, (mid, cy - 118. * scale), look.muted);
    }

    let radius = RADIUS * scale;
    if let Some(circle) = PathBuilder::from_circle(cx, cy, radius) {
        pix.fill_path(
            &circle,
            &paint(look.surface),
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    // The ring sits inside the circle's edge, like an inset border.
    let ring_r = radius - RING * scale / 2.;
    let stroke = Stroke {
        width: RING * scale,
        line_cap: LineCap::Round,
        ..Default::default()
    };
    let tone = match ui.tone {
        Tone::Border => look.border,
        Tone::Primary => look.primary,
        Tone::Destructive => look.destructive,
    };
    if let Some(ring) = PathBuilder::from_circle(cx, cy, ring_r) {
        pix.stroke_path(&ring, &paint(tone), &stroke, Transform::identity(), None);
    }
    if let Some(angle) = ui.spin {
        let mut pb = PathBuilder::new();
        const STEPS: u32 = 24;
        for i in 0..=STEPS {
            let a = angle + FRAC_PI_2 * i as f32 / STEPS as f32;
            let (x, y) = (cx + ring_r * a.cos(), cy + ring_r * a.sin());
            if i == 0 {
                pb.move_to(x, y)
            } else {
                pb.line_to(x, y)
            }
        }
        if let Some(arc) = pb.finish() {
            pix.stroke_path(
                &arc,
                &paint(look.primary),
                &stroke,
                Transform::identity(),
                None,
            );
        }
    }

    icon(
        pix,
        if ui.caps { CAPS_ICON } else { LOCK_ICON },
        look.foreground,
        (cx, cy),
        scale,
    );

    if !ui.message.is_empty() {
        text.draw_centered(
            pix,
            ui.message,
            18. * scale,
            (cx, cy + 88. * scale),
            look.muted,
        );
    }
}

fn icon(pix: &mut PixmapMut, svg: &[u8], color: Color, center: (f32, f32), scale: f32) {
    let c = color.to_color_u8();
    let hex = format!("#{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue());
    let Ok(src) = std::str::from_utf8(svg) else {
        return;
    };
    let src = src.replace("currentColor", &hex);
    let Ok(tree) = resvg::usvg::Tree::from_str(&src, &resvg::usvg::Options::default()) else {
        return;
    };
    let k = ICON * scale / tree.size().width();
    let half = ICON * scale / 2.;
    let ts = Transform::from_scale(k, k).post_translate(center.0 - half, center.1 - half);
    resvg::render(&tree, ts, pix);
}

#[cfg(test)]
mod tests {
    use super::*;
    use marka_settings::{Mode, theme};

    fn look() -> Look {
        Look::from_theme(theme::builtin(), Mode::Dark)
    }

    fn ui(tone: Tone) -> Ui<'static> {
        Ui {
            clock: None,
            message: "",
            tone,
            shake: 0.,
            spin: None,
            caps: false,
        }
    }

    fn rgb(pm: &Pixmap, x: u32, y: u32) -> [u8; 3] {
        let c = pm.pixel(x, y).unwrap().demultiply();
        [c.red(), c.green(), c.blue()]
    }

    fn expect(c: Color) -> [u8; 3] {
        let c = c.to_color_u8();
        [c.red(), c.green(), c.blue()]
    }

    fn near(a: [u8; 3], b: [u8; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 3)
    }

    fn render(tone: Tone, ui: &Ui) -> Pixmap {
        let mut pm = Pixmap::new(400, 400).unwrap();
        draw(
            &mut pm.as_mut(),
            1.,
            None,
            &look(),
            ui,
            &mut Text::new(None),
        );
        let _ = tone;
        pm
    }

    #[test]
    fn draw_without_backdrop_fills_background() {
        let pm = render(Tone::Border, &ui(Tone::Border));
        assert!(near(rgb(&pm, 0, 0), expect(look().background)));
        assert!(near(rgb(&pm, 399, 399), expect(look().background)));
    }

    #[test]
    fn circle_centre_is_surface_and_ring_follows_tone() {
        let l = look();
        for (tone, want) in [
            (Tone::Border, l.border),
            (Tone::Primary, l.primary),
            (Tone::Destructive, l.destructive),
        ] {
            let pm = render(tone, &ui(tone));
            assert!(
                near(rgb(&pm, 200, 146), expect(want)),
                "{tone:?}: {:?}",
                rgb(&pm, 200, 146)
            );
            assert!(
                near(rgb(&pm, 230, 200), expect(l.surface)),
                "{tone:?} surface"
            );
        }
    }

    #[test]
    fn icon_is_drawn_in_foreground() {
        let l = look();
        let pm = render(Tone::Border, &ui(Tone::Border));
        let inked = (180..220)
            .flat_map(|y| (180..220).map(move |x| (x, y)))
            .filter(|&(x, y)| near(rgb(&pm, x, y), expect(l.foreground)))
            .count();
        assert!(inked > 30, "{inked}");
    }

    #[test]
    fn shake_moves_the_circle_not_the_background() {
        let mut u = ui(Tone::Border);
        u.shake = 20.;
        let pm = render(Tone::Border, &u);
        let l = look();
        assert!(
            near(rgb(&pm, 220, 146), expect(l.border)),
            "ring top follows the shift"
        );
        assert!(near(rgb(&pm, 250, 200), expect(l.surface)));
        assert!(
            near(rgb(&pm, 146, 200), expect(l.background)),
            "old ring position is empty"
        );
    }

    #[test]
    fn backdrop_is_stretched_under_the_ui() {
        let mut bd = Pixmap::new(2, 2).unwrap();
        bd.fill(Color::from_rgba8(255, 0, 0, 255));
        let mut pm = Pixmap::new(400, 400).unwrap();
        draw(
            &mut pm.as_mut(),
            1.,
            Some(&bd),
            &look(),
            &ui(Tone::Border),
            &mut Text::new(None),
        );
        assert!(near(rgb(&pm, 5, 5), [255, 0, 0]));
        assert!(near(rgb(&pm, 395, 395), [255, 0, 0]));
    }

    #[test]
    fn clock_and_message_draw_ink() {
        let u = Ui {
            clock: Some(("12:34".into(), "Sunday".into())),
            message: "Wrong password",
            ..ui(Tone::Border)
        };
        let with = render(Tone::Border, &u);
        let without = render(Tone::Border, &ui(Tone::Border));
        let diff = |y0: u32, y1: u32| {
            (y0..y1)
                .flat_map(|y| (0..400).map(move |x| (x, y)))
                .filter(|&(x, y)| with.pixel(x, y) != without.pixel(x, y))
                .count()
        };
        assert!(diff(0, 100) > 100, "clock");
        assert!(diff(270, 310) > 50, "message");
    }
}
