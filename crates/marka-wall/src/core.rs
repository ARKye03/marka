use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use smol::channel::{Receiver, Sender};
use smol::future;

use crate::decode::{DecodeError, Source, decode};
use crate::render::{Frame, FrameKey, pixel_size, render};
use crate::wayland::{Command, Event, OutputInfo, Status};
use crate::{Choice, Dir, Mode, State};

const MAX_IN_FLIGHT: usize = 4;
const DEFAULT_TARGET: (u32, u32) = (1920, 1080);

#[derive(Clone, Debug, PartialEq)]
pub struct OutputRow {
    pub name: String,
    pub description: String,
    pub path: Option<PathBuf>,
    pub logical: (u32, u32),
    pub scale: f64,
}

/// A client request; each carries the sender its reply goes to.
#[derive(Debug)]
pub enum Request {
    /// Validates every path before touching any state; the error names the failing path.
    SetPlaylist {
        paths: Vec<PathBuf>,
        mode: Option<Mode>,
        reply: Sender<Result<(), String>>,
    },
    Pin {
        output: String,
        path: PathBuf,
        mode: Option<Mode>,
        reply: Sender<Result<(), String>>,
    },
    SetMode {
        mode: Mode,
        reply: Sender<()>,
    },
    Step(Dir, Sender<()>),
    /// An empty output name asks for the playlist's current entry with the state mode.
    Get(String, Sender<Option<Choice>>),
    Playlist(Sender<(Vec<PathBuf>, usize)>),
    /// Sorted by name; `path` is what is drawn there.
    Outputs(Sender<Vec<OutputRow>>),
    Available(Sender<bool>),
}

struct Loaded {
    path: PathBuf,
    mtime: Option<SystemTime>,
    source: Source,
}

