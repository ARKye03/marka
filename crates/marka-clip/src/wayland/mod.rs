use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use rustix::pipe::{PipeFlags, pipe_with};
use wayland_client::backend::{ObjectId, WaylandError};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{ConnectError, Connection, Dispatch, Proxy, QueueHandle};

use crate::offer::{Class, ReadError, classify, read_bounded, read_order, write_all_timeout};
use crate::{Item, MAX_ENTRY_BYTES, Snapshot};

mod ext;
mod proto;
mod wlr;

const RECEIVE_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    Empty,
    Own,
    Skipped,
    Captured(Snapshot),
}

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
pub enum Event {
    Selection(Selection),
    Status(Status),
}

/// Handle to the clipboard thread. Dropping it stops the thread.
pub struct Wayland {
    // Declared before `wake` so the channel disconnects before the pipe hangs up.
    tx: Sender<Arc<Snapshot>>,
    wake: Option<OwnedFd>,
}

impl Wayland {
    pub fn spawn(on_event: impl Fn(Event) + Send + 'static) -> Wayland {
        let (tx, rx) = mpsc::channel();
        let emitter = Emitter(Arc::new(Mutex::new(Box::new(on_event))));
        let wake = match pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK) {
            Ok((r, w)) => {
                let spawn = |task| {
                    thread::Builder::new()
                        .name("marka-clip-wayland".into())
                        .spawn(task)
                        .map(drop)
                };
                launch(emitter, spawn, move |e| run(rx, r, e)).then_some(w)
            }
            Err(e) => {
                log::warn!("clip: pipe failed: {e}");
                emitter.lost();
                None
            }
        };
        Wayland { tx, wake }
    }

    /// Takes the selection with `snapshot`. Only the latest pending offer is applied.
    pub fn offer(&self, snapshot: Arc<Snapshot>) {
        if let Some(wake) = &self.wake
            && self.tx.send(snapshot).is_ok()
        {
            let _ = rustix::io::write(wake, &[1]);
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
            log::warn!("clip: wayland thread panicked");
            guard.lost();
        }
    });
    match spawn(task) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("clip: thread spawn failed: {e}");
            emitter.lost();
            false
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Backend {
    Ext,
    Wlr,
}

impl Backend {
    fn interface(self) -> &'static str {
        match self {
            Backend::Ext => ext::interface(),
            Backend::Wlr => wlr::interface(),
        }
    }

    fn bind(
        self,
        registry: &WlRegistry,
        name: u32,
        seat: &WlSeat,
        qh: &QueueHandle<State>,
    ) -> Box<dyn proto::Control> {
        match self {
            Backend::Ext => ext::bind(registry, name, seat, qh),
            Backend::Wlr => wlr::bind(registry, name, seat, qh),
        }
    }
}

/// ext-data-control is preferred; wlr-data-control is the fallback.
fn pick_backend(globals: &[&str]) -> Option<Backend> {
    [Backend::Ext, Backend::Wlr]
        .into_iter()
        .find(|b| globals.contains(&b.interface()))
}

/// MIME types an offer advertised, collected before its selection event.
type OfferMimes = Mutex<Vec<String>>;

struct State {
    on_event: Emitter,
    seat: Option<WlSeat>,
    // Data-control managers only.
    globals: Vec<(u32, String)>,
    control: Option<Box<dyn proto::Control>>,
    source: Option<ObjectId>,
    finished: bool,
}

impl State {
    fn emit(&self, e: Event) {
        self.on_event.emit(e);
    }

    fn lost(&self, what: &str, e: impl std::fmt::Display) {
        log::warn!("clip: {what}: {e}");
        self.on_event.lost();
    }

    fn set_selection(&mut self, snapshot: Arc<Snapshot>, qh: &QueueHandle<Self>) {
        if let Some(control) = &self.control {
            // The previous source is destroyed when its `cancelled` arrives.
            self.source = Some(control.set_selection(snapshot, qh));
        }
    }

    /// The preferred data-control manager and its global name.
    fn manager(&self) -> Option<(Backend, u32)> {
        let interfaces: Vec<&str> = self.globals.iter().map(|(_, i)| i.as_str()).collect();
        let backend = pick_backend(&interfaces)?;
        let (name, _) = self
            .globals
            .iter()
            .find(|(_, i)| i == backend.interface())?;
        Some((backend, *name))
    }

    fn cancelled(&mut self, source: ObjectId) {
        if self.source.as_ref() == Some(&source) {
            self.source = None;
        }
    }
}

