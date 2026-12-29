use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use marka_hyprland::next_backoff;
use serde::de::DeserializeOwned;
use smol::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use smol::net::unix::UnixStream;
use smol::stream::StreamExt;

use super::mirror::{Mirror, active_monitor, covered, slot_of, to_output, to_window};
use super::wire::{self, Space, action_json, parse_event, parse_response};
use crate::{Action, BarState, Change, Output, WORKSPACE_COUNT, Window, occupied_slots};

#[derive(Debug, Clone)]
pub struct Fht {
    sock: PathBuf,
    mru: Arc<Mutex<Vec<usize>>>,
}

type Windows = HashMap<usize, wire::Window>;

impl Fht {
    pub fn new(sock: PathBuf) -> Self {
        Self {
            sock,
            mru: Arc::default(),
        }
    }

    pub async fn request(&self, line: &str) -> io::Result<String> {
        let mut stream = UnixStream::connect(&self.sock).await?;
        stream.write_all(format!("{line}\n").as_bytes()).await?;
        stream.flush().await?;
        let mut reply = String::new();
        BufReader::new(stream).read_line(&mut reply).await?;
        if reply.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(reply.trim_end().to_owned())
    }

    async fn query<T: DeserializeOwned>(&self, req: &str, key: &str) -> io::Result<T> {
        parse_response(&self.request(req).await?, key)
    }

    async fn space(&self) -> io::Result<Space> {
        self.query("\"space\"", "space").await
    }

    async fn space_and_windows(&self) -> io::Result<(Space, Windows)> {
        Ok((
            self.space().await?,
            self.query("\"windows\"", "windows").await?,
        ))
    }

    pub async fn windows(&self) -> io::Result<Vec<Window>> {
        let (space, windows) = self.space_and_windows().await?;
        let outputs: HashMap<String, wire::Output> = self.query("\"outputs\"", "outputs").await?;
        let outputs: Vec<_> = outputs.into_values().collect();
        let workspaces = space
            .monitors
            .values()
            .flat_map(|m| {
                m.workspaces.iter().map(|&id| {
                    let ws = wire::Workspace {
                        id,
                        output: m.output.clone(),
                        windows: vec![],
                    };
                    (id, ws)
                })
            })
            .collect();
        let mru = self.mru.lock().unwrap().clone();
        let mut out: Vec<_> = windows
            .values()
            .map(|w| to_window(w, &space, &workspaces, &outputs, &mru))
            .collect();
        out.sort_by_key(|w| w.order);
        Ok(out)
    }

    pub async fn outputs(&self) -> io::Result<Vec<Output>> {
        let space = self.space().await?;
        let outputs: HashMap<String, wire::Output> = self.query("\"outputs\"", "outputs").await?;
        Ok(outputs.values().map(|o| to_output(o, &space)).collect())
    }

    pub async fn covered_outputs(&self) -> io::Result<Vec<String>> {
        let (space, windows) = self.space_and_windows().await?;
        Ok(covered(&space, windows.values()))
    }

    pub async fn occupancy(&self) -> io::Result<[bool; WORKSPACE_COUNT]> {
        let (space, windows) = self.space_and_windows().await?;
        Ok(occupancy(&space, &windows))
    }

    pub async fn bar_state(&self) -> io::Result<BarState> {
        let (space, windows) = self.space_and_windows().await?;
        let focused: Option<wire::Window> = self.query("\"focused-window\"", "window").await?;
        Ok(BarState {
            focused_ws: active_monitor(&space).map_or(0, |m| m.active_workspace_idx as i32 + 1),
            occupied: occupancy(&space, &windows),
            active_class: focused
                .as_ref()
                .and_then(|w| w.app_id.clone())
                .filter(|c| !c.is_empty()),
            active_id: focused.map(|w| w.id.to_string()),
        })
    }

