use std::fmt;
use std::future::Future;
use std::io::{self, BufRead, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use smol::Async;
use smol::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};

const WRITE_TIMEOUT: Duration = Duration::from_secs(1);
const READ_TIMEOUT: Duration = Duration::from_secs(1);
const REPLY_TIMEOUT: Duration = Duration::from_millis(1500);
const CLIENT_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_LINE: u64 = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Toggle(String),
    Tap(String),
    Quit,
    Restart,
    Reload,
    Volume(VolumeOp),
    Mic(MicOp),
    Brightness(BrightnessOp),
    Capture(CaptureOp),
    Osd(OsdOp),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VolumeOp {
    Up(u8),
    Down(u8),
    Mute,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MicOp {
    Mute,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrightnessOp {
    Up(u8),
    Down(u8),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OsdOp {
    CapsLock,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureOp {
    Toolbar,
    Shot {
        mode: CaptureMode,
        record: bool,
        delay: Option<u32>,
    },
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    Screen,
    Window,
    Region,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Topic {
    Audio,
    Brightness,
    Capture,
    Osd,
}

impl Topic {
    pub fn name(self) -> &'static str {
        match self {
            Topic::Audio => "audio",
            Topic::Brightness => "brightness",
            Topic::Capture => "capture",
            Topic::Osd => "osd",
        }
    }
}

impl CaptureMode {
    fn name(&self) -> &'static str {
        match self {
            CaptureMode::Screen => "screen",
            CaptureMode::Window => "window",
            CaptureMode::Region => "region",
        }
    }
}

impl Request {
    pub fn topic(&self) -> Option<Topic> {
        match self {
            Request::Volume(_) | Request::Mic(_) => Some(Topic::Audio),
            Request::Brightness(_) => Some(Topic::Brightness),
            Request::Capture(_) => Some(Topic::Capture),
            Request::Osd(_) => Some(Topic::Osd),
            Request::Toggle(_)
            | Request::Tap(_)
            | Request::Quit
            | Request::Restart
            | Request::Reload => None,
        }
    }

    pub fn to_line(&self) -> String {
        match self {
            Request::Toggle(window) => format!("toggle {window}\n"),
            Request::Tap(window) => format!("tap {window}\n"),
            Request::Quit => "quit\n".into(),
            Request::Restart => "restart\n".into(),
            Request::Reload => "reload\n".into(),
            Request::Volume(VolumeOp::Up(n)) => format!("volume up {n}\n"),
            Request::Volume(VolumeOp::Down(n)) => format!("volume down {n}\n"),
            Request::Volume(VolumeOp::Mute) => "volume mute\n".into(),
            Request::Mic(MicOp::Mute) => "mic mute\n".into(),
            Request::Brightness(BrightnessOp::Up(n)) => format!("brightness up {n}\n"),
            Request::Brightness(BrightnessOp::Down(n)) => format!("brightness down {n}\n"),
            Request::Capture(CaptureOp::Toolbar) => "capture\n".into(),
            Request::Capture(CaptureOp::Stop) => "capture stop\n".into(),
            Request::Capture(CaptureOp::Shot {
                mode,
                record,
                delay,
            }) => {
                let mut line = format!("capture {}", mode.name());
                if *record {
                    line.push_str(" record");
                }
                if let Some(secs) = delay {
                    line.push_str(&format!(" delay {secs}"));
                }
                line.push('\n');
                line
            }
            Request::Osd(OsdOp::CapsLock) => "osd capslock\n".into(),
        }
    }
}

fn parse_step(s: &str) -> Option<u8> {
    s.parse().ok().filter(|n| (1..=100).contains(n))
}

fn parse_capture(args: &[&str]) -> Option<CaptureOp> {
    let (mode, rest) = match args {
        [] => return Some(CaptureOp::Toolbar),
        ["stop"] => return Some(CaptureOp::Stop),
        ["screen", rest @ ..] => (CaptureMode::Screen, rest),
        ["window", rest @ ..] => (CaptureMode::Window, rest),
        ["region", rest @ ..] => (CaptureMode::Region, rest),
        _ => return None,
    };
    let (record, rest) = match rest {
        ["record", rest @ ..] => (true, rest),
        _ => (false, rest),
    };
    let delay = match rest {
        [] => None,
        ["delay", secs] => Some(secs.parse().ok()?),
        _ => return None,
    };
    Some(CaptureOp::Shot {
        mode,
        record,
        delay,
    })
}

pub fn parse_request(line: &str) -> Option<Request> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    Some(match tokens.as_slice() {
        ["toggle", window] => Request::Toggle((*window).to_owned()),
        ["tap", window] => Request::Tap((*window).to_owned()),
        ["quit"] => Request::Quit,
        ["restart"] => Request::Restart,
        ["reload"] => Request::Reload,
        ["volume", "up", n] => Request::Volume(VolumeOp::Up(parse_step(n)?)),
        ["volume", "down", n] => Request::Volume(VolumeOp::Down(parse_step(n)?)),
        ["volume", "mute"] => Request::Volume(VolumeOp::Mute),
        ["mic", "mute"] => Request::Mic(MicOp::Mute),
        ["brightness", "up", n] => Request::Brightness(BrightnessOp::Up(parse_step(n)?)),
        ["brightness", "down", n] => Request::Brightness(BrightnessOp::Down(parse_step(n)?)),
        ["capture", args @ ..] => Request::Capture(parse_capture(args)?),
        ["osd", "capslock"] => Request::Osd(OsdOp::CapsLock),
        _ => return None,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Ok,
    Err(String),
}

impl Reply {
    pub fn to_line(&self) -> String {
        match self {
            Reply::Ok => "ok\n".into(),
            Reply::Err(msg) => format!("err {}\n", msg.replace(['\r', '\n'], " ")),
        }
    }
}

pub fn parse_reply(line: &str) -> Option<Reply> {
    let line = line.trim_end_matches(['\r', '\n']);
    match line {
        "ok" => Some(Reply::Ok),
        _ => line.strip_prefix("err ").map(|m| Reply::Err(m.to_owned())),
    }
}

#[derive(Debug)]
pub enum SendError {
    Connect(io::Error),
    Closed,
    Timeout,
}

pub fn socket_path() -> io::Result<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "XDG_RUNTIME_DIR is not set"))?;
    Ok(PathBuf::from(dir).join("marka.sock"))
}

#[derive(Debug)]
pub enum BindError {
    AlreadyRunning,
    Io(io::Error),
}

impl fmt::Display for BindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BindError::AlreadyRunning => f.write_str("another marka instance is already running"),
            BindError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for BindError {}

impl From<io::Error> for BindError {
    fn from(e: io::Error) -> Self {
        BindError::Io(e)
    }
}

pub fn bind(path: &Path) -> Result<UnixListener, BindError> {
    if path.exists() {
        if UnixStream::connect(path).is_ok() {
            return Err(BindError::AlreadyRunning);
        }
        std::fs::remove_file(path)?;
    }
    Ok(UnixListener::bind(path)?)
}

pub struct Responder(smol::channel::Sender<Reply>);

impl Responder {
    pub fn send(self, reply: Reply) {
        let _ = self.0.try_send(reply);
    }
}

pub fn send(path: &Path, req: &Request) -> Result<Reply, SendError> {
    let mut stream = UnixStream::connect(path).map_err(SendError::Connect)?;
    let io = |e: io::Error| match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => SendError::Timeout,
        _ => SendError::Closed,
    };
    stream
        .set_write_timeout(Some(WRITE_TIMEOUT))
        .and_then(|()| stream.set_read_timeout(Some(CLIENT_TIMEOUT)))
        .map_err(io)?;
    stream
        .write_all(req.to_line().as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|_| SendError::Closed)?;
    let mut line = String::new();
    match std::io::BufReader::new((&stream).take(MAX_LINE)).read_line(&mut line) {
        Ok(0) => Err(SendError::Closed),
        Ok(_) => parse_reply(&line).ok_or(SendError::Closed),
        Err(e) => Err(io(e)),
    }
}

