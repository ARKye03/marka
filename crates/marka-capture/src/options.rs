use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::geom::Rect;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaveTo {
    #[default]
    Folder,
    ClipboardOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Timer {
    #[default]
    None,
    Five,
    Ten,
}

impl Timer {
    pub fn secs(self) -> Option<u32> {
        match self {
            Timer::None => None,
            Timer::Five => Some(5),
            Timer::Ten => Some(10),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Audio {
    System,
    Microphone,
    #[default]
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    ShotScreen,
    ShotWindow,
    #[default]
    ShotRegion,
    RecordScreen,
    RecordRegion,
}

impl Mode {
    pub fn is_record(self) -> bool {
        matches!(self, Mode::RecordScreen | Mode::RecordRegion)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub save: SaveTo,
    pub timer: Timer,
    pub show_cursor: bool,
    pub audio: Audio,
    pub mode: Mode,
    pub last_region: Option<Rect>,
}

pub fn default_path() -> PathBuf {
    marka_settings::default_path().with_file_name("capture.json")
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut p = OsString::from(path);
    p.push(suffix);
    PathBuf::from(p)
}

/// Defaults on any error. An unparsable file is moved to `<path>.bak` so the next save keeps it.
pub fn load(path: &Path) -> Options {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                log::warn!("capture: ignoring {}: {e}", path.display());
            }
            return Options::default();
        }
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        let bak = sibling(path, ".bak");
        match std::fs::rename(path, &bak) {
            Ok(()) => log::warn!(
                "capture: ignoring {}: {e}; moved to {}",
                path.display(),
                bak.display()
            ),
            Err(be) => log::warn!(
                "capture: ignoring {}: {e}; move to {} failed: {be}",
                path.display(),
                bak.display()
            ),
        }
        Options::default()
    })
}

pub fn save(o: &Options, path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = sibling(path, ".tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(o)?)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("capture.json");
        let o = Options {
            save: SaveTo::ClipboardOnly,
            timer: Timer::Ten,
            show_cursor: true,
            audio: Audio::Microphone,
            mode: Mode::RecordRegion,
            last_region: Some(Rect {
                x: 1.5,
                y: 2.0,
                w: 300.0,
                h: 200.25,
            }),
        };
        save(&o, &p).unwrap();
        assert_eq!(load(&p), o);
    }

    #[test]
    fn options_corrupt_moves_aside() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("capture.json");
        std::fs::write(&p, "not json").unwrap();
        assert_eq!(load(&p), Options::default());
        assert_eq!(
            std::fs::read_to_string(d.path().join("capture.json.bak")).unwrap(),
            "not json"
        );
    }

    #[test]
    fn options_partial_fills_defaults() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("capture.json");
        std::fs::write(&p, r#"{"show_cursor":true}"#).unwrap();
        assert_eq!(
            load(&p),
            Options {
                show_cursor: true,
                ..Options::default()
            }
        );
    }

    #[test]
    fn options_save_atomic() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub/capture.json");
        save(&Options::default(), &p).unwrap();
        assert!(p.exists());
        assert!(!d.path().join("sub/capture.json.tmp").exists());
    }

    #[test]
    fn timer_and_mode_helpers() {
        assert_eq!(Timer::None.secs(), None);
        assert_eq!(Timer::Five.secs(), Some(5));
        assert_eq!(Timer::Ten.secs(), Some(10));
        assert!(Mode::RecordScreen.is_record() && Mode::RecordRegion.is_record());
        assert!(!Mode::ShotWindow.is_record());
    }
}
