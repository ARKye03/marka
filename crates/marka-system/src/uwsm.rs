use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use zbus::Connection;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub name: String,
}

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

fn executable(p: &Path) -> bool {
    p.is_file() && rustix::fs::access(p, rustix::fs::Access::EXEC_OK).is_ok()
}

/// Looks up a bare name on `PATH`; anything else is taken relative to `cwd`.
pub fn find_program(bin: &str, cwd: &Path) -> Option<PathBuf> {
    if bin.contains('/') {
        return Some(cwd.join(bin)).filter(|p| executable(p));
    }
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/bin:/usr/bin".into());
    std::env::split_paths(&path)
        .map(|d| cwd.join(d).join(bin))
        .find(|p| executable(p))
}

fn in_path(bin: &str) -> bool {
    find_program(bin, Path::new("")).is_some()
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

/// First Exec token only: quotes are honoured, field codes and escapes are not.
fn exec_program(exec: &str) -> &str {
    let exec = exec.trim();
    match exec.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(""),
        None => exec.split_whitespace().next().unwrap_or(""),
    }
}

fn parse_session(id: String, text: &str) -> Option<Session> {
    let (mut name, mut hidden, mut try_exec, mut exec) = (None, false, None, None);
    let mut in_entry = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
        } else if in_entry && let Some((k, v)) = line.split_once('=') {
            let v = v.trim();
            match k.trim() {
                "Name" => name = Some(v.to_owned()),
                "Hidden" => hidden = matches!(v, "true" | "True"),
                "TryExec" => try_exec = Some(v.to_owned()),
                "Exec" => exec = Some(v.to_owned()),
                _ => {}
            }
        }
    }
    let exec = exec.filter(|e| !e.is_empty())?;
    if hidden || try_exec.is_some_and(|t| !in_path(&t)) || !in_path(exec_program(&exec)) {
        return None;
    }
    Some(Session { name: name?, id })
}

fn is_entry_id(id: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let Some(head) = id.strip_suffix("desktop") else {
        return false;
    };
    let mut chars = head.chars();
    chars.next_back().is_some()
        && chars.next().is_some_and(word)
        && chars.all(|c| word(c) || c == '.' || c == '-')
}

const MAX_DEPTH: usize = 8;

/// Like `uwsm select`: subdirs are walked, ids are the relative path joined with '-'.
fn collect(root: &Path, dir: &Path, depth: usize, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    paths.sort();
    let (dirs, files): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| p.is_dir());
    for path in files {
        let id = path
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .map(|r| r.replace('/', "-"));
        if let Some(id) = id.filter(|i| i.ends_with(".desktop") && is_entry_id(i)) {
            out.push((id, path));
        }
    }
    if depth < MAX_DEPTH {
        for d in dirs {
            collect(root, &d, depth + 1, out);
        }
    }
}

/// Session ids are `uwsm select` entry ids, `.desktop` suffix included. First dir wins per id.
/// shortcut: no full desktop-entry validation as uwsm does, only Hidden, TryExec and Exec checks.
pub fn sessions(data_dirs: &[PathBuf]) -> Vec<Session> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for dir in data_dirs {
        let root = dir.join("wayland-sessions");
        let mut found = Vec::new();
        collect(&root, &root, 0, &mut found);
        for (id, path) in found {
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Some(s) = std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| parse_session(id, &t))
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

pub const SERVICES: [&str; 5] = [
    "marka.service",
    "marka-clip.service",
    "marka-wall.service",
    "marka-idle.service",
    "marka-cal.service",
];

const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";

type UnitRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    zbus::zvariant::OwnedObjectPath,
    u32,
    String,
    zbus::zvariant::OwnedObjectPath,
);

async fn manager<B>(conn: &Connection, method: &str, body: &B) -> zbus::Result<zbus::Message>
where
    B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
{
    conn.call_method(Some(SYSTEMD), SYSTEMD_PATH, Some(MANAGER), method, body)
        .await
}

// Slices/Vecs, not arrays: fixed-size arrays serialize as D-Bus structs.
fn session_args() -> (&'static [&'static str], &'static [&'static str]) {
    (&["active", "activating"], &["wayland-wm@*.service"])
}

fn enable_args(unit: &str) -> (Vec<&str>, bool, bool) {
    (vec![unit], false, true)
}

fn disable_args(unit: &str) -> (Vec<&str>, bool) {
    (vec![unit], false)
}

async fn wm_units_active(conn: &Connection) -> zbus::Result<bool> {
    let reply = manager(conn, "ListUnitsByPatterns", &session_args()).await?;
    Ok(!reply.body().deserialize::<Vec<UnitRow>>()?.is_empty())
}

pub async fn session_active(conn: &Connection) -> bool {
    match wm_units_active(conn).await {
        Ok(active) => active,
        Err(e) => {
            log::debug!("uwsm session detection failed: {e}");
            false
        }
    }
}

