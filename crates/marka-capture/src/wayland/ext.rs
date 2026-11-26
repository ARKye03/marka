use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop, event_created_child,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
    ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};

use super::shm::ShmBuffer;
use super::{CaptureError, State, Wl};
use crate::frame::{Format, Frame};
use crate::windows::ToplevelMeta;

#[derive(Default)]
pub(super) struct Ext {
    size: Option<(u32, u32)>,
    formats: Vec<u32>,
    session_done: bool,
    session_stopped: bool,
    frame: FrameState,
    toplevels: Vec<Toplevel>,
}

#[derive(Default)]
enum FrameState {
    #[default]
    Pending,
    Ready,
    Failed(String),
}

struct Toplevel {
    handle: ExtForeignToplevelHandleV1,
    meta: ToplevelMeta,
    done: bool,
}

pub(super) fn capture_output(
    wl: &mut Wl,
    shm: &WlShm,
    copy: &ExtImageCopyCaptureManagerV1,
    sources: &ExtOutputImageCaptureSourceManagerV1,
    output: &WlOutput,
    cursor: bool,
) -> Result<Frame, CaptureError> {
    let source = sources.create_source(output, &wl.qh(), ());
    copy_source(wl, shm, copy, &source, cursor)
}

pub(super) fn capture_toplevel(
    wl: &mut Wl,
    shm: &WlShm,
    copy: &ExtImageCopyCaptureManagerV1,
    sources: &ExtForeignToplevelImageCaptureSourceManagerV1,
    index: usize,
    cursor: bool,
) -> Result<Frame, CaptureError> {
    let handle = &wl.state.ext.toplevels[index].handle;
    let source = sources.create_source(handle, &wl.qh(), ());
    copy_source(wl, shm, copy, &source, cursor)
}

/// Waits until every announced toplevel has sent `done`.
pub(super) fn settle_toplevels(wl: &mut Wl) -> Result<(), CaptureError> {
    wl.sync()?;
    wl.wait(|s| s.ext.toplevels.iter().all(|t| t.done))
}

pub(super) fn metas(state: &State) -> Vec<ToplevelMeta> {
    state.ext.toplevels.iter().map(|t| t.meta.clone()).collect()
}

fn copy_source(
    wl: &mut Wl,
    shm: &WlShm,
    copy: &ExtImageCopyCaptureManagerV1,
    source: &ExtImageCaptureSourceV1,
    cursor: bool,
) -> Result<Frame, CaptureError> {
    let qh = wl.qh();
    let options = if cursor {
        Options::PaintCursors
    } else {
        Options::empty()
    };
    let session = copy.create_session(source, options, &qh, ());
    wl.wait(|s| s.ext.session_done || s.ext.session_stopped)?;
    let ext = &wl.state.ext;
    if ext.session_stopped {
        return Err(CaptureError::Failed("capture session stopped".into()));
    }
    let (w, h) = ext
        .size
        .ok_or_else(|| CaptureError::Failed("no buffer size".into()))?;
    let format = [Format::Xrgb8888, Format::Argb8888]
        .into_iter()
        .find(|f| ext.formats.iter().any(|c| Format::from_shm(*c) == Some(*f)))
        .ok_or_else(|| CaptureError::Failed("no usable shm format".into()))?;
    let buf = ShmBuffer::new(shm, (w, h, w * 4), format, &qh)?;
    let frame = session.create_frame(&qh, ());
    frame.attach_buffer(&buf.buffer);
    frame.damage_buffer(0, 0, w as i32, h as i32);
    frame.capture();
    wl.wait(|s| !matches!(s.ext.frame, FrameState::Pending))?;
    match std::mem::take(&mut wl.state.ext.frame) {
        FrameState::Ready => Ok(buf.into_frame()),
        FrameState::Failed(reason) => Err(CaptureError::Failed(reason)),
        FrameState::Pending => unreachable!(),
    }
}

delegate_noop!(State: ExtImageCopyCaptureManagerV1);
delegate_noop!(State: ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(State: ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(State: ignore ExtImageCaptureSourceV1);

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_session_v1::Event;
        let ext = &mut state.ext;
        match event {
            Event::BufferSize { width, height } => ext.size = Some((width, height)),
            Event::ShmFormat { format } => ext.formats.push(format.into()),
            Event::Done => ext.session_done = true,
            Event::Stopped => ext.session_stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_frame_v1::Event;
        match event {
            Event::Ready => state.ext.frame = FrameState::Ready,
            Event::Failed { reason } => {
                state.ext.frame = FrameState::Failed(format!("{reason:?}"));
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = event {
            state.ext.toplevels.push(Toplevel {
                handle: toplevel,
                meta: ToplevelMeta {
                    identifier: String::new(),
                    app_id: String::new(),
                    title: String::new(),
                },
                done: false,
            });
        }
    }

    event_created_child!(State, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_foreign_toplevel_handle_v1::Event;
        let Some(t) = state
            .ext
            .toplevels
            .iter_mut()
            .find(|t| t.handle.id() == handle.id())
        else {
            return;
        };
        match event {
            Event::Identifier { identifier } => t.meta.identifier = identifier,
            Event::AppId { app_id } => t.meta.app_id = app_id,
            Event::Title { title } => t.meta.title = title,
            Event::Done => t.done = true,
            Event::Closed => t.done = true,
            _ => {}
        }
    }
}