fn mtime_of(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn load(path: PathBuf, target: (u32, u32)) -> Result<Loaded, String> {
    let path_in = path.clone();
    let path = std::fs::canonicalize(&path).map_err(|e| DecodeError::Io(e).message(&path_in))?;
    let mtime = mtime_of(&path);
    let source = decode(&path, target).map_err(|e| e.message(&path))?;
    Ok(Loaded {
        path,
        mtime,
        source,
    })
}

/// Decodes up to `MAX_IN_FLIGHT` paths at once; reports the first failure in input order.
/// Only the first decoded source is kept.
async fn validate(
    paths: Vec<PathBuf>,
    target: (u32, u32),
) -> Result<(Vec<PathBuf>, Option<Loaded>), String> {
    let mut paths = paths.into_iter();
    let mut pending = VecDeque::new();
    let mut canonical = Vec::new();
    let mut first = None;
    loop {
        while pending.len() < MAX_IN_FLIGHT {
            let Some(path) = paths.next() else { break };
            pending.push_back(smol::unblock(move || load(path, target)));
        }
        let Some(task) = pending.pop_front() else {
            return Ok((canonical, first));
        };
        let loaded = task.await?;
        canonical.push(loaded.path.clone());
        first.get_or_insert(loaded);
    }
}

/// Owns the state and everything drawn; serves Wayland events and requests one at a time
/// until both channels close.
pub async fn run(
    state: State,
    events: Receiver<Event>,
    requests: Receiver<Request>,
    paint: impl Fn(Command),
    changed: impl Fn(),
    save: impl Fn(&State),
) {
    let mut core = Core {
        state,
        outputs: BTreeMap::new(),
        painted: HashMap::new(),
        frames: HashMap::new(),
        sources: HashMap::new(),
        available: false,
        paint,
        changed,
        save,
    };
    if core.resolve(Dir::Next).await {
        (core.save)(&core.state);
        (core.changed)();
    }
    let (mut events_open, mut requests_open) = (true, true);
    while events_open || requests_open {
        let event = async {
            if events_open {
                Next::Event(events.recv().await.ok())
            } else {
                future::pending().await
            }
        };
        let request = async {
            if requests_open {
                Next::Request(requests.recv().await.ok())
            } else {
                future::pending().await
            }
        };
        match future::race(event, request).await {
            Next::Event(Some(e)) => core.event(e).await,
            Next::Event(None) => events_open = false,
            Next::Request(Some(r)) => core.request(r).await,
            Next::Request(None) => requests_open = false,
        }
    }
}

enum Next {
    Event(Option<Event>),
    Request(Option<Request>),
}

struct Core<P, C, S> {
    state: State,
    outputs: BTreeMap<String, OutputInfo>,
    painted: HashMap<String, FrameKey>,
    frames: HashMap<FrameKey, Arc<Frame>>,
    sources: HashMap<(PathBuf, Option<SystemTime>), Arc<Source>>,
    available: bool,
    paint: P,
    changed: C,
    save: S,
}

impl<P, C, S> Core<P, C, S>
where
    P: Fn(Command),
    C: Fn(),
    S: Fn(&State),
{
    async fn event(&mut self, e: Event) {
        match e {
            Event::Status(Status::Ready) => self.available = true,
            Event::Status(Status::Unavailable(_)) => self.available = false,
            Event::Status(Status::Starting) => {}
            Event::Output(info) => {
                let old = self.outputs.insert(info.name.clone(), info.clone());
                if old.as_ref() == Some(&info) {
                    return;
                }
                self.draw(&info.name).await;
                self.prune();
                if old.is_none() {
                    (self.changed)();
                }
            }
            Event::OutputGone(name) => {
                self.painted.remove(&name);
                if self.outputs.remove(&name).is_some() {
                    (self.changed)();
                }
            }
        }
    }

    async fn request(&mut self, r: Request) {
        match r {
            Request::SetPlaylist { paths, mode, reply } => {
                let result = self.set_playlist(paths, mode).await;
                let _ = reply.send(result).await;
            }
            Request::Pin {
                output,
                path,
                mode,
                reply,
            } => {
                let result = self.pin(&output, path, mode).await;
                let _ = reply.send(result).await;
            }
            Request::SetMode { mode, reply } => {
                self.state.set_mode(mode);
                self.commit().await;
                let _ = reply.send(()).await;
            }
            Request::Step(dir, reply) => {
                if self.state.step(dir) {
                    self.resolve(dir).await;
                    self.commit().await;
                }
                let _ = reply.send(()).await;
            }
            Request::Get(output, reply) => {
                let choice = if output.is_empty() {
                    self.playlist_choice()
                } else {
                    self.state.choice_for(&output)
                };
                let _ = reply.send(choice).await;
            }
            Request::Playlist(reply) => {
                let _ = reply
                    .send((self.state.playlist.clone(), self.state.index))
                    .await;
            }
            Request::Outputs(reply) => {
                let rows = self
                    .outputs
                    .values()
                    .map(|o| OutputRow {
                        name: o.name.clone(),
                        description: o.description.clone(),
                        path: self.painted.get(&o.name).map(|k| k.path.clone()),
                        logical: o.logical,
                        scale: o.scale.factor(),
                    })
                    .collect();
                let _ = reply.send(rows).await;
            }
            Request::Available(reply) => {
                let _ = reply.send(self.available).await;
            }
        }
    }

    async fn set_playlist(
        &mut self,
        paths: Vec<PathBuf>,
        mode: Option<Mode>,
    ) -> Result<(), String> {
        let (canonical, first) = validate(paths, self.target()).await?;
        if let Some(loaded) = first {
            self.keep(loaded);
        }
        self.state.set_playlist(canonical, mode);
        self.commit().await;
        Ok(())
    }

    async fn pin(&mut self, output: &str, path: PathBuf, mode: Option<Mode>) -> Result<(), String> {
        let target = self.target();
        let loaded = smol::unblock(move || load(path, target)).await?;
        self.state.pin(output, loaded.path.clone(), mode);
        self.keep(loaded);
        self.commit().await;
        Ok(())
    }

    async fn commit(&mut self) {
        (self.save)(&self.state);
        (self.changed)();
        for name in self.outputs.keys().cloned().collect::<Vec<_>>() {
            self.draw(&name).await;
        }
        self.prune();
    }

    fn keep(&mut self, loaded: Loaded) {
        self.sources
            .insert((loaded.path, loaded.mtime), Arc::new(loaded.source));
    }

    fn target(&self) -> (u32, u32) {
        self.outputs
            .values()
            .map(|o| pixel_size(o.logical, o.scale))
            .reduce(|a, b| (a.0.max(b.0), a.1.max(b.1)))
            .unwrap_or(DEFAULT_TARGET)
    }

    fn playlist_choice(&self) -> Option<Choice> {
        self.state.current().map(|path| Choice {
            path: path.to_path_buf(),
            mode: self.state.mode,
        })
    }

    async fn source(&mut self, path: &Path) -> Result<(Option<SystemTime>, Arc<Source>), String> {
        let mtime = mtime_of(path);
        let target = self.target();
        let key = (path.to_path_buf(), mtime);
        let cached = self.sources.get(&key).cloned();
        if let Some(src) = &cached
            && !(src.vector && (src.width < target.0 || src.height < target.1))
        {
            return Ok((mtime, src.clone()));
        }
        let owned = path.to_path_buf();
        match smol::unblock(move || decode(&owned, target)).await {
            Ok(src) => {
                let src = Arc::new(src);
                self.sources.insert(key, src.clone());
                Ok((mtime, src))
            }
            Err(e) => match cached {
                Some(src) => Ok((mtime, src)),
                None => Err(e.message(path)),
            },
        }
    }

    /// Drops playlist entries that no longer decode until the current one does.
    async fn resolve(&mut self, dir: Dir) -> bool {
        let mut dropped = false;
        while let Some(path) = self.state.current().map(Path::to_path_buf) {
            match self.source(&path).await {
                Ok(_) => break,
                Err(e) => {
                    log::warn!("wall: dropping {}", e);
                    self.state.drop_missing(dir);
                    dropped = true;
                }
            }
        }
        dropped
    }

    async fn pick(&mut self, name: &str) -> Option<(Choice, Option<SystemTime>, Arc<Source>)> {
        if let Some(pin) = self.state.pins.get(name).cloned() {
            match self.source(&pin.path).await {
                Ok((mtime, src)) => return Some((pin, mtime, src)),
                Err(e) => log::warn!("wall: pin for {name} unusable, using playlist: {e}"),
            }
        }
        let choice = self.playlist_choice()?;
        match self.source(&choice.path).await {
            Ok((mtime, src)) => Some((choice, mtime, src)),
            Err(e) => {
                log::warn!("wall: {e}");
                None
            }
        }
    }

    async fn draw(&mut self, name: &str) {
        let Some(info) = self.outputs.get(name).cloned() else {
            return;
        };
        let Some((choice, mtime, src)) = self.pick(name).await else {
            let nothing = self.playlist_choice().is_none() && !self.state.pins.contains_key(name);
            if nothing && self.painted.remove(name).is_some() {
                (self.paint)(Command::Clear {
                    output: name.to_owned(),
                });
            }
            return;
        };
        let key = FrameKey {
            path: choice.path,
            mtime,
            mode: choice.mode,
            size: pixel_size(info.logical, info.scale),
        };
        if self.painted.get(name) == Some(&key) {
            return;
        }
        let frame = match self.frames.get(&key) {
            Some(frame) => frame.clone(),
            None => {
                let render_key = key.clone();
                let frame = Arc::new(smol::unblock(move || render(&src, render_key)).await);
                self.frames.insert(key.clone(), frame.clone());
                frame
            }
        };
        (self.paint)(Command::Paint {
            output: name.to_owned(),
            frame,
        });
        self.painted.insert(name.to_owned(), key);
    }

    fn prune(&mut self) {
        let painted = &self.painted;
        self.frames.retain(|k, _| painted.values().any(|p| p == k));
        self.sources.retain(|(path, mtime), _| {
            painted
                .values()
                .any(|k| &k.path == path && &k.mtime == mtime)
        });
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::future::Future;
    use std::rc::Rc;

    use image::{Rgba, RgbaImage};
    use smol::channel::{bounded, unbounded};

    use super::*;
    use crate::render::Scale;
    use crate::wayland::Unavailable;

    struct Harness {
        events: Sender<Event>,
        requests: Sender<Request>,
        painted: Rc<RefCell<Vec<Command>>>,
        changed: Rc<Cell<u32>>,
        saved: Rc<RefCell<Option<State>>>,
    }

    impl Harness {
        async fn ask<T>(&self, make: impl FnOnce(Sender<T>) -> Request) -> T {
            let (tx, rx) = bounded(1);
            self.requests.send(make(tx)).await.unwrap();
            rx.recv().await.unwrap()
        }

        async fn event(&self, e: Event) {
            self.events.send(e).await.unwrap();
            while !self.events.is_empty() {
                future::yield_now().await;
            }
            self.playlist().await;
        }

        async fn output(&self, name: &str, logical: (u32, u32), scale: Scale) {
            self.event(Event::Output(OutputInfo {
                name: name.into(),
                description: format!("{name} desc"),
                logical,
                scale,
            }))
            .await;
        }

        async fn set(&self, paths: &[&Path]) -> Result<(), String> {
            let paths = paths.iter().map(|p| p.to_path_buf()).collect();
            self.ask(|reply| Request::SetPlaylist {
                paths,
                mode: None,
                reply,
            })
            .await
        }

        async fn pin(&self, output: &str, path: &Path, mode: Option<Mode>) -> Result<(), String> {
            let (output, path) = (output.to_owned(), path.to_path_buf());
            self.ask(|reply| Request::Pin {
                output,
                path,
                mode,
                reply,
            })
            .await
        }

        async fn set_mode(&self, mode: Mode) {
            self.ask(|reply| Request::SetMode { mode, reply }).await;
        }

        async fn step(&self, dir: Dir) {
            self.ask(|r| Request::Step(dir, r)).await;
        }

        async fn get(&self, output: &str) -> Option<Choice> {
            let output = output.to_owned();
            self.ask(|r| Request::Get(output, r)).await
        }

        async fn playlist(&self) -> (Vec<PathBuf>, usize) {
            self.ask(Request::Playlist).await
        }

        async fn outputs(&self) -> Vec<OutputRow> {
            self.ask(Request::Outputs).await
        }

        fn painted(&self) -> Vec<Command> {
            self.painted.borrow_mut().drain(..).collect()
        }

        fn changed(&self) -> u32 {
            self.changed.get()
        }

        fn saved(&self) -> State {
            self.saved.borrow().clone().expect("state was saved")
        }
    }

    fn with_core<F: Future<Output = ()>>(state: State, test: impl FnOnce(Harness) -> F) {
        smol::block_on(async {
            let (etx, erx) = unbounded();
            let (rtx, rrx) = unbounded();
            let painted = Rc::new(RefCell::new(Vec::new()));
            let changed = Rc::new(Cell::new(0));
            let saved = Rc::new(RefCell::new(None));
            let h = Harness {
                events: etx,
                requests: rtx,
                painted: painted.clone(),
                changed: changed.clone(),
                saved: saved.clone(),
            };
            let core = run(
                state,
                erx,
                rrx,
                |c| painted.borrow_mut().push(c),
                || changed.set(changed.get() + 1),
                |s| *saved.borrow_mut() = Some(s.clone()),
            );
            future::zip(core, test(h)).await;
        });
    }

    fn png(dir: &Path, name: &str, w: u32, h: u32) -> PathBuf {
        let path = dir.join(name);
        RgbaImage::from_pixel(w, h, Rgba([200, 30, 30, 255]))
            .save(&path)
            .unwrap();
        std::fs::canonicalize(path).unwrap()
    }

    fn paint(c: &Command) -> (&str, &Arc<Frame>) {
        match c {
            Command::Paint { output, frame } => (output, frame),
            Command::Clear { .. } => panic!("expected Paint, got {c:?}"),
        }
    }

    const ONE: Scale = Scale::Integer(1);

    #[test]
    fn set_playlist_paints_every_output() {
        let dir = tempfile::tempdir().unwrap();
        let a = png(dir.path(), "a.png", 40, 20);
        with_core(State::default(), |h| async move {
            let _dir = dir;
            h.output("DP-1", (100, 50), ONE).await;
            h.output("DP-2", (100, 50), Scale::Fractional(180)).await;
            h.set(&[&a]).await.unwrap();
            let got = h.painted();
            assert_eq!(got.len(), 2);
            let sizes: Vec<_> = got
                .iter()
                .map(|c| (paint(c).0, paint(c).1.width, paint(c).1.height))
                .collect();
            assert_eq!(sizes, [("DP-1", 100, 50), ("DP-2", 150, 75)]);
            assert_eq!(h.changed(), 3);
            assert_eq!(h.saved().playlist, [a]);
        });
    }

    #[test]
    fn set_mode_repaints_unpinned_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b] = ["a", "b"].map(|n| png(dir.path(), &format!("{n}.png"), 40, 20));
        with_core(State::default(), |h| async move {
            let _dir = dir;
            h.output("DP-1", (100, 50), ONE).await;
            h.output("DP-2", (100, 50), ONE).await;
            h.set(&[&a]).await.unwrap();
            h.pin("DP-1", &b, Some(Mode::Fit)).await.unwrap();
            h.painted();
            let changed = h.changed();
            h.set_mode(Mode::Tile).await;
            let got = h.painted();
            assert_eq!(got.len(), 1);
            assert_eq!(paint(&got[0]).0, "DP-2");
            assert_eq!(paint(&got[0]).1.key.mode, Mode::Tile);
            assert_eq!(h.get("DP-1").await.unwrap().mode, Mode::Fit);
            assert_eq!(h.get("").await.unwrap().mode, Mode::Tile);
            assert_eq!(h.saved().mode, Mode::Tile);
            assert_eq!(h.changed(), changed + 1);
        });
    }

    #[test]
    fn mirrored_outputs_share_frame() {
        let dir = tempfile::tempdir().unwrap();
        let a = png(dir.path(), "a.png", 40, 20);
        with_core(State::default(), |h| async move {
            let _dir = dir;
            h.output("DP-1", (100, 50), ONE).await;
            h.output("DP-2", (100, 50), ONE).await;
            h.set(&[&a]).await.unwrap();
            let got = h.painted();
            assert_eq!(got.len(), 2);
            assert!(Arc::ptr_eq(paint(&got[0]).1, paint(&got[1]).1));
        });
    }

    #[test]
    fn same_output_info_does_not_repaint() {
        let dir = tempfile::tempdir().unwrap();
        let a = png(dir.path(), "a.png", 40, 20);
        with_core(State::default(), |h| async move {
            let _dir = dir;
            h.set(&[&a]).await.unwrap();
            h.output("DP-1", (100, 50), ONE).await;
            assert_eq!(h.painted().len(), 1);
            h.output("DP-1", (100, 50), ONE).await;
            assert!(h.painted().is_empty());
            h.output("DP-1", (100, 50), Scale::Integer(2)).await;
            let got = h.painted();
            assert_eq!(got.len(), 1);
            assert_eq!(
                (paint(&got[0]).1.width, paint(&got[0]).1.height),
                (200, 100)
            );
        });
    }

    #[test]
    fn bad_path_keeps_wallpaper() {
        let dir = tempfile::tempdir().unwrap();
        let a = png(dir.path(), "a.png", 40, 20);
        let garbage = dir.path().join("garbage.png");
        std::fs::write(&garbage, "not an image").unwrap();
        let missing = dir.path().join("missing.png");
        with_core(State::default(), |h| async move {
            let _dir = dir;
            h.output("DP-1", (100, 50), ONE).await;
            h.set(&[&a]).await.unwrap();
            h.painted();
            let changed = h.changed();
            let err = h.set(&[&a, &garbage]).await.unwrap_err();
            assert!(err.contains("garbage.png"), "{err}");
            assert!(h.painted().is_empty());
            assert_eq!(h.playlist().await, (vec![a.clone()], 0));
            assert!(h.pin("DP-1", &missing, None).await.is_err());
            assert!(h.painted().is_empty());
            assert!(h.saved().pins.is_empty());
            assert_eq!(h.changed(), changed);
        });
    }

    #[test]
    fn step_moves_and_repaints() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a", "b", "c"].map(|n| png(dir.path(), &format!("{n}.png"), 40, 20));
        with_core(State::default(), |h| async move {
            let _dir = dir;
            h.output("DP-1", (100, 50), ONE).await;
            h.set(&[&a, &b, &c]).await.unwrap();
            h.painted();
            h.step(Dir::Prev).await;
            assert_eq!(h.playlist().await.1, 2);
            let got = h.painted();
            assert_eq!(got.len(), 1);
            assert_eq!(paint(&got[0]).1.key.path, c);

            h.set(&[&a]).await.unwrap();
            h.painted();
            let changed = h.changed();
            h.step(Dir::Next).await;
            assert!(h.painted().is_empty());
            assert_eq!(h.changed(), changed);
        });
    }

    #[test]
    fn deleted_entry_skipped_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a", "b", "c"].map(|n| png(dir.path(), &format!("{n}.png"), 40, 20));
        with_core(State::default(), |h| async move {
            let _dir = dir;
            h.output("DP-1", (100, 50), ONE).await;
            h.set(&[&a, &b, &c]).await.unwrap();
            h.painted();
            std::fs::remove_file(&b).unwrap();
            h.step(Dir::Next).await;
            assert_eq!(h.playlist().await, (vec![a.clone(), c.clone()], 1));
            let got = h.painted();
            assert_eq!(got.len(), 1);
            assert_eq!(paint(&got[0]).1.key.path, c);
            assert_eq!(h.saved().playlist, [a.clone(), c.clone()]);
        });

        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a", "b", "c"].map(|n| png(dir.path(), &format!("{n}.png"), 40, 20));
        with_core(State::default(), |h| async move {
            let _dir = dir;
            h.output("DP-1", (100, 50), ONE).await;
            h.set(&[&a, &b, &c]).await.unwrap();
            h.step(Dir::Prev).await;
            h.painted();
            std::fs::remove_file(&b).unwrap();
            h.step(Dir::Prev).await;
            assert_eq!(h.playlist().await, (vec![a.clone(), c], 0));
            let got = h.painted();
            assert_eq!(got.len(), 1);
            assert_eq!(paint(&got[0]).1.key.path, a);
        });
    }

    #[test]
    fn all_missing_at_start_clears() {
        let state = State {
            playlist: vec!["/nope/x.png".into(), "/nope/y.png".into()],
            ..State::default()
        };
        with_core(state, |h| async move {
            h.output("DP-1", (100, 50), ONE).await;
            assert!(h.saved().playlist.is_empty());
            assert!(h.painted().is_empty());
            assert_eq!(h.get("").await, None);
        });
    }

    #[test]
    fn pin_overrides_playlist_and_set_all_clears() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a", "b", "c"].map(|n| png(dir.path(), &format!("{n}.png"), 40, 20));
        with_core(State::default(), |h| async move {
            let _dir = dir;
            h.output("DP-1", (100, 50), ONE).await;
            h.output("DP-2", (100, 50), ONE).await;
            h.set(&[&a]).await.unwrap();
            h.painted();
            h.pin("DP-1", &b, Some(Mode::Fit)).await.unwrap();
            let got = h.painted();
            assert_eq!(got.len(), 1);
            assert_eq!(paint(&got[0]).0, "DP-1");
            assert_eq!(paint(&got[0]).1.key.path, b);
            assert_eq!(
                h.get("DP-1").await,
                Some(Choice {
                    path: b.clone(),
                    mode: Mode::Fit
                })
            );
            assert_eq!(h.get("DP-2").await.unwrap().path, a);

            h.set(&[&c]).await.unwrap();
            let got = h.painted();
            assert_eq!(got.len(), 2);
            assert!(got.iter().all(|x| paint(x).1.key.path == c));
            assert!(h.saved().pins.is_empty());
        });
    }

    #[test]
    fn broken_pin_falls_back_keeps_pin() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b] = ["a", "b"].map(|n| png(dir.path(), &format!("{n}.png"), 40, 20));
        let mut state = State {
            playlist: vec![a.clone(), b],
            ..State::default()
        };
        state.pins.insert(
            "DP-1".into(),
            Choice {
                path: dir.path().join("gone.png"),
                mode: Mode::Fill,
            },
        );
        with_core(state, |h| async move {
            let _dir = dir;
            h.output("DP-1", (100, 50), ONE).await;
            let got = h.painted();
            assert_eq!(got.len(), 1);
            assert_eq!(paint(&got[0]).1.key.path, a);
            h.step(Dir::Next).await;
            assert!(h.saved().pins.contains_key("DP-1"));
        });
    }

    #[test]
    fn decode_failure_keeps_painted_frame() {
        let dir = tempfile::tempdir().unwrap();
        let a = png(dir.path(), "a.png", 40, 20);
        with_core(State::default(), |h| async move {
            let _dir = dir;
            h.output("DP-1", (100, 50), ONE).await;
            h.set(&[&a]).await.unwrap();
            assert_eq!(h.painted().len(), 1);
            std::fs::write(&a, b"not an image").unwrap();
            h.output("DP-1", (120, 60), ONE).await;
            assert!(h.painted().is_empty());
        });
    }

    #[test]
    fn output_gone_keeps_pin() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b] = ["a", "b"].map(|n| png(dir.path(), &format!("{n}.png"), 40, 20));
        with_core(State::default(), |h| async move {
            let _dir = dir;
            h.set(&[&a]).await.unwrap();
            h.output("DP-1", (100, 50), ONE).await;
            h.pin("DP-1", &b, None).await.unwrap();
            h.painted();
            let changed = h.changed();
            h.event(Event::OutputGone("DP-1".into())).await;
            // Same mtime, undecodable content: only the cached source can still paint b.
            let mtime = std::fs::metadata(&b).unwrap().modified().unwrap();
            std::fs::write(&b, "garbage").unwrap();
            std::fs::File::options()
                .write(true)
                .open(&b)
                .unwrap()
                .set_modified(mtime)
                .unwrap();
            assert!(h.outputs().await.is_empty());
            assert_eq!(h.changed(), changed + 1);
            assert!(h.saved().pins.contains_key("DP-1"));
            h.output("DP-1", (100, 50), ONE).await;
            let got = h.painted();
            assert_eq!(got.len(), 1);
            assert_eq!(paint(&got[0]).1.key.path, b);
        });
    }

    #[test]
    fn empty_set_clears_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let a = png(dir.path(), "a.png", 40, 20);
        with_core(State::default(), |h| async move {
            let _dir = dir;
            h.output("DP-1", (100, 50), ONE).await;
            h.output("DP-2", (100, 50), ONE).await;
            h.set(&[&a]).await.unwrap();
            h.painted();
            h.set(&[]).await.unwrap();
            let got = h.painted();
            assert_eq!(got.len(), 2);
            assert!(got.iter().all(|c| matches!(c, Command::Clear { .. })));
            assert!(h.outputs().await.iter().all(|o| o.path.is_none()));
        });
    }

    #[test]
    fn outputs_and_available() {
        let dir = tempfile::tempdir().unwrap();
        let a = png(dir.path(), "a.png", 40, 20);
        with_core(State::default(), |h| async move {
            let _dir = dir;
            assert!(!h.ask(Request::Available).await);
            h.event(Event::Status(Status::Ready)).await;
            assert!(h.ask(Request::Available).await);
            h.event(Event::Status(Status::Unavailable(Unavailable::Lost)))
                .await;
            assert!(!h.ask(Request::Available).await);

            h.set(&[&a]).await.unwrap();
            h.output("DP-1", (100, 50), Scale::Fractional(180)).await;
            assert_eq!(
                h.outputs().await,
                [OutputRow {
                    name: "DP-1".into(),
                    description: "DP-1 desc".into(),
                    path: Some(a),
                    logical: (100, 50),
                    scale: 1.5,
                }]
            );
        });
    }

    #[test]
    fn run_is_send_with_send_callbacks() {
        fn send<T: Send>(_: T) {}
        let (_etx, erx) = unbounded();
        let (_rtx, rrx) = unbounded();
        send(run(State::default(), erx, rrx, |_| {}, || {}, |_| {}));
    }

    #[test]
    fn ends_when_both_channels_close() {
        smol::block_on(async {
            let (etx, erx) = unbounded::<Event>();
            let (rtx, rrx) = unbounded::<Request>();
            drop(etx);
            let (tx, rx) = bounded(1);
            rtx.send(Request::Playlist(tx)).await.unwrap();
            drop(rtx);
            run(State::default(), erx, rrx, |_| {}, || {}, |_| {}).await;
            assert_eq!(rx.recv().await.unwrap(), (vec![], 0));
        });
    }
}
