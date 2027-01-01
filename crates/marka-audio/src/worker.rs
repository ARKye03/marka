use std::cell::{Cell, RefCell};
use std::ops::Deref;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use libpulse_binding::callbacks::ListResult;
use libpulse_binding::context::introspect::{
    Introspector, SinkInfo, SinkInputInfo, SourceInfo, SourceOutputInfo,
};
use libpulse_binding::context::subscribe::{
    Facility as PaFacility, InterestMaskSet, Operation as PaOperation,
};
use libpulse_binding::context::{Context, FlagSet, State};
use libpulse_binding::def::BufferAttr;
use libpulse_binding::mainloop::threaded::Mainloop;
use libpulse_binding::proplist::{Proplist, properties};
use libpulse_binding::sample::{Format, Spec};
use libpulse_binding::stream::{self, PeekResult, Stream};
use libpulse_binding::volume::ChannelVolumes;
use smol::channel::Sender as AckTx;

use crate::levels::{Analyser, Demand, FRAME, Plan, RATE, Request, next_id, plan};
use crate::model::{Change, Kind, Origin, Snapshot, Status, Target};
use crate::props::app_identity;
use crate::reducer::{DeviceUpdate, Event, Facility, Model, RecordingUpdate, StreamUpdate};
use crate::volume::{MAX_NORMAL, fraction, scaled, stepped};

pub(crate) enum Cmd {
    SetVolume {
        target: Target,
        volume: f32,
        origin: Origin,
        ack: AckTx<bool>,
    },
    Step {
        target: Target,
        delta: f32,
        origin: Origin,
    },
    SetMute {
        target: Target,
        muted: bool,
        origin: Origin,
    },
    ToggleMute {
        target: Target,
        origin: Origin,
    },
    SetDefault {
        kind: Kind,
        name: String,
    },
    SetStreamVolume {
        index: u32,
        volume: f32,
        ack: AckTx<bool>,
    },
    SetStreamMute {
        index: u32,
        muted: bool,
    },
    MoveStream {
        index: u32,
        sink: u32,
    },
    SetMax(f32),
    StartLevels(Request),
    StopLevels(u64),
    SyncLevels,
    CaptureLost(u64),
    Lost,
    Quit,
}

pub(crate) fn backoff(prev: Option<Duration>) -> Duration {
    prev.map_or(Duration::from_secs(1), |d| {
        (d * 2).min(Duration::from_secs(30))
    })
}

#[derive(Clone)]
struct Out {
    snaps: AckTx<Arc<Snapshot>>,
    changes: AckTx<Change>,
    worker: Sender<Cmd>,
}

fn publish(m: &mut Model, out: &Out) {
    let Some(snapshot) = m.flush() else { return };
    let _ = out.snaps.try_send(Arc::new(snapshot));
    let _ = out.worker.send(Cmd::SyncLevels);
    for change in m.changes(Instant::now()) {
        let _ = out.changes.try_send(change);
    }
}

// Pulse callbacks and the worker thread share these `Rc`s. Every access happens with the
// mainloop locked (callbacks run locked; the worker takes `Locked`), so they are never concurrent.
#[derive(Clone)]
struct Link {
    model: Rc<RefCell<Model>>,
    ctx: Weak<RefCell<Context>>,
    out: Out,
}

struct Conn {
    ctx: Rc<RefCell<Context>>,
    ready: Rc<Cell<bool>>,
    capture: Option<Capture>,
    /// Stopped before the server had finished creating them.
    closing: Vec<Rc<RefCell<Stream>>>,
}

struct Capture {
    id: u64,
    source: String,
    stream: Rc<RefCell<Stream>>,
}

struct Locked<'a>(&'a mut Mainloop);

impl<'a> Locked<'a> {
    fn new(ml: &'a mut Mainloop) -> Self {
        ml.lock();
        Self(ml)
    }
}

impl Deref for Locked<'_> {
    type Target = Mainloop;

    fn deref(&self) -> &Mainloop {
        self.0
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        self.0.unlock();
    }
}

fn prop(p: &libpulse_binding::proplist::Proplist, key: &str) -> Option<String> {
    p.get_str(key)
}

fn sink_update(i: &SinkInfo) -> DeviceUpdate {
    DeviceUpdate {
        index: i.index,
        name: i.name.as_deref().unwrap_or_default().to_string(),
        description: i.description.as_deref().unwrap_or_default().to_string(),
        icon: prop(&i.proplist, properties::DEVICE_ICON_NAME),
        cv: i.volume,
        muted: i.mute,
        monitor: false,
    }
}

