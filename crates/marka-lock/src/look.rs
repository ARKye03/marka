use marka_settings::Mode;
use marka_settings::theme::{Rgba, ThemeDef};
use tiny_skia::Color;

#[derive(Clone, Debug)]
pub struct Look {
    pub background: Color,
    pub surface: Color,
    pub foreground: Color,
    pub muted: Color,
    pub primary: Color,
    pub border: Color,
    pub destructive: Color,
    pub font: Option<String>,
}

fn color([r, g, b, a]: Rgba) -> Color {
    Color::from_rgba(
        r.clamp(0., 1.),
        g.clamp(0., 1.),
        b.clamp(0., 1.),
        a.clamp(0., 1.),
    )
    .unwrap_or(Color::BLACK)
}

impl Look {
    pub fn from_theme(def: &ThemeDef, mode: Mode) -> Self {
        let p = def.palette(def.only.unwrap_or(mode));
        Self {
            background: color(p.background),
            surface: color(p.surface),
            foreground: color(p.foreground),
            muted: color(p.muted_foreground),
            primary: color(p.primary),
            border: color(p.border),
            destructive: color(p.destructive),
            font: def.font.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use marka_settings::theme;

    #[test]
    fn follows_mode() {
        let def = theme::builtin();
        let light = Look::from_theme(def, Mode::Light);
        let dark = Look::from_theme(def, Mode::Dark);
        assert_eq!(light.background, color(def.light.background));
        assert_eq!(dark.background, color(def.dark.background));
        assert_ne!(light.background, dark.background);
    }

    #[test]
    fn single_mode_theme_ignores_requested_mode() {
        let mut def = theme::builtin().clone();
        def.only = Some(Mode::Light);
        assert_eq!(
            Look::from_theme(&def, Mode::Dark).background,
            color(def.light.background)
        );
    }
}
