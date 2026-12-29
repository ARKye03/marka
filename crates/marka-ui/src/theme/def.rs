use gpui::{Hsla, Rgba, SharedString};
use marka_settings::Mode;
use marka_settings::theme;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub background: Hsla,
    pub surface: Hsla,
    pub foreground: Hsla,
    pub muted_foreground: Hsla,
    pub primary: Hsla,
    pub primary_foreground: Hsla,
    pub border: Hsla,
    pub destructive: Hsla,
    /// Workspace with windows: dimmer than `primary`, brighter than `vacant`.
    pub occupied: Hsla,
    /// Empty workspace: foreground faded to a low, but visible, contrast.
    pub vacant: Hsla,
}

impl Palette {
    /// How strongly `primary` may be painted over `surface` behind text in `foreground`.
    pub fn wave_opacity(&self) -> f32 {
        let surface = over(self.surface, self.background, 1.);
        let readable = |percent: &u8| {
            let wave = over(self.primary, surface, f32::from(*percent) / 100.);
            contrast(over(self.foreground, wave, 1.), wave) >= MIN_TEXT_CONTRAST
        };
        // Fainter edges of the wave must be readable too, so this stops at the first failure.
        let steps = (0..=MAX_WAVE_PERCENT).take_while(readable);
        f32::from(steps.last().unwrap_or(0)) / 100.
    }

    /// Unfilled part of a slider: visible on `background` and on `surface`.
    pub fn track(&self) -> Hsla {
        let grounds = [self.background, self.surface].map(|c| over(c, self.background, 1.));
        (1..=20)
            .map(|i| over(self.foreground, grounds[0], i as f32 / 20.))
            .find(|c| grounds.iter().all(|bg| contrast(*c, *bg) >= TRACK_CONTRAST))
            .unwrap_or(self.muted_foreground)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub radius: f32,
    pub padding: f32,
    pub gap: f32,
    pub border_width: f32,
}

impl Shape {
    pub fn inner_radius(&self) -> f32 {
        (self.radius - self.padding).max(0.)
    }

