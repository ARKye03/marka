use serde::de::{DeserializeOwned, IntoDeserializer, value};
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
    let raw = String::deserialize(d)?;
    Ok(
        T::deserialize(raw.as_str().into_deserializer()).unwrap_or_else(|_: value::Error| {
            log::warn!("settings: unknown value {raw:?}, using default");
            T::default()
        }),
    )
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DockSettings {
    #[serde(deserialize_with = "lenient")]
    pub position: Position,
    #[serde(deserialize_with = "lenient")]
    pub visibility: Visibility,
    pub pinned: Option<Vec<String>>,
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

impl Settings {
    pub fn load(path: &Path) -> Self {
        let parsed = std::fs::read(path)
            .map_err(|e| (e.kind() != io::ErrorKind::NotFound).then(|| e.to_string()))
            .and_then(|bytes| {
                serde_json::from_slice::<Self>(&bytes).map_err(|e| Some(e.to_string()))
            });
        match parsed {
            Ok(s) => s,
            Err(reason) => {
                if let Some(reason) = reason {
                    log::warn!("settings: ignoring {}: {reason}", path.display());
                }
                Self::default()
            }
        }
        .clamped()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut tmp = OsString::from(path);
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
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
    fn load_clamps_temp() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        std::fs::write(&p, r#"{"night_temp":9000}"#).unwrap();
        assert_eq!(Settings::load(&p).night_temp, 6500);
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
}
