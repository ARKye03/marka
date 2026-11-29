use cosmic_text::{Attrs, Buffer, Color as Rgb, Family, FontSystem, Metrics, Shaping, SwashCache};
use tiny_skia::{Color, PixmapMut};

pub struct Text {
    fonts: FontSystem,
    cache: SwashCache,
    family: Option<String>,
}

impl Text {
    pub fn new(font: Option<&str>) -> Self {
        let fonts = FontSystem::new();
        let family = font
            .filter(|name| {
                fonts
                    .db()
                    .faces()
                    .any(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)))
            })
            .map(str::to_owned);
        Self {
            fonts,
            cache: SwashCache::new(),
            family,
        }
    }

    pub fn draw_centered(
        &mut self,
        pix: &mut PixmapMut,
        s: &str,
        size_px: f32,
        center: (f32, f32),
        color: Color,
    ) {
        let line_height = (size_px * 1.2).ceil();
        let mut buf = Buffer::new(&mut self.fonts, Metrics::new(size_px, line_height));
        buf.set_size(None, None);
        let family = self
            .family
            .as_deref()
            .map_or(Family::SansSerif, Family::Name);
        buf.set_text(s, &Attrs::new().family(family), Shaping::Advanced, None);
        buf.shape_until_scroll(&mut self.fonts, false);
        let width = buf.layout_runs().map(|r| r.line_w).fold(0., f32::max);
        let (ox, oy) = (
            (center.0 - width / 2.).round() as i32,
            (center.1 - line_height / 2.).round() as i32,
        );

        let c8 = color.to_color_u8();
        let (r, g, b, a) = (c8.red(), c8.green(), c8.blue(), c8.alpha());
        let (pw, ph) = (pix.width() as i32, pix.height() as i32);
        let data = pix.data_mut();
        buf.draw(
            &mut self.fonts,
            &mut self.cache,
            Rgb::rgba(r, g, b, a),
            |x, y, w, h, c| {
                let sa = c.a() as u32;
                if sa == 0 {
                    return;
                }
                for py in (oy + y).max(0)..(oy + y + h as i32).min(ph) {
                    for px in (ox + x).max(0)..(ox + x + w as i32).min(pw) {
                        let p = (py * pw + px) as usize * 4;
                        let src = [c.r(), c.g(), c.b()];
                        for (i, s) in src.into_iter().enumerate() {
                            let premul = (s as u32 * sa + 127) / 255;
                            let dst = data[p + i] as u32;
                            data[p + i] = (premul + (dst * (255 - sa) + 127) / 255).min(255) as u8;
                        }
                        let dst = data[p + 3] as u32;
                        data[p + 3] = (sa + (dst * (255 - sa) + 127) / 255).min(255) as u8;
                    }
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::Pixmap;

    #[test]
    fn missing_font_still_draws_text() {
        let mut text = Text::new(Some("No Such Font 123"));
        assert!(text.family.is_none());
        let mut pm = Pixmap::new(400, 200).unwrap();
        text.draw_centered(&mut pm.as_mut(), "88:88", 96., (200., 100.), Color::WHITE);
        let lit = pm.pixels().iter().filter(|p| p.alpha() > 0).count();
        assert!(lit > 100, "{lit} pixels drawn");
    }

    #[test]
    fn text_is_centred_on_the_point() {
        let mut text = Text::new(None);
        let mut pm = Pixmap::new(400, 200).unwrap();
        text.draw_centered(&mut pm.as_mut(), "88:88", 96., (200., 100.), Color::WHITE);
        let xs: Vec<u32> = (0..400)
            .filter(|&x| (0..200).any(|y| pm.pixel(x, y).unwrap().alpha() > 0))
            .collect();
        let mid = (xs[0] + xs[xs.len() - 1]) / 2;
        assert!(
            mid.abs_diff(200) <= 12,
            "ink spans {}..{}",
            xs[0],
            xs[xs.len() - 1]
        );
    }
}
