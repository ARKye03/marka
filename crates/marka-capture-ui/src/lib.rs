mod actions;
mod chip;
pub mod command;
pub mod freeze;
mod ocr;
pub mod overlay;
pub mod phase;
pub mod recording;
pub mod services;
pub mod shot;
pub mod thumbnail;
mod toolbar;

pub use chip::{Chip, chip};
pub use freeze::{close_overlay, open, toggle};
pub use services::{Capture, state};

use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Task};
use marka_capture::options::{self, Mode};
use marka_capture::record::{STOP_GRACE, Target};
use marka_capture::tool;
use marka_system::Clipboard;
use marka_ui::commands::{Request, Topic, on_shutdown, register, register_window};

use crate::command::{Busy, Plan, plan};
use crate::overlay::Pending;
use crate::phase::Phase;
use crate::services::State;

pub fn init(cx: &mut App) {
    let capture = cx.new(|_| {
        Capture::new(
            options::load(&options::default_path()),
            tool::locate("wl-screenrec"),
        )
    });
    overlay::bind_keys(cx);
    cx.set_global(State(capture.clone()));
    register(cx, Topic::Capture, Box::new(handle));
    register_window(cx, "capture", toggle);
    on_shutdown(cx, Box::new(interrupt_recording));
    cx.spawn(async move |cx| {
        let desktop = match marka_capture::desktop::Desktop::connect().await {
            Ok(d) => Some(std::sync::Arc::new(d)),
            Err(e) => {
                log::warn!("capture: desktop services unavailable: {e}");
                None
            }
        };
        let clipboard = match Clipboard::connect().await {
            Ok(c) => Some(std::sync::Arc::new(c)),
            Err(e) => {
                log::warn!("capture: clipboard unavailable: {e}");
                None
            }
        };
        capture.update(cx, |c, _| {
            c.desktop = desktop.clone();
            c.clipboard = clipboard;
        });
        if let Some(desktop) = desktop {
            cx.update(|cx| actions::listen(cx, desktop));
        }
    })
    .detach();
}

/// The process that is recording the screen for Marka right now.
pub fn recorder_pid(cx: &App) -> Option<u32> {
    state(cx).read(cx).recording.as_ref().map(|r| r.pid())
}

fn handle(req: &Request, cx: &mut App) -> Result<(), String> {
    let Request::Capture(op) = req else {
        return Err("not a capture request".into());
    };
    let busy = {
        let c = state(cx).read(cx);
        Busy {
            recording: c.recording.is_some(),
            counting: matches!(c.phase, Phase::Countdown { .. }),
            recorder: c.recorder_bin.is_some(),
        }
    };
    let plan = plan(op, busy)?;
    cx.defer(move |cx| match plan {
        Plan::Toolbar { mode, delay } => open(cx, mode, delay),
        Plan::Now { mode, delay } => now(cx, mode, delay),
        Plan::Stop => {
            if let Err(e) = stop(cx) {
                log::debug!("capture: {e}");
            }
        }
    });
    Ok(())
}

fn now(cx: &mut App, mode: Mode, delay: Option<u32>) {
    let delay = delay.filter(|s| *s > 0);
    cx.spawn(async move |cx| {
        let monitor = freeze::focused().await;
        match (mode, delay) {
            (Mode::RecordScreen, _) => {
                let target = monitor.map_or(Target::Default, |m| Target::Output(m.name));
                cx.update(|cx| match delay {
                    Some(secs) => countdown(cx, secs, Pending::Record(target)),
                    None => recording::start(cx, target),
                });
            }
            (Mode::ShotScreen, Some(secs)) => {
                let pending = Pending::Shot {
                    mode,
                    region: None,
                    window: None,
                    monitor,
                    logical_w: 0.,
                };
                cx.update(|cx| countdown(cx, secs, pending));
            }
            (Mode::ShotScreen, None) => {
                let scene = cx.update(freeze::prepare).await;
                cx.update(|cx| match scene {
                    Ok(scene) => shot::finish(scene.frame, cx),
                    Err(e) => freeze::fail(cx, &e),
                });
            }
            _ => log::warn!("capture: {mode:?} needs the toolbar"),
        }
    })
    .detach();
}

pub fn countdown(cx: &mut App, secs: u32, pending: Pending) {
    let capture = state(cx);
    let wait = Duration::from_secs(secs.into());
    let task = cx.spawn({
        let capture = capture.clone();
        async move |cx| {
            cx.background_executor().timer(wait).await;
            // Detaching the taken handle keeps this task alive past its own slot.
            cx.update(|cx| {
                capture.update(cx, |c, cx| {
                    c.settle();
                    if let Some(own) = c.countdown.take() {
                        own.detach();
                    }
                    cx.notify();
                });
                thumbnail::hide(cx);
            });
            match pending {
                Pending::Record(target) => cx.update(|cx| recording::start(cx, target)),
                shot => {
                    // The chip and a fading thumbnail must be off screen before re-capturing.
                    cx.background_executor().timer(freeze::REPAINT).await;
                    cx.update(|cx| overlay::run(cx, shot, None));
                }
            }
        }
    });
    capture.update(cx, |c, cx| {
        c.phase = Phase::Countdown {
            ends: Instant::now() + wait,
        };
        c.countdown = Some(task);
        cx.notify();
    });
}

