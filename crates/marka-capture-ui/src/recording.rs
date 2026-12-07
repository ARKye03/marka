use marka_i18n::{Msg, tr};
use std::time::Instant;

use gpui::App;
use marka_capture::desktop::Note;
use marka_capture::files::recording_path;
use marka_capture::record::{self, Outcome, Recording, Target};

use crate::actions;
use crate::phase::Phase;
use crate::services::state;

const KILLED: &str = "wl-screenrec did not stop; killed";
const NO_RECORDER: &str = "wl-screenrec not installed";

pub fn start(cx: &mut App, target: Target) {
    let capture = state(cx);
    let (options, bin, busy) = {
        let c = capture.read(cx);
        (
            c.options.clone(),
            c.recorder_bin.clone(),
            c.recording.is_some(),
        )
    };
    if busy {
        return log::warn!("capture: already recording");
    }
    let Some(bin) = bin else {
        return failed(cx, NO_RECORDER, tr(Msg::CaptureRecorderMissing).into());
    };
    let path = match recording_path(chrono::Local::now().naive_local()) {
        Ok(p) => p,
        Err(e) => return failed(cx, &e.to_string(), e.to_string()),
    };
    let args = record::args(&options, &target, &path);
    // PR_SET_PDEATHSIG fires when the spawning thread exits, so this must stay on the main thread.
    match Recording::start(&bin, args, path) {
        Ok((rec, exit)) => {
            capture.update(cx, |c, cx| {
                c.recording = Some(rec);
                c.stopping = false;
                let since = Instant::now();
                c.recording_since = Some(since);
                if !matches!(c.phase, Phase::Countdown { .. }) {
                    c.phase = Phase::Recording { since };
                }
                cx.notify();
            });
            cx.spawn(async move |cx| {
                let outcome = exit.await;
                cx.update(|cx| exited(cx, outcome));
            })
            .detach();
        }
        Err(e) => failed(cx, &e.to_string(), e.to_string()),
    }
}

fn exited(cx: &mut App, outcome: Outcome) {
    state(cx).update(cx, |c, cx| {
        c.recording = None;
        c.stopping = false;
        c.kill_timer = None;
        c.recording_since = None;
        if matches!(c.phase, Phase::Recording { .. }) {
            c.phase = Phase::Idle;
        }
        cx.notify();
    });
    match outcome {
        Outcome::Saved(path) => actions::notify(
            cx,
            Note {
                summary: tr(Msg::CaptureRecordingSaved).into(),
                body: path.display().to_string(),
                image: None,
                file_actions: true,
            },
            Some(path),
        ),
        Outcome::Failed { reason, .. } => {
            let body = reason.clone();
            failed(cx, &reason, body)
        }
        Outcome::Killed(_) => failed(cx, KILLED, tr(Msg::CaptureRecorderKilled).into()),
    }
}

fn failed(cx: &mut App, reason: &str, body: String) {
    log::warn!("capture: recording failed: {reason}");
    actions::notify(
        cx,
        Note {
            summary: tr(Msg::CaptureRecordingFailed).into(),
            body,
            image: None,
            file_actions: false,
        },
        None,
    );
}

#[cfg(test)]
mod tests {
    use marka_i18n::{Lang, Msg, tr, with_lang};

    #[test]
    fn failure_bodies_follow_language() {
        with_lang(Lang::Es, || {
            assert_eq!(
                tr(Msg::CaptureRecorderMissing),
                "wl-screenrec no está instalado"
            );
            assert_eq!(
                tr(Msg::CaptureRecorderKilled),
                "wl-screenrec no se detuvo; se forzó el cierre"
            );
        });
    }
}
