use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item};

pub mod hypr;
pub mod theme;

pub const NIGHT_TEMP_MIN: u16 = 2500;
pub const NIGHT_TEMP_MAX: u16 = 6500;
pub const NIGHT_TEMP_STEP: u16 = 100;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Light,
    #[default]
    Dark,
}

fn lenient<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    let raw = serde_json::Value::deserialize(d)?;
    Ok(T::deserialize(&raw).unwrap_or_else(|_| {
        log::warn!("settings: unknown value {raw}, using default");
        T::default()
    }))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Auto,
    En,
    Es,
}

impl Language {
    pub fn choice(self) -> Option<marka_i18n::Lang> {
        match self {
            Self::Auto => None,
            Self::En => Some(marka_i18n::Lang::En),
            Self::Es => Some(marka_i18n::Lang::Es),
        }
    }
}

/// Loads `path` and sets the process language from it; call before emitting user text.
pub fn apply_language(path: &Path) {
    marka_i18n::set(marka_i18n::system(Settings::load(path).language.choice()));
}

impl LockSettings {
    /// The stored message, except that the untouched default follows the UI language.
    pub fn prompt(&self) -> &str {
        if self.message == LockSettings::default().message {
            marka_i18n::tr(marka_i18n::Msg::LockDefaultMessage)
        } else {
            &self.message
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Position {
    Left,
    #[default]
    Bottom,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    #[default]
    Always,
    Autohide,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DockSettings {
    #[serde(deserialize_with = "lenient")]
    pub position: Position,
    #[serde(deserialize_with = "lenient")]
    pub visibility: Visibility,
    #[serde(deserialize_with = "lenient_true")]
    pub animate: bool,
}

impl Default for DockSettings {
    fn default() -> Self {
        Self {
            position: Position::default(),
            visibility: Visibility::default(),
            animate: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BarSettings {
    #[serde(deserialize_with = "lenient_true")]
    pub corners: bool,
    #[serde(deserialize_with = "lenient_true")]
    pub visualizer: bool,
}

impl Default for BarSettings {
    fn default() -> Self {
        Self {
            corners: true,
            visualizer: true,
        }
    }
}

fn lenient_true<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let raw = serde_json::Value::deserialize(d)?;
    Ok(raw.as_bool().unwrap_or_else(|| {
        log::warn!("settings: expected true or false, got {raw}");
        true
    }))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LockSettings {
    pub blur: u8,
    pub dim: u8,
    pub message: String,
    pub clock: bool,
}

impl Default for LockSettings {
    fn default() -> Self {
        Self {
            blur: 50,
            dim: 60,
            message: "Type password to unlock".into(),
            clock: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct IdleStep {
    pub enabled: bool,
    pub after: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RawIdle")]
pub struct IdleSettings {
    pub lock_before_sleep: bool,
    pub dim: IdleStep,
    pub screen_off: IdleStep,
    pub lock: IdleStep,
    pub suspend: IdleStep,
}

impl Default for IdleSettings {
    fn default() -> Self {
        let step = |enabled, after| IdleStep { enabled, after };
        Self {
            lock_before_sleep: true,
            dim: step(true, 4),
            screen_off: step(true, 5),
            lock: step(true, 30),
            suspend: step(false, 60),
        }
    }
}

// Partial inline tables must keep each step's own defaults, which a derived Default on IdleStep cannot express.
#[derive(Default, Deserialize)]
#[serde(default)]
struct RawStep {
    enabled: Option<bool>,
    after: Option<i64>,
}

impl RawStep {
    fn over(self, d: IdleStep) -> IdleStep {
        IdleStep {
            enabled: self.enabled.unwrap_or(d.enabled),
            after: self.after.map_or(d.after, |n| n.clamp(1, 1440) as u16),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawIdle {
    lock_before_sleep: Option<bool>,
    dim: RawStep,
    screen_off: RawStep,
    lock: RawStep,
    suspend: RawStep,
}

impl From<RawIdle> for IdleSettings {
    fn from(r: RawIdle) -> Self {
        let d = Self::default();
        Self {
            lock_before_sleep: r.lock_before_sleep.unwrap_or(d.lock_before_sleep),
            dim: r.dim.over(d.dim),
            screen_off: r.screen_off.over(d.screen_off),
            lock: r.lock.over(d.lock),
            suspend: r.suspend.over(d.suspend),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PickerFormat {
    #[default]
    Hex,
    Rgb,
    Hsl,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PickerSettings {
    #[serde(deserialize_with = "lenient")]
    pub format: PickerFormat,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UnitKind {
    #[default]
    Scope,
    Service,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UwsmSettings {
    #[serde(deserialize_with = "lenient_true")]
    pub launch: bool,
    #[serde(deserialize_with = "lenient")]
    pub unit: UnitKind,
}

impl Default for UwsmSettings {
    fn default() -> Self {
        Self {
            launch: true,
            unit: UnitKind::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(deserialize_with = "lenient")]
    pub language: Language,
    pub dnd: bool,
    pub night_light: bool,
    pub night_temp: u16,
    pub theme: String,
    #[serde(deserialize_with = "lenient")]
    pub mode: Mode,
    pub bar: BarSettings,
    pub dock: DockSettings,
    pub audio_boost: bool,
    pub hyprland: hypr::Hyprland,
    pub lock: LockSettings,
    pub idle: IdleSettings,
    pub picker: PickerSettings,
    pub uwsm: UwsmSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::default(),
            dnd: false,
            night_light: false,
            night_temp: 4000,
            theme: "mocha".into(),
            mode: Mode::default(),
            bar: BarSettings::default(),
            dock: DockSettings::default(),
            audio_boost: false,
            hyprland: hypr::Hyprland::default(),
            lock: LockSettings::default(),
            idle: IdleSettings::default(),
            picker: PickerSettings::default(),
            uwsm: UwsmSettings::default(),
        }
    }
}

fn marka_dir_from(xdg: Option<OsString>, home: Option<OsString>, fallback: &str) -> PathBuf {
    xdg.filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(home.unwrap_or_default()).join(fallback))
        .join("marka")
}

fn config_path_from(xdg: Option<OsString>, home: Option<OsString>) -> PathBuf {
    marka_dir_from(xdg, home, ".config").join("settings.toml")
}

pub fn default_path() -> PathBuf {
    config_path_from(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
}

/// `$XDG_STATE_HOME/marka`, for state that is not user-edited config.
pub fn state_dir() -> PathBuf {
    marka_dir_from(
        std::env::var_os("XDG_STATE_HOME"),
        std::env::var_os("HOME"),
        ".local/state",
    )
}

/// Pre-TOML location, read only by the migration.
pub fn legacy_path() -> PathBuf {
    state_dir().join("settings.json")
}

pub fn pins_path() -> PathBuf {
    state_dir().join("dock.json")
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut p = OsString::from(path);
    p.push(suffix);
    PathBuf::from(p)
}

fn invalid(e: impl std::error::Error + Send + Sync + 'static) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}

/// Sets `dst` to `src`, keeping comments and keys `src` does not know.
fn merge(dst: &mut toml_edit::Table, src: &toml_edit::Table) {
    for (k, sv) in src {
        let sv = &match sv.clone().into_table() {
            Ok(t) => Item::Table(t),
            Err(item) => item,
        };
        if let (Some(d), true) = (dst.get_mut(k), sv.is_table()) {
            *d = match std::mem::take(d).into_table() {
                Ok(t) => Item::Table(t),
                Err(item) => item,
            };
        }
        match (dst.get_mut(k), sv) {
            (Some(Item::Table(d)), Item::Table(s)) => merge(d, s),
            (Some(Item::Value(d)), Item::Value(s)) => {
                if bare(d) != bare(s) {
                    let mut new = s.clone();
                    *new.decor_mut() = d.decor().clone();
                    *d = new;
                }
            }
            _ => {
                dst.insert(k, sv.clone());
            }
        }
    }
}

fn bare(v: &toml_edit::Value) -> String {
    let mut v = v.clone();
    v.decor_mut().clear();
    v.to_string()
}

#[derive(Serialize, Deserialize)]
struct Pins {
    pinned: Vec<String>,
}

/// `None` when missing or unparsable (the latter is copied to `<path>.bak` first, since the
/// next save overwrites it), which callers treat as "never pinned".
pub fn load_pins(path: &Path) -> Option<Vec<String>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                log::warn!("pins: ignoring {}: {e}", path.display());
            }
            return None;
        }
    };
    match serde_json::from_slice::<Pins>(&bytes) {
        Ok(p) => Some(p.pinned),
        Err(e) => {
            let bak = sibling(path, ".bak");
            log::warn!(
                "pins: ignoring {}: {e}; backing up to {}",
                path.display(),
                bak.display()
            );
            if let Err(e) = std::fs::write(&bak, &bytes) {
                log::warn!("pins: backup to {} failed: {e}", bak.display());
            }
            None
        }
    }
}

pub fn save_pins(path: &Path, pins: &[String]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_vec(&serde_json::json!({ "pinned": pins })).map_err(invalid)?;
    let tmp = sibling(path, ".tmp");
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, path)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LegacyDock {
    pinned: Option<Vec<String>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Legacy {
    dock: LegacyDock,
}

/// Converts the pre-TOML `json` into `toml` and `pins`, leaving `json` in place. Returns
/// whether it migrated; no-op when `toml` exists or `json` does not. Pins are written first so
/// a failure between the two writes is retried instead of losing them.
pub fn migrate(json: &Path, toml: &Path, pins: &Path) -> io::Result<bool> {
    if toml.exists() {
        return Ok(false);
    }
    let bytes = match std::fs::read(json) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(invalid)?;
    let legacy = Legacy::deserialize(&value).map_err(invalid)?;
    let settings = Settings::deserialize(&value).map_err(invalid)?.clamped();
    if let Some(p) = legacy.dock.pinned {
        save_pins(pins, &p)?;
    }
    settings.save(toml)?;
    Ok(true)
}

impl Settings {
    fn parse(bytes: &[u8]) -> io::Result<Self> {
        let text = std::str::from_utf8(bytes).map_err(invalid)?;
        let value = toml::from_str::<toml::Value>(text).map_err(invalid)?;
        let json = serde_json::to_value(value).map_err(invalid)?;
        Ok(Self::deserialize(&json).map_err(invalid)?.clamped())
    }

    /// Defaults on any error. An unparsable file is copied to `<path>.bak` first,
    /// since the next save overwrites it.
    pub fn load(path: &Path) -> Self {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    log::warn!("settings: ignoring {}: {e}", path.display());
                }
                return Self::default();
            }
        };
        match Self::parse(&bytes) {
            Ok(s) => s,
            Err(e) => {
                let bak = sibling(path, ".bak");
                match std::fs::write(&bak, &bytes) {
                    Ok(()) => log::warn!(
                        "settings: ignoring {}: {e}; backed up to {}",
                        path.display(),
                        bak.display()
                    ),
                    Err(be) => log::warn!(
                        "settings: ignoring {}: {e}; backup to {} failed: {be}",
                        path.display(),
                        bak.display()
                    ),
                }
                Self::default()
            }
        }
    }

    /// Missing file gives defaults; an unparsable one is an `InvalidData` error, untouched.
    pub fn try_load(path: &Path) -> io::Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => Self::parse(&bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    /// Edits the existing file in place so comments and unknown keys survive.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut backup_err = None;
        let mut doc = match std::fs::read(path) {
            Ok(bytes) => std::str::from_utf8(&bytes)
                .ok()
                .and_then(|s| s.parse::<DocumentMut>().ok())
                .unwrap_or_else(|| {
                    let bak = sibling(path, ".bak");
                    log::warn!(
                        "settings: {} unparsable, backing up to {}",
                        path.display(),
                        bak.display()
                    );
                    if let Err(e) = std::fs::write(&bak, &bytes) {
                        backup_err = Some(e);
                    }
                    DocumentMut::new()
                }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => DocumentMut::new(),
            Err(e) => return Err(e),
        };
        if let Some(e) = backup_err {
            return Err(e);
        }
        let new = toml_edit::ser::to_document(self).map_err(invalid)?;
        merge(doc.as_table_mut(), new.as_table());
        let tmp = sibling(path, ".tmp");
        std::fs::write(&tmp, doc.to_string())?;
        std::fs::rename(&tmp, path)
    }

    pub fn clamped(mut self) -> Self {
        self.night_temp = self.night_temp.clamp(NIGHT_TEMP_MIN, NIGHT_TEMP_MAX);
        self.lock.blur = self.lock.blur.min(100);
        self.lock.dim = self.lock.dim.min(100);
        for s in [
            &mut self.idle.dim,
            &mut self.idle.screen_off,
            &mut self.idle.lock,
            &mut self.idle.suspend,
        ] {
            s.after = s.after.clamp(1, 1440);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(
            Settings::load(&d.path().join("s.toml")),
            Settings::default()
        );
    }

    #[test]
    fn old_file_gets_theme_defaults() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(&p, "dnd = true").unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.theme, "mocha");
        assert_eq!(s.mode, Mode::Dark);
        assert!(s.dnd);
    }

    #[test]
    fn theme_fields_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        let s = Settings {
            theme: "nord".into(),
            mode: Mode::Light,
            ..Settings::default()
        };
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
    }

    #[test]
    fn bad_mode_keeps_other_fields() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(&p, "dnd = true\nmode = \"auto\"\n").unwrap();
        let s = Settings::load(&p);
        assert!(s.dnd);
        assert_eq!(s.mode, Mode::Dark);
    }

    #[test]
    fn round_trips() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/b/s.toml");
        let s = Settings {
            dnd: true,
            night_light: true,
            night_temp: 3200,
            ..Settings::default()
        };
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
    }

    #[test]
    fn partial_file_keeps_known_fields() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(&p, "dnd = true").unwrap();
        assert_eq!(
            Settings::load(&p),
            Settings {
                dnd: true,
                ..Settings::default()
            }
        );
    }

    #[test]
    fn garbage_file_gives_defaults() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(&p, "not = [toml").unwrap();
        assert_eq!(Settings::load(&p), Settings::default());
    }

    #[test]
    fn bad_toml_is_backed_up() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        let broken = "theme = \"nord\"\ndnd = true\n[oops";
        std::fs::write(&p, broken).unwrap();
        assert_eq!(Settings::load(&p), Settings::default());
        let bak = std::fs::read_to_string(d.path().join("s.toml.bak")).unwrap();
        assert_eq!(bak, broken);
    }

    #[test]
    fn try_load_rejects_garbage() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        assert_eq!(Settings::try_load(&p).unwrap(), Settings::default());
        std::fs::write(&p, "not = [toml").unwrap();
        let e = Settings::try_load(&p).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        assert!(!d.path().join("s.toml.bak").exists());
        assert_eq!(std::fs::read(&p).unwrap(), b"not = [toml");
    }

    #[test]
    fn missing_file_makes_no_backup() {
        let d = tempfile::tempdir().unwrap();
        Settings::load(&d.path().join("s.toml"));
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
    }

    #[test]
    fn wrong_typed_enums_keep_other_fields() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(
            &p,
            "dnd = true\ntheme = \"nord\"\nmode = 1\n[dock]\nposition = 5\n",
        )
        .unwrap();
        let s = Settings::load(&p);
        assert!(s.dnd);
        assert_eq!(s.theme, "nord");
        assert_eq!(s.mode, Mode::Dark);
        assert_eq!(s.dock.position, Position::Bottom);
        assert_eq!(s.dock.visibility, Visibility::Always);
        assert!(!d.path().join("s.toml.bak").exists());
    }

    #[test]
    fn load_clamps_temp() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(&p, "night_temp = 9000").unwrap();
        assert_eq!(Settings::load(&p).night_temp, 6500);
    }

    #[test]
    fn old_clipboard_key_is_ignored() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(&p, "clipboard = false\ndnd = true").unwrap();
        let s = Settings::load(&p);
        assert!(s.dnd);
        let out = d.path().join("out.toml");
        s.save(&out).unwrap();
        assert!(!std::fs::read_to_string(&out).unwrap().contains("clipboard"));
    }

    #[test]
    fn save_leaves_no_temp_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        Settings::default().save(&p).unwrap();
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn bar_corners() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(&p, "theme = \"nord\"").unwrap();
        assert!(Settings::load(&p).bar.corners);
        std::fs::write(&p, "[bar]\ncorners = false").unwrap();
        assert!(!Settings::load(&p).bar.corners);
        std::fs::write(&p, "theme = \"nord\"\n[bar]\ncorners = \"x\"").unwrap();
        let s = Settings::load(&p);
        assert!(s.bar.corners);
        assert_eq!(s.theme, "nord");
    }

    #[test]
    fn bar_visualizer() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(&p, "[bar]\ncorners = false").unwrap();
        assert!(Settings::load(&p).bar.visualizer);
        std::fs::write(&p, "[bar]\nvisualizer = false").unwrap();
        let s = Settings::load(&p);
        assert!(!s.bar.visualizer);
        assert!(s.bar.corners);
        std::fs::write(&p, "theme = \"nord\"\n[bar]\nvisualizer = \"x\"").unwrap();
        let s = Settings::load(&p);
        assert!(s.bar.visualizer);
        assert_eq!(s.theme, "nord");
    }

    #[test]
    fn dock_defaults() {
        let d = tempfile::tempdir().unwrap();
        let s = Settings::load(&d.path().join("s.toml"));
        assert_eq!(s.dock.position, Position::Bottom);
        assert_eq!(s.dock.visibility, Visibility::Always);
    }

    #[test]
    fn dock_animate() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        assert!(Settings::load(&p).dock.animate);
        std::fs::write(&p, "[dock]").unwrap();
        assert!(Settings::load(&p).dock.animate);
        std::fs::write(&p, "[dock]\nanimate = false").unwrap();
        assert!(!Settings::load(&p).dock.animate);
        std::fs::write(&p, "theme = \"nord\"\n[dock]\nanimate = \"no\"").unwrap();
        let s = Settings::load(&p);
        assert!(s.dock.animate);
        assert_eq!(s.theme, "nord");
    }

    #[test]
    fn dock_parses() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(&p, "[dock]\nposition = \"left\"\nvisibility = \"autohide\"").unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.dock.position, Position::Left);
        assert_eq!(s.dock.visibility, Visibility::Autohide);
    }

    #[test]
    fn dock_lenient() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(
            &p,
            "dnd = true\n[dock]\nposition = \"top\"\nvisibility = \"x\"",
        )
        .unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.dock.position, Position::Bottom);
        assert_eq!(s.dock.visibility, Visibility::Always);
        assert!(s.dnd);
    }

    #[test]
    fn audio_boost_defaults_off_and_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        assert!(!Settings::load(&p).audio_boost);
        std::fs::write(&p, "dnd = true").unwrap();
        assert!(!Settings::load(&p).audio_boost);
        let s = Settings {
            audio_boost: true,
            ..Settings::default()
        };
        s.save(&p).unwrap();
        assert!(Settings::load(&p).audio_boost);
    }

    #[test]
    fn save_keeps_comments_and_unknown_keys() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(
            &p,
            "# my theme\ntheme = \"nord\" # pick\nfoo = 1\n\n[dock]\n# where\nposition = \"left\"\n",
        )
        .unwrap();
        let mut s = Settings::load(&p);
        s.dnd = true;
        s.dock.position = Position::Right;
        s.save(&p).unwrap();
        let out = std::fs::read_to_string(&p).unwrap();
        for want in [
            "# my theme",
            "# pick",
            "foo = 1",
            "# where",
            "dnd = true",
            "position = \"right\"",
        ] {
            assert!(out.contains(want), "missing {want:?} in:\n{out}");
        }
        assert!(out.find("theme = ").unwrap() < out.find("[dock]").unwrap());
        assert_eq!(Settings::load(&p), s);
    }

    #[test]
    fn save_over_unparsable_file_keeps_backup() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        let broken = "# hand edit\ntheme = \"nord\"\n[oops";
        std::fs::write(&p, broken).unwrap();
        Settings::default().save(&p).unwrap();
        assert_eq!(
            std::fs::read_to_string(d.path().join("s.toml.bak")).unwrap(),
            broken
        );
        assert_eq!(Settings::load(&p), Settings::default());
    }

    #[test]
    fn default_path_is_config_toml() {
        let os = |s: &str| Some(OsString::from(s));
        assert_eq!(
            config_path_from(os("/x"), os("/h")),
            PathBuf::from("/x/marka/settings.toml")
        );
        assert_eq!(
            config_path_from(os(""), os("/h")),
            PathBuf::from("/h/.config/marka/settings.toml")
        );
        assert!(default_path().ends_with("marka/settings.toml"));
    }

    const LEGACY: &str = r#"{"theme":"nord","mode":"light","dnd":true,"night_light":true,"night_temp":3200,"audio_boost":true,"dock":{"position":"left","visibility":"autohide","animate":false,"pinned":["a.desktop","b.desktop"]}}"#;

    #[test]
    fn lock_defaults() {
        let l = Settings::default().lock;
        assert_eq!(
            (l.blur, l.dim, l.message.as_str(), l.clock),
            (50, 60, "Type password to unlock", true)
        );
    }

    #[test]
    fn lock_prompt_translates_only_the_default() {
        let mut l = LockSettings::default();
        assert_eq!(l.prompt(), "Type password to unlock");
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(l.prompt(), "Escribe tu contraseña para desbloquear");
            l.message = "Hi".into();
            assert_eq!(l.prompt(), "Hi");
            l.message.clear();
            assert_eq!(l.prompt(), "");
        });
    }

    #[test]
    fn lock_round_trips_and_clamps() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(
            &p,
            "[lock]\nblur = 250\ndim = 10\nmessage = \"Hi\"\nclock = false\n",
        )
        .unwrap();
        let s = Settings::load(&p);
        let l = &s.lock;
        assert_eq!(
            (l.blur, l.dim, l.message.as_str(), l.clock),
            (100, 10, "Hi", false)
        );
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
    }

    #[test]
    fn idle_defaults() {
        let i = Settings::default().idle;
        assert!(i.lock_before_sleep);
        assert_eq!((i.dim.enabled, i.dim.after), (true, 4));
        assert_eq!((i.screen_off.enabled, i.screen_off.after), (true, 5));
        assert_eq!((i.lock.enabled, i.lock.after), (true, 30));
        assert_eq!((i.suspend.enabled, i.suspend.after), (false, 60));
    }

    #[test]
    fn idle_parses_inline_tables_and_clamps() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(
            &p,
            "[idle]\ndim = { enabled = false, after = 0 }\nlock = { after = 5000 }\nsuspend = { enabled = true }\n",
        )
        .unwrap();
        let i = Settings::load(&p).idle;
        let step = |s: &IdleStep| (s.enabled, s.after);
        assert_eq!(step(&i.dim), (false, 1));
        assert_eq!(step(&i.lock), (true, 1440));
        assert_eq!(step(&i.suspend), (true, 60));
        assert_eq!(step(&i.screen_off), (true, 5));
        assert!(i.lock_before_sleep);
    }

    #[test]
    fn idle_out_of_range_minutes_clamp_without_parse_failure() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(
            &p,
            "[idle]\ndim = { after = 70000 }\nlock = { after = -5 }\n",
        )
        .unwrap();
        let i = Settings::try_load(&p).unwrap().idle;
        assert_eq!(i.dim.after, 1440);
        assert_eq!(i.lock.after, 1);
    }

    #[test]
    fn idle_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        let mut s = Settings::default();
        s.idle.lock_before_sleep = false;
        s.idle.dim = IdleStep {
            enabled: false,
            after: 9,
        };
        s.idle.suspend.enabled = true;
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
    }

    #[test]
    fn uwsm_defaults_and_parse() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        let load = |body: &str| {
            std::fs::write(&p, body).unwrap();
            Settings::load(&p).uwsm
        };
        let u = load("theme = \"nord\"\n");
        assert!(u.launch);
        assert_eq!(u.unit, UnitKind::Scope);
        assert_eq!(load("[uwsm]\nunit = \"service\"\n").unit, UnitKind::Service);
        assert_eq!(load("[uwsm]\nunit = \"bogus\"\n").unit, UnitKind::Scope);
        assert!(!load("[uwsm]\nlaunch = false\n").launch);
        assert!(load("[uwsm]\nlaunch = \"x\"\n").launch);
    }

    #[test]
    fn language_parses() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        let load = |body: &str| {
            std::fs::write(&p, body).unwrap();
            Settings::load(&p).language
        };
        assert_eq!(load("language = \"es\"\n"), Language::Es);
        assert_eq!(load("theme = \"nord\"\n"), Language::Auto);
        assert_eq!(load("language = \"xx\"\n"), Language::Auto);
        let s = Settings {
            language: Language::En,
            ..Settings::default()
        };
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p).language, Language::En);
        assert_eq!(Language::Es.choice(), Some(marka_i18n::Lang::Es));
        assert_eq!(Language::Auto.choice(), None);
    }

    #[test]
    fn picker_default_is_hex() {
        assert_eq!(Settings::default().picker.format, PickerFormat::Hex);
    }

    #[test]
    fn picker_unknown_format_is_hex() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(&p, "theme = \"nord\"\n[picker]\nformat = \"cmyk\"\n").unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.picker.format, PickerFormat::Hex);
        assert_eq!(s.theme, "nord");
    }

    #[test]
    fn picker_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        let mut s = Settings::default();
        s.picker.format = PickerFormat::Hsl;
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p).picker.format, PickerFormat::Hsl);
    }

    #[test]
    fn missing_lock_section_gives_defaults() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        std::fs::write(&p, "theme = \"mocha\"").unwrap();
        assert_eq!(Settings::load(&p).lock, LockSettings::default());
    }

    fn legacy_dir(json: Option<&str>) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let (json_p, toml_p, pins_p) = (
            d.path().join("settings.json"),
            d.path().join("cfg/settings.toml"),
            d.path().join("dock.json"),
        );
        if let Some(j) = json {
            std::fs::write(&json_p, j).unwrap();
        }
        (d, json_p, toml_p, pins_p)
    }

    #[test]
    fn migrate_converts_json_and_moves_pins() {
        let (_d, json, toml, pins) = legacy_dir(Some(LEGACY));
        assert!(migrate(&json, &toml, &pins).unwrap());
        let expected = Settings {
            theme: "nord".into(),
            mode: Mode::Light,
            dnd: true,
            night_light: true,
            night_temp: 3200,
            audio_boost: true,
            dock: DockSettings {
                position: Position::Left,
                visibility: Visibility::Autohide,
                animate: false,
            },
            ..Settings::default()
        };
        assert_eq!(Settings::load(&toml), expected);
        assert!(!std::fs::read_to_string(&toml).unwrap().contains("pinned"));
        assert_eq!(
            load_pins(&pins),
            Some(vec!["a.desktop".to_string(), "b.desktop".to_string()])
        );
        assert_eq!(std::fs::read_to_string(&json).unwrap(), LEGACY);
    }

    #[test]
    fn migrate_without_pins_leaves_pins_unset() {
        let (_d, json, toml, pins) = legacy_dir(Some(r#"{"dnd":true}"#));
        assert!(migrate(&json, &toml, &pins).unwrap());
        assert!(Settings::load(&toml).dnd);
        assert_eq!(load_pins(&pins), None);
    }

    #[test]
    fn migrate_noop_when_toml_exists() {
        let (_d, json, toml, pins) = legacy_dir(Some(LEGACY));
        std::fs::create_dir_all(toml.parent().unwrap()).unwrap();
        std::fs::write(&toml, "dnd = false").unwrap();
        assert!(!migrate(&json, &toml, &pins).unwrap());
        assert_eq!(std::fs::read_to_string(&toml).unwrap(), "dnd = false");
        assert!(!pins.exists());
    }

    #[test]
    fn migrate_noop_without_json() {
        let (_d, json, toml, pins) = legacy_dir(None);
        assert!(!migrate(&json, &toml, &pins).unwrap());
        assert!(!toml.exists() && !pins.exists());
    }

    #[test]
    fn migrate_rejects_garbage_json() {
        let (_d, json, toml, pins) = legacy_dir(Some("{oops"));
        let e = migrate(&json, &toml, &pins).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        assert!(!toml.exists() && !pins.exists());
    }

    #[test]
    fn hyprland_binds_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        assert_eq!(Settings::load(&p).hyprland.binds, None);
        assert!(Settings::load(&p).hyprland.overview_gesture);
        let mut s = Settings::default();
        s.save(&p).unwrap();
        assert!(!std::fs::read_to_string(&p).unwrap().contains("binds"));
        s.hyprland.binds = Some(vec![hypr::Bind {
            keys: "SUPER + V".into(),
            command: "marka toggle clipboard".into(),
            release: true,
            ..Default::default()
        }]);
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
        s.hyprland.binds = Some(vec![]);
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
    }

    #[test]
    fn pins_missing_is_none() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(load_pins(&d.path().join("dock.json")), None);
    }

    #[test]
    fn pins_round_trip_empty() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub/dock.json");
        save_pins(&p, &[]).unwrap();
        assert_eq!(load_pins(&p), Some(vec![]));
        save_pins(&p, &["a.desktop".to_string()]).unwrap();
        assert_eq!(load_pins(&p), Some(vec!["a.desktop".to_string()]));
    }

    #[test]
    fn unparsable_pins_are_backed_up() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("dock.json");
        std::fs::write(&p, "{oops").unwrap();
        assert_eq!(load_pins(&p), None);
        assert_eq!(
            std::fs::read_to_string(d.path().join("dock.json.bak")).unwrap(),
            "{oops"
        );
    }
}
