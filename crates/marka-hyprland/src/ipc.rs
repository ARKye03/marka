use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;

use smol::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use smol::net::unix::UnixStream;
use smol::stream::StreamExt;

use crate::{
    Event, HyprState, parse_active_window, parse_active_workspace, parse_event, parse_workspaces,
};

const MAX_BACKOFF: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct Hypr {
    request_sock: PathBuf,
    event_sock: PathBuf,
}

fn present(v: Option<&str>) -> Option<&str> {
    v.filter(|s| !s.trim().is_empty())
}

fn invalid(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::new(ErrorKind::InvalidData, e)
}

impl Hypr {
    pub fn from_env() -> Result<Self> {
        let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
        let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
        Self::from_parts(runtime.as_deref(), sig.as_deref())
    }

    pub fn from_parts(runtime_dir: Option<&str>, signature: Option<&str>) -> Result<Self> {
        let (Some(runtime), Some(sig)) = (present(runtime_dir), present(signature)) else {
            return Err(Error::new(
                ErrorKind::NotFound,
                "XDG_RUNTIME_DIR or HYPRLAND_INSTANCE_SIGNATURE missing",
            ));
        };
        let dir = PathBuf::from(runtime).join("hypr").join(sig);
        Ok(Self {
            request_sock: dir.join(".socket.sock"),
            event_sock: dir.join(".socket2.sock"),
        })
    }

    pub fn request_socket(&self) -> &Path {
        &self.request_sock
    }

    pub async fn request(&self, cmd: &str) -> Result<String> {
        let mut stream = UnixStream::connect(&self.request_sock).await?;
        stream.write_all(cmd.as_bytes()).await?;
        stream.flush().await?;
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await?;
        Ok(reply)
    }

    pub async fn dispatch(&self, lua: &str) -> Result<()> {
        check_reply(&self.request(&format!("dispatch {lua}")).await?)
    }

    pub async fn snapshot(&self) -> Result<HyprState> {
        let mut state = HyprState {
            focused_ws: parse_active_workspace(&self.request("j/activeworkspace").await?)
                .map_err(invalid)?,
            ..HyprState::default()
        };
        state.set_occupancy(
            &parse_workspaces(&self.request("j/workspaces").await?).map_err(invalid)?,
        );
        if let Some((addr, title)) =
            parse_active_window(&self.request("j/activewindow").await?).map_err(invalid)?
        {
            state.active_addr = Some(addr);
            state.active_title = title;
        }
        Ok(state)
    }

    pub async fn watch(&self, mut on_event: impl FnMut(Event)) {
        self.watch_lines(|line| match line {
            None => on_event(Event::OccupancyChanged),
            Some(l) => {
                if let Some(ev) = parse_event(l) {
                    on_event(ev);
                }
            }
        })
        .await
    }

    pub async fn watch_lines(&self, mut on_line: impl FnMut(Option<&str>)) {
        let mut backoff = Duration::ZERO;
        loop {
            match UnixStream::connect(&self.event_sock).await {
                Ok(stream) => {
                    backoff = Duration::ZERO;
                    on_line(None);
                    let mut lines = BufReader::new(stream).lines();
                    loop {
                        match lines.next().await {
                            Some(Ok(line)) => on_line(Some(&line)),
                            Some(Err(e)) => {
                                log::warn!("hyprland event stream error: {e}");
                                break;
                            }
                            None => {
                                log::warn!("hyprland event stream closed");
                                break;
                            }
                        }
                    }
                }
                Err(e) => log::warn!("hyprland event socket connect failed: {e}"),
            }
            backoff = next_backoff(backoff);
            smol::Timer::after(backoff).await;
        }
    }
}

pub fn check_reply(reply: &str) -> Result<()> {
    match reply.trim() {
        "ok" => Ok(()),
        other => Err(Error::other(format!("hyprland dispatch failed: {other}"))),
    }
}

pub fn next_backoff(prev: Duration) -> Duration {
    if prev.is_zero() {
        Duration::from_secs(1)
    } else {
        (prev * 2).min(MAX_BACKOFF)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_require_both_env_values() {
        assert!(Hypr::from_parts(None, Some("sig")).is_err());
        assert!(Hypr::from_parts(Some("/run/user/1000"), None).is_err());
        assert!(Hypr::from_parts(Some("/run/user/1000"), Some("sig")).is_ok());
    }
    #[test]
    fn empty_or_blank_env_values_are_missing() {
        assert!(Hypr::from_parts(Some(""), Some("sig")).is_err());
        assert!(Hypr::from_parts(Some("/run/user/1000"), Some("")).is_err());
        assert!(Hypr::from_parts(Some("/run/user/1000"), Some("  \t")).is_err());
        assert!(Hypr::from_parts(Some("  "), Some("sig")).is_err());
        let e = Hypr::from_parts(Some("/run/user/1000"), Some(""))
            .err()
            .unwrap();
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
    }
    #[test]
    fn reply_check() {
        assert!(check_reply("ok").is_ok());
        assert!(check_reply("ok\n").is_ok());
        assert!(check_reply("error: bad").is_err());
    }
    #[test]
    fn backoff_doubles_and_caps() {
        use std::time::Duration as D;
        assert_eq!(next_backoff(D::ZERO), D::from_secs(1));
        assert_eq!(next_backoff(D::from_secs(1)), D::from_secs(2));
        assert_eq!(next_backoff(D::from_secs(16)), D::from_secs(30));
        assert_eq!(next_backoff(D::from_secs(30)), D::from_secs(30));
    }
}
