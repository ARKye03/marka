use std::fmt;
use std::thread;
use std::time::{Duration, Instant};

use marka_compositor::Window;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::{
    ConnectError, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1;
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
    ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1;
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1;

use crate::frame::Frame;
use crate::windows::{ToplevelMeta, match_toplevel};

mod ext;
mod shm;
mod wlr;

pub const TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureError {
    NoDisplay,
    NoProtocol,
    NoOutput,
    NoMatch,
    Failed(String),
    Timeout,
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CaptureError::NoDisplay => f.write_str("no Wayland display"),
            CaptureError::NoProtocol => f.write_str("compositor lacks a screen capture protocol"),
            CaptureError::NoOutput => f.write_str("no output to capture"),
            CaptureError::NoMatch => f.write_str("window not found for capture"),
            CaptureError::Failed(why) => write!(f, "capture failed: {why}"),
            CaptureError::Timeout => f.write_str("capture timed out"),
        }
    }
}

impl CaptureError {
    /// UI text; Display stays English for logs.
    pub fn message(&self) -> String {
        use marka_i18n::{Msg, tr, trf};
        match self {
            CaptureError::NoDisplay => tr(Msg::CaptureErrNoDisplay).into(),
            CaptureError::NoProtocol => tr(Msg::CaptureErrNoProtocol).into(),
            CaptureError::NoOutput => tr(Msg::CaptureErrNoOutput).into(),
            CaptureError::NoMatch => tr(Msg::CaptureErrNoMatch).into(),
            CaptureError::Failed(why) => trf(Msg::CaptureErrFailed, &[("why", why)]),
            CaptureError::Timeout => tr(Msg::CaptureErrTimeout).into(),
        }
    }
}

impl std::error::Error for CaptureError {}

pub struct Capturer;

impl Capturer {
    pub async fn output(name: Option<String>, cursor: bool) -> Result<Frame, CaptureError> {
        run(move |deadline| capture_output(name, cursor, deadline)).await
    }

    /// `NoProtocol` when the ext toplevel source manager or list is missing; the caller then crops.
    pub async fn toplevel(client: Window, cursor: bool) -> Result<Frame, CaptureError> {
        run(move |deadline| capture_toplevel(client, cursor, deadline)).await
    }

    pub async fn toplevels() -> Result<Vec<ToplevelMeta>, CaptureError> {
        run(list_toplevels).await
    }
}

async fn run<T: Send + 'static>(
    job: impl FnOnce(Instant) -> Result<T, CaptureError> + Send + 'static,
) -> Result<T, CaptureError> {
    let (tx, rx) = smol::channel::bounded(1);
    let deadline = Instant::now() + TIMEOUT;
    thread::Builder::new()
        .name("marka-capture".into())
        .spawn(move || {
            let _ = tx.send_blocking(job(deadline));
        })
        .map_err(|e| CaptureError::Failed(e.to_string()))?;
    let result = async {
        rx.recv()
            .await
            .unwrap_or_else(|_| Err(CaptureError::Failed("capture thread died".into())))
    };
    let timeout = async {
        smol::Timer::after(TIMEOUT).await;
        Err(CaptureError::Timeout)
    };
    smol::future::or(result, timeout).await
}

fn capture_output(
    name: Option<String>,
    cursor: bool,
    deadline: Instant,
) -> Result<Frame, CaptureError> {
    let mut wl = Wl::open(deadline)?;
    let shm: WlShm = wl.bind(1).ok_or(CaptureError::NoProtocol)?;
    let ext = wl
        .bind::<ExtImageCopyCaptureManagerV1>(1)
        .zip(wl.bind::<ExtOutputImageCaptureSourceManagerV1>(1));
    let wlr = match ext {
        Some(_) => None,
        None => Some(
            wl.bind::<ZwlrScreencopyManagerV1>(3)
                .ok_or(CaptureError::NoProtocol)?,
        ),
    };
    let output = wl.pick_output(name.as_deref())?;
    match (ext, wlr) {
        (Some((copy, sources)), _) => {
            ext::capture_output(&mut wl, &shm, &copy, &sources, &output, cursor)
        }
        (None, Some(manager)) => wlr::capture_output(&mut wl, &shm, &manager, &output, cursor),
        (None, None) => Err(CaptureError::NoProtocol),
    }
}

