use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Fill,
    Fit,
    Center,
    Tile,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "fill" => Some(Mode::Fill),
            "fit" => Some(Mode::Fit),
            "center" => Some(Mode::Center),
            "tile" => Some(Mode::Tile),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Fill => "fill",
            Mode::Fit => "fit",
            Mode::Center => "center",
            Mode::Tile => "tile",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub path: PathBuf,
    pub mode: Mode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Next,
    Prev,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub playlist: Vec<PathBuf>,
    pub index: usize,
    pub mode: Mode,
    pub pins: BTreeMap<String, Choice>,
}

impl State {
    pub fn current(&self) -> Option<&Path> {
        self.playlist.get(self.index).map(PathBuf::as_path)
    }

    pub fn choice_for(&self, output: &str) -> Option<Choice> {
        self.pins.get(output).cloned().or_else(|| {
            self.current().map(|p| Choice {
                path: p.to_path_buf(),
                mode: self.mode,
            })
        })
    }

    pub fn set_playlist(&mut self, paths: Vec<PathBuf>, mode: Option<Mode>) {
        self.playlist = paths;
        self.index = 0;
        self.pins.clear();
        if let Some(mode) = mode {
            self.mode = mode;
        }
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
    }

    pub fn pin(&mut self, output: &str, path: PathBuf, mode: Option<Mode>) {
        let mode = mode
            .or_else(|| self.pins.get(output).map(|c| c.mode))
            .unwrap_or(self.mode);
        self.pins.insert(output.to_owned(), Choice { path, mode });
    }

    pub fn advance(&mut self) {
        self.step(Dir::Next);
    }

    pub fn step(&mut self, dir: Dir) -> bool {
        let len = self.playlist.len();
        if len < 2 {
            return false;
        }
        self.index = match dir {
            Dir::Next => (self.index + 1) % len,
            Dir::Prev => (self.index + len - 1) % len,
        };
        true
    }

    pub fn drop_missing(&mut self, dir: Dir) -> Option<PathBuf> {
        if self.index >= self.playlist.len() {
            return None;
        }
        let removed = self.playlist.remove(self.index);
        let len = self.playlist.len();
        self.index = match dir {
            _ if len == 0 => 0,
            Dir::Next if self.index >= len => 0,
            Dir::Next => self.index,
            Dir::Prev => (self.index + len - 1) % len,
        };
        Some(removed)
    }

    pub fn clamped(mut self) -> State {
        if self.index >= self.playlist.len() {
            self.index = 0;
        }
        self
    }
}

