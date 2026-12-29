use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, Flags, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

use super::shm::ShmBuffer;
use super::{CaptureError, State, Wl};
use crate::frame::{Format, Frame};

#[derive(Default)]
pub(super) struct Wlr {
    buffer: Option<(Format, u32, u32, u32)>,
    buffers_done: bool,
    y_invert: bool,
    result: Option<Result<(), String>>,
}

pub(super) fn capture_output(
    wl: &mut Wl,
    shm: &WlShm,
    manager: &ZwlrScreencopyManagerV1,
    output: &WlOutput,
    cursor: bool,
) -> Result<Frame, CaptureError> {
    let qh = wl.qh();
    let frame = manager.capture_output(cursor as i32, output, &qh, ());
    wl.wait(|s| s.wlr.buffers_done || s.wlr.result.is_some())?;
    let Some((format, w, h, stride)) = wl.state.wlr.buffer else {
        return Err(failure(wl, "no usable shm buffer"));
    };
    let buf = ShmBuffer::new(shm, (w, h, stride), format, &qh)?;
    frame.copy(&buf.buffer);
    wl.wait(|s| s.wlr.result.is_some())?;
    match wl.state.wlr.result.take() {
        Some(Ok(())) => {
            let mut f = buf.into_frame()?;
            if wl.state.wlr.y_invert {
                f.flip_y();
            }
            Ok(f)
        }
        Some(Err(reason)) => Err(CaptureError::Failed(reason)),
        None => unreachable!(),
    }
}

fn failure(wl: &mut Wl, fallback: &str) -> CaptureError {
    match wl.state.wlr.result.take() {
        Some(Err(reason)) => CaptureError::Failed(reason),
        _ => CaptureError::Failed(fallback.into()),
    }
}

delegate_noop!(State: ZwlrScreencopyManagerV1);

impl Dispatch<ZwlrScreencopyFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        frame: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::Event;
        let wlr = &mut state.wlr;
        match event {
            Event::Buffer {
                format: WEnum::Value(f),
                width,
                height,
                stride,
            } => {
                let format = match f {
                    wl_shm::Format::Xrgb8888 => Some(Format::Xrgb8888),
                    wl_shm::Format::Argb8888 => Some(Format::Argb8888),
                    _ => None,
                };
                if let Some(format) = format
                    && wlr.buffer.is_none()
                {
                    wlr.buffer = Some((format, width, height, stride));
                }
                // Before v3 there is no buffer_done; the single buffer event ends the list.
                wlr.buffers_done |= frame.version() < 3;
            }
            Event::BufferDone => wlr.buffers_done = true,
            Event::Flags { flags } => {
                wlr.y_invert = matches!(flags, WEnum::Value(f) if f.contains(Flags::YInvert));
            }
            Event::Ready { .. } => wlr.result = Some(Ok(())),
            Event::Failed => wlr.result = Some(Err("screencopy failed".into())),
            _ => {}
        }
    }
}
