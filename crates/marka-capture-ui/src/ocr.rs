use std::io;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use gpui::{App, AppContext as _, Task};
use image::DynamicImage;
use image::imageops::{FilterType, resize};
use marka_capture::desktop::Note;
use marka_capture::tool;
use marka_i18n::{Msg, tr};
use marka_system::{BUS_TIMEOUT, bounded};
use smol::io::AsyncWriteExt;
use smol::process::Command;

use crate::actions::notify;
use crate::services::state;

const OCR_LIMIT: Duration = Duration::from_secs(30);
const PREVIEW_CHARS: usize = 200;
/// Wider shots are slow enough to read as they are.
const MAX_SCALED_WIDTH: u32 = 2560;

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Copied(String),
    Empty,
    Missing,
    Failed(String),
}

/// The installed languages as `-l` wants them, from the output of `--list-langs`.
fn langs(list: &str) -> Option<String> {
    let found: Vec<_> = list
        .lines()
        .skip(1)
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.contains('/') && !matches!(*l, "osd" | "equ"))
        .collect();
    (!found.is_empty()).then(|| found.join("+"))
}

/// Greyscale at 2×, as binary PGM: Tesseract misses small UI text at its original size.
fn prepare(img: &DynamicImage) -> Vec<u8> {
    let mut grey = img.to_luma8();
    let (w, h) = grey.dimensions();
    if w <= MAX_SCALED_WIDTH {
        grey = resize(&grey, w * 2, h * 2, FilterType::Triangle);
    }
    let mut pgm = format!("P5\n{} {}\n255\n", grey.width(), grey.height()).into_bytes();
    pgm.extend_from_slice(grey.as_raw());
    pgm
}

/// Notification bodies are parsed as markup.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn preview(text: &str) -> String {
    match text.char_indices().nth(PREVIEW_CHARS) {
        Some((end, _)) => escape(&text[..end]) + "…",
        None => escape(text),
    }
}

fn note(o: &Outcome) -> Note {
    let (summary, body) = match o {
        Outcome::Copied(text) => (Msg::CaptureTextCopied, preview(text)),
        Outcome::Empty => (Msg::CaptureNoText, String::new()),
        Outcome::Missing => (Msg::CaptureOcrFailed, tr(Msg::CaptureOcrMissing).into()),
        Outcome::Failed(e) => (Msg::CaptureOcrFailed, escape(e)),
    };
    Note {
        summary: tr(summary).into(),
        body,
        image: None,
        file_actions: false,
    }
}

async fn run(cmd: &mut Command, input: &[u8]) -> io::Result<Output> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stdin = child.stdin.take();
    let feed = async {
        if let Some(mut stdin) = stdin {
            // A program that quits early breaks the pipe; its exit status says why.
            stdin.write_all(input).await.ok();
            stdin.close().await.ok();
        }
    };
    smol::future::zip(feed, child.output()).await.1
}

fn outcome(out: &Output) -> Outcome {
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let last = err.lines().rev().map(str::trim).find(|l| !l.is_empty());
        return Outcome::Failed(last.map_or_else(|| out.status.to_string(), str::to_owned));
    }
    match String::from_utf8_lossy(&out.stdout).trim() {
        "" => Outcome::Empty,
        text => Outcome::Copied(text.to_owned()),
    }
}

async fn recognise(bin: &Path, shot: &Path) -> Result<Outcome, String> {
    let list = run(Command::new(bin).arg("--list-langs"), &[])
        .await
        .map_err(|e| e.to_string())?;
    if !list.status.success() {
        return Ok(outcome(&list));
    }
    let Some(langs) = langs(&String::from_utf8_lossy(&list.stdout)) else {
        return Ok(Outcome::Missing);
    };
    let shot = shot.to_owned();
    let pgm = smol::unblock(move || image::open(shot).map(|img| prepare(&img)))
        .await
        .map_err(|e| e.to_string())?;
    run(Command::new(bin).args(["-", "-", "-l", &langs]), &pgm)
        .await
        .map(|out| outcome(&out))
        .map_err(|e| e.to_string())
}

async fn read(bin: &Path, shot: &Path) -> Outcome {
    bounded(OCR_LIMIT, recognise(bin, shot))
        .await
        .unwrap_or_else(Outcome::Failed)
}

pub(crate) fn copy_text(cx: &mut App, path: PathBuf) {
    let reading = cx.background_spawn(async move {
        match tool::locate("tesseract") {
            Some(bin) => read(&bin, &path).await,
            None => Outcome::Missing,
        }
    });
    deliver(cx, reading);
}

