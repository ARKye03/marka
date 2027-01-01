use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use rustix::fs::{Access, access};

pub(crate) fn executable(p: &Path) -> bool {
    p.is_file() && access(p, Access::EXEC_OK).is_ok()
}

pub fn find(name: &str, exe_dir: Option<&Path>, path_var: Option<&OsStr>) -> Option<PathBuf> {
    exe_dir
        .into_iter()
        .map(Path::to_path_buf)
        .chain(path_var.into_iter().flat_map(std::env::split_paths))
        .map(|d| d.join(name))
        .find(|p| executable(p))
}

pub fn locate(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    find(
        name,
        exe.as_deref().and_then(Path::parent),
        std::env::var_os("PATH").as_deref(),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use super::*;

    pub(crate) fn fake_bin(dir: &Path, name: &str, mode: u32) {
        let p = dir.join(name);
        std::fs::write(&p, "").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn find_binary_prefers_exe_dir() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fake_bin(a.path(), "wl-screenrec", 0o755);
        fake_bin(b.path(), "wl-screenrec", 0o755);
        assert_eq!(
            find("wl-screenrec", Some(a.path()), Some(b.path().as_os_str())),
            Some(a.path().join("wl-screenrec"))
        );
    }

    #[test]
    fn find_binary_falls_back_to_path() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fake_bin(b.path(), "wl-screenrec", 0o755);
        let path = std::env::join_paths([a.path(), b.path()]).unwrap();
        assert_eq!(
            find("wl-screenrec", Some(a.path()), Some(&path)),
            Some(b.path().join("wl-screenrec"))
        );
    }

    #[test]
    fn find_binary_none() {
        let a = tempfile::tempdir().unwrap();
        assert_eq!(
            find("wl-screenrec", Some(a.path()), Some(a.path().as_os_str())),
            None
        );
        assert_eq!(find("wl-screenrec", None, None), None);
        fake_bin(a.path(), "wl-screenrec", 0o644);
        assert_eq!(find("wl-screenrec", Some(a.path()), None), None);
    }

    #[test]
    fn find_matches_only_the_given_name() {
        let a = tempfile::tempdir().unwrap();
        fake_bin(a.path(), "wl-screenrec", 0o755);
        assert_eq!(find("satty", Some(a.path()), None), None);
    }
}