fn capture_toplevel(
    client: Window,
    cursor: bool,
    deadline: Instant,
) -> Result<Frame, CaptureError> {
    let mut wl = Wl::open(deadline)?;
    let shm: WlShm = wl.bind(1).ok_or(CaptureError::NoProtocol)?;
    let (Some(copy), Some(sources), Some(_list)) = (
        wl.bind::<ExtImageCopyCaptureManagerV1>(1),
        wl.bind::<ExtForeignToplevelImageCaptureSourceManagerV1>(1),
        wl.bind::<ExtForeignToplevelListV1>(1),
    ) else {
        return Err(CaptureError::NoProtocol);
    };
    ext::settle_toplevels(&mut wl)?;
    let metas = ext::metas(&wl.state);
    let index = match_toplevel(&client, &metas).ok_or(CaptureError::NoMatch)?;
    ext::capture_toplevel(&mut wl, &shm, &copy, &sources, index, cursor)
}

fn list_toplevels(deadline: Instant) -> Result<Vec<ToplevelMeta>, CaptureError> {
    let mut wl = Wl::open(deadline)?;
    let _list: ExtForeignToplevelListV1 = wl.bind(1).ok_or(CaptureError::NoProtocol)?;
    ext::settle_toplevels(&mut wl)?;
    Ok(ext::metas(&wl.state))
}

struct Global {
    name: u32,
    interface: String,
    version: u32,
}

struct Output {
    proxy: WlOutput,
    name: Option<String>,
    transform: Option<wl_output::Transform>,
}

#[derive(Default)]
struct State {
    globals: Vec<Global>,
    outputs: Vec<Output>,
    sync_done: bool,
    ext: ext::Ext,
    wlr: wlr::Wlr,
}

/// A private connection with a deadline shared by every wait.
struct Wl {
    conn: Connection,
    queue: EventQueue<State>,
    registry: WlRegistry,
    state: State,
    deadline: Instant,
}

impl Wl {
    fn open(deadline: Instant) -> Result<Wl, CaptureError> {
        let conn = Connection::connect_to_env().map_err(|e| match e {
            ConnectError::NoCompositor => CaptureError::NoDisplay,
            e => CaptureError::Failed(e.to_string()),
        })?;
        let queue = conn.new_event_queue();
        let registry = conn.display().get_registry(&queue.handle(), ());
        let mut wl = Wl {
            conn,
            queue,
            registry,
            state: State::default(),
            deadline,
        };
        wl.sync()?;
        Ok(wl)
    }

    fn qh(&self) -> QueueHandle<State> {
        self.queue.handle()
    }

    fn bind<I: Proxy + 'static>(&self, max_version: u32) -> Option<I>
    where
        State: Dispatch<I, ()>,
    {
        let g = self
            .state
            .globals
            .iter()
            .find(|g| g.interface == I::interface().name)?;
        Some(
            self.registry
                .bind(g.name, g.version.min(max_version), &self.qh(), ()),
        )
    }

    /// Binds every output and waits for their names.
    fn pick_output(&mut self, name: Option<&str>) -> Result<WlOutput, CaptureError> {
        let qh = self.qh();
        let outputs: Vec<Output> = self
            .state
            .globals
            .iter()
            .filter(|g| g.interface == WlOutput::interface().name)
            .map(|g| Output {
                proxy: self.registry.bind(g.name, g.version.min(4), &qh, ()),
                name: None,
                transform: None,
            })
            .collect();
        if outputs.is_empty() {
            return Err(CaptureError::NoOutput);
        }
        self.state.outputs = outputs;
        self.sync()?;
        let outputs = &self.state.outputs;
        let picked = name
            .and_then(|n| outputs.iter().find(|o| o.name.as_deref() == Some(n)))
            .unwrap_or(&outputs[0]);
        if let Some(t) = picked.transform
            && t != wl_output::Transform::Normal
        {
            log::warn!("capture: output transform {t:?}, keeping the frame as delivered");
        }
        Ok(picked.proxy.clone())
    }