fn run(rx: Receiver<Arc<Snapshot>>, wake: OwnedFd, on_event: Emitter) {
    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("clip: wayland connect failed: {e}");
            let u = match e {
                ConnectError::NoCompositor => Unavailable::NoDisplay,
                _ => Unavailable::Lost,
            };
            return on_event.emit(Event::Status(Status::Unavailable(u)));
        }
    };
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let registry = conn.display().get_registry(&qh, ());
    let mut state = State {
        on_event,
        seat: None,
        globals: Vec::new(),
        control: None,
        source: None,
        finished: false,
    };
    if let Err(e) = queue.roundtrip(&mut state) {
        return state.lost("initial roundtrip failed", e);
    }
    let Some(seat) = &state.seat else {
        // A seat-less moment is transient: `Lost` lets the daemon restart instead of giving up.
        return state.lost("no wl_seat", "compositor advertised none");
    };
    let Some((backend, name)) = state.manager() else {
        log::warn!(
            "clip: compositor lacks {} and {}",
            Backend::Ext.interface(),
            Backend::Wlr.interface()
        );
        return state.emit(Event::Status(Status::Unavailable(Unavailable::NoProtocol)));
    };
    log::info!("clip: using {}", backend.interface());
    state.control = Some(backend.bind(&registry, name, seat, &qh));
    state.emit(Event::Status(Status::Ready));

    loop {
        if let Err(e) = queue.dispatch_pending(&mut state) {
            return state.lost("dispatch failed", e);
        }
        if state.finished {
            return state.lost("data device", "finished by compositor");
        }
        if let Err(e) = conn.flush()
            && !is_would_block(&e)
        {
            return state.lost("flush failed", e);
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };

        let (wl_ready, wake_ready) = {
            let wl_fd = guard.connection_fd();
            let mut fds = [
                PollFd::new(&wl_fd, PollFlags::IN),
                PollFd::new(&wake, PollFlags::IN),
            ];
            match poll(&mut fds, None) {
                Ok(_) => (!fds[0].revents().is_empty(), !fds[1].revents().is_empty()),
                Err(Errno::INTR) => (false, false),
                Err(e) => return state.lost("poll failed", e),
            }
        };

        if wl_ready {
            if let Err(e) = guard.read()
                && !is_would_block(&e)
            {
                return state.lost("read failed", e);
            }
        } else {
            drop(guard);
        }

        if wake_ready {
            let mut buf = [0u8; 64];
            loop {
                match rustix::io::read(&wake, &mut buf) {
                    // EOF: the `Wayland` handle was dropped.
                    Ok(0) => return,
                    Ok(_) | Err(Errno::INTR) => {}
                    Err(_) => break,
                }
            }
            let mut latest = None;
            loop {
                match rx.try_recv() {
                    Ok(s) => latest = Some(s),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            if let Some(snapshot) = latest {
                state.set_selection(snapshot, &qh);
            }
        }
    }
}

fn is_would_block(e: &WaylandError) -> bool {
    matches!(e, WaylandError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock)
}

/// Classifies the offer's MIMEs before any `receive`.
fn capture(
    conn: &Connection,
    mimes: Option<&OfferMimes>,
    receive: impl Fn(String, BorrowedFd<'_>),
) -> Selection {
    let Some(mimes) = mimes.and_then(|m| m.lock().ok().map(|m| m.clone())) else {
        return Selection::Skipped;
    };
    match classify(&mimes) {
        Class::Own => Selection::Own,
        Class::Secret | Class::Nothing => Selection::Skipped,
        Class::Mimes(mimes) => receive_all(conn, receive, mimes),
    }
}

/// Reads every MIME, best image first, within one shared deadline; a MIME that fails, is
/// empty, is late or would push the entry past `MAX_ENTRY_BYTES` is dropped on its own.
fn receive_all(
    conn: &Connection,
    receive: impl Fn(String, BorrowedFd<'_>),
    mimes: Vec<String>,
) -> Selection {
    let deadline = Instant::now() + RECEIVE_TIMEOUT;
    let mut collected = Collected::default();
    for mime in read_order(&mimes) {
        if Instant::now() >= deadline {
            log::debug!("clip: deadline passed before {mime}");
            break;
        }
        // Blocking write end: O_NONBLOCK would travel with the fd to the source app.
        let (read, write) = match pipe_with(PipeFlags::CLOEXEC) {
            Ok(p) => p,
            Err(e) => {
                log::warn!("clip: pipe failed: {e}");
                break;
            }
        };
        receive(mime.clone(), write.as_fd());
        // Our copy of the write end must close, or the read never sees EOF.
        drop(write);
        if let Err(e) = conn.flush()
            && !is_would_block(&e)
        {
            log::warn!("clip: flush failed: {e}");
            return Selection::Skipped;
        }
        let read = read_bounded(read, collected.limit(), deadline);
        collected.push(mime, read);
    }
    collected.finish()
}

#[derive(Default)]
struct Collected {
    items: Vec<Item>,
    total: usize,
}

impl Collected {
    fn limit(&self) -> usize {
        MAX_ENTRY_BYTES - self.total
    }

    fn push(&mut self, mime: String, read: Result<Vec<u8>, ReadError>) {
        match read {
            Ok(data) if data.is_empty() => {}
            Ok(data) => {
                self.total += data.len();
                self.items.push(Item { mime, data });
            }
            Err(e) => log::debug!("clip: dropped {mime}: {e:?}"),
        }
    }

    fn finish(self) -> Selection {
        Snapshot::new(self.items).map_or(Selection::Skipped, Selection::Captured)
    }
}

fn send_timeout(len: usize) -> Duration {
    Duration::from_secs((1 + len as u64 / (1 << 20)).min(10))
}

/// Answers a paste of our source on a short-lived thread.
fn serve(snapshot: &Arc<Snapshot>, mime_type: String, fd: OwnedFd) {
    // OWN_MIME and unknown MIMEs get an immediate EOF by dropping `fd`.
    let Some(index) = snapshot.items.iter().position(|i| i.mime == mime_type) else {
        return;
    };
    let snapshot = snapshot.clone();
    let timeout = send_timeout(snapshot.items[index].data.len());
    let spawned = thread::Builder::new()
        .name("marka-clip-send".into())
        .spawn(move || {
            let data = &snapshot.items[index].data;
            if let Err(e) = write_all_timeout(fd, data, timeout) {
                log::debug!("clip: send {mime_type} failed: {e}");
            }
        });
    if let Err(e) = spawned {
        log::warn!("clip: send thread spawn failed: {e}");
    }
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
        {
            if interface == WlSeat::interface().name && state.seat.is_none() {
                state.seat = Some(registry.bind(name, 1, qh, ()));
            } else if pick_backend(&[&interface]).is_some() {
                state.globals.push((name, interface));
            }
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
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

    fn collect(reads: Vec<(&str, Result<Vec<u8>, ReadError>)>) -> Selection {
        let mut c = Collected::default();
        for (mime, read) in reads {
            c.push(mime.to_string(), read);
        }
        c.finish()
    }

    fn captured(sel: Selection) -> Vec<String> {
        match sel {
            Selection::Captured(s) => s.items.into_iter().map(|i| i.mime).collect(),
            other => panic!("expected Captured, got {other:?}"),
        }
    }

    #[test]
    fn big_bmp_is_dropped_png_kept() {
        let sel = collect(vec![
            ("image/png", Ok(vec![1; 3 << 20])),
            ("image/bmp", Err(ReadError::TooBig)),
            ("text/html", Ok(b"<img>".to_vec())),
        ]);
        assert_eq!(captured(sel), ["image/png", "text/html"]);
    }

    #[test]
    fn limit_shrinks_with_kept_bytes() {
        let mut c = Collected::default();
        assert_eq!(c.limit(), MAX_ENTRY_BYTES);
        c.push("image/png".into(), Ok(vec![1; 1000]));
        c.push("image/bmp".into(), Err(ReadError::TooBig));
        assert_eq!(c.limit(), MAX_ENTRY_BYTES - 1000);
    }

    #[test]
    fn all_too_big_is_skipped() {
        let sel = collect(vec![
            ("image/png", Err(ReadError::TooBig)),
            ("image/bmp", Err(ReadError::TooBig)),
        ]);
        assert_eq!(sel, Selection::Skipped);
    }

    #[test]
    fn all_failed_is_skipped() {
        let sel = collect(vec![
            ("text/plain", Err(ReadError::Failed)),
            ("text/html", Err(ReadError::TimedOut)),
        ]);
        assert_eq!(sel, Selection::Skipped);
    }

    #[test]
    fn empty_read_dropped() {
        let sel = collect(vec![
            ("text/html", Ok(Vec::new())),
            ("text/plain", Ok(b"hi".to_vec())),
        ]);
        assert_eq!(captured(sel), ["text/plain"]);
        assert_eq!(
            collect(vec![("text/plain", Ok(Vec::new()))]),
            Selection::Skipped
        );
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

    #[test]
    fn pick_backend_prefers_ext() {
        let globals = [
            "wl_seat",
            wlr::interface(),
            ext::interface(),
            "wl_compositor",
        ];
        assert_eq!(pick_backend(&globals), Some(Backend::Ext));
    }

    #[test]
    fn pick_backend_falls_back_to_wlr() {
        let globals = ["wl_seat", wlr::interface(), "wl_compositor"];
        assert_eq!(pick_backend(&globals), Some(Backend::Wlr));
    }

    #[test]
    fn pick_backend_none() {
        assert_eq!(pick_backend(&["wl_seat", "wl_compositor"]), None);
        assert_eq!(pick_backend(&[]), None);
    }
}