    pub async fn dispatch(&self, a: &Action) -> io::Result<()> {
        // Unsetting a window that is not fullscreen makes fht drop another window's fullscreen.
        if let Action::SetFullscreen { id, on: false } = a
            && let Ok(id) = id.parse::<usize>()
            && let Some(w) = self
                .query::<Option<wire::Window>>(&format!(r#"{{"window":{id}}}"#), "window")
                .await?
            && !w.fullscreened
        {
            return Ok(());
        }
        let (space, occupied) = match a {
            Action::FocusWindow(_)
            | Action::CloseWindow(_)
            | Action::SetFullscreen { .. }
            | Action::SetFloating { .. } => (Space::default(), [false; WORKSPACE_COUNT]),
            Action::FocusRelative { .. } => {
                let (space, windows) = self.space_and_windows().await?;
                let occupied = occupancy(&space, &windows);
                (space, occupied)
            }
            _ => (self.space().await?, [false; WORKSPACE_COUNT]),
        };
        for line in action_json(a, &space, occupied) {
            self.query::<()>(&line, "").await?;
        }
        Ok(())
    }

    pub async fn watch(&self, mut on: impl FnMut(Change)) {
        let mut backoff = Duration::ZERO;
        loop {
            match self.session(&mut on, &mut backoff).await {
                Ok(()) => log::warn!("fht event stream closed"),
                Err(e) => log::warn!("fht event stream error: {e}"),
            }
            backoff = next_backoff(backoff);
            smol::Timer::after(backoff).await;
        }
    }

    async fn session(&self, on: &mut impl FnMut(Change), backoff: &mut Duration) -> io::Result<()> {
        let mut stream = UnixStream::connect(&self.sock).await?;
        stream.write_all(b"\"subscribe\"\n").await?;
        *backoff = Duration::ZERO;
        on(Change::Connected);
        let mut mirror = Mirror::default();
        let mut lines = BufReader::new(stream).lines();
        while let Some(line) = lines.next().await {
            let Some(ev) = parse_event(&line?) else {
                continue;
            };
            let changes = mirror.apply(ev);
            *self.mru.lock().unwrap() = mirror.mru().to_vec();
            for c in changes {
                on(c);
            }
        }
        Ok(())
    }
}

fn occupancy(space: &Space, windows: &Windows) -> [bool; WORKSPACE_COUNT] {
    occupied_slots(
        windows
            .values()
            .filter_map(|w| slot_of(space, w.workspace_id)),
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::Value;
    use smol::net::unix::UnixListener;

    use super::*;

    const EVENTS: &str = include_str!("fixtures/events.json");

    fn serve(dir: &Path, reply: String) -> (PathBuf, smol::channel::Receiver<String>) {
        let sock = dir.join("fht.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let (tx, rx) = smol::channel::bounded(1);
        smol::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream.clone());
            let mut got = String::new();
            reader.read_line(&mut got).await.unwrap();
            let mut writer = stream;
            writer.write_all(reply.as_bytes()).await.unwrap();
            tx.send(got).await.unwrap();
            smol::future::pending::<()>().await;
        })
        .detach();
        (sock, rx)
    }

    #[test]
    fn request_to_missing_socket_errors() {
        let fht = Fht::new("/nonexistent".into());
        assert!(smol::block_on(fht.request("\"space\"")).is_err());
    }

    #[test]
    fn request_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let (sock, server) = serve(dir.path(), "\"noop\"\n".into());
        let reply = smol::block_on(Fht::new(sock).request("\"windows\"")).unwrap();
        assert_eq!(reply, "\"noop\"");
        assert_eq!(smol::block_on(server.recv()).unwrap(), "\"windows\"\n");
    }

    #[test]
    fn unset_fullscreen_skips_window_not_fullscreen() {
        let window = include_str!("fixtures/window.json").trim();
        let dir = tempfile::tempdir().unwrap();
        let (sock, server) = serve(dir.path(), format!("{{\"window\":{window}}}\n"));
        let unset = Action::SetFullscreen {
            id: "5".into(),
            on: false,
        };
        smol::block_on(Fht::new(sock).dispatch(&unset)).unwrap();
        assert_eq!(smol::block_on(server.recv()).unwrap(), "{\"window\":5}\n");
    }

    #[test]
    fn watch_emits_connected_then_changes() {
        let events: Vec<Value> = serde_json::from_str(EVENTS).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (sock, server) = serve(dir.path(), format!("{}\n", events[1]));
        let fht = Fht::new(sock);
        let (tx, rx) = smol::channel::unbounded();
        let first_two = smol::block_on(smol::future::or(
            async {
                fht.watch(|c| tx.try_send(c).unwrap()).await;
                vec![]
            },
            async { vec![rx.recv().await.unwrap(), rx.recv().await.unwrap()] },
        ));
        assert_eq!(smol::block_on(server.recv()).unwrap(), "\"subscribe\"\n");
        assert_eq!(
            first_two,
            [Change::Connected, Change::ActiveWindow(Some("5".into()))]
        );
    }
}
