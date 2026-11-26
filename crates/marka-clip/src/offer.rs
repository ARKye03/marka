use std::io;
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

use crate::{ALLOWLIST, OWN_MIME, SECRET_MIME};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Class {
    Own,
    Secret,
    Nothing,
    Mimes(Vec<String>),
}

/// Decides what to do with an offer before any of it is read.
pub fn classify(offered: &[String]) -> Class {
    if offered.iter().any(|m| m == OWN_MIME) {
        return Class::Own;
    }
    if offered.iter().any(|m| m == SECRET_MIME) {
        return Class::Secret;
    }
    let mut keep: Vec<String> = Vec::new();
    for m in offered {
        if ALLOWLIST.contains(&m.as_str()) && !keep.contains(m) {
            keep.push(m.clone());
        }
    }
    if keep.is_empty() {
        Class::Nothing
    } else {
        Class::Mimes(keep)
    }
}

const IMAGE_PREFERENCE: [&str; 4] = ["image/png", "image/webp", "image/jpeg", "image/bmp"];

/// Images first, best format first, so a large image keeps its best format under the cap;
/// everything else follows in offered order.
pub fn read_order(mimes: &[String]) -> Vec<String> {
    let mut order = mimes.to_vec();
    order.sort_by_key(|m| {
        IMAGE_PREFERENCE
            .iter()
            .position(|p| p == m)
            .unwrap_or(IMAGE_PREFERENCE.len())
    });
    order
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReadError {
    TooBig,
    TimedOut,
    Failed,
}

/// Reads `fd` to EOF. `None` on more than `limit` bytes, past `deadline`, or on error.
pub fn read_limited(fd: OwnedFd, limit: usize, deadline: Instant) -> Option<Vec<u8>> {
    read_bounded(fd, limit, deadline).ok()
}

pub(crate) fn read_bounded(
    fd: OwnedFd,
    limit: usize,
    deadline: Instant,
) -> Result<Vec<u8>, ReadError> {
    rustix::io::ioctl_fionbio(&fd, true).map_err(|_| ReadError::Failed)?;
    let mut data = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        wait(&fd, PollFlags::IN, deadline).map_err(|e| match e {
            Wait::TimedOut => ReadError::TimedOut,
            Wait::Failed(_) => ReadError::Failed,
        })?;
        match rustix::io::read(&fd, &mut buf) {
            Ok(0) => return Ok(data),
            Ok(n) => {
                if data.len() + n > limit {
                    return Err(ReadError::TooBig);
                }
                data.extend_from_slice(&buf[..n]);
            }
            Err(Errno::INTR | Errno::AGAIN) => {}
            Err(_) => return Err(ReadError::Failed),
        }
    }
}

/// Writes all of `data` or fails with `TimedOut` once `timeout` passes; a closed reader is
/// `BrokenPipe` (Rust ignores SIGPIPE, so EPIPE surfaces as an error).
pub fn write_all_timeout(fd: OwnedFd, data: &[u8], timeout: Duration) -> io::Result<()> {
    let deadline = Instant::now() + timeout;
    rustix::io::ioctl_fionbio(&fd, true)?;
    let mut rest = data;
    while !rest.is_empty() {
        match wait(&fd, PollFlags::OUT, deadline) {
            Ok(()) => {}
            Err(Wait::TimedOut) => return Err(io::ErrorKind::TimedOut.into()),
            Err(Wait::Failed(e)) => return Err(e.into()),
        }
        // POLLERR on a closed reader also lands here; the write then reports EPIPE.
        match rustix::io::write(&fd, rest) {
            Ok(n) => rest = &rest[n..],
            Err(Errno::INTR | Errno::AGAIN) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

enum Wait {
    TimedOut,
    Failed(Errno),
}

fn wait(fd: &OwnedFd, flags: PollFlags, deadline: Instant) -> Result<(), Wait> {
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or(Wait::TimedOut)?;
        let ts = Timespec::try_from(remaining).map_err(|_| Wait::TimedOut)?;
        let mut fds = [PollFd::new(fd, flags)];
        match poll(&mut fds, Some(&ts)) {
            Ok(0) => return Err(Wait::TimedOut),
            Ok(_) => return Ok(()),
            Err(Errno::INTR) => continue,
            Err(e) => return Err(Wait::Failed(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use rustix::pipe::{PipeFlags, pipe_with};

    use super::*;
    use crate::{OWN_MIME, SECRET_MIME};

    fn mimes(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn soon(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }

    #[test]
    fn classify_own() {
        let c = classify(&mimes(&["text/plain", OWN_MIME, SECRET_MIME]));
        assert_eq!(c, Class::Own);
    }

    #[test]
    fn classify_secret_wins() {
        let c = classify(&mimes(&["text/plain", SECRET_MIME]));
        assert_eq!(c, Class::Secret);
    }

    #[test]
    fn classify_nothing() {
        assert_eq!(classify(&mimes(&["image/x-xcf"])), Class::Nothing);
        assert_eq!(classify(&[]), Class::Nothing);
    }

    #[test]
    fn classify_keeps_offer_order() {
        let c = classify(&mimes(&[
            "image/png",
            "text/x-moz-url",
            "text/html",
            "text/plain",
            "text/html",
        ]));
        assert_eq!(
            c,
            Class::Mimes(mimes(&["image/png", "text/html", "text/plain"]))
        );
    }

    #[test]
    fn read_order_prefers_png_over_bmp() {
        let order = read_order(&mimes(&[
            "text/html",
            "image/bmp",
            "text/plain",
            "image/jpeg",
            "image/png",
            "image/webp",
        ]));
        assert_eq!(
            order,
            mimes(&[
                "image/png",
                "image/webp",
                "image/jpeg",
                "image/bmp",
                "text/html",
                "text/plain",
            ])
        );
        let text = mimes(&["text/plain;charset=utf-8", "text/html", "UTF8_STRING"]);
        assert_eq!(read_order(&text), text);
    }

    #[test]
    fn read_limited_returns_data() {
        let (r, w) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        rustix::io::write(&w, b"hello").unwrap();
        drop(w);
        assert_eq!(read_limited(r, 5, soon(1000)), Some(b"hello".to_vec()));
    }

    #[test]
    fn read_limited_rejects_oversize() {
        let (r, w) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        rustix::io::write(&w, b"hello").unwrap();
        drop(w);
        assert_eq!(read_limited(r, 4, soon(1000)), None);
    }

    #[test]
    fn read_limited_times_out() {
        let (r, _w) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        let start = Instant::now();
        assert_eq!(read_limited(r, 16, soon(100)), None);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn write_all_timeout_writes_all() {
        let (r, w) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        let data: Vec<u8> = (0..4 << 20).map(|i| i as u8).collect();
        let reader = thread::spawn(move || read_limited(r, 8 << 20, soon(5000)));
        write_all_timeout(w, &data, Duration::from_secs(5)).unwrap();
        assert_eq!(reader.join().unwrap(), Some(data));
    }

    #[test]
    fn write_all_timeout_times_out() {
        let (_r, w) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        let data = vec![0u8; 16 << 20];
        let start = Instant::now();
        let err = write_all_timeout(w, &data, Duration::from_millis(100)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn write_all_timeout_epipe_is_error() {
        let (r, w) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        drop(r);
        let start = Instant::now();
        let err = write_all_timeout(w, b"hello", Duration::from_secs(1)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
        assert!(start.elapsed() < Duration::from_millis(500));
    }
}
