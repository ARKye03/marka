use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

pub const NIGHT_TEMP_MIN: u16 = 2500;
pub const NIGHT_TEMP_MAX: u16 = 6500;
pub const NIGHT_TEMP_STEP: u16 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub dnd: bool,
    pub night_light: bool,
    pub night_temp: u16,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dnd: false,
            night_light: false,
            night_temp: 4000,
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
            Settings {
                dnd: false,
                night_light: false,
                night_temp: 4000
            }
        );
    }

    #[test]
    fn round_trips() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/b/s.json");
        let s = Settings {
            dnd: true,
            night_light: true,
            night_temp: 3200,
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
}
