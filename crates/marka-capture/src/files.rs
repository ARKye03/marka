use std::io;
use std::path::{Path, PathBuf};

use chrono::NaiveDateTime;

pub fn stamp(t: NaiveDateTime) -> String {
    t.format("%Y-%m-%d_%H-%M-%S").to_string()
}

pub fn screenshot_name(t: NaiveDateTime) -> String {
    format!("Screenshot_{}.png", stamp(t))
}

pub fn recording_name(t: NaiveDateTime) -> String {
    format!("Recording_{}.mp4", stamp(t))
}

pub fn user_dir(dirs_file: &str, key: &str, home: &Path) -> Option<PathBuf> {
    dirs_file.lines().find_map(|line| {
        let (k, v) = line.trim().split_once('=')?;
        if k.trim() != key {
            return None;
        }
        let v = v.trim().trim_matches('"');
        match v.strip_prefix("$HOME") {
            Some(rest) => Some(home.join(rest.trim_start_matches('/'))),
            None if v.starts_with('/') => Some(PathBuf::from(v)),
            None => None,
        }
    })
}

fn xdg_dir(key: &str, fallback: &str) -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    std::fs::read_to_string(config.join("user-dirs.dirs"))
        .ok()
        .and_then(|f| user_dir(&f, key, &home))
        .unwrap_or_else(|| home.join(fallback))
}

pub fn pictures_dir() -> PathBuf {
    xdg_dir("XDG_PICTURES_DIR", "Pictures")
}

pub fn videos_dir() -> PathBuf {
    xdg_dir("XDG_VIDEOS_DIR", "Videos")
}

pub fn screenshot_path(now: NaiveDateTime) -> io::Result<PathBuf> {
    let dir = pictures_dir().join("Screenshots");
    std::fs::create_dir_all(&dir)?;
    Ok(unique(&dir, &screenshot_name(now)))
}

pub fn recording_path(now: NaiveDateTime) -> io::Result<PathBuf> {
    let dir = videos_dir().join("Screencasting");
    std::fs::create_dir_all(&dir)?;
    Ok(unique(&dir, &recording_name(now)))
}

pub fn unique(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let p = Path::new(name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let ext = p.extension().and_then(|s| s.to_str());
    (2..)
        .map(|n| match ext {
            Some(e) => dir.join(format!("{stem}_{n}.{e}")),
            None => dir.join(format!("{stem}_{n}")),
        })
        .find(|c| !c.exists())
        .expect("unbounded range")
}

pub fn file_uri(p: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut out = String::from("file://");
    for &b in p.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn t() -> chrono::NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 11, 26)
            .unwrap()
            .and_hms_opt(15, 7, 3)
            .unwrap()
    }

    #[test]
    fn names_have_no_colons() {
        assert_eq!(screenshot_name(t()), "Screenshot_2026-11-26_15-07-03.png");
        assert_eq!(recording_name(t()), "Recording_2026-11-26_15-07-03.mp4");
        assert!(!stamp(t()).contains(':'));
    }

    #[test]
    fn unique_appends_counter() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(unique(d.path(), "a.png"), d.path().join("a.png"));
        std::fs::write(d.path().join("a.png"), b"").unwrap();
        std::fs::write(d.path().join("a_2.png"), b"").unwrap();
        assert_eq!(unique(d.path(), "a.png"), d.path().join("a_3.png"));
    }

    #[test]
    fn user_dir_parses_and_expands() {
        let home = Path::new("/h");
        let f = "# c\nXDG_PICTURES_DIR=\"$HOME/Bilder\"\nXDG_VIDEOS_DIR=\"/mnt/v\"\n";
        assert_eq!(
            user_dir(f, "XDG_PICTURES_DIR", home),
            Some(PathBuf::from("/h/Bilder"))
        );
        assert_eq!(
            user_dir(f, "XDG_VIDEOS_DIR", home),
            Some(PathBuf::from("/mnt/v"))
        );
        assert_eq!(user_dir(f, "XDG_MUSIC_DIR", home), None);
    }

    #[test]
    fn file_uri_escapes() {
        assert_eq!(
            file_uri(Path::new("/h/My Shots/a#1.png")),
            "file:///h/My%20Shots/a%231.png"
        );
    }
}
