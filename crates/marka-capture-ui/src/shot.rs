use marka_i18n::{Msg, tr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, RenderImage};
use marka_capture::desktop::Note;
use marka_capture::encode::{self, Level, fits_clipboard};
use marka_capture::files::screenshot_path;
use marka_capture::frame::Frame;
use marka_capture::options::SaveTo;
use marka_system::{Clipboard, bounded};

use crate::services::state;
use crate::{actions, thumbnail};

const CLIPBOARD_LIMIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipResult {
    Copied,
    TooLarge,
    Failed(String),
    Skipped,
}

pub struct Outcome {
    pub saved: Result<Option<PathBuf>, String>,
    pub clipboard: ClipResult,
}

/// Clipboard-only never loses a shot: the file is written unless the copy succeeded.
pub fn decide(save: SaveTo, clip: &ClipResult) -> bool {
    match save {
        SaveTo::Folder => true,
        SaveTo::ClipboardOnly => *clip != ClipResult::Copied,
    }
}

pub fn note(o: &Outcome, save: SaveTo) -> Note {
    match &o.saved {
        Err(e) => Note {
            summary: tr(Msg::CaptureShotNotSaved).into(),
            body: e.clone(),
            image: None,
            file_actions: false,
        },
        Ok(None) => Note {
            summary: tr(Msg::CaptureShotCopied).into(),
            body: tr(Msg::CaptureCopiedBody).into(),
            image: None,
            file_actions: false,
        },
        Ok(Some(path)) => {
            let mut body = path.display().to_string();
            let extra = match (&o.clipboard, save) {
                (ClipResult::TooLarge, _) => Some(tr(Msg::CaptureTooLarge)),
                (ClipResult::Failed(_) | ClipResult::Skipped, SaveTo::ClipboardOnly) => {
                    Some(tr(Msg::CaptureClipFallback))
                }
                _ => None,
            };
            if let Some(extra) = extra {
                body.push('\n');
                body.push_str(extra);
            }
            Note {
                summary: tr(Msg::CaptureShotSaved).into(),
                body,
                image: Some(path.clone()),
                file_actions: true,
            }
        }
    }
}

pub fn finish(frame: Frame, cx: &mut App) {
    let (save, clipboard) = {
        let c = state(cx).read(cx);
        (c.options.save, c.clipboard.clone())
    };
    cx.spawn(async move |cx| {
        let (outcome, image) = cx
            .background_executor()
            .spawn(process(frame, save, clipboard))
            .await;
        if let Err(e) = &outcome.saved {
            log::warn!("capture: {e}");
        }
        if let ClipResult::Failed(e) = &outcome.clipboard {
            log::warn!("capture: clipboard: {e}");
        }
        let note = note(&outcome, save);
        let path = outcome.saved.ok().flatten();
        cx.update(|cx| {
            if let (Some(image), Some(path)) = (image, &path) {
                thumbnail::show(cx, image, path.clone());
            }
            actions::notify(cx, note, path);
        });
    })
    .detach();
}

async fn process(
    frame: Frame,
    save: SaveTo,
    clipboard: Option<Arc<Clipboard>>,
) -> (Outcome, Option<Arc<RenderImage>>) {
    let clipboard = copy(&frame, clipboard).await;
    let saved = if decide(save, &clipboard) {
        write(&frame).map(Some)
    } else {
        Ok(None)
    };
    let image = match saved {
        Ok(Some(_)) => thumbnail::render_image(&frame).map(Arc::new),
        _ => None,
    };
    (Outcome { saved, clipboard }, image)
}

async fn copy(frame: &Frame, clipboard: Option<Arc<Clipboard>>) -> ClipResult {
    let Some(clipboard) = clipboard else {
        return ClipResult::Skipped;
    };
    let png = match encode::png(frame, Level::Clipboard) {
        Ok(p) => p,
        Err(e) => return ClipResult::Failed(e.to_string()),
    };
    if !fits_clipboard(png.len()) {
        return ClipResult::TooLarge;
    }
    match bounded(CLIPBOARD_LIMIT, clipboard.put("image/png", &png)).await {
        Ok(_) => ClipResult::Copied,
        Err(e) => ClipResult::Failed(e),
    }
}

fn write(frame: &Frame) -> Result<PathBuf, String> {
    let path = screenshot_path(chrono::Local::now().naive_local()).map_err(|e| e.to_string())?;
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    let png = encode::png(frame, Level::File).map_err(fail)?;
    std::fs::write(&path, png).map_err(fail)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(clipboard: ClipResult) -> Outcome {
        Outcome {
            saved: Ok(Some(PathBuf::from("/s/a.png"))),
            clipboard,
        }
    }

    #[test]
    fn clipboard_only_fallback_saves() {
        let failed = ClipResult::Failed("x".into());
        for clip in [&failed, &ClipResult::TooLarge, &ClipResult::Skipped] {
            assert!(decide(SaveTo::ClipboardOnly, clip));
        }
        assert!(!decide(SaveTo::ClipboardOnly, &ClipResult::Copied));
        for clip in [&failed, &ClipResult::TooLarge, &ClipResult::Copied] {
            assert!(decide(SaveTo::Folder, clip));
        }
    }

    #[test]
    fn note_texts_follow_language() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            let n = note(&saved(ClipResult::TooLarge), SaveTo::Folder);
            assert_eq!(n.summary, "Captura guardada");
            assert_eq!(n.body, "/s/a.png\nDemasiado grande para el portapapeles");
            let n = note(
                &Outcome {
                    saved: Ok(None),
                    clipboard: ClipResult::Copied,
                },
                SaveTo::ClipboardOnly,
            );
            assert_eq!(n.summary, "Captura copiada");
            assert_eq!(n.body, "Copiada al portapapeles");
        });
    }

    #[test]
    fn note_texts() {
        let n = note(&saved(ClipResult::Copied), SaveTo::Folder);
        assert_eq!(n.summary, "Screenshot saved");
        assert_eq!(n.body, "/s/a.png");
        assert_eq!(n.image, Some(PathBuf::from("/s/a.png")));
        assert!(n.file_actions);

        let n = note(&saved(ClipResult::TooLarge), SaveTo::Folder);
        assert_eq!(n.body, "/s/a.png\nToo large for the clipboard");
        assert!(n.file_actions);

        let n = note(&saved(ClipResult::Skipped), SaveTo::ClipboardOnly);
        assert_eq!(n.body, "/s/a.png\nClipboard unavailable, saved to folder");

        let n = note(
            &Outcome {
                saved: Err("/s/a.png: disk full".into()),
                clipboard: ClipResult::Copied,
            },
            SaveTo::Folder,
        );
        assert_eq!(n.summary, "Screenshot not saved");
        assert_eq!(n.body, "/s/a.png: disk full");
        assert!(!n.file_actions && n.image.is_none());

        let n = note(
            &Outcome {
                saved: Ok(None),
                clipboard: ClipResult::Copied,
            },
            SaveTo::ClipboardOnly,
        );
        assert_eq!(n.summary, "Screenshot copied");
        assert_eq!(n.body, "Copied to the clipboard");
        assert!(!n.file_actions && n.image.is_none());
    }
}