fn source_update(i: &SourceInfo) -> DeviceUpdate {
    DeviceUpdate {
        index: i.index,
        name: i.name.as_deref().unwrap_or_default().to_string(),
        description: i.description.as_deref().unwrap_or_default().to_string(),
        icon: prop(&i.proplist, properties::DEVICE_ICON_NAME),
        cv: i.volume,
        muted: i.mute,
        monitor: i.monitor_of_sink.is_some(),
    }
}

struct Client {
    app_name: String,
    icon: Option<String>,
    pid: Option<u32>,
}

fn client(p: &Proplist) -> Client {
    let get = |key| prop(p, key);
    let (app_name, icon) = app_identity(
        get(properties::APPLICATION_NAME).as_deref(),
        get(properties::APPLICATION_ICON_NAME).as_deref(),
        get(properties::APPLICATION_PROCESS_BINARY).as_deref(),
        get(properties::MEDIA_NAME).as_deref(),
    );
    Client {
        app_name,
        icon,
        pid: get(properties::APPLICATION_PROCESS_ID).and_then(|p| p.parse().ok()),
    }
}

fn stream_update(i: &SinkInputInfo) -> StreamUpdate {
    let Client {
        app_name,
        icon,
        pid,
    } = client(&i.proplist);
    StreamUpdate {
        index: i.index,
        sink: i.sink,
        app_name,
        icon,
        cv: i.volume,
        muted: i.mute,
        corked: i.corked,
        pid,
    }
}

fn recording_update(i: &SourceOutputInfo, own_client: Option<u32>) -> RecordingUpdate {
    let Client {
        app_name,
        icon,
        pid,
    } = client(&i.proplist);
    RecordingUpdate {
        index: i.index,
        source: i.source,
        app_name,
        icon,
        corked: i.corked,
        pid,
        own: i.client.is_some() && i.client == own_client,
    }
}

impl Link {
    fn apply(&self, e: Event) {
        self.model.borrow_mut().apply(e);
    }

    fn publish(&self) {
        publish(&mut self.model.borrow_mut(), &self.out);
    }

    fn start(&self) -> u64 {
        self.model.borrow_mut().fetch_started()
    }

    fn finish(&self, token: u64) {
        let mut m = self.model.borrow_mut();
        m.fetch_done(token);
        publish(&mut m, &self.out);
    }

    fn introspect(&self) -> Option<Introspector> {
        let ctx = self.ctx.upgrade()?;
        let intro = ctx.try_borrow().ok()?.introspect();
        Some(intro)
    }

    fn client_index(&self) -> Option<u32> {
        let ctx = self.ctx.upgrade()?;
        ctx.try_borrow().ok()?.get_index()
    }

    fn fetch_all(&self) {
        self.fetch_server();
        self.fetch_sinks(None);
        self.fetch_sources(None);
        self.fetch_streams(None);
        self.fetch_recordings(None);
    }

    fn fetch_server(&self) {
        let Some(intro) = self.introspect() else {
            return;
        };
        let token = self.start();
        let link = self.clone();
        let _ = intro.get_server_info(move |i| {
            link.apply(Event::Server {
                default_sink: i.default_sink_name.as_deref().map(str::to_string),
                default_source: i.default_source_name.as_deref().map(str::to_string),
            });
            link.finish(token);
        });
    }

    fn fetch_sinks(&self, index: Option<u32>) {
        let Some(intro) = self.introspect() else {
            return;
        };
        let token = self.start();
        let link = self.clone();
        let cb = move |r: ListResult<&SinkInfo>| match r {
            ListResult::Item(i) => link.apply(Event::Sink(sink_update(i))),
            ListResult::End | ListResult::Error => link.finish(token),
        };
        let _ = match index {
            Some(i) => intro.get_sink_info_by_index(i, cb),
            None => intro.get_sink_info_list(cb),
        };
    }

    fn fetch_sources(&self, index: Option<u32>) {
        let Some(intro) = self.introspect() else {
            return;
        };
        let token = self.start();
        let link = self.clone();
        let cb = move |r: ListResult<&SourceInfo>| match r {
            ListResult::Item(i) => link.apply(Event::Source(source_update(i))),
            ListResult::End | ListResult::Error => link.finish(token),
        };
        let _ = match index {
            Some(i) => intro.get_source_info_by_index(i, cb),
            None => intro.get_source_info_list(cb),
        };
    }

