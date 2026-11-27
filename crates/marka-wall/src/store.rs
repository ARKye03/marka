use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use crate::State;

pub fn state_path(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let base = env("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            let home = env("HOME").map(PathBuf::from).filter(|p| p.is_absolute())?;
            Some(home.join(".local/state"))
        })?;
    Some(base.join("marka/wallpaper.json"))
}

fn sibling(path: &Path, ext: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(ext);
    PathBuf::from(name)
}

pub fn load(path: &Path) -> State {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return State::default(),
        Err(e) => {
            log::warn!("cannot read {}: {e}", path.display());
            move_aside(path);
            return State::default();
        }
    };
    match serde_json::from_slice::<State>(&bytes) {
        Ok(state) => state.clamped(),
        Err(e) => {
            log::warn!("cannot parse {}: {e}", path.display());
            move_aside(path);
            State::default()
        }
    }
}

fn move_aside(path: &Path) {
    let bak = sibling(path, ".bak");
    if let Err(e) = std::fs::rename(path, &bak) {
        log::warn!("cannot move {} to {}: {e}", path.display(), bak.display());
    }
}

pub fn save(state: &State, path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = sibling(path, ".tmp");
    std::fs::write(
        &tmp,
        serde_json::to_vec_pretty(state).map_err(io::Error::other)?,
    )?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Choice, Mode};

    fn env(vars: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |k| {
            vars.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn state_path_uses_xdg_state_home_then_home() {
        let tail = "marka/wallpaper.json";
        let home = PathBuf::from("/h/.local/state").join(tail);
        assert_eq!(
            state_path(env(&[("XDG_STATE_HOME", "/x/state"), ("HOME", "/h")])),
            Some(PathBuf::from("/x/state").join(tail))
        );
        assert_eq!(state_path(env(&[("HOME", "/h")])), Some(home.clone()));
        assert_eq!(
            state_path(env(&[("XDG_STATE_HOME", ""), ("HOME", "/h")])),
            Some(home.clone())
        );
        assert_eq!(
            state_path(env(&[("XDG_STATE_HOME", "rel"), ("HOME", "/h")])),
            Some(home)
        );
        assert_eq!(state_path(env(&[])), None);
    }

    #[test]
    fn missing_file_gives_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(&dir.path().join("wallpaper.json")), State::default());
    }

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b/wallpaper.json");
        let mut state = State {
            playlist: vec!["/w/a.png".into(), "/w/b.png".into()],
            index: 1,
            mode: Mode::Fit,
            ..State::default()
        };
        state.pins.insert(
            "DP-1".into(),
            Choice {
                path: "/w/c.png".into(),
                mode: Mode::Tile,
            },
        );
        save(&state, &path).unwrap();
        assert_eq!(load(&path), state);
        assert!(!sibling(&path, ".tmp").exists());
    }

    #[test]
    fn corrupt_moves_aside_and_starts_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallpaper.json");
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(load(&path), State::default());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("wallpaper.json.bak")).unwrap(),
            "not json"
        );
        assert!(!path.exists());
    }

    #[test]
    fn load_clamps_index() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallpaper.json");
        std::fs::write(&path, r#"{"playlist":["/a"],"index":5}"#).unwrap();
        assert_eq!(load(&path).index, 0);
    }
}