pub fn startup(stored: State, images: Vec<PathBuf>) -> State {
    if images.is_empty() {
        let mut state = stored.clamped();
        state.advance();
        state
    } else {
        let mut state = stored;
        state.set_playlist(images, None);
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(n: usize, index: usize) -> State {
        State {
            playlist: (0..n).map(|i| PathBuf::from(format!("/w/{i}"))).collect(),
            index,
            ..State::default()
        }
    }

    #[test]
    fn mode_parse_round_trip() {
        for m in [Mode::Fill, Mode::Fit, Mode::Center, Mode::Tile] {
            assert_eq!(Mode::parse(m.as_str()), Some(m));
        }
        assert_eq!(Mode::parse(""), None);
        assert_eq!(Mode::parse("Fill"), None);
    }

    #[test]
    fn advance_wraps() {
        let mut s = st(3, 0);
        s.advance();
        assert_eq!(s.index, 1);
        let mut s = st(3, 2);
        s.advance();
        assert_eq!(s.index, 0);
        let mut s = st(0, 0);
        s.advance();
        assert_eq!(s.index, 0);
    }

    #[test]
    fn step_next_prev() {
        let mut s = st(3, 0);
        assert!(s.step(Dir::Prev));
        assert_eq!(s.index, 2);
        let mut s = st(3, 2);
        assert!(s.step(Dir::Next));
        assert_eq!(s.index, 0);
        for n in [1, 0] {
            let mut s = st(n, 0);
            assert!(!s.step(Dir::Next));
            assert!(!s.step(Dir::Prev));
            assert_eq!(s.index, 0);
        }
    }

    #[test]
    fn startup_advances_restored() {
        assert_eq!(startup(st(3, 0), vec![]).index, 1);
        assert_eq!(startup(st(3, 2), vec![]).index, 0);
    }

    #[test]
    fn startup_images_show_first() {
        let mut stored = st(3, 2);
        stored.mode = Mode::Fit;
        stored.pin("DP-1", "/p".into(), None);
        let s = startup(stored, vec!["/a".into(), "/b".into()]);
        assert_eq!(s.playlist, [PathBuf::from("/a"), PathBuf::from("/b")]);
        assert_eq!(s.index, 0);
        assert_eq!(s.mode, Mode::Fit);
        assert!(s.pins.is_empty());
    }

    #[test]
    fn startup_clamps_index() {
        assert_eq!(startup(st(2, 9), vec![]).index, 1);
    }

    #[test]
    fn choice_for_pin_then_playlist() {
        let mut s = st(2, 1);
        s.mode = Mode::Center;
        s.pin("DP-1", "/p".into(), Some(Mode::Tile));
        assert_eq!(
            s.choice_for("DP-1"),
            Some(Choice {
                path: "/p".into(),
                mode: Mode::Tile
            })
        );
        assert_eq!(
            s.choice_for("HDMI-A-1"),
            Some(Choice {
                path: "/w/1".into(),
                mode: Mode::Center
            })
        );
        assert_eq!(State::default().choice_for("DP-1"), None);
    }

    #[test]
    fn set_playlist_clears_pins() {
        let mut s = st(3, 2);
        s.pin("DP-1", "/p".into(), None);
        s.set_playlist(vec!["/a".into()], None);
        assert!(s.pins.is_empty());
        assert_eq!(s.index, 0);
        assert_eq!(s.playlist, [PathBuf::from("/a")]);
    }

    #[test]
    fn set_playlist_none_mode_keeps_mode() {
        let mut s = st(1, 0);
        s.mode = Mode::Fit;
        s.set_playlist(vec!["/a".into()], None);
        assert_eq!(s.mode, Mode::Fit);
        s.set_playlist(vec!["/a".into()], Some(Mode::Tile));
        assert_eq!(s.mode, Mode::Tile);
    }

    #[test]
    fn set_mode_keeps_playlist_index_and_pins() {
        let mut s = st(3, 2);
        s.pin("DP-1", "/p".into(), Some(Mode::Fit));
        let before = s.clone();
        s.set_mode(Mode::Tile);
        assert_eq!(s.mode, Mode::Tile);
        assert_eq!(
            State {
                mode: before.mode,
                ..s
            },
            before
        );
    }

    #[test]
    fn pin_mode_inherits() {
        let mut s = st(1, 0);
        s.mode = Mode::Fit;
        s.pin("DP-1", "/p".into(), Some(Mode::Tile));
        s.pin("DP-1", "/q".into(), None);
        assert_eq!(
            s.pins["DP-1"],
            Choice {
                path: "/q".into(),
                mode: Mode::Tile
            }
        );
        s.pin("DP-2", "/r".into(), None);
        assert_eq!(s.pins["DP-2"].mode, Mode::Fit);
    }

    #[test]
    fn drop_missing_next_and_prev() {
        let mut s = st(3, 1);
        assert_eq!(s.drop_missing(Dir::Next), Some(PathBuf::from("/w/1")));
        assert_eq!(s.playlist, [PathBuf::from("/w/0"), PathBuf::from("/w/2")]);
        assert_eq!(s.current(), Some(Path::new("/w/2")));

        let mut s = st(3, 2);
        s.drop_missing(Dir::Next);
        assert_eq!(s.current(), Some(Path::new("/w/0")));

        let mut s = st(3, 0);
        s.drop_missing(Dir::Prev);
        assert_eq!(s.current(), Some(Path::new("/w/2")));

        let mut s = st(1, 0);
        s.drop_missing(Dir::Next);
        assert!(s.playlist.is_empty());
        assert_eq!(s.index, 0);
        assert_eq!(s.current(), None);
    }

    #[test]
    fn json_round_trip() {
        let mut s = st(2, 1);
        s.pin("DP-1", "/p".into(), Some(Mode::Fit));
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<State>(&json).unwrap(), s);
        assert_eq!(
            serde_json::from_str::<State>("{}").unwrap(),
            State::default()
        );
    }
}
