use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use smol::process::Command;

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

/// `wl-copy` asks `xdg-mime` for the type and offers the PNG as plain text without it. The type is
/// only forced then, because Satty copies file paths with the same command.
fn copy_command(has_xdg_mime: bool) -> &'static str {
    if has_xdg_mime {
        "wl-copy"
    } else {
        "wl-copy --type image/png"
    }
}

pub fn args(shot: &Path, out: &Path, copy_command: &str) -> Vec<OsString> {
    vec![
        "-f".into(),
        shot.into(),
        "-o".into(),
        escape_percent(out.as_os_str()),
        // Overrides an `early-exit` in the user's config, which would quit after the copy, before the save.
        "--early-exit".into(),
        "save-as".into(),
        "--copy-command".into(),
        copy_command.into(),
        "--actions-on-enter".into(),
        "save-to-clipboard,save-to-file,exit".into(),
        "--actions-on-escape".into(),
        "exit".into(),
    ]
}

/// Runs Satty until it closes. Returns whether it got as far as starting.
async fn annotate(satty: &Path, shot: &Path) -> bool {
    let copy = copy_command(tool::locate("xdg-mime").is_some());
    let status = Command::new(satty)
        .args(args(shot, &output_path(shot), copy))
        .status()
        .await;
    match status {
        Ok(status) => {
            if !status.success() {
                log::warn!("capture: satty: {status}");
            }
            // 2: this version rejects our arguments. 127: a shared library is missing.
            !matches!(status.code(), Some(2 | 127))
        }
        Err(e) => {
            log::warn!("capture: satty: {e}");
            false
        }
    }
}

/// Opens the shot in Satty, or in the image viewer when Satty can't be started.
pub async fn open(shot: &Path) -> io::Result<()> {
    if let Some(satty) = tool::locate("satty")
        && annotate(&satty, shot).await
    {
        return Ok(());
    }
    xdg_open(shot).map(drop)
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
            args(
                Path::new("/s/a.png"),
                Path::new("/s/a_annotated.png"),
                "wl-copy"
            ),
            [
                "-f",
                "/s/a.png",
                "-o",
                "/s/a_annotated.png",
                "--early-exit",
                "save-as",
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
            "wl-copy",
        );
        assert_eq!(a[1], "/s/100%d/a.png");
        assert_eq!(a[3], "/s/100%%d/a_annotated.png");

        let raw = Path::new(OsStr::from_bytes(b"/s/\xff%/a_annotated.png"));
        assert_eq!(
            args(raw, raw, "wl-copy")[3].as_bytes(),
            b"/s/\xff%%/a_annotated.png"
        );
    }

    #[test]
    fn copy_command_sets_the_type_without_xdg_mime() {
        assert_eq!(copy_command(true), "wl-copy");
        assert_eq!(copy_command(false), "wl-copy --type image/png");
    }

    #[test]
    fn annotate_reports_whether_satty_started() {
        let d = tempfile::tempdir().unwrap();
        let shot = d.path().join("a.png");
        // `sh -f <shot>` runs the shot as a script, standing in for Satty's exit code.
        for (code, started) in [(0, true), (1, true), (2, false), (127, false)] {
            std::fs::write(&shot, format!("exit {code}")).unwrap();
            assert_eq!(
                smol::block_on(annotate(Path::new("/bin/sh"), &shot)),
                started,
                "{code}"
            );
        }
        assert!(!smol::block_on(annotate(&d.path().join("satty"), &shot)));
    }
}
