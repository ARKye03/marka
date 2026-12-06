use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub name: String,
}

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

fn in_path(bin: &str) -> bool {
    if bin.starts_with('/') {
        return Path::new(bin).exists();
    }
    env("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).exists()))
}

pub fn installed() -> bool {
    static INSTALLED: OnceLock<bool> = OnceLock::new();
    *INSTALLED.get_or_init(|| in_path("uwsm"))
}

fn split_dirs(key: &str, default: &str) -> Vec<PathBuf> {
    std::env::split_paths(&env(key).unwrap_or_else(|| default.into())).collect()
}

/// (config home, config dirs, data dirs), user dir first.
pub fn xdg_dirs() -> (PathBuf, Vec<PathBuf>, Vec<PathBuf>) {
    let home = env("HOME").map(PathBuf::from).unwrap_or_default();
    let config_home = env("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from);
    let data_home = env("XDG_DATA_HOME").map_or_else(|| home.join(".local/share"), PathBuf::from);
    let mut config = vec![config_home.clone()];
    config.extend(split_dirs("XDG_CONFIG_DIRS", "/etc/xdg"));
    let mut data = vec![data_home];
    data.extend(split_dirs("XDG_DATA_DIRS", "/usr/local/share:/usr/share"));
    (config_home, config, data)
}

fn parse_session(id: String, text: &str) -> Option<Session> {
    let (mut name, mut hidden, mut try_exec) = (None, false, None);
    let mut in_entry = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
        } else if in_entry && let Some((k, v)) = line.split_once('=') {
            let v = v.trim();
            match k.trim() {
                "Name" => name = Some(v.to_owned()),
                "Hidden" | "NoDisplay" => hidden |= v == "true",
                "TryExec" => try_exec = Some(v.to_owned()),
                _ => {}
            }
        }
    }
    if hidden || try_exec.is_some_and(|t| !in_path(&t)) {
        return None;
    }
    Some(Session { name: name?, id })
}

/// A hidden entry in an earlier dir still masks later ones, as in the XDG spec.
pub fn sessions(data_dirs: &[PathBuf]) -> Vec<Session> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for dir in data_dirs {
        let Ok(rd) = std::fs::read_dir(dir.join("wayland-sessions")) else {
            continue;
        };
        let mut files: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        files.sort();
        for path in files {
            let Some(id) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".desktop"))
            else {
                continue;
            };
            if !seen.insert(id.to_owned()) {
                continue;
            }
            if let Some(s) = std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| parse_session(id.to_owned(), &t))
            {
                out.push(s);
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn default_id(config_dirs: &[PathBuf], data_dirs: &[PathBuf]) -> Option<String> {
    let text = config_dirs
        .iter()
        .chain(data_dirs)
        .map(|d| d.join("uwsm/default-id"))
        .find(|p| p.is_file())
        .and_then(|p| std::fs::read_to_string(p).ok())?;
    text.replace('\r', "\n")
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_owned)
}

pub fn set_default_id(config_home: &Path, id: &str) -> io::Result<()> {
    let dir = config_home.join("uwsm");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("default-id"), format!("{id}\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn write_id(root: &Path, text: &str) {
        fs::create_dir_all(root.join("uwsm")).unwrap();
        fs::write(root.join("uwsm/default-id"), text).unwrap();
    }

    fn write_session(root: &Path, file: &str, body: &str) {
        let dir = root.join("wayland-sessions");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(file), format!("[Desktop Entry]\n{body}\n")).unwrap();
    }

    #[test]
    fn default_id_first_nonempty_line() {
        let d = tempdir().unwrap();
        write_id(d.path(), "\r\n  hyprland-uwsm  \r\n");
        assert_eq!(
            default_id(&[d.path().into()], &[]),
            Some("hyprland-uwsm".into())
        );
    }

    #[test]
    fn default_id_config_beats_data() {
        let (c, d) = (tempdir().unwrap(), tempdir().unwrap());
        write_id(c.path(), "from-config\n");
        write_id(d.path(), "from-data\n");
        assert_eq!(
            default_id(&[c.path().into()], &[d.path().into()]),
            Some("from-config".into())
        );
    }

    #[test]
    fn default_id_missing_is_none() {
        let d = tempdir().unwrap();
        assert_eq!(default_id(&[d.path().into()], &[d.path().into()]), None);
    }

    #[test]
    fn set_default_id_round_trips() {
        let d = tempdir().unwrap();
        set_default_id(d.path(), "fht-compositor").unwrap();
        assert_eq!(
            default_id(&[d.path().into()], &[]),
            Some("fht-compositor".into())
        );
        assert_eq!(
            fs::read(d.path().join("uwsm/default-id")).unwrap(),
            b"fht-compositor\n"
        );
    }

    #[test]
    fn sessions_skip_hidden_nodisplay_and_dedup() {
        let (user, sys) = (tempdir().unwrap(), tempdir().unwrap());
        write_session(user.path(), "a.desktop", "Name=A user");
        write_session(sys.path(), "a.desktop", "Name=A sys");
        write_session(sys.path(), "b.desktop", "Name=B\nNoDisplay=true");
        write_session(sys.path(), "c.desktop", "Name=C\nTryExec=/nonexistent");
        assert_eq!(
            sessions(&[user.path().into(), sys.path().into()]),
            [Session {
                id: "a".into(),
                name: "A user".into()
            }]
        );
    }
}