    /// Outer height of an icon pill; text pills in a row use it too so heights match.
    pub fn control_height(&self) -> f32 {
        super::ICON + 2. * (self.padding + self.border_width)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ThemeDef {
    pub id: SharedString,
    pub name: SharedString,
    pub font: Option<SharedString>,
    pub shape: Shape,
    pub light: Palette,
    pub dark: Palette,
    /// Set when the theme defines only this mode.
    pub only: Option<Mode>,
}

impl ThemeDef {
    pub fn palette(&self, mode: Mode) -> Palette {
        match mode {
            Mode::Light => self.light,
            Mode::Dark => self.dark,
        }
    }
}

/// Contrast tiers for workspace icons against the background.
const VACANT_CONTRAST: f32 = 1.7;
const MIN_OCCUPIED_CONTRAST: f32 = 2.;

const TRACK_CONTRAST: f32 = 1.5;
const MIN_TEXT_CONTRAST: f32 = 4.5;
const MAX_WAVE_PERCENT: u8 = 34;

fn rgb(c: Hsla) -> [f32; 3] {
    let c = Rgba::from(c);
    [c.r, c.g, c.b]
}

fn luminance(c: Hsla) -> f32 {
    let lin = |v: f32| {
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let [r, g, b] = rgb(c).map(lin);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// WCAG contrast ratio of two opaque colors.
pub fn contrast(a: Hsla, b: Hsla) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// `c` at `alpha` composited onto `bg`, as an opaque color.
fn over(c: Hsla, bg: Hsla, alpha: f32) -> Hsla {
    let a = c.a * alpha;
    let (c, bg) = (rgb(c), rgb(bg));
    let mix = |i: usize| c[i] * a + bg[i] * (1. - a);
    Rgba {
        r: mix(0),
        g: mix(1),
        b: mix(2),
        a: 1.,
    }
    .into()
}

/// The faintest `c` over `bg` that still reaches `target` contrast.
fn fade_to(c: Hsla, bg: Hsla, target: f32) -> Hsla {
    (1..=20)
        .map(|i| over(c, bg, i as f32 / 20.))
        .find(|m| contrast(*m, bg) >= target)
        .unwrap_or_else(|| over(c, bg, 1.))
}

/// Halfway (geometrically) between vacant and the accent, so the three
/// workspace states always read in order.
fn occupied_from(primary: Hsla, bg: Hsla) -> Hsla {
    let target = (VACANT_CONTRAST * contrast(over(primary, bg, 1.), bg))
        .sqrt()
        .max(MIN_OCCUPIED_CONTRAST);
    fade_to(primary, bg, target)
}

pub fn builtin() -> &'static ThemeDef {
    &builtins()[0]
}

pub fn builtins() -> &'static [ThemeDef] {
    static ALL: OnceLock<Vec<ThemeDef>> = OnceLock::new();
    ALL.get_or_init(|| theme::builtins().iter().map(from_core).collect())
}

pub fn parse(id: &str, src: &str) -> Result<ThemeDef, toml::de::Error> {
    theme::parse(id, src).map(|t| from_core(&t))
}

fn color(c: theme::Rgba) -> Hsla {
    let [r, g, b, a] = c;
    Rgba { r, g, b, a }.into()
}

pub(super) fn from_core(def: &theme::ThemeDef) -> ThemeDef {
    let palette = |p: &theme::Palette| {
        let (background, primary, foreground) =
            (color(p.background), color(p.primary), color(p.foreground));
        Palette {
            background,
            surface: color(p.surface),
            foreground,
            muted_foreground: color(p.muted_foreground),
            primary,
            primary_foreground: color(p.primary_foreground),
            border: color(p.border),
            destructive: color(p.destructive),
            occupied: p
                .occupied
                .map(color)
                .unwrap_or_else(|| occupied_from(primary, background)),
            vacant: fade_to(foreground, background, VACANT_CONTRAST),
        }
    };
    ThemeDef {
        id: def.id.clone().into(),
        name: def.name.clone().into(),
        font: def.font.clone().map(Into::into),
        shape: Shape {
            radius: def.shape.radius,
            padding: def.shape.padding,
            gap: def.shape.gap,
            border_width: def.shape.border_width,
        },
        light: palette(&def.light),
        dark: palette(&def.dark),
        only: def.only,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{red, rgb};

    fn hsla(hex: u32) -> Hsla {
        rgb(hex).into()
    }

    #[test]
    fn builtins_complete() {
        let all = builtins();
        assert_eq!(all.len(), 43);
        let ids: Vec<&str> = all.iter().map(|t| t.id.as_ref()).collect();
        assert_eq!(ids[..3], ["mocha", "catppuccin", "modern-minimal"]);
        let mut rest = ids[3..].to_vec();
        rest.sort_unstable();
        assert_eq!(ids[3..], rest);
        let cat = &all[1];
        let mm = &all[2];
        assert_eq!(cat.dark.surface, hsla(0x1e1e2e));
        assert_eq!(mm.light.surface, hsla(0xf3f4f6));
        assert_eq!(cat.shape.radius, 6.);
        assert_eq!(mm.shape.radius, 6.);
    }

    #[test]
    fn builtin_values() {
        let t = builtin();
        assert_eq!(t.id, "mocha");
        assert_eq!(t.name, "Mocha");
        assert_eq!(t.font, None);
        assert_eq!(
            t.shape,
            Shape {
                radius: 8.,
                padding: 5.,
                gap: 10.,
                border_width: 1.
            }
        );
        assert_eq!(t.dark.background, hsla(0x2d2521));
        assert_eq!(t.light.surface, hsla(0xebd6cb));
        assert_eq!(
            t.dark.occupied,
            occupied_from(t.dark.primary, t.dark.background)
        );
        assert_eq!(t.palette(Mode::Light), t.light);
        assert_eq!(t.palette(Mode::Dark), t.dark);
    }

    /// Accessibility floor every built-in palette must meet.
    #[test]
    fn builtins_are_legible() {
        for t in builtins() {
            assert_eq!(t.only, None, "{}", t.id);
            for (mode, p) in [("light", t.light), ("dark", t.dark)] {
                let at = format!("{}/{mode}", t.id);
                let (bg, sf) = (p.background, p.surface);
                assert!(contrast(sf, bg) < 1.7, "{at}: surface far from background");
                for (name, c) in [("foreground", p.foreground), ("muted", p.muted_foreground)] {
                    assert!(contrast(c, bg) >= 4.5, "{at}: {name} on background");
                    assert!(contrast(c, sf) >= 4.5, "{at}: {name} on surface");
                }
                assert!(contrast(p.primary, bg) >= 3., "{at}: primary on background");
                assert!(
                    contrast(p.primary_foreground, p.primary) >= 3.,
                    "{at}: primary-foreground on primary"
                );
                let (pri, occ, vac) = (
                    contrast(p.primary, bg),
                    contrast(p.occupied, bg),
                    contrast(p.vacant, bg),
                );
                assert!(vac >= 1.5, "{at}: vacant invisible");
                assert!(occ >= vac * 1.15, "{at}: occupied not above vacant");
                assert!(pri >= occ, "{at}: occupied above primary");
            }
        }
    }

    #[test]
    fn slider_track_is_visible() {
        for t in builtins() {
            for (mode, p) in [("light", t.light), ("dark", t.dark)] {
                let track = p.track();
                for bg in [p.background, p.surface] {
                    let ratio = contrast(track, bg);
                    assert!(ratio >= 1.5, "{}/{mode}: {ratio}", t.id);
                }
                let filled = contrast(p.primary, track);
                assert!(filled >= 1.3, "{}/{mode}: fill {filled}", t.id);
            }
        }
    }

    #[test]
    fn wave_keeps_text_readable() {
        for t in builtins() {
            for (mode, p) in [("light", t.light), ("dark", t.dark)] {
                let max = (p.wave_opacity() * 100.).round() as i32;
                assert!((0..=34).contains(&max), "{}/{mode}: {max}%", t.id);
                for percent in 0..=max {
                    let wave = over(p.primary, p.surface, percent as f32 / 100.);
                    let ratio = contrast(p.foreground, wave);
                    assert!(ratio >= 4.5, "{}/{mode}: {ratio} at {percent}%", t.id);
                }
            }
        }
    }

    #[test]
    fn wave_opacity_values() {
        let dark = |id: &str| builtins().iter().find(|t| t.id == id).unwrap().dark;
        assert_eq!(dark("modern-minimal").wave_opacity(), 0.34);
        let lowered = dark("retro-arcade").wave_opacity();
        assert!((0.17..=0.19).contains(&lowered), "{lowered}");
    }

    #[test]
    fn unreadable_palette_has_no_wave() {
        let src = "[dark]\nsurface = \"#777777\"\nforeground = \"#888888\"";
        assert_eq!(parse("x", src).unwrap().dark.wave_opacity(), 0.);
    }

    #[test]
    fn wave_opacity_counts_see_through_colors() {
        let p = |foreground: &str, surface: &str| {
            let src = format!(
                "[dark]\nbackground = \"#000000\"\nprimary = \"#000000\"\n\
                 surface = \"{surface}\"\nforeground = \"{foreground}\""
            );
            parse("x", &src).unwrap().dark.wave_opacity()
        };
        assert_eq!(p("#ffffff", "#000000"), 0.34);
        assert_eq!(p("#ffffff40", "#000000"), 0.);
        assert_eq!(p("#ffffff", "#ffffff"), 0.);
        assert_eq!(p("#ffffff", "#ffffff10"), 0.34);
    }

    #[test]
    fn alpha_hex_parses() {
        let t = parse("x", "[dark]\nborder = \"#ffffff1a\"").unwrap();
        assert!((t.dark.border.a - 0.1).abs() < 0.01);
    }

    #[test]
    fn occupied_explicit_and_default() {
        let t = parse("x", "[dark]\nprimary = \"#ff0000\"\noccupied = \"#00ff00\"").unwrap();
        assert_eq!(
            t.dark.occupied,
            Hsla::from(Rgba::try_from("#00ff00").unwrap())
        );
        let t = parse("x", "[dark]\nprimary = \"#ff0000\"").unwrap();
        assert_eq!(t.dark.occupied, occupied_from(red(), t.dark.background));
    }

    #[test]
    fn shape_clamped() {
        let t = parse(
            "x",
            "[shape]\nradius = 100\npadding = 30\ngap = -5\nborder-width = 9",
        )
        .unwrap();
        assert_eq!(
            t.shape,
            Shape {
                radius: 24.,
                padding: 16.,
                gap: 0.,
                border_width: 4.
            }
        );
        assert_eq!(t.shape.inner_radius(), 8.);
    }

    #[test]
    fn invalid_occupied_derives_from_primary() {
        let t = parse("x", "[dark]\nprimary = \"#ff0000\"\noccupied = \"nope\"").unwrap();
        assert_eq!(t.dark.occupied, occupied_from(red(), t.dark.background));
    }

    #[test]
    fn inner_radius_never_negative() {
        let s = Shape {
            radius: 2.,
            padding: 5.,
            gap: 10.,
            border_width: 1.,
        };
        assert_eq!(s.inner_radius(), 0.);
    }
}