pub fn enabled_state(s: &str) -> bool {
    matches!(s, "enabled" | "enabled-runtime" | "linked" | "alias")
}

pub async fn unit_enabled(conn: &Connection, unit: &str) -> zbus::Result<bool> {
    let reply = manager(conn, "GetUnitFileState", &(unit,)).await?;
    Ok(enabled_state(&reply.body().deserialize::<String>()?))
}

pub async fn set_unit_enabled(conn: &Connection, unit: &str, on: bool) -> zbus::Result<()> {
    if on {
        manager(conn, "EnableUnitFiles", &enable_args(unit)).await?;
    } else {
        manager(conn, "DisableUnitFiles", &disable_args(unit)).await?;
    }
    manager(conn, "Reload", &()).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::tempdir;

    #[test]
    fn find_program_skips_files_this_user_cannot_execute() {
        let d = tempdir().unwrap();
        let bin = d.path().join("tool");
        fs::write(&bin, "").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o611)).unwrap();
        assert_eq!(find_program("./tool", d.path()), None);
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(find_program("./tool", d.path()).is_some());
    }

    fn write_id(root: &Path, text: &str) {
        fs::create_dir_all(root.join("uwsm")).unwrap();
        fs::write(root.join("uwsm/default-id"), text).unwrap();
    }

    fn write_session(root: &Path, file: &str, body: &str) {
        let path = root.join("wayland-sessions").join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("[Desktop Entry]\n{body}\n")).unwrap();
    }

    #[test]
    fn enabled_state_maps() {
        for s in ["enabled", "enabled-runtime", "linked", "alias"] {
            assert!(enabled_state(s), "{s}");
        }
        for s in ["disabled", "static", "masked", ""] {
            assert!(!enabled_state(s), "{s}");
        }
    }

    #[test]
    fn method_args_are_arrays_not_structs() {
        use zbus::zvariant::DynamicType;
        let sig = |a: &dyn DynamicType| a.signature().to_string();
        assert_eq!(sig(&session_args()), "(asas)");
        assert_eq!(session_args().0, ["active", "activating"]);
        assert_eq!(sig(&enable_args("u")), "(asbb)");
        assert_eq!(sig(&disable_args("u")), "(asb)");
    }

    #[test]
    #[ignore = "needs a systemd user session bus"]
    fn live_session_active_answers() {
        smol::block_on(async {
            let conn = zbus::Connection::session().await.unwrap();
            let r = wm_units_active(&conn).await;
            println!("wm_units_active: {r:?}");
            assert!(r.is_ok());
        })
    }

    #[test]
    fn default_id_first_nonempty_line() {
        let d = tempdir().unwrap();
        write_id(d.path(), "\r\n  hyprland-uwsm.desktop  \r\n");
        assert_eq!(
            default_id(&[d.path().into()], &[]),
            Some("hyprland-uwsm.desktop".into())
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
        set_default_id(d.path(), "fht-compositor.desktop").unwrap();
        assert_eq!(
            default_id(&[d.path().into()], &[]),
            Some("fht-compositor.desktop".into())
        );
        assert_eq!(
            fs::read(d.path().join("uwsm/default-id")).unwrap(),
            b"fht-compositor.desktop\n"
        );
    }

    #[test]
    fn sessions_skip_hidden_missing_exec_and_dedup() {
        let (user, sys) = (tempdir().unwrap(), tempdir().unwrap());
        write_session(user.path(), "a.desktop", "Name=A user\nExec=sh");
        write_session(sys.path(), "a.desktop", "Name=A sys\nExec=sh");
        write_session(sys.path(), "b.desktop", "Name=B\nExec=sh\nHidden=true");
        write_session(
            sys.path(),
            "c.desktop",
            "Name=C\nExec=sh\nTryExec=/nonexistent",
        );
        write_session(sys.path(), "d.desktop", "Name=D\nExec=/nonexistent --x");
        write_session(sys.path(), "e.desktop", "Name=E");
        write_session(sys.path(), "f.desktop", "Name=F\nExec=sh\nNoDisplay=true");
        assert_eq!(
            sessions(&[user.path().into(), sys.path().into()]),
            [
                Session {
                    id: "a.desktop".into(),
                    name: "A user".into()
                },
                Session {
                    id: "f.desktop".into(),
                    name: "F".into()
                },
            ]
        );
    }

    #[test]
    fn sessions_walk_subdirs_and_reject_bad_ids() {
        let d = tempdir().unwrap();
        write_session(d.path(), "sub/x.desktop", "Name=X\nExec=sh");
        write_session(d.path(), "-bad.desktop", "Name=Bad\nExec=sh");
        write_session(d.path(), "ok.desktop.bak", "Name=Bak\nExec=sh");
        assert_eq!(
            sessions(&[d.path().into()]),
            [Session {
                id: "sub-x.desktop".into(),
                name: "X".into()
            }]
        );
    }
}
