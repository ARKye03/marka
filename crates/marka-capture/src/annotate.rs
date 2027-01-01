use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use smol::process::{Child, Command};

use crate::desktop::xdg_open;
use crate::files::unique;
use crate::tool;

pub fn output_path(shot: &Path) -> PathBuf {
    let stem = shot.file_stem().unwrap_or_default().to_string_lossy();
    let dir = shot.parent().unwrap_or(Path::new(""));
    unique(dir, &format!("{stem}_annotated.png"))
}

/// Satty expands strftime specifiers in `-o`, so a literal `%` has to be doubled.
fn escape_percent(p: &OsStr) -> OsString {
    let mut out = Vec::with_capacity(p.len());
    for &b in p.as_bytes() {
        out.push(b);
        if b == b'%' {
            out.push(b);
        }
    }
    OsString::from_vec(out)
}

pub fn args(shot: &Path, out: &Path) -> Vec<OsString> {
    vec![
        "-f".into(),
        shot.into(),
        "-o".into(),
        escape_percent(out.as_os_str()),
        "--copy-command".into(),
        "wl-copy".into(),
        "--actions-on-enter".into(),
        "save-to-clipboard,save-to-file,exit".into(),
        "--actions-on-escape".into(),
        "exit".into(),
    ]
}

/// Opens the shot in Satty, or in the image viewer when Satty can't be started.
pub fn open(shot: &Path) -> io::Result<Child> {
    if let Some(satty) = tool::locate("satty") {
        match Command::new(satty)
            .args(args(shot, &output_path(shot)))
            .spawn()
        {
            Ok(child) => return Ok(child),
            Err(e) => log::warn!("capture: satty: {e}"),
        }
    }
    xdg_open(shot)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use super::*;

    #[test]
    fn output_path_sits_beside_the_shot() {
        let d = tempfile::tempdir().unwrap();
        let shot = d.path().join("a.png");
        let first = d.path().join("a_annotated.png");
        assert_eq!(output_path(&shot), first);
        std::fs::write(&first, b"").unwrap();
        assert_eq!(output_path(&shot), d.path().join("a_annotated_2.png"));
    }

    #[test]
    fn args_for_satty() {
        assert_eq!(
            args(Path::new("/s/a.png"), Path::new("/s/a_annotated.png")),
            [
                "-f",
                "/s/a.png",
                "-o",
                "/s/a_annotated.png",
                "--copy-command",
                "wl-copy",
                "--actions-on-enter",
                "save-to-clipboard,save-to-file,exit",
                "--actions-on-escape",
                "exit",
            ]
        );
    }

    #[test]
    fn args_escape_percent_in_the_output() {
        let a = args(
            Path::new("/s/100%d/a.png"),
            Path::new("/s/100%d/a_annotated.png"),
        );
        assert_eq!(a[1], "/s/100%d/a.png");
        assert_eq!(a[3], "/s/100%%d/a_annotated.png");

        let raw = Path::new(OsStr::from_bytes(b"/s/\xff%/a_annotated.png"));
        assert_eq!(args(raw, raw)[3].as_bytes(), b"/s/\xff%%/a_annotated.png");
    }
}
