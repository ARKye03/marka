use crate::Mode;
use serde::Deserialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 0..1 per channel, straight alpha.
pub type Rgba = [f32; 4];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub background: Rgba,
    pub surface: Rgba,
    pub foreground: Rgba,
    pub muted_foreground: Rgba,
    pub primary: Rgba,
    pub primary_foreground: Rgba,
    pub border: Rgba,
    pub destructive: Rgba,
    /// None when absent or invalid; the UI derives one.
    pub occupied: Option<Rgba>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub radius: f32,
    pub padding: f32,
    pub gap: f32,
    pub border_width: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ThemeDef {
    pub id: String,
    pub name: String,
    pub font: Option<String>,
    pub shape: Shape,
    pub light: Palette,
    pub dark: Palette,
    /// Set when the theme defines only this mode.
    pub only: Option<Mode>,
}

impl ThemeDef {
    pub fn palette(&self, mode: Mode) -> &Palette {
        match mode {
            Mode::Light => &self.light,
            Mode::Dark => &self.dark,
        }
    }
}

/// `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`.
pub fn parse_hex(s: &str) -> Option<Rgba> {
    let hex = s.trim().strip_prefix('#')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let digit = |i: usize| u8::from_str_radix(&hex[i..=i], 16).unwrap();
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap();
    let [r, g, b, a] = match hex.len() {
        3 | 4 => {
            let a = if hex.len() == 4 { digit(3) * 17 } else { 255 };
            [digit(0) * 17, digit(1) * 17, digit(2) * 17, a]
        }
        6 | 8 => {
            let a = if hex.len() == 8 { byte(6) } else { 255 };
            [byte(0), byte(2), byte(4), a]
        }
        _ => return None,
    };
    Some([r, g, b, a].map(|v| v as f32 / 255.))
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
        &[$(($id, include_str!(concat!("../themes/", $id, ".toml")))),+]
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
        id: id.to_string(),
        name: non_blank(file.name).unwrap_or_else(|| id.to_string()),
        font: non_blank(file.font),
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
    let tok = |name: &str, v: &Option<String>, b: Option<Rgba>| -> Rgba {
        match v.as_deref().map(parse_hex) {
            Some(Some(c)) => return c,
            Some(None) => log::warn!("theme {id}: invalid color for {mode}.{name}"),
            None => log::warn!("theme {id}: missing {mode}.{name}"),
        }
        b.expect("built-in theme defines every color token")
    };

    let occupied = f.occupied.as_deref().and_then(|v| {
        let c = parse_hex(v);
        if c.is_none() {
            log::warn!("theme {id}: invalid color for {mode}.occupied");
        }
        c
    });

    Palette {
        background: tok("background", &f.background, base.map(|b| b.background)),
        surface: tok("surface", &f.surface, base.map(|b| b.surface)),
        foreground: tok("foreground", &f.foreground, base.map(|b| b.foreground)),
        muted_foreground: tok(
            "muted-foreground",
            &f.muted_foreground,
            base.map(|b| b.muted_foreground),
        ),
        primary: tok("primary", &f.primary, base.map(|b| b.primary)),
        primary_foreground: tok(
            "primary-foreground",
            &f.primary_foreground,
            base.map(|b| b.primary_foreground),
        ),
        border: tok("border", &f.border, base.map(|b| b.border)),
        destructive: tok("destructive", &f.destructive, base.map(|b| b.destructive)),
        occupied,
    }
}

pub fn themes_dir_from(xdg: Option<OsString>, home: Option<OsString>) -> PathBuf {
    xdg.filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(home.unwrap_or_default()).join(".config"))
        .join("marka/themes")
}

pub fn themes_dir() -> PathBuf {
    themes_dir_from(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
}

pub fn discover_in(dir: &Path) -> Vec<ThemeDef> {
    let mut themes = builtins().to_vec();
    for path in theme_files(dir) {
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let parsed = std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|src| parse(id, &src).map_err(|e| e.to_string()));
        match parsed {
            Ok(theme) => match themes.iter_mut().find(|t| t.id == theme.id) {
                Some(slot) => *slot = theme,
                None => themes.push(theme),
            },
            Err(reason) => log::warn!("theme: skipping {}: {reason}", path.display()),
        }
    }
    themes.sort_by_cached_key(|t| (t.name.to_lowercase(), t.id.clone()));
    themes
}

fn theme_files(dir: &Path) -> Vec<PathBuf> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!("theme: cannot read {}: {e}", dir.display());
            }
            return Vec::new();
        }
    };
    entries
        .filter_map(|entry| match entry {
            Ok(entry) => Some(entry.path()),
            Err(e) => {
                log::warn!("theme: bad entry in {}: {e}", dir.display());
                None
            }
        })
        .filter(|p| p.extension().is_some_and(|e| e == "toml") && p.is_file())
        .collect()
}

pub fn discover() -> Vec<ThemeDef> {
    discover_in(&themes_dir())
}

