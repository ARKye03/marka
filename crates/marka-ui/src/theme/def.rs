use gpui::{Hsla, Rgba, SharedString};
use marka_settings::Mode;
use serde::Deserialize;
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

#[derive(Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct ThemeFile {
    name: Option<String>,
    font: Option<String>,
    shape: Option<ShapeFile>,
    light: Option<PaletteFile>,
    dark: Option<PaletteFile>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct ShapeFile {
    radius: Option<f32>,
    padding: Option<f32>,
    gap: Option<f32>,
    border_width: Option<f32>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct PaletteFile {
    background: Option<String>,
    surface: Option<String>,
    foreground: Option<String>,
    muted_foreground: Option<String>,
    primary: Option<String>,
    primary_foreground: Option<String>,
    border: Option<String>,
    destructive: Option<String>,
    occupied: Option<String>,
}

macro_rules! sources {
    ($($id:literal),+ $(,)?) => {
        &[$(($id, include_str!(concat!("../../themes/", $id, ".toml")))),+]
    };
}

// `mocha` must stay first: it is the default and the fallback for user themes.
const SOURCES: &[(&str, &str)] = sources![
    "mocha",
    "catppuccin",
    "modern-minimal",
    "amber-minimal",
    "amethyst-haze",
    "bold-tech",
    "bubblegum",
    "caffeine",
    "candyland",
    "claude",
    "claymorphism",
    "clean-slate",
    "cosmic-night",
    "cyberpunk",
    "darkmatter",
    "doom-64",
    "elegant-luxury",
    "graphite",
    "kodama-grove",
    "midnight-bloom",
    "mocha-mousse",
    "mono",
    "nature",
    "neo-brutalism",
    "northern-lights",
    "notebook",
    "ocean-breeze",
    "pastel-dreams",
    "perpetuity",
    "quantum-rose",
    "retro-arcade",
    "sage-garden",
    "soft-pop",
    "solar-dusk",
    "starry-night",
    "sunset-horizon",
    "supabase",
    "t3-chat",
    "tangerine",
    "twitter",
    "vercel",
    "vintage-paper",
    "violet-bloom",
];

pub fn builtin() -> &'static ThemeDef {
    &builtins()[0]
}

pub fn builtins() -> &'static [ThemeDef] {
    static ALL: OnceLock<Vec<ThemeDef>> = OnceLock::new();
    ALL.get_or_init(|| {
        SOURCES
            .iter()
            .map(|(id, src)| {
                let file = toml::from_str(src).expect("built-in theme is valid toml");
                resolve(id, file, None)
            })
            .collect()
    })
}

pub fn parse(id: &str, src: &str) -> Result<ThemeDef, toml::de::Error> {
    let file = toml::from_str(src)?;
    Ok(resolve(id, file, Some(builtin())))
}

// `base` is None only for built-ins, which must define every token.
fn resolve(id: &str, file: ThemeFile, base: Option<&ThemeDef>) -> ThemeDef {
    let light = file
        .light
        .as_ref()
        .map(|f| palette(id, "light", f, base.map(|b| &b.light)));
    let dark = file
        .dark
        .as_ref()
        .map(|f| palette(id, "dark", f, base.map(|b| &b.dark)));
    let only = match (&light, &dark) {
        (Some(_), None) => Some(Mode::Light),
        (None, Some(_)) => Some(Mode::Dark),
        _ => None,
    };
    let (light, dark) = match (light, dark) {
        (Some(l), Some(d)) => (l, d),
        (Some(l), None) => (l, l),
        (None, Some(d)) => (d, d),
        (None, None) => {
            let empty = PaletteFile::default();
            (
                palette(id, "light", &empty, base.map(|b| &b.light)),
                palette(id, "dark", &empty, base.map(|b| &b.dark)),
            )
        }
    };

    ThemeDef {
        id: id.to_string().into(),
        name: non_blank(file.name)
            .unwrap_or_else(|| id.to_string())
            .into(),
        font: non_blank(file.font).map(Into::into),
        shape: shape(file.shape.unwrap_or_default(), base.map(|b| b.shape)),
        light,
        dark,
        only,
    }
}

fn non_blank(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.trim().is_empty())
}

fn shape(f: ShapeFile, base: Option<Shape>) -> Shape {
    let pick = |v: Option<f32>, b: Option<f32>| {
        v.filter(|v| !v.is_nan())
            .or(b)
            .expect("built-in theme defines every shape field")
    };
    Shape {
        radius: pick(f.radius, base.map(|b| b.radius)).clamp(0., 24.),
        padding: pick(f.padding, base.map(|b| b.padding)).clamp(0., 16.),
        gap: pick(f.gap, base.map(|b| b.gap)).clamp(0., 24.),
        border_width: pick(f.border_width, base.map(|b| b.border_width)).clamp(0., 4.),
    }
}

