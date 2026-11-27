use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Mutex};
use std::thread;

use smithay_client_toolkit::reexports::calloop::channel;
use wayland_client::ConnectError;

use crate::render::{Frame, Scale};

mod app;
mod surface;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    NoDisplay,
    NoProtocol,
    Lost,
}

/// The thread starts as `Starting`; only changes are reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Starting,
    Ready,
    Unavailable(Unavailable),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputInfo {
    pub name: String,
    pub description: String,
    pub logical: (u32, u32),
    pub scale: Scale,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Status(Status),
    /// Sent when an output appears and whenever its size or scale changes.
    Output(OutputInfo),
    OutputGone(String),
}

#[derive(Clone, Debug)]
pub enum Command {
    Paint { output: String, frame: Arc<Frame> },
    Clear { output: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScaleMode {
    Fractional,
    Integer,
}

pub(crate) fn scale_mode(fractional: bool, viewporter: bool) -> ScaleMode {
    if fractional && viewporter {
        ScaleMode::Fractional
    } else {
        ScaleMode::Integer
    }
}

const REQUIRED: [&str; 3] = ["wl_compositor", "wl_shm", "zwlr_layer_shell_v1"];

pub(crate) fn missing_required(globals: &[&str]) -> Option<&'static str> {
    REQUIRED.into_iter().find(|r| !globals.contains(r))
}

pub(crate) fn unavailable_for(e: &ConnectError) -> Unavailable {
    match e {
        ConnectError::NoCompositor => Unavailable::NoDisplay,
        _ => Unavailable::Lost,
    }
}

/// Handle to the Wayland thread. Dropping it stops the thread.
pub struct Wayland {
    tx: channel::Sender<Command>,
}

impl Wayland {
    pub fn spawn(on_event: impl Fn(Event) + Send + 'static) -> Wayland {
        let (tx, rx) = channel::channel();
        let emitter = Emitter(Arc::new(Mutex::new(Box::new(on_event))));
        let spawn = |task| {
            thread::Builder::new()
                .name("marka-wall-wayland".into())
                .spawn(task)
                .map(drop)
        };
        launch(emitter, spawn, move |e| app::run(rx, e));
        Wayland { tx }
    }

    pub fn send(&self, cmd: Command) {
        if self.tx.send(cmd).is_err() {
            log::debug!("wall: wayland thread is gone, dropping command");
        }
    }
}

/// Shared so the spawner and the thread's panic guard can both report a dead backend.
#[derive(Clone)]
struct Emitter(Arc<Mutex<Callback>>);

type Callback = Box<dyn Fn(Event) + Send>;

impl Emitter {
    fn emit(&self, e: Event) {
        let f = self.0.lock().unwrap_or_else(|p| p.into_inner());
        f(e);
    }

    fn lost(&self) {
        self.emit(Event::Status(Status::Unavailable(Unavailable::Lost)));
    }
}

type Task = Box<dyn FnOnce() + Send>;

/// Runs `body` through `spawn`; a failed spawn or a panic in `body` reports `Lost`.
fn launch(
    emitter: Emitter,
    spawn: impl FnOnce(Task) -> io::Result<()>,
    body: impl FnOnce(Emitter) + Send + 'static,
) -> bool {
    let inner = emitter.clone();
    let task: Task = Box::new(move || {
        let guard = inner.clone();
        if panic::catch_unwind(AssertUnwindSafe(|| body(inner))).is_err() {
            log::warn!("wall: wayland thread panicked");
            guard.lost();
        }
    });
    match spawn(task) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("wall: thread spawn failed: {e}");
            emitter.lost();
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOST: Event = Event::Status(Status::Unavailable(Unavailable::Lost));
    const READY: Event = Event::Status(Status::Ready);

    fn recorder() -> (Emitter, Arc<Mutex<Vec<Event>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let f: Callback = Box::new(move |e| sink.lock().unwrap().push(e));
        (Emitter(Arc::new(Mutex::new(f))), events)
    }

    fn inline(task: Task) -> io::Result<()> {
        task();
        Ok(())
    }

    #[test]
    fn missing_required_finds_layer_shell() {
        assert_eq!(
            missing_required(&["wl_compositor", "wl_shm"]),
            Some("zwlr_layer_shell_v1")
        );
        assert_eq!(
            missing_required(&["zwlr_layer_shell_v1", "wl_shm", "wl_compositor", "wl_seat"]),
            None
        );
        assert_eq!(missing_required(&[]), Some("wl_compositor"));
    }

    #[test]
    fn scale_mode_needs_both() {
        assert_eq!(scale_mode(true, true), ScaleMode::Fractional);
        assert_eq!(scale_mode(true, false), ScaleMode::Integer);
        assert_eq!(scale_mode(false, true), ScaleMode::Integer);
        assert_eq!(scale_mode(false, false), ScaleMode::Integer);
    }

    #[test]
    fn connect_errors_map() {
        assert_eq!(
            unavailable_for(&ConnectError::NoCompositor),
            Unavailable::NoDisplay
        );
        assert_eq!(unavailable_for(&ConnectError::InvalidFd), Unavailable::Lost);
    }

    #[test]
    fn launch_reports_spawn_failure() {
        let (emitter, events) = recorder();
        assert!(!launch(
            emitter,
            |_| Err(io::Error::other("no threads")),
            |_| {}
        ));
        assert_eq!(*events.lock().unwrap(), vec![LOST]);
    }

    #[test]
    fn launch_reports_panic() {
        let (emitter, events) = recorder();
        assert!(launch(emitter, inline, |e| {
            e.emit(READY);
            panic!("boom");
        }));
        assert_eq!(*events.lock().unwrap(), vec![READY, LOST]);
    }

    #[test]
    fn launch_runs_body_quietly() {
        let (emitter, events) = recorder();
        assert!(launch(emitter, inline, |e| e.emit(READY)));
        assert_eq!(*events.lock().unwrap(), vec![READY]);
    }
}
