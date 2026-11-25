use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use rustix::pipe::{PipeFlags, pipe_with};
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{ConnectError, Connection, Dispatch, Proxy, QueueHandle, event_created_child};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1::{
    self, ExtDataControlDeviceV1,
};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::{
    self, ExtDataControlManagerV1,
};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::{
    self, ExtDataControlOfferV1,
};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_source_v1::{
    self, ExtDataControlSourceV1,
};

use crate::offer::{Class, ReadError, classify, read_bounded, write_all_timeout};
use crate::{Item, MAX_ENTRY_BYTES, OWN_MIME, Snapshot};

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

struct State {
    on_event: Emitter,
    seat: Option<WlSeat>,
    manager: Option<ExtDataControlManagerV1>,
    device: Option<ExtDataControlDeviceV1>,
    source: Option<ExtDataControlSourceV1>,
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
        let (Some(manager), Some(device)) = (&self.manager, &self.device) else {
            return;
        };
        let source = manager.create_data_source(qh, snapshot.clone());
        for item in &snapshot.items {
            source.offer(item.mime.clone());
        }
        source.offer(OWN_MIME.into());
        device.set_selection(Some(&source));
        // The previous source is destroyed when its `cancelled` arrives.
        self.source = Some(source);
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
    let _registry = conn.display().get_registry(&qh, ());
    let mut state = State {
        on_event,
        seat: None,
        manager: None,
        device: None,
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
    // Task 6: fall back to zwlr_data_control_manager_v1 here before giving up.
    let Some(manager) = &state.manager else {
        log::warn!("clip: compositor lacks ext_data_control_manager_v1");
        return state.emit(Event::Status(Status::Unavailable(Unavailable::NoProtocol)));
    };
    state.device = Some(manager.get_data_device(seat, &qh, ()));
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

fn capture(conn: &Connection, offer: &ExtDataControlOfferV1) -> Selection {
    let Some(mimes) = offer
        .data::<Mutex<Vec<String>>>()
        .and_then(|m| m.lock().ok().map(|m| m.clone()))
    else {
        return Selection::Skipped;
    };
    match classify(&mimes) {
        Class::Own => Selection::Own,
        Class::Secret | Class::Nothing => Selection::Skipped,
        Class::Mimes(mimes) => receive_all(conn, offer, mimes),
    }
}

/// Reads every MIME within one shared deadline; failed, empty or late MIMEs are dropped,
/// but exceeding `MAX_ENTRY_BYTES` skips the whole entry.
fn receive_all(conn: &Connection, offer: &ExtDataControlOfferV1, mimes: Vec<String>) -> Selection {
    let deadline = Instant::now() + RECEIVE_TIMEOUT;
    let mut items = Vec::new();
    let mut total = 0;
    for mime in mimes {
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
        offer.receive(mime.clone(), write.as_fd());
        // Our copy of the write end must close, or the read never sees EOF.
        drop(write);
        if let Err(e) = conn.flush()
            && !is_would_block(&e)
        {
            log::warn!("clip: flush failed: {e}");
            return Selection::Skipped;
        }
        match read_bounded(read, MAX_ENTRY_BYTES - total, deadline) {
            Ok(data) if data.is_empty() => {}
            Ok(data) => {
                total += data.len();
                items.push(Item { mime, data });
            }
            Err(ReadError::TooBig) => {
                log::debug!("clip: selection over {MAX_ENTRY_BYTES} bytes, skipped");
                return Selection::Skipped;
            }
            Err(e) => log::debug!("clip: dropped {mime}: {e:?}"),
        }
    }
    Snapshot::new(items).map_or(Selection::Skipped, Selection::Captured)
}

fn send_timeout(len: usize) -> Duration {
    Duration::from_secs((1 + len as u64 / (1 << 20)).min(10))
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
            } else if interface == ExtDataControlManagerV1::interface().name {
                state.manager = Some(registry.bind(name, 1, qh, ()));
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

impl Dispatch<ExtDataControlManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ExtDataControlManagerV1,
        _: ext_data_control_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for State {
    fn event(
        state: &mut Self,
        device: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        _: &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_device_v1::Event::Selection { id: Some(offer) } => {
                let selection = capture(conn, &offer);
                offer.destroy();
                state.emit(Event::Selection(selection));
            }
            ext_data_control_device_v1::Event::Selection { id: None } => {
                state.emit(Event::Selection(Selection::Empty));
            }
            ext_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                offer.destroy();
            }
            ext_data_control_device_v1::Event::Finished => {
                device.destroy();
                state.finished = true;
            }
            _ => {}
        }
    }

    event_created_child!(State, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, Mutex::new(Vec::<String>::new())),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, Mutex<Vec<String>>> for State {
    fn event(
        _: &mut Self,
        _: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        mimes: &Mutex<Vec<String>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event
            && let Ok(mut mimes) = mimes.lock()
        {
            mimes.push(mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, Arc<Snapshot>> for State {
    fn event(
        state: &mut Self,
        source: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        snapshot: &Arc<Snapshot>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_source_v1::Event::Send { mime_type, fd } => {
                // OWN_MIME and unknown MIMEs get an immediate EOF by dropping `fd`.
                let Some(index) = snapshot.items.iter().position(|i| i.mime == mime_type) else {
                    return;
                };
                let snapshot = snapshot.clone();
                let timeout = send_timeout(snapshot.items[index].data.len());
                let spawned =
                    thread::Builder::new()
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
            ext_data_control_source_v1::Event::Cancelled => {
                if state.source.as_ref() == Some(source) {
                    state.source = None;
                }
                source.destroy();
            }
            _ => {}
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