fn palette(id: &str, mode: &str, f: &PaletteFile, base: Option<&Palette>) -> Palette {
    let tok = |name: &str, v: &Option<String>, b: Option<Hsla>| -> Hsla {
        match v.as_deref().map(Rgba::try_from) {
            Some(Ok(c)) => return c.into(),
            Some(Err(_)) => log::warn!("theme {id}: invalid color for {mode}.{name}"),
            None => log::warn!("theme {id}: missing {mode}.{name}"),
        }
        b.expect("built-in theme defines every color token")
    };

    let primary = tok("primary", &f.primary, base.map(|b| b.primary));
    let background = tok("background", &f.background, base.map(|b| b.background));
    let foreground = tok("foreground", &f.foreground, base.map(|b| b.foreground));
    let occupied = match f.occupied.as_deref().map(Rgba::try_from) {
        Some(Ok(c)) => c.into(),
        Some(Err(_)) => {
            log::warn!("theme {id}: invalid color for {mode}.occupied");
            occupied_from(primary, background)
        }
        None => occupied_from(primary, background),
    };

    Palette {
        background,
        surface: tok("surface", &f.surface, base.map(|b| b.surface)),
        foreground,
        muted_foreground: tok(
            "muted-foreground",
            &f.muted_foreground,
            base.map(|b| b.muted_foreground),
        ),
        primary,
        primary_foreground: tok(
            "primary-foreground",
            &f.primary_foreground,
            base.map(|b| b.primary_foreground),
        ),
        border: tok("border", &f.border, base.map(|b| b.border)),
        destructive: tok("destructive", &f.destructive, base.map(|b| b.destructive)),
        occupied,
        vacant: fade_to(foreground, background, VACANT_CONTRAST),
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
    fn builtin_ids_unique_and_match_files() {
        let mut ids: Vec<&str> = SOURCES.iter().map(|(id, _)| *id).collect();
        ids.sort_unstable();
        assert!(ids.windows(2).all(|w| w[0] != w[1]), "duplicate id");
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/themes");
        let mut stems: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "toml"))
            .map(|p| p.file_stem().unwrap().to_str().unwrap().to_string())
            .collect();
        stems.sort_unstable();
        assert_eq!(stems, ids);
    }

    #[test]
    fn builtins_define_every_token() {
        for (id, src) in SOURCES {
            let f: ThemeFile = toml::from_str(src).unwrap();
            assert!(f.name.is_some(), "{id}: name");
            assert!(f.font.is_none(), "{id}: font");
            let s = f.shape.unwrap_or_else(|| panic!("{id}: shape"));
            assert!(
                s.radius.is_some()
                    && s.padding.is_some()
                    && s.gap.is_some()
                    && s.border_width.is_some(),
                "{id}: shape fields"
            );
            for (mode, p) in [("light", f.light), ("dark", f.dark)] {
                let p = p.unwrap_or_else(|| panic!("{id}: {mode}"));
                for (tok, v) in [
                    ("background", &p.background),
                    ("surface", &p.surface),
                    ("foreground", &p.foreground),
                    ("muted-foreground", &p.muted_foreground),
                    ("primary", &p.primary),
                    ("primary-foreground", &p.primary_foreground),
                    ("border", &p.border),
                    ("destructive", &p.destructive),
                ] {
                    let v = v.as_deref().unwrap_or_else(|| panic!("{id}: {mode}.{tok}"));
                    assert!(Rgba::try_from(v).is_ok(), "{id}: {mode}.{tok} invalid");
                }
            }
        }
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

    #[test]
    fn missing_token_uses_builtin_same_mode() {
        let t = parse("x", "[dark]\nprimary = \"#ff0000\"").unwrap();
        assert_eq!(
            t.dark.primary,
            Hsla::from(Rgba::try_from("#ff0000").unwrap())
        );
        assert_eq!(t.dark.primary, red());
        assert_eq!(t.dark.background, builtin().dark.background);
    }

    #[test]
    fn single_mode_used_for_both() {
        let t = parse("x", "[dark]\nprimary = \"#ff0000\"").unwrap();
        assert_eq!(t.only, Some(Mode::Dark));
        assert_eq!(t.light, t.dark);
        let t = parse("x", "[light]\nprimary = \"#ff0000\"").unwrap();
        assert_eq!(t.only, Some(Mode::Light));
        assert_eq!(t.light, t.dark);
        assert_eq!(t.light.primary, red());
    }

    #[test]
    fn no_modes_uses_builtin_palettes() {
        let t = parse("x", "name = \"X\"").unwrap();
        assert_eq!(t.light, builtin().light);
        assert_eq!(t.dark, builtin().dark);
        assert_eq!(t.shape, builtin().shape);
        assert_eq!(t.only, None);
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
    fn bad_hex_falls_back() {
        let t = parse("x", "[dark]\nprimary = \"nope\"").unwrap();
        assert_eq!(t.dark.primary, builtin().dark.primary);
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
    fn name_defaults_to_id() {
        assert_eq!(parse("x", "").unwrap().name, "x");
    }

    #[test]
    fn font_parsed() {
        let t = parse("x", "font = \"DM Sans\"").unwrap();
        assert_eq!(t.font.as_deref(), Some("DM Sans"));
    }

    #[test]
    fn blank_name_falls_back_to_id() {
        assert_eq!(parse("x", "name = \"\"").unwrap().name, "x");
        assert_eq!(parse("x", "name = \"  \"").unwrap().name, "x");
    }

    #[test]
    fn blank_font_is_unset() {
        assert_eq!(parse("x", "font = \"\"").unwrap().font, None);
        assert_eq!(parse("x", "font = \" \\t\"").unwrap().font, None);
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
    fn nan_shape_falls_back_and_infinity_clamps() {
        let t = parse("x", "[shape]\ngap = nan\nradius = inf").unwrap();
        assert_eq!(t.shape.gap, builtin().shape.gap);
        assert_eq!(t.shape.radius, 24.);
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

    #[test]
    fn garbage_is_err() {
        assert!(parse("x", "[[[").is_err());
    }
}
