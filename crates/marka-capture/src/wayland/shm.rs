use std::fs::File;
use std::io;
use std::iter::repeat_n;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::sync::Arc;

use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use wayland_client::QueueHandle;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_shm::{self, WlShm};

use super::{CaptureError, State};
use crate::frame::{Format, Frame};

const MAX_BYTES: u64 = 1 << 30;

pub(super) struct ShmBuffer {
    pub(super) buffer: WlBuffer,
    file: File,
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
        let file = File::from(fd);
        let pool = shm.create_pool(file.as_fd(), len as i32, qh, ());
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
            file,
            len,
            width,
            height,
            stride,
            format,
        })
    }

    pub(super) fn into_frame(self) -> Result<Frame, CaptureError> {
        let bytes = read_shared(&self.file, self.len)
            .map_err(|e| CaptureError::Failed(format!("shm: {e}")))?;
        Ok(Frame {
            width: self.width,
            height: self.height,
            stride: self.stride,
            format: self.format,
            bytes,
        })
    }
}

fn read_shared(file: &File, len: usize) -> io::Result<Arc<[u8]>> {
    let mut bytes: Arc<[u8]> = repeat_n(0u8, len).collect();
    let buf = Arc::get_mut(&mut bytes).expect("a new Arc has one owner");
    file.read_exact_at(buf, 0)?;
    Ok(bytes)
}

impl Drop for ShmBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

#[cfg(test)]
mod tests {
    use std::io::{ErrorKind, Write};

    use super::*;

    #[test]
    fn read_shared_returns_file_contents() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"pixels and more").unwrap();
        assert_eq!(&*read_shared(&file, 6).unwrap(), b"pixels");
    }

    #[test]
    fn short_file_is_an_error() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"pix").unwrap();
        let err = read_shared(&file, 6).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
    }
}