/// Results land in click order, so a slow shot can't overwrite the text of a later one.
fn deliver(cx: &mut App, reading: Task<Outcome>) {
    let capture = state(cx);
    let clipboard = capture.read(cx).clipboard.clone();
    let previous = capture.update(cx, |c, _| c.copying_text.take());
    let task = cx.spawn(async move |cx| {
        let mut outcome = reading.await;
        if let Some(previous) = previous {
            previous.await;
        }
        if let Outcome::Copied(text) = &outcome {
            let put = match clipboard {
                Some(c) => {
                    bounded(
                        BUS_TIMEOUT,
                        c.put("text/plain;charset=utf-8", text.as_bytes()),
                    )
                    .await
                }
                None => Err(tr(Msg::ColourpickerClipboardUnavailable).to_owned()),
            };
            if let Err(e) = put {
                outcome = Outcome::Failed(e);
            }
        }
        if let Outcome::Failed(e) = &outcome {
            log::warn!("capture: copy text: {e}");
        }
        cx.update(|cx| notify(cx, note(&outcome), None));
    });
    capture.update(cx, |c, _| c.copying_text = Some(task));
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use image::{GrayImage, RgbaImage};
    use marka_i18n::{Lang, with_lang};

    use super::*;
    use crate::services::{Capture, State};

    #[test]
    fn langs_from_list() {
        let head = "List of available languages in \"/usr/share/tessdata/\" (3):\n";
        assert_eq!(
            langs(&format!("{head}eng\nosd\nspa\n")).as_deref(),
            Some("eng+spa")
        );
        assert_eq!(
            langs(&format!("{head}equ\nscript/Latin\nspa\n")).as_deref(),
            Some("spa")
        );
        assert_eq!(langs(&format!("{head}osd\n")), None);
        assert_eq!(langs(""), None);
    }

    #[test]
    fn prepare_scales_small_shots() {
        let head = b"P5\n8 6\n255\n";
        let small = prepare(&DynamicImage::ImageRgba8(RgbaImage::new(4, 3)));
        assert_eq!(&small[..head.len()], head);
        assert_eq!(small.len(), head.len() + 48);

        let head = b"P5\n2561 1\n255\n";
        let wide = prepare(&DynamicImage::ImageLuma8(GrayImage::new(2561, 1)));
        assert_eq!(&wide[..head.len()], head);
        assert_eq!(wide.len(), head.len() + 2561);
    }

    #[test]
    fn preview_escapes_and_truncates() {
        assert_eq!(preview("a <b> & c"), "a &lt;b&gt; &amp; c");
        assert_eq!(preview(&"x".repeat(200)), "x".repeat(200));
        assert_eq!(preview(&"x".repeat(300)), format!("{}…", "x".repeat(200)));
        assert_eq!(
            preview(&"&".repeat(201)),
            format!("{}…", "&amp;".repeat(200))
        );
    }

    #[test]
    fn notes_for_each_outcome() {
        let check = |outcome: Outcome, summary: &str, body: &str| {
            let n = note(&outcome);
            assert_eq!((n.summary.as_str(), n.body.as_str()), (summary, body));
            assert!(n.image.is_none() && !n.file_actions);
        };
        let failed = || Outcome::Failed("bad <x>".into());
        check(Outcome::Copied("a<b".into()), "Text copied", "a&lt;b");
        check(Outcome::Empty, "No text found", "");
        check(
            Outcome::Missing,
            "Could not read the text",
            "Install tesseract and a language pack such as tesseract-data-eng",
        );
        check(failed(), "Could not read the text", "bad &lt;x&gt;");
        with_lang(Lang::Es, || {
            check(Outcome::Copied("a".into()), "Texto copiado", "a");
            check(Outcome::Empty, "No se encontró texto", "");
            check(
                Outcome::Missing,
                "No se pudo leer el texto",
                "Instala tesseract y un paquete de idioma como tesseract-data-spa",
            );
            check(failed(), "No se pudo leer el texto", "bad &lt;x&gt;");
        });
    }

    #[gpui::test]
    fn a_later_copy_waits_for_the_earlier_one(cx: &mut TestAppContext) {
        let (done, wait) = smol::channel::bounded::<()>(1);
        cx.update(|cx| {
            let capture = cx.new(|_| Capture::new(Default::default(), None));
            cx.set_global(State(capture));
            let slow = cx.background_spawn(async move {
                wait.recv().await.ok();
                Outcome::Empty
            });
            deliver(cx, slow);
            deliver(cx, Task::ready(Outcome::Empty));
        });
        let finished = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                let task = &state(cx).read(cx).copying_text;
                task.as_ref().unwrap().is_ready()
            })
        };
        cx.run_until_parked();
        assert!(!finished(cx));
        done.try_send(()).unwrap();
        cx.run_until_parked();
        assert!(finished(cx));
    }

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/fixtures/text.png")
    }

    #[test]
    #[ignore = "needs tesseract"]
    fn reads_real_text() {
        let bin = tool::locate("tesseract").unwrap();
        let Outcome::Copied(text) = smol::block_on(read(&bin, &fixture())) else {
            panic!("no text");
        };
        assert!(text.contains("cargo run"), "{text}");
        assert!(text.contains("capture"), "{text}");
        assert_eq!(text, text.trim());
    }

    fn sh(script: &str, input: &[u8]) -> Outcome {
        outcome(&smol::block_on(run(Command::new("/bin/sh").args(["-c", script]), input)).unwrap())
    }

    #[test]
    fn outcome_follows_how_the_program_ended() {
        assert_eq!(
            sh("cat; printf '\\n\\f'", b" hi"),
            Outcome::Copied("hi".into())
        );
        assert_eq!(sh("printf ' \\n\\f'", b""), Outcome::Empty);
        assert_eq!(sh("exit 3", b""), Outcome::Failed("exit status: 3".into()));
    }

    #[test]
    fn a_broken_install_is_not_reported_as_missing() {
        assert_eq!(
            smol::block_on(read(Path::new("/bin/false"), &fixture())),
            Outcome::Failed("exit status: 1".into())
        );
    }

    #[test]
    fn large_input_neither_deadlocks_nor_hides_an_early_exit() {
        let big = vec![b'x'; 1 << 20];
        assert_eq!(
            sh("cat", &big),
            Outcome::Copied(String::from_utf8(big.clone()).unwrap())
        );
        assert_eq!(
            sh("echo one >&2; echo two >&2; exit 1", &big),
            Outcome::Failed("two".into())
        );
    }
}
