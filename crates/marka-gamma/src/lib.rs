mod client;
mod ramp;

use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use rustix::pipe::{PipeFlags, pipe_with};
use wayland_client::Connection;
use wayland_client::backend::WaylandError;

use client::State;
pub use ramp::{kelvin_to_rgb, ramp};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Starting,
    Ready,
    Unavailable,
}

impl Status {
    fn from_u8(v: u8) -> Self {
        match v {
            0 => Status::Starting,
            1 => Status::Ready,
            _ => Status::Unavailable,
        }
    }
}

/// Handle to the night-light thread. Dropping it restores the original gamma.
pub struct Gamma {
    // Declared before `wake` so the channel disconnects before the pipe hangs up.
    tx: Sender<(bool, u16)>,
    wake: Option<OwnedFd>,
    status: Arc<AtomicU8>,
}

impl Gamma {
    pub fn spawn(on_status: impl Fn(Status) + Send + 'static) -> Gamma {
        let (tx, rx) = mpsc::channel();
        let status = Arc::new(AtomicU8::new(Status::Starting as u8));
        let reporter = Reporter {
            status: status.clone(),
            on_status: Box::new(on_status),
        };
        let wake = match pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK) {
            Ok((r, w)) => {
                let spawned = thread::Builder::new()
                    .name("marka-gamma".into())
                    .spawn(move || run(rx, r, reporter));
                match spawned {
                    Ok(_) => Some(w),
                    Err(e) => {
                        log::warn!("gamma: thread spawn failed: {e}");
                        status.store(Status::Unavailable as u8, Ordering::SeqCst);
                        None
                    }
                }
            }
            Err(e) => {
                log::warn!("gamma: pipe failed: {e}");
                reporter.publish(Status::Unavailable);
                None
            }
        };
        Gamma { tx, wake, status }
    }

    pub fn set(&self, on: bool, temp: u16) {
        if let Some(wake) = &self.wake
            && self.tx.send((on, temp)).is_ok()
        {
            let _ = rustix::io::write(wake, &[1]);
        }
    }

    pub fn status(&self) -> Status {
        Status::from_u8(self.status.load(Ordering::SeqCst))
    }
}

struct Reporter {
    status: Arc<AtomicU8>,
    on_status: Box<dyn Fn(Status) + Send>,
}

impl Reporter {
    fn publish(&self, s: Status) {
        if self.status.swap(s as u8, Ordering::SeqCst) != s as u8 {
            (self.on_status)(s);
        }
    }
}

fn run(rx: Receiver<(bool, u16)>, wake: OwnedFd, reporter: Reporter) {
    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("gamma: wayland connect failed: {e}");
            reporter.publish(Status::Unavailable);
            return;
        }
    };
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut state = State::new(conn.clone());
    if let Err(e) = queue.roundtrip(&mut state) {
        log::warn!("gamma: initial roundtrip failed: {e}");
        reporter.publish(Status::Unavailable);
        return;
    }

    loop {
        if let Err(e) = queue.dispatch_pending(&mut state) {
            log::warn!("gamma: dispatch failed: {e}");
            reporter.publish(Status::Unavailable);
            return;
        }
        reporter.publish(state.set.status());
        if let Err(e) = conn.flush()
            && !is_would_block(&e)
        {
            log::warn!("gamma: flush failed: {e}");
            reporter.publish(Status::Unavailable);
            return;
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
                Err(e) => {
                    log::warn!("gamma: poll failed: {e}");
                    reporter.publish(Status::Unavailable);
                    return;
                }
            }
        };

        if wl_ready {
            if let Err(e) = guard.read()
                && !is_would_block(&e)
            {
                log::warn!("gamma: read failed: {e}");
                reporter.publish(Status::Unavailable);
                return;
            }
        } else {
            drop(guard);
        }

        if wake_ready {
            let mut buf = [0u8; 64];
            while matches!(rustix::io::read(&wake, &mut buf), Ok(n) if n > 0) {}
            // Only the latest command matters; intermediate slider values are skipped.
            let mut latest = None;
            loop {
                match rx.try_recv() {
                    Ok(cmd) => latest = Some(cmd),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        state.apply(false, 0, &qh);
                        let _ = conn.flush();
                        return;
                    }
                }
            }
            if let Some((on, temp)) = latest {
                state.apply(on, temp, &qh);
            }
        }
    }
}

fn is_would_block(e: &WaylandError) -> bool {
    matches!(e, WaylandError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock)
}