async fn timed<T>(limit: Duration, fut: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    let timeout = async {
        smol::Timer::after(limit).await;
        Err(io::ErrorKind::TimedOut.into())
    };
    smol::future::or(fut, timeout).await
}

async fn exchange(mut stream: &Async<UnixStream>, on_request: &impl Fn(Request, Responder)) {
    let mut line = String::new();
    let read = timed(READ_TIMEOUT, async {
        smol::io::BufReader::new(stream.take(MAX_LINE))
            .read_line(&mut line)
            .await
    })
    .await;
    if let Err(e) = read {
        log::warn!("ipc: read failed: {e}");
        return;
    }
    let reply = match parse_request(&line) {
        None => {
            log::warn!("ipc: unparseable request {:?}", line.trim_end());
            Reply::Err("unknown request".into())
        }
        Some(req) => {
            let (tx, rx) = smol::channel::bounded(1);
            on_request(req, Responder(tx));
            let answer = async { Ok(rx.recv().await) };
            match timed(REPLY_TIMEOUT, answer).await {
                Ok(Ok(reply)) => reply,
                Ok(Err(_)) => Reply::Err("shell dropped the request".into()),
                Err(_) => Reply::Err("shell did not answer in time".into()),
            }
        }
    };
    if let Err(e) = timed(WRITE_TIMEOUT, stream.write_all(reply.to_line().as_bytes())).await {
        log::warn!("ipc: write failed: {e}");
    }
}

