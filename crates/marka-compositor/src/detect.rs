use std::path::{Path, PathBuf};

use marka_hyprland::Hypr;

use crate::Kind;

pub fn detect() -> Option<Kind> {
    let hypr = Hypr::from_env().ok();
    let fht = std::env::var_os("FHTC_SOCKET_PATH").map(PathBuf::from);
    pick(
        hypr.as_ref().map(Hypr::request_socket),
        fht.as_deref(),
        Path::exists,
    )
}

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

#[cfg(test)]
mod tests {
    use super::*;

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