pub fn stop(cx: &mut App) -> Result<(), String> {
    let capture = state(cx);
    let (counting, recording, stopping) = {
        let c = capture.read(cx);
        (
            matches!(c.phase, Phase::Countdown { .. }),
            c.recording.is_some(),
            c.stopping,
        )
    };
    if counting {
        capture.update(cx, |c, cx| {
            c.countdown = None;
            c.settle();
            cx.notify();
        });
        return Ok(());
    }
    if !recording {
        return Err("nothing to stop".into());
    }
    if stopping {
        return Ok(());
    }
    capture.update(cx, |c, cx| {
        c.stopping = true;
        if let Some(rec) = &c.recording {
            rec.interrupt();
        }
        c.kill_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(STOP_GRACE).await;
            this.update(cx, |c, _| {
                if let Some(rec) = &c.recording {
                    rec.kill();
                }
            })
            .ok();
        }));
    });
    Ok(())
}

// Never waits: wl-screenrec finalizes the file by itself, and blocking would only be abandoned.
fn interrupt_recording(cx: &mut App) -> Task<()> {
    state(cx).update(cx, |c, _| {
        c.countdown = None;
        if let Some(rec) = &c.recording {
            rec.interrupt();
        }
    });
    Task::ready(())
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use marka_capture::record;

    use super::*;

    fn setup(cx: &mut TestAppContext) -> gpui::Entity<Capture> {
        cx.update(|cx| {
            let capture = cx.new(|_| Capture::new(Default::default(), None));
            cx.set_global(State(capture.clone()));
            capture
        })
    }

    fn phase(cx: &mut TestAppContext, capture: &gpui::Entity<Capture>) -> Phase {
        capture.read_with(cx, |c, _| c.phase)
    }

    #[gpui::test]
    fn stop_with_nothing_running_errors(cx: &mut TestAppContext) {
        setup(cx);
        assert_eq!(cx.update(stop), Err("nothing to stop".to_string()));
    }

    #[gpui::test]
    fn countdown_runs_down_to_idle(cx: &mut TestAppContext) {
        let capture = setup(cx);
        cx.update(|cx| countdown(cx, 5, Pending::Record(Target::Default)));
        assert!(matches!(phase(cx, &capture), Phase::Countdown { .. }));
        cx.advance_clock(Duration::from_secs(4));
        cx.run_until_parked();
        assert!(matches!(phase(cx, &capture), Phase::Countdown { .. }));
        cx.advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert_eq!(phase(cx, &capture), Phase::Idle);
        assert!(capture.read_with(cx, |c, _| c.countdown.is_none()));
    }

    #[gpui::test]
    fn countdown_keeps_a_running_recording_visible(cx: &mut TestAppContext) {
        let capture = setup(cx);
        let path = std::env::temp_dir().join("marka-capture-test.mp4");
        let (rec, _exit) =
            record::Recording::start(std::path::Path::new("/bin/sleep"), vec!["30".into()], path)
                .unwrap();
        let since = Instant::now();
        capture.update(cx, |c, _| {
            c.recording = Some(rec);
            c.recording_since = Some(since);
            c.phase = Phase::Recording { since };
        });
        cx.update(|cx| countdown(cx, 3, Pending::Record(Target::Default)));
        assert!(matches!(phase(cx, &capture), Phase::Countdown { .. }));
        cx.advance_clock(Duration::from_secs(4));
        cx.run_until_parked();
        assert_eq!(phase(cx, &capture), Phase::Recording { since });

        cx.update(|cx| countdown(cx, 3, Pending::Record(Target::Default)));
        assert_eq!(cx.update(stop), Ok(()));
        assert_eq!(phase(cx, &capture), Phase::Recording { since });
        capture.update(cx, |c, _| {
            if let Some(rec) = c.recording.take() {
                rec.kill();
            }
        });
    }

    #[gpui::test]
    fn recorder_pid_is_the_running_recorder(cx: &mut TestAppContext) {
        let capture = setup(cx);
        assert_eq!(cx.update(|cx| recorder_pid(cx)), None);
        let path = std::env::temp_dir().join("marka-capture-test.mp4");
        let (rec, _exit) =
            record::Recording::start(std::path::Path::new("/bin/sleep"), vec!["30".into()], path)
                .unwrap();
        let pid = rec.pid();
        capture.update(cx, |c, _| c.recording = Some(rec));
        assert_eq!(cx.update(|cx| recorder_pid(cx)), Some(pid));
        capture.update(cx, |c, _| {
            if let Some(rec) = c.recording.take() {
                rec.kill();
            }
        });
        assert_eq!(cx.update(|cx| recorder_pid(cx)), None);
    }

    #[gpui::test]
    fn stop_cancels_countdown(cx: &mut TestAppContext) {
        let capture = setup(cx);
        cx.update(|cx| countdown(cx, 5, Pending::Record(Target::Default)));
        assert_eq!(cx.update(stop), Ok(()));
        assert_eq!(phase(cx, &capture), Phase::Idle);
        assert!(capture.read_with(cx, |c, _| c.countdown.is_none()));
        assert_eq!(cx.update(stop), Err("nothing to stop".to_string()));
    }

    #[gpui::test]
    fn shutdown_hook_is_ready_at_once(cx: &mut TestAppContext) {
        let capture = setup(cx);
        cx.update(|cx| countdown(cx, 5, Pending::Record(Target::Default)));
        cx.update(|cx| {
            interrupt_recording(cx).detach();
        });
        assert!(capture.read_with(cx, |c, _| c.countdown.is_none()));
    }
}
