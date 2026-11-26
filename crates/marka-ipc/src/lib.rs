use std::fmt;
use std::io::{self, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use smol::Async;
use smol::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

const WRITE_TIMEOUT: Duration = Duration::from_secs(1);
const READ_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_LINE: u64 = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Toggle(String),
}

impl Command {
    pub fn to_line(&self) -> String {
        match self {
            Command::Toggle(window) => format!("toggle {window}\n"),
        }
    }
}

pub fn parse_command(line: &str) -> Option<Command> {
    let mut parts = line.split_whitespace();
    let verb = parts.next()?;
    let arg = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    match verb {
        "toggle" => Some(Command::Toggle(arg.to_owned())),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Toggle(String),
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
            Request::Toggle(_) | Request::Quit | Request::Restart | Request::Reload => None,
        }
    }

    pub fn to_line(&self) -> String {
        match self {
            Request::Toggle(window) => format!("toggle {window}\n"),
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

pub fn send(path: &Path, cmd: &Command) -> io::Result<()> {
    let mut stream = UnixStream::connect(path)?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    stream.write_all(cmd.to_line().as_bytes())?;
    stream.flush()
}

pub async fn serve(listener: UnixListener, on_cmd: impl Fn(Command)) {
    let listener = match Async::new(listener) {
        Ok(l) => l,
        Err(e) => {
            log::error!("ipc: cannot register listener: {e}");
            return;
        }
    };
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(e) => {
                log::warn!("ipc: accept failed: {e}");
                // Persistent errors (e.g. EMFILE) would otherwise spin.
                smol::Timer::after(Duration::from_millis(50)).await;
                continue;
            }
        };
        let read = async {
            let mut line = String::new();
            let mut reader = BufReader::new(stream.take(MAX_LINE));
            reader.read_line(&mut line).await.map(|_| line)
        };
        let timeout = async {
            smol::Timer::after(READ_TIMEOUT).await;
            Err(io::ErrorKind::TimedOut.into())
        };
        match smol::future::or(read, timeout).await {
            Ok(line) => match parse_command(&line) {
                Some(cmd) => on_cmd(cmd),
                None => log::warn!("ipc: ignoring unparseable command {:?}", line.trim_end()),
            },
            Err(e) => log::warn!("ipc: read failed: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("marka-ipc-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn parses() {
        assert!(
            matches!(parse_command("toggle runner\n"), Some(Command::Toggle(w)) if w == "runner")
        );
        assert!(parse_command("toggle").is_none());
        assert!(parse_command("").is_none());
        assert!(parse_command("frob x").is_none());
        assert_eq!(
            Command::Toggle("runner".into()).to_line(),
            "toggle runner\n"
        );
    }

    fn all_requests() -> Vec<Request> {
        let mut v = vec![
            Request::Toggle("runner".into()),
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
        assert!(send(&p, &Command::Toggle("runner".into())).is_err());
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn roundtrip() {
        let p = tmp("roundtrip.sock");
        let listener = bind(&p).unwrap();
        let got: Arc<Mutex<Vec<Command>>> = Arc::default();
        let sink = got.clone();
        let path = p.clone();
        smol::block_on(smol::future::race(
            async move { serve(listener, move |c| sink.lock().unwrap().push(c)).await },
            async {
                std::thread::spawn(move || send(&path, &Command::Toggle("runner".into())).unwrap());
                while got.lock().unwrap().is_empty() {
                    smol::Timer::after(Duration::from_millis(10)).await;
                }
            },
        ));
        assert_eq!(*got.lock().unwrap(), vec![Command::Toggle("runner".into())]);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn serve_skips_garbage_lines() {
        use std::io::Write;
        let p = tmp("garbage.sock");
        let listener = bind(&p).unwrap();
        let got: Arc<Mutex<Vec<Command>>> = Arc::default();
        let sink = got.clone();
        let path = p.clone();
        smol::block_on(smol::future::race(
            async move { serve(listener, move |c| sink.lock().unwrap().push(c)).await },
            async {
                std::thread::spawn(move || {
                    let mut s = std::os::unix::net::UnixStream::connect(&path).unwrap();
                    s.write_all(b"frob x\n").unwrap();
                    drop(s);
                    send(&path, &Command::Toggle("runner".into())).unwrap();
                });
                while got.lock().unwrap().is_empty() {
                    smol::Timer::after(Duration::from_millis(10)).await;
                }
            },
        ));
        assert_eq!(*got.lock().unwrap(), vec![Command::Toggle("runner".into())]);
        let _ = std::fs::remove_file(&p);
    }
}
