use std::ffi::OsStr;
use std::path::PathBuf;

use ashpd::desktop::file_chooser::OpenFileRequest;
use marka_i18n::{Msg, tr};

const IMAGE_EXTENSIONS: [&str; 8] = ["png", "jpg", "jpeg", "webp", "gif", "svg", "svgz", "jxl"];

pub(crate) fn image_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    paths
        .into_iter()
        .filter(|p| {
            p.extension()
                .and_then(OsStr::to_str)
                .is_some_and(|e| IMAGE_EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
        })
        .collect()
}

/// Asks the portal directly, with no parent window: gpui's picker exports the
/// focused surface through xdg-foreign, and exporting a layer surface is a protocol
/// error that drops marka's whole Wayland connection.
pub(crate) async fn pick() -> ashpd::Result<Option<Vec<PathBuf>>> {
    let request = OpenFileRequest::default()
        .title(tr(Msg::PrefsWallpaperSet))
        .accept_label(tr(Msg::PrefsWallpaperSet))
        .multiple(true)
        .send()
        .await?;
    match request.response() {
        Ok(files) => Ok(Some(
            files
                .uris()
                .iter()
                .filter_map(|u| url::Url::parse(u.as_str()).ok()?.to_file_path().ok())
                .collect(),
        )),
        Err(ashpd::Error::Response(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_paths_filters_extensions() {
        let p = |v: &[&str]| v.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(
            image_paths(p(&["a.PNG", "b.txt", "c.jpeg", "d", "e.JXL", "f.svg"])),
            p(&["a.PNG", "c.jpeg", "e.JXL", "f.svg"])
        );
        assert!(image_paths(vec![]).is_empty());
    }
}