    fn sync(&mut self) -> Result<(), CaptureError> {
        self.state.sync_done = false;
        let _cb = self.conn.display().sync(&self.qh(), ());
        self.wait(|s| s.sync_done)
    }

    fn wait(&mut self, done: impl Fn(&State) -> bool) -> Result<(), CaptureError> {
        let fail = |e: &dyn fmt::Display| CaptureError::Failed(e.to_string());
        loop {
            self.queue
                .dispatch_pending(&mut self.state)
                .map_err(|e| fail(&e))?;
            if done(&self.state) {
                return Ok(());
            }
            match self.conn.flush() {
                Err(e) if !would_block(&e) => return Err(fail(&e)),
                _ => {}
            }
            let Some(guard) = self.queue.prepare_read() else {
                continue;
            };
            let left = self
                .deadline
                .checked_duration_since(Instant::now())
                .ok_or(CaptureError::Timeout)?;
            let timeout = Timespec {
                tv_sec: left.as_secs() as _,
                tv_nsec: left.subsec_nanos() as _,
            };
            let ready = {
                let fd = guard.connection_fd();
                let mut fds = [PollFd::new(&fd, PollFlags::IN)];
                match poll(&mut fds, Some(&timeout)) {
                    Ok(n) => n > 0,
                    Err(Errno::INTR) => false,
                    Err(e) => return Err(fail(&e)),
                }
            };
            if ready {
                match guard.read() {
                    Err(e) if !would_block(&e) => return Err(fail(&e)),
                    _ => {}
                }
            }
        }
    }
}

fn would_block(e: &WaylandError) -> bool {
    matches!(e, WaylandError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock)
}

delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore wayland_client::protocol::wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wayland_client::protocol::wl_buffer::WlBuffer);

impl Dispatch<WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            state.globals.push(Global {
                name,
                interface,
                version,
            });
        }
    }
}

impl Dispatch<WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.sync_done = true;
        }
    }
}

impl Dispatch<WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(out) = state
            .outputs
            .iter_mut()
            .find(|o| o.proxy.id() == proxy.id())
        else {
            return;
        };
        match event {
            wl_output::Event::Name { name } => out.name = Some(name),
            wl_output::Event::Geometry {
                transform: WEnum::Value(t),
                ..
            } => out.transform = Some(t),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_follows_language_while_display_stays_english() {
        let e = CaptureError::Failed("boom".into());
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(
                CaptureError::Timeout.message(),
                "la captura agotó el tiempo de espera"
            );
            assert_eq!(e.message(), "la captura falló: boom");
            assert_eq!(e.to_string(), "capture failed: boom");
        });
        assert_eq!(e.message(), "capture failed: boom");
    }

    #[test]
    #[ignore = "needs a Wayland session"]
    fn captures_focused_output() {
        let f = smol::block_on(Capturer::output(None, false)).unwrap();
        assert!(f.width > 0 && f.height > 0);
        assert!(f.bytes.len() >= (f.stride * f.height) as usize);
    }

    #[test]
    #[ignore = "timing, needs a Wayland session"]
    fn capture_timing() {
        let mut times: Vec<Duration> = (0..20)
            .map(|_| {
                let t = Instant::now();
                smol::block_on(Capturer::output(None, false)).unwrap();
                t.elapsed()
            })
            .collect();
        times.sort();
        println!("median {:?}", (times[9] + times[10]) / 2);
    }

    #[test]
    #[ignore = "needs a Wayland session"]
    fn lists_toplevels() {
        let metas = smol::block_on(Capturer::toplevels()).unwrap();
        for m in &metas {
            println!("{m:?}");
        }
        assert!(!metas.is_empty());
    }
}
