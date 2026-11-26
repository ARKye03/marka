use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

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
    pub pinned: Option<Vec<String>>,
    #[serde(deserialize_with = "lenient_true")]
    pub animate: bool,
}

impl Default for DockSettings {
    fn default() -> Self {
        Self {
            position: Position::default(),
            visibility: Visibility::default(),
            pinned: None,
            animate: true,
        }
    }
}

fn lenient_true<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let raw = serde_json::Value::deserialize(d)?;
    Ok(raw.as_bool().unwrap_or_else(|| {
        log::warn!("settings: dock.animate must be true or false, got {raw}");
        true
    }))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub dnd: bool,
    pub night_light: bool,
    pub night_temp: u16,
    pub theme: String,
    #[serde(deserialize_with = "lenient")]
    pub mode: Mode,
    pub dock: DockSettings,
    pub audio_boost: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dnd: false,
            night_light: false,
            night_temp: 4000,
            theme: "mocha".into(),
            mode: Mode::default(),
            dock: DockSettings::default(),
            audio_boost: false,
        }
    }
}

pub fn default_path() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").unwrap_or_default();
            PathBuf::from(home).join(".local/state")
        });
    base.join("marka/settings.json")
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut p = OsString::from(path);
    p.push(suffix);
    PathBuf::from(p)
}

impl Settings {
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
        match serde_json::from_slice::<Self>(&bytes) {
            Ok(s) => s.clamped(),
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
            Ok(bytes) => Ok(serde_json::from_slice::<Self>(&bytes)?.clamped()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = sibling(path, ".tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path)
    }

    pub fn clamped(mut self) -> Self {
        self.night_temp = self.night_temp.clamp(NIGHT_TEMP_MIN, NIGHT_TEMP_MAX);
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
            Settings::load(&d.path().join("s.json")),
            Settings::default()
        );
    }

    #[test]
    fn old_file_gets_theme_defaults() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        std::fs::write(&p, r#"{"dnd":true}"#).unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.theme, "mocha");
        assert_eq!(s.mode, Mode::Dark);
        assert!(s.dnd);
    }

    #[test]
    fn theme_fields_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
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
        let p = d.path().join("s.json");
        std::fs::write(&p, r#"{"dnd":true,"mode":"auto"}"#).unwrap();
        let s = Settings::load(&p);
        assert!(s.dnd);
        assert_eq!(s.mode, Mode::Dark);
    }

    #[test]
    fn round_trips() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/b/s.json");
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
        let p = d.path().join("s.json");
        std::fs::write(&p, r#"{"dnd":true}"#).unwrap();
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
        let p = d.path().join("s.json");
        std::fs::write(&p, "not json").unwrap();
        assert_eq!(Settings::load(&p), Settings::default());
    }

    #[test]
    fn bad_json_is_backed_up() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        let broken = r#"{"theme":"nord","dnd":true,}"#;
        std::fs::write(&p, broken).unwrap();
        assert_eq!(Settings::load(&p), Settings::default());
        let bak = std::fs::read_to_string(d.path().join("s.json.bak")).unwrap();
        assert_eq!(bak, broken);
    }

    #[test]
    fn try_load_rejects_garbage() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        assert_eq!(Settings::try_load(&p).unwrap(), Settings::default());
        std::fs::write(&p, "not json").unwrap();
        let e = Settings::try_load(&p).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        assert!(!d.path().join("s.json.bak").exists());
        assert_eq!(std::fs::read(&p).unwrap(), b"not json");
    }

    #[test]
    fn missing_file_makes_no_backup() {
        let d = tempfile::tempdir().unwrap();
        Settings::load(&d.path().join("s.json"));
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
    }

    #[test]
    fn wrong_typed_enums_keep_other_fields() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        std::fs::write(
            &p,
            r#"{"dnd":true,"theme":"nord","mode":1,"dock":{"position":5,"visibility":null,"pinned":["a.desktop"]}}"#,
        )
        .unwrap();
        let s = Settings::load(&p);
        assert!(s.dnd);
        assert_eq!(s.theme, "nord");
        assert_eq!(s.mode, Mode::Dark);
        assert_eq!(s.dock.position, Position::Bottom);
        assert_eq!(s.dock.visibility, Visibility::Always);
        assert_eq!(s.dock.pinned, Some(vec!["a.desktop".to_string()]));
        assert!(!d.path().join("s.json.bak").exists());
    }

    #[test]
    fn load_clamps_temp() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        std::fs::write(&p, r#"{"night_temp":9000}"#).unwrap();
        assert_eq!(Settings::load(&p).night_temp, 6500);
    }

    #[test]
    fn old_clipboard_key_is_ignored() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        std::fs::write(&p, r#"{"clipboard":false,"dnd":true}"#).unwrap();
        let s = Settings::load(&p);
        assert!(s.dnd);
        s.save(&p).unwrap();
        assert!(!std::fs::read_to_string(&p).unwrap().contains("clipboard"));
    }

    #[test]
    fn save_leaves_no_temp_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        Settings::default().save(&p).unwrap();
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn dock_defaults() {
        let d = tempfile::tempdir().unwrap();
        let s = Settings::load(&d.path().join("s.json"));
        assert_eq!(s.dock.position, Position::Bottom);
        assert_eq!(s.dock.visibility, Visibility::Always);
        assert_eq!(s.dock.pinned, None);
    }

    #[test]
    fn dock_animate() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        assert!(Settings::load(&p).dock.animate);
        std::fs::write(&p, r#"{"dock":{"pinned":[]}}"#).unwrap();
        assert!(Settings::load(&p).dock.animate);
        std::fs::write(&p, r#"{"dock":{"animate":false}}"#).unwrap();
        assert!(!Settings::load(&p).dock.animate);
        std::fs::write(&p, r#"{"theme":"nord","dock":{"animate":"no"}}"#).unwrap();
        let s = Settings::load(&p);
        assert!(s.dock.animate);
        assert_eq!(s.theme, "nord");
    }

    #[test]
    fn dock_parses() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        std::fs::write(
            &p,
            r#"{"dock":{"position":"left","visibility":"autohide","pinned":["firefox.desktop"]}}"#,
        )
        .unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.dock.position, Position::Left);
        assert_eq!(s.dock.visibility, Visibility::Autohide);
        assert_eq!(s.dock.pinned, Some(vec!["firefox.desktop".to_string()]));
    }

    #[test]
    fn dock_lenient() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        std::fs::write(
            &p,
            r#"{"dnd":true,"dock":{"position":"top","visibility":"x"}}"#,
        )
        .unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.dock.position, Position::Bottom);
        assert_eq!(s.dock.visibility, Visibility::Always);
        assert!(s.dnd);
    }

    #[test]
    fn dock_empty_pins_kept() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        std::fs::write(&p, r#"{"dock":{"pinned":[]}}"#).unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.dock.pinned, Some(vec![]));
        let out = d.path().join("out.json");
        s.save(&out).unwrap();
        assert_eq!(Settings::load(&out).dock.pinned, Some(vec![]));
    }

    #[test]
    fn audio_boost_defaults_off_and_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        assert!(!Settings::load(&p).audio_boost);
        std::fs::write(&p, r#"{"dnd":true}"#).unwrap();
        assert!(!Settings::load(&p).audio_boost);
        let s = Settings {
            audio_boost: true,
            ..Settings::default()
        };
        s.save(&p).unwrap();
        assert!(Settings::load(&p).audio_boost);
    }
}