    fn fetch_streams(&self, index: Option<u32>) {
        let Some(intro) = self.introspect() else {
            return;
        };
        let token = self.start();
        let link = self.clone();
        let cb = move |r: ListResult<&SinkInputInfo>| match r {
            ListResult::Item(i) => link.apply(Event::Stream(stream_update(i))),
            ListResult::End | ListResult::Error => link.finish(token),
        };
        let _ = match index {
            Some(i) => intro.get_sink_input_info(i, cb),
            None => intro.get_sink_input_info_list(cb),
        };
    }

    fn fetch_recordings(&self, index: Option<u32>) {
        let Some(intro) = self.introspect() else {
            return;
        };
        let own_client = self.client_index();
        let token = self.start();
        let link = self.clone();
        let cb = move |r: ListResult<&SourceOutputInfo>| match r {
            ListResult::Item(i) => link.apply(Event::Recording(recording_update(i, own_client))),
            ListResult::End | ListResult::Error => link.finish(token),
        };
        let _ = match index {
            Some(i) => intro.get_source_output_info(i, cb),
            None => intro.get_source_output_info_list(cb),
        };
    }

    fn subscribe(&self) {
        let Some(ctx) = self.ctx.upgrade() else {
            return;
        };
        let link = self.clone();
        let mut ctx = ctx.borrow_mut();
        ctx.set_subscribe_callback(Some(Box::new(move |fac, op, index| {
            link.on_event(fac, op, index);
        })));
        let mask = InterestMaskSet::SINK
            | InterestMaskSet::SOURCE
            | InterestMaskSet::SINK_INPUT
            | InterestMaskSet::SOURCE_OUTPUT
            | InterestMaskSet::SERVER;
        let _ = ctx.subscribe(mask, |ok| {
            if !ok {
                log::warn!("audio: subscribe failed");
            }
        });
    }

    fn on_event(&self, fac: Option<PaFacility>, op: Option<PaOperation>, index: u32) {
        let (Some(fac), Some(op)) = (fac, op) else {
            return;
        };
        let facility = match fac {
            PaFacility::Server => return self.fetch_server(),
            PaFacility::Sink => Facility::Sink,
            PaFacility::Source => Facility::Source,
            PaFacility::SinkInput => Facility::Stream,
            PaFacility::SourceOutput => Facility::Recording,
            _ => return,
        };
        if op == PaOperation::Removed {
            self.apply(Event::Removed(facility, index));
            return self.publish();
        }
        match facility {
            Facility::Sink => self.fetch_sinks(Some(index)),
            Facility::Source => self.fetch_sources(Some(index)),
            Facility::Stream => self.fetch_streams(Some(index)),
            Facility::Recording => self.fetch_recordings(Some(index)),
        }
    }

    fn on_state(&self, ready: &Cell<bool>, tx: &Sender<Cmd>) {
        let Some(ctx) = self.ctx.upgrade() else {
            return;
        };
        let Ok(state) = ctx.try_borrow().map(|c| c.get_state()) else {
            return;
        };
        match state {
            State::Ready => {
                ready.set(true);
                self.model.borrow_mut().set_status(Status::Ready);
                self.subscribe();
                self.fetch_all();
            }
            State::Failed | State::Terminated => {
                let mut m = self.model.borrow_mut();
                m.reset(Status::Unavailable);
                publish(&mut m, &self.out);
                let _ = tx.send(Cmd::Lost);
            }
            _ => {}
        }
    }
}

fn open(ml: &Mainloop, model: &Rc<RefCell<Model>>, out: &Out, tx: &Sender<Cmd>) -> Option<Conn> {
    let ctx = Rc::new(RefCell::new(Context::new(ml, "Marka")?));
    // The state callback is set after connect: connect itself reports state changes synchronously.
    if let Err(e) = ctx.borrow_mut().connect(None, FlagSet::NOFAIL, None) {
        log::warn!("audio: connect: {e}");
        return None;
    }
    let link = Link {
        model: model.clone(),
        ctx: Rc::downgrade(&ctx),
        out: out.clone(),
    };
    let ready = Rc::new(Cell::new(false));
    let (flag, tx) = (ready.clone(), tx.clone());
    ctx.borrow_mut()
        .set_state_callback(Some(Box::new(move || link.on_state(&flag, &tx))));
    Some(Conn {
        ctx,
        ready,
        capture: None,
        closing: Vec::new(),
    })
}