pub async fn serve(listener: UnixListener, on_request: impl Fn(Request, Responder)) {
    let listener = match Async::new(listener) {
        Ok(l) => l,
        Err(e) => {
            log::error!("ipc: cannot register listener: {e}");
            return;
        }
    };
    loop {
        match listener.accept().await {
            Ok((stream, _)) => exchange(&stream, &on_request).await,
            Err(e) => {
                log::warn!("ipc: accept failed: {e}");
                // Persistent errors (e.g. EMFILE) would otherwise spin.
                smol::Timer::after(Duration::from_millis(50)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::io::BufRead;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("marka-ipc-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    fn all_requests() -> Vec<Request> {
        let mut v = vec![
            Request::Toggle("runner".into()),
            Request::Tap("emoji".into()),
            Request::Quit,
            Request::Restart,
            Request::Reload,
            Request::Volume(VolumeOp::Up(1)),
            Request::Volume(VolumeOp::Down(100)),
            Request::Volume(VolumeOp::Mute),
            Request::Mic(MicOp::Mute),
            Request::Brightness(BrightnessOp::Up(5)),
            Request::Brightness(BrightnessOp::Down(100)),
            Request::Capture(CaptureOp::Toolbar),
            Request::Capture(CaptureOp::Stop),
            Request::Osd(OsdOp::CapsLock),
        ];
        for mode in [
            CaptureMode::Screen,
            CaptureMode::Window,
            CaptureMode::Region,
        ] {
            for record in [false, true] {
                for delay in [None, Some(3)] {
                    v.push(Request::Capture(CaptureOp::Shot {
                        mode: mode.clone(),
                        record,
                        delay,
                    }));
                }
            }
        }
        v
    }

    #[test]
    fn request_lines_round_trip() {
        for r in all_requests() {
            assert_eq!(parse_request(&r.to_line()), Some(r));
        }
        assert_eq!(
            parse_request("capture region record delay 3"),
            Some(Request::Capture(CaptureOp::Shot {
                mode: CaptureMode::Region,
                record: true,
                delay: Some(3)
            }))
        );
        assert_eq!(
            parse_request("capture"),
            Some(Request::Capture(CaptureOp::Toolbar))
        );
        assert_eq!(parse_request("quit\n"), Some(Request::Quit));
    }

    #[test]
    fn bad_request_lines() {
        for line in [
            "volume up 0",
            "volume up 101",
            "volume up",
            "volume up x",
            "capture frob",
            "capture region delay",
            "capture region delay 3 record",
            "quit now",
            "toggle",
            "toggle a b",
            "tap",
            "tap a b",
            "mic up 5",
            "osd numlock",
            "",
        ] {
            assert_eq!(parse_request(line), None, "{line:?}");
        }
    }

    #[test]
    fn topics() {
        assert_eq!(Request::Volume(VolumeOp::Mute).topic(), Some(Topic::Audio));
        assert_eq!(Request::Mic(MicOp::Mute).topic(), Some(Topic::Audio));
        assert_eq!(
            Request::Brightness(BrightnessOp::Up(5)).topic(),
            Some(Topic::Brightness)
        );
        assert_eq!(
            Request::Capture(CaptureOp::Stop).topic(),
            Some(Topic::Capture)
        );
        assert_eq!(Request::Osd(OsdOp::CapsLock).topic(), Some(Topic::Osd));
        for r in [
            Request::Toggle("x".into()),
            Request::Tap("x".into()),
            Request::Quit,
            Request::Restart,
            Request::Reload,
        ] {
            assert_eq!(r.topic(), None);
        }
        assert_eq!(Topic::Audio.name(), "audio");
        assert_eq!(Topic::Brightness.name(), "brightness");
        assert_eq!(Topic::Capture.name(), "capture");
        assert_eq!(Topic::Osd.name(), "osd");
    }

    #[test]
    fn reply_lines() {
        assert_eq!(Reply::Ok.to_line(), "ok\n");
        assert_eq!(parse_reply("ok\n"), Some(Reply::Ok));
        assert_eq!(Reply::Err("a\nb".into()).to_line(), "err a b\n");
        assert_eq!(
            parse_reply("err unknown window foo\n"),
            Some(Reply::Err("unknown window foo".into()))
        );
        assert_eq!(parse_reply("yes"), None);
    }

    #[test]
    fn bind_replaces_stale_socket() {
        let p = tmp("stale.sock");
        drop(bind(&p).unwrap());
        assert!(p.exists());
        let l = bind(&p);
        assert!(l.is_ok());
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn bind_detects_running_instance() {
        let p = tmp("running.sock");
        let _first = bind(&p).unwrap();
        assert!(matches!(bind(&p), Err(BindError::AlreadyRunning)));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn send_without_server_fails_fast() {
        let p = tmp("nobody.sock");
        let t = Instant::now();
        assert!(matches!(
            send(&p, &Request::Toggle("runner".into())),
            Err(SendError::Connect(_))
        ));
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    fn with_server<T: Send + 'static>(
        name: &str,
        on_request: impl Fn(Request, Responder) + 'static,
        client: impl FnOnce(PathBuf) -> T + Send + 'static,
    ) -> T {
        let p = tmp(name);
        let listener = bind(&p).unwrap();
        let (tx, rx) = smol::channel::bounded(1);
        let path = p.clone();
        let out = smol::block_on(smol::future::race(
            async move {
                serve(listener, on_request).await;
                unreachable!()
            },
            async move {
                std::thread::spawn(move || tx.send_blocking(client(path)).unwrap());
                rx.recv().await.unwrap()
            },
        ));
        let _ = std::fs::remove_file(&p);
        out
    }

    #[test]
    fn replies_ok_and_err() {
        let (quit, toggle) = with_server(
            "replies.sock",
            |req, responder| match req {
                Request::Toggle(w) => responder.send(Reply::Err(format!("unknown window {w}"))),
                _ => responder.send(Reply::Ok),
            },
            |p| {
                (
                    send(&p, &Request::Quit).unwrap(),
                    send(&p, &Request::Toggle("foo".into())).unwrap(),
                )
            },
        );
        assert_eq!(quit, Reply::Ok);
        assert_eq!(toggle, Reply::Err("unknown window foo".into()));
    }

    #[test]
    fn garbage_gets_unknown_request() {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let line = with_server(
            "garbage.sock",
            move |_, responder| {
                seen.fetch_add(1, Ordering::SeqCst);
                responder.send(Reply::Ok);
            },
            |p| {
                let mut s = UnixStream::connect(p).unwrap();
                s.write_all(b"frob x\n").unwrap();
                let mut line = String::new();
                std::io::BufReader::new(s).read_line(&mut line).unwrap();
                line
            },
        );
        assert_eq!(line, "err unknown request\n");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn dropped_responder_errs() {
        let reply = with_server(
            "dropped.sock",
            |_, responder| drop(responder),
            |p| send(&p, &Request::Quit).unwrap(),
        );
        assert_eq!(reply, Reply::Err("shell dropped the request".into()));
    }

    #[test]
    fn unanswered_request_times_out() {
        let t = Instant::now();
        let held = Rc::new(RefCell::new(Vec::new()));
        let sink = held.clone();
        let reply = with_server(
            "unanswered.sock",
            move |_, responder| sink.borrow_mut().push(responder),
            |p| send(&p, &Request::Quit).unwrap(),
        );
        assert_eq!(reply, Reply::Err("shell did not answer in time".into()));
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn silent_reader_does_not_block_next() {
        let t = Instant::now();
        let reply = with_server(
            "silent-reader.sock",
            |_, responder| responder.send(Reply::Ok),
            |p| {
                let mut s = UnixStream::connect(&p).unwrap();
                s.write_all(b"quit\n").unwrap();
                let reply = send(&p, &Request::Quit).unwrap();
                drop(s);
                reply
            },
        );
        assert_eq!(reply, Reply::Ok);
        assert!(t.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn send_times_out_on_silent_shell() {
        let p = tmp("silent-shell.sock");
        let listener = UnixListener::bind(&p).unwrap();
        let holder = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_secs(3));
            drop(stream);
        });
        let t = Instant::now();
        assert!(matches!(send(&p, &Request::Quit), Err(SendError::Timeout)));
        let took = t.elapsed();
        assert!(took >= Duration::from_secs(2) && took < Duration::from_secs(3));
        holder.join().unwrap();
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn send_reports_eof() {
        let p = tmp("eof.sock");
        let listener = UnixListener::bind(&p).unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            std::io::BufReader::new(&stream)
                .read_line(&mut line)
                .unwrap();
        });
        assert!(matches!(send(&p, &Request::Quit), Err(SendError::Closed)));
        server.join().unwrap();
        let _ = std::fs::remove_file(&p);
    }
}
