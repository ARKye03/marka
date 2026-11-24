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