fn teardown(ml: &mut Mainloop, mut conn: Conn) {
    let _lock = Locked::new(ml);
    stop_capture(&mut conn);
    for stream in conn.closing.drain(..) {
        stream.borrow_mut().set_state_callback(None);
    }
    {
        let mut ctx = conn.ctx.borrow_mut();
        ctx.set_state_callback(None);
        ctx.set_subscribe_callback(None);
        ctx.disconnect();
    }
    drop(conn);
}

fn is_monitor(name: &str) -> bool {
    name.ends_with(".monitor")
}

fn start_capture(
    ctx: &RefCell<Context>,
    source: String,
    request: &Request,
    tx: &Sender<Cmd>,
) -> Option<Capture> {
    let spec = Spec {
        format: Format::FLOAT32NE,
        channels: 1,
        rate: RATE,
    };
    let mut props = Proplist::new()?;
    // Tells the desktop that this is not a microphone recording.
    props.set_str("stream.monitor", "true").ok()?;
    let stream =
        Stream::new_with_proplist(&mut ctx.borrow_mut(), "Visualizer", &spec, None, &mut props)?;
    let stream = Rc::new(RefCell::new(stream));
    let id = next_id();

    let mut analyser = Analyser::new(request.bars);
    let mut samples = Vec::new();
    let (weak, frames) = (Rc::downgrade(&stream), request.clone());
    let on_read = move |_| {
        let Some(stream) = weak.upgrade() else { return };
        let Ok(mut stream) = stream.try_borrow_mut() else {
            return;
        };
        samples.clear();
        loop {
            match stream.peek() {
                Ok(PeekResult::Data(bytes)) => {
                    samples.extend(bytes.as_chunks().0.iter().map(|b| f32::from_ne_bytes(*b)));
                }
                Ok(PeekResult::Hole(len)) => samples.resize(samples.len() + len / 4, 0.0),
                Ok(PeekResult::Empty) | Err(_) => break,
            }
            if stream.discard().is_err() {
                break;
            }
        }
        if let Some(frame) = analyser.push(&samples) {
            frames.send(frame);
        }
    };

    let (weak, lost) = (Rc::downgrade(&stream), tx.clone());
    let on_state = move || {
        let Some(stream) = weak.upgrade() else { return };
        let Ok(stream) = stream.try_borrow() else {
            return;
        };
        let keep = match stream.get_state() {
            stream::State::Ready => stream.get_device_name().is_none_or(|n| is_monitor(&n)),
            stream::State::Failed | stream::State::Terminated => false,
            _ => true,
        };
        if !keep {
            let _ = lost.send(Cmd::CaptureLost(id));
        }
    };

    let (weak, suspended) = (Rc::downgrade(&stream), request.clone());
    // A suspended source sends no samples, not even silence.
    let on_suspend = move || {
        let Some(stream) = weak.upgrade() else { return };
        let Ok(stream) = stream.try_borrow() else {
            return;
        };
        if stream.is_suspended() == Ok(true) {
            suspended.flatten();
        }
    };

    let attr = BufferAttr {
        maxlength: u32::MAX,
        tlength: u32::MAX,
        prebuf: u32::MAX,
        minreq: u32::MAX,
        fragsize: (FRAME * size_of::<f32>()) as u32,
    };
    let flags = stream::FlagSet::DONT_MOVE | stream::FlagSet::ADJUST_LATENCY;
    {
        let mut s = stream.borrow_mut();
        if let Err(e) = s.connect_record(Some(&source), Some(&attr), flags) {
            log::warn!("audio: capture {source}: {e}");
            return None;
        }
        // Set after connect, which reports state changes synchronously.
        s.set_read_callback(Some(Box::new(on_read)));
        s.set_state_callback(Some(Box::new(on_state)));
        s.set_suspended_callback(Some(Box::new(on_suspend)));
    }
    Some(Capture { id, source, stream })
}

/// Needs the mainloop locked, like everything that touches a stream.
fn stop_capture(conn: &mut Conn) {
    // One that is ready still waits for its disconnect, which calls the state callback.
    conn.closing.retain(|s| {
        matches!(
            s.borrow().get_state(),
            stream::State::Creating | stream::State::Ready
        )
    });
    let Some(capture) = conn.capture.take() else {
        return;
    };
    let mut stream = capture.stream.borrow_mut();
    stream.set_read_callback(None);
    stream.set_state_callback(None);
    stream.set_suspended_callback(None);
    if stream.get_state() != stream::State::Creating {
        let _ = stream.disconnect();
        return;
    }
    // libpulse refuses to disconnect a stream until it is ready, and dropping it would leave the
    // server recording.
    let weak = Rc::downgrade(&capture.stream);
    stream.set_state_callback(Some(Box::new(move || {
        let Some(stream) = weak.upgrade() else { return };
        let Ok(mut stream) = stream.try_borrow_mut() else {
            return;
        };
        if stream.get_state() == stream::State::Ready {
            let _ = stream.disconnect();
        }
    })));
    drop(stream);
    conn.closing.push(capture.stream);
}

