use std::path::{Path, PathBuf};

use crate::Kind;

// Stale HYPRLAND_INSTANCE_SIGNATURE leaks into other sessions, so Hyprland must prove its socket exists.
pub(crate) fn pick(
    hypr_sock: Option<&Path>,
    fht_sock: Option<&Path>,
    exists: impl Fn(&Path) -> bool,
) -> Option<Kind> {
    if hypr_sock.is_some_and(&exists) {
        Some(Kind::Hyprland)
    } else if fht_sock.is_some_and(&exists) {
        Some(Kind::Fht)
    } else {
        None
    }
}

// systemd/uwsm services never see FHTC_SOCKET_PATH; fht names its socket fhtc-<pid>-<WAYLAND_DISPLAY>.socket.
pub(crate) fn find_fht_socket(
    runtime_dir: &Path,
    display: &str,
    alive: impl Fn(u32) -> bool,
) -> Option<PathBuf> {
    std::fs::read_dir(runtime_dir)
        .ok()?
        .flatten()
        .find_map(|e| {
            let name = e.file_name();
            let pid = name
                .to_str()?
                .strip_prefix("fhtc-")?
                .strip_suffix(".socket")?
                .strip_suffix(display)?
                .strip_suffix('-')?
                .parse()
                .ok()?;
            alive(pid).then(|| e.path())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_live_fht_socket_for_display() {
        let dir = tempfile::tempdir().unwrap();
        for n in [
            "fhtc-1-wayland-1.socket",
            "fhtc-2-wayland-2.socket",
            "fhtc-3-wayland-1.socket",
        ] {
            std::fs::write(dir.path().join(n), "").unwrap();
        }
        let got = find_fht_socket(dir.path(), "wayland-1", |pid| pid == 3);
        assert_eq!(got, Some(dir.path().join("fhtc-3-wayland-1.socket")));
        assert_eq!(find_fht_socket(dir.path(), "wayland-1", |_| false), None);
    }

    #[test]
    fn hyprland_when_its_socket_exists() {
        let (h, f) = (Path::new("/h"), Path::new("/f"));
        assert_eq!(pick(Some(h), Some(f), |_| true), Some(Kind::Hyprland));
    }
    #[test]
    fn stale_hyprland_env_picks_fht() {
        let (h, f) = (Path::new("/h"), Path::new("/f"));
        assert_eq!(pick(Some(h), Some(f), |p| p == f), Some(Kind::Fht));
    }
    #[test]
    fn none_when_nothing_exists() {
        let (h, f) = (Path::new("/h"), Path::new("/f"));
        assert_eq!(pick(Some(h), Some(f), |_| false), None);
        assert_eq!(pick(None, None, |_| true), None);
    }
}
