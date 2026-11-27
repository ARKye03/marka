use std::os::fd::AsFd;
use std::ptr::NonNull;
use std::sync::Arc;

use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use wayland_client::QueueHandle;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_shm::{self, WlShm};

use super::{CaptureError, State};
use crate::frame::{Format, Frame};

const MAX_BYTES: u64 = 1 << 30;

pub(super) struct ShmBuffer {
    pub(super) buffer: WlBuffer,
    map: NonNull<u8>,
    len: usize,
    width: u32,
    height: u32,
    stride: u32,
    format: Format,
}

impl ShmBuffer {
    pub(super) fn new(
        shm: &WlShm,
        (width, height, stride): (u32, u32, u32),
        format: Format,
        qh: &QueueHandle<State>,
    ) -> Result<ShmBuffer, CaptureError> {
        let bytes = stride as u64 * height as u64;
        if width == 0 || height == 0 || stride < width.saturating_mul(4) || bytes > MAX_BYTES {
            return Err(CaptureError::Failed(format!(
                "unusable buffer {width}x{height} stride {stride}"
            )));
        }
        let len = bytes as usize;
        let fail = |e: rustix::io::Errno| CaptureError::Failed(format!("shm: {e}"));
        let fd = memfd_create("marka-capture", MemfdFlags::CLOEXEC).map_err(fail)?;
        ftruncate(&fd, bytes).map_err(fail)?;
        // SAFETY: fresh private mapping of a memfd we own; unmapped in Drop.
        let ptr = unsafe {
            mmap(
                std::ptr::null_mut(),
                len,
                ProtFlags::READ,
                MapFlags::SHARED,
                &fd,
                0,
            )
        }
        .map_err(fail)?;
        let map = NonNull::new(ptr.cast::<u8>()).ok_or_else(|| fail(rustix::io::Errno::NOMEM))?;
        let pool = shm.create_pool(fd.as_fd(), len as i32, qh, ());
        let wl_format = match format {
            Format::Xrgb8888 => wl_shm::Format::Xrgb8888,
            Format::Argb8888 => wl_shm::Format::Argb8888,
        };
        let buffer = pool.create_buffer(
            0,
            width as i32,
            height as i32,
            stride as i32,
            wl_format,
            qh,
            (),
        );
        pool.destroy();
        Ok(ShmBuffer {
            buffer,
            map,
            len,
            width,
            height,
            stride,
            format,
        })
    }

    pub(super) fn into_frame(self) -> Frame {
        // SAFETY: the mapping is `len` readable bytes and lives until `self` drops.
        let bytes: Arc<[u8]> =
            unsafe { std::slice::from_raw_parts(self.map.as_ptr(), self.len) }.into();
        Frame {
            width: self.width,
            height: self.height,
            stride: self.stride,
            format: self.format,
            bytes,
        }
    }
}

impl Drop for ShmBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
        // SAFETY: `map`/`len` come from the mmap in `new` and are unmapped once.
        let _ = unsafe { munmap(self.map.as_ptr().cast(), self.len) };
    }
}