fn sync_levels(conn: &mut Conn, model: &RefCell<Model>, demand: &Demand, tx: &Sender<Cmd>) {
    let ready = conn.ctx.borrow().get_state() == State::Ready;
    let sink = model.borrow().default_sink().map(str::to_string);
    let current = conn.capture.as_ref().map(|c| c.source.as_str());
    let next = plan(
        demand.current().is_some(),
        sink.as_deref().filter(|_| ready),
        current,
    );
    match next {
        Plan::Keep => {}
        Plan::Stop => {
            stop_capture(conn);
            demand.flatten();
        }
        Plan::Start(source) => {
            stop_capture(conn);
            conn.capture = demand
                .current()
                .and_then(|r| start_capture(&conn.ctx, source, r, tx));
            if conn.capture.is_none() {
                demand.flatten();
            }
        }
    }
}

fn op_done(what: &'static str, ack: Option<AckTx<bool>>) -> Box<dyn FnMut(bool)> {
    Box::new(move |ok| {
        if !ok {
            log::warn!("audio: {what} failed");
        }
        if let Some(ack) = &ack {
            let _ = ack.try_send(ok);
        }
    })
}

struct Dev {
    target: Target,
    index: u32,
    cv: ChannelVolumes,
    muted: bool,
}

fn default_dev(model: &Model, target: Target) -> Option<Dev> {
    let (index, cv, muted) = model.default_cv(target)?;
    Some(Dev {
        target,
        index,
        cv,
        muted,
    })
}

fn write_volume(
    intro: &mut Introspector,
    model: &mut Model,
    d: &Dev,
    cv: ChannelVolumes,
    origin: Origin,
    ack: Option<AckTx<bool>>,
) {
    model.record_write(d.target, fraction(&cv), d.muted, origin, Instant::now());
    let cb = Some(op_done("set volume", ack));
    let _ = match d.target {
        Target::Speaker => intro.set_sink_volume_by_index(d.index, &cv, cb),
        Target::Mic => intro.set_source_volume_by_index(d.index, &cv, cb),
    };
}

fn write_mute(intro: &mut Introspector, model: &mut Model, d: &Dev, muted: bool, origin: Origin) {
    model.record_write(d.target, fraction(&d.cv), muted, origin, Instant::now());
    let cb = Some(op_done("set mute", None));
    let _ = match d.target {
        Target::Speaker => intro.set_sink_mute_by_index(d.index, muted, cb),
        Target::Mic => intro.set_source_mute_by_index(d.index, muted, cb),
    };
}

fn execute(ctx: &mut Context, model: &mut Model, cmd: Cmd, max: f32) {
    if ctx.get_state() != State::Ready {
        return;
    }
    let mut intro = ctx.introspect();
    match cmd {
        Cmd::SetVolume {
            target,
            volume,
            origin,
            ack,
        } => {
            let Some(d) = default_dev(model, target) else {
                return;
            };
            let cv = scaled(d.cv, volume, max);
            write_volume(&mut intro, model, &d, cv, origin, Some(ack));
        }
        Cmd::Step {
            target,
            delta,
            origin,
        } => {
            let Some(d) = default_dev(model, target) else {
                return;
            };
            let cv = stepped(d.cv, delta, max);
            write_volume(&mut intro, model, &d, cv, origin, None);
        }
        Cmd::SetMute {
            target,
            muted,
            origin,
        } => {
            let Some(d) = default_dev(model, target) else {
                return;
            };
            write_mute(&mut intro, model, &d, muted, origin);
        }
        Cmd::ToggleMute { target, origin } => {
            let Some(d) = default_dev(model, target) else {
                return;
            };
            write_mute(&mut intro, model, &d, !d.muted, origin);
        }
        Cmd::SetDefault { kind, name } => {
            let cb = op_done("set default", None);
            let _ = match kind {
                Kind::Sink => ctx.set_default_sink(&name, cb),
                Kind::Source => ctx.set_default_source(&name, cb),
            };
        }
        Cmd::SetStreamVolume { index, volume, ack } => {
            let Some(cv) = model.stream_cv(index) else {
                return;
            };
            let cv = scaled(cv, volume, max);
            let cb = Some(op_done("set stream volume", Some(ack)));
            let _ = intro.set_sink_input_volume(index, &cv, cb);
        }
        Cmd::SetStreamMute { index, muted } => {
            let cb = Some(op_done("set stream mute", None));
            let _ = intro.set_sink_input_mute(index, muted, cb);
        }
        Cmd::MoveStream { index, sink } => {
            let cb = Some(op_done("move stream", None));
            let _ = intro.move_sink_input_by_index(index, sink, cb);
        }
        Cmd::SetMax(_)
        | Cmd::StartLevels(_)
        | Cmd::StopLevels(_)
        | Cmd::SyncLevels
        | Cmd::CaptureLost(_)
        | Cmd::Lost
        | Cmd::Quit => {}
    }
}