pub fn find_in(themes: &[ThemeDef], id: &str) -> ThemeDef {
    if let Some(t) = themes.iter().find(|t| t.id == id) {
        return t.clone();
    }
    log::warn!("theme: unknown theme {id:?}, falling back to mocha");
    themes
        .iter()
        .find(|t| t.id == "mocha")
        .unwrap_or_else(|| builtin())
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn hex(s: &str) -> Rgba {
        parse_hex(s).unwrap()
    }

    fn os(s: &str) -> Option<OsString> {
        Some(s.into())
    }

    fn ids(list: &[ThemeDef]) -> Vec<String> {
        list.iter().map(|t| t.id.clone()).collect()
    }

    #[test]
    fn hex_forms() {
        assert_eq!(parse_hex("#fff"), Some([1., 1., 1., 1.]));
        assert_eq!(
            parse_hex("#ff000080").map(|c| (c[3] * 255.).round()),
            Some(128.)
        );
        assert_eq!(parse_hex("#00ff00"), Some([0., 1., 0., 1.]));
        assert!(parse_hex("nope").is_none() && parse_hex("#12345").is_none());
    }

    #[test]
    fn invalid_occupied_is_none() {
        assert!(
            parse("x", "[dark]\noccupied = \"bad\"")
                .unwrap()
                .dark
                .occupied
                .is_none()
        );
    }

    #[test]
    fn builtin_ids_unique_and_match_files() {
        let mut ids: Vec<&str> = SOURCES.iter().map(|(id, _)| *id).collect();
        ids.sort_unstable();
        assert!(ids.windows(2).all(|w| w[0] != w[1]), "duplicate id");
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/themes");
        let mut stems: Vec<String> = fs::read_dir(dir)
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
                    assert!(parse_hex(v).is_some(), "{id}: {mode}.{tok} invalid");
                }
            }
        }
    }

    #[test]
    fn missing_token_uses_builtin_same_mode() {
        let t = parse("x", "[dark]\nprimary = \"#ff0000\"").unwrap();
        assert_eq!(t.dark.primary, hex("#ff0000"));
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
        assert_eq!(t.light.primary, hex("#ff0000"));
    }

    #[test]
    fn no_modes_uses_builtin_palettes() {
        let t = parse("x", "name = \"X\"").unwrap();
        assert_eq!(t.light, builtin().light);
        assert_eq!(t.dark, builtin().dark);
        assert_eq!(t.shape, builtin().shape);
        assert_eq!(t.only, None);
    }

    #[test]
    fn bad_hex_falls_back() {
        let t = parse("x", "[dark]\nprimary = \"nope\"").unwrap();
        assert_eq!(t.dark.primary, builtin().dark.primary);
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
    }

    #[test]
    fn nan_shape_falls_back_and_infinity_clamps() {
        let t = parse("x", "[shape]\ngap = nan\nradius = inf").unwrap();
        assert_eq!(t.shape.gap, builtin().shape.gap);
        assert_eq!(t.shape.radius, 24.);
    }

    #[test]
    fn garbage_is_err() {
        assert!(parse("x", "[[[").is_err());
    }

    #[test]
    fn dir_prefers_xdg() {
        assert_eq!(
            themes_dir_from(os("/x"), os("/h")),
            PathBuf::from("/x/marka/themes")
        );
    }

    #[test]
    fn dir_falls_back_to_home() {
        assert_eq!(
            themes_dir_from(None, os("/h")),
            PathBuf::from("/h/.config/marka/themes")
        );
    }

    #[test]
    fn empty_xdg_ignored() {
        assert_eq!(
            themes_dir_from(os(""), os("/h")),
            PathBuf::from("/h/.config/marka/themes")
        );
    }

    #[test]
    fn missing_dir_gives_builtins_only() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(discover_in(&d.path().join("nope")).len(), builtins().len());
    }

    #[test]
    fn junk_ignored() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("notes.txt"), "hi").unwrap();
        fs::create_dir(d.path().join("sub.toml")).unwrap();
        fs::write(d.path().join("broken.toml"), "[[[").unwrap();
        fs::write(d.path().join("nord.toml"), "[dark]\nprimary = \"#88c0d0\"").unwrap();
        let mut want = ids(builtins());
        want.push("nord".into());
        want.sort();
        let mut got = ids(&discover_in(d.path()));
        got.sort();
        assert_eq!(got, want);
    }

    #[test]
    fn user_mocha_overrides() {
        for id in ["mocha", "catppuccin"] {
            let d = tempfile::tempdir().unwrap();
            fs::write(
                d.path().join(format!("{id}.toml")),
                "[dark]\nprimary = \"#ff0000\"",
            )
            .unwrap();
            let list = discover_in(d.path());
            assert_eq!(list.len(), builtins().len());
            let t = list.iter().find(|t| t.id == id).unwrap();
            assert_eq!(t.dark.primary, hex("#ff0000"));
            assert_eq!(list.iter().filter(|t| t.id == id).count(), 1);
        }
    }

    #[test]
    fn sorted_by_name() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("b.toml"), "name = \"alpha\"").unwrap();
        fs::write(d.path().join("a.toml"), "name = \"Zed\"").unwrap();
        let names: Vec<_> = discover_in(d.path())
            .iter()
            .map(|t| t.name.clone())
            .collect();
        let mut want: Vec<String> = builtins().iter().map(|t| t.name.clone()).collect();
        want.extend(["alpha".into(), "Zed".into()]);
        want.sort_by_key(|n| n.to_lowercase());
        assert_eq!(names, want);
        assert_eq!(names[0], "alpha");
    }

    #[test]
    fn find_unknown_falls_back() {
        let list = discover_in(Path::new("/nonexistent-marka-dir"));
        assert_eq!(find_in(&list, "gone").id, "mocha");
        assert_eq!(find_in(&list, "catppuccin").id, "catppuccin");
    }

    #[test]
    fn find_fallback_uses_user_mocha() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("mocha.toml"), "[dark]\nprimary = \"#ff0000\"").unwrap();
        let list = discover_in(d.path());
        assert_eq!(find_in(&list, "gone").dark.primary, hex("#ff0000"));
    }
}