fn start_mainloop() -> Option<Mainloop> {
    let mut ml = Mainloop::new()?;
    ml.set_name("marka-audio");
    ml.start().ok()?;
    Some(ml)
}

pub(crate) fn run(
    rx: Receiver<Cmd>,
    tx: Sender<Cmd>,
    snaps: AckTx<Arc<Snapshot>>,
    changes: AckTx<Change>,
) {
    let out = Out {
        snaps,
        changes,
        worker: tx.clone(),
    };
    let model = Rc::new(RefCell::new(Model::new(std::process::id())));
    let Some(mut ml) = start_mainloop() else {
        log::error!("audio: cannot start the pulse mainloop");
        let mut m = model.borrow_mut();
        m.reset(Status::Unavailable);
        publish(&mut m, &out);
        return;
    };

    let mut max = MAX_NORMAL;
    let mut conn: Option<Conn> = None;
    let mut demand = Demand::default();
    let mut delay: Option<Duration> = None;
    let mut retry_at = Instant::now();

    loop {
        if conn.is_none() && Instant::now() >= retry_at {
            conn = {
                let lock = Locked::new(&mut ml);
                open(&lock, &model, &out, &tx)
            };
            if conn.is_none() {
                let next = backoff(delay);
                delay = Some(next);
                retry_at = Instant::now() + next;
            }
        }

        let cmd = if conn.is_some() {
            rx.recv().ok()
        } else {
            match rx.recv_timeout(retry_at.saturating_duration_since(Instant::now())) {
                Ok(cmd) => Some(cmd),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => None,
            }
        };

        match cmd {
            None | Some(Cmd::Quit) => break,
            Some(Cmd::SetMax(m)) => max = m,
            Some(Cmd::Lost) => {
                let Some(lost) = conn.take() else { continue };
                if lost.ready.get() {
                    delay = None;
                }
                let next = backoff(delay);
                delay = Some(next);
                retry_at = Instant::now() + next;
                teardown(&mut ml, lost);
            }
            Some(Cmd::StartLevels(request)) => {
                demand.start(request);
                if let Some(c) = &mut conn {
                    let _lock = Locked::new(&mut ml);
                    // The running capture feeds the request that was just replaced.
                    stop_capture(c);
                    sync_levels(c, &model, &demand, &tx);
                }
            }
            Some(cmd @ (Cmd::StopLevels(_) | Cmd::SyncLevels)) => {
                if let Cmd::StopLevels(id) = cmd {
                    demand.stop(id);
                }
                if let Some(c) = &mut conn {
                    let _lock = Locked::new(&mut ml);
                    sync_levels(c, &model, &demand, &tx);
                }
            }
            Some(Cmd::CaptureLost(id)) => {
                if let Some(c) = &mut conn
                    && c.capture.as_ref().is_some_and(|c| c.id == id)
                {
                    log::debug!("audio: lost the visualizer stream");
                    let _lock = Locked::new(&mut ml);
                    stop_capture(c);
                    demand.flatten();
                }
            }
            Some(cmd) => {
                if let Some(c) = &conn {
                    let _lock = Locked::new(&mut ml);
                    execute(&mut c.ctx.borrow_mut(), &mut model.borrow_mut(), cmd, max);
                }
            }
        }
    }

    if let Some(c) = conn.take() {
        teardown(&mut ml, c);
    }
    ml.stop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_and_caps() {
        let s = Duration::from_secs;
        assert_eq!(backoff(None), s(1));
        assert_eq!(backoff(Some(s(1))), s(2));
        assert_eq!(backoff(Some(s(16))), s(30));
        assert_eq!(backoff(Some(s(30))), s(30));
    }
}
