use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use libpulse_binding::volume::ChannelVolumes;

use crate::model::{Change, Device, Origin, Recording, Snapshot, Status, Stream, Target};
use crate::origin::Pending;
use crate::volume::fraction;

#[derive(Clone, Debug)]
pub(crate) struct DeviceUpdate {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub icon: Option<String>,
    pub cv: ChannelVolumes,
    pub muted: bool,
    pub monitor: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct StreamUpdate {
    pub index: u32,
    pub sink: u32,
    pub app_name: String,
    pub icon: Option<String>,
    pub cv: ChannelVolumes,
    pub muted: bool,
    pub corked: bool,
    pub pid: Option<u32>,
}

#[derive(Clone, Debug)]
pub(crate) struct RecordingUpdate {
    pub index: u32,
    pub source: u32,
    pub app_name: String,
    pub icon: Option<String>,
    pub corked: bool,
    pub pid: Option<u32>,
    /// Told by the server's client index: an app could hide by claiming Marka's pid.
    pub own: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Facility {
    Sink,
    Source,
    Stream,
    Recording,
}

#[derive(Clone, Debug)]
pub(crate) enum Event {
    Sink(DeviceUpdate),
    Source(DeviceUpdate),
    Stream(StreamUpdate),
    Recording(RecordingUpdate),
    Removed(Facility, u32),
    Server {
        default_sink: Option<String>,
        default_source: Option<String>,
    },
}

pub(crate) struct Model {
    own_pid: u32,
    status: Status,
    sinks: BTreeMap<u32, DeviceUpdate>,
    sources: BTreeMap<u32, DeviceUpdate>,
    streams: BTreeMap<u32, StreamUpdate>,
    recordings: BTreeMap<u32, RecordingUpdate>,
    default_sink: Option<String>,
    default_source: Option<String>,
    in_flight: u32,
    epoch: u64,
    dirty: bool,
    last: HashMap<Target, (String, f32, bool)>,
    pending: Pending,
}

fn device(d: &DeviceUpdate) -> Device {
    Device {
        index: d.index,
        name: d.name.clone(),
        description: d.description.clone(),
        icon: d.icon.clone(),
        volume: fraction(&d.cv),
        muted: d.muted,
        channels: d.cv.len(),
    }
}

impl Model {
    pub(crate) fn new(own_pid: u32) -> Self {
        Self {
            own_pid,
            status: Status::Connecting,
            sinks: BTreeMap::new(),
            sources: BTreeMap::new(),
            streams: BTreeMap::new(),
            recordings: BTreeMap::new(),
            default_sink: None,
            default_source: None,
            in_flight: 0,
            epoch: 0,
            dirty: true,
            last: HashMap::new(),
            pending: Pending::default(),
        }
    }

    pub(crate) fn reset(&mut self, status: Status) {
        self.status = status;
        self.sinks.clear();
        self.sources.clear();
        self.streams.clear();
        self.recordings.clear();
        self.default_sink = None;
        self.default_source = None;
        self.in_flight = 0;
        self.epoch += 1;
        self.dirty = true;
        self.last.clear();
        self.pending.clear();
    }

    pub(crate) fn set_status(&mut self, s: Status) {
        if self.status != s {
            self.status = s;
            self.dirty = true;
        }
    }

    pub(crate) fn fetch_started(&mut self) -> u64 {
        self.in_flight += 1;
        self.epoch
    }

    /// Ignores a token from before the last `reset`, so a late reply cannot cut short a newer fetch.
    pub(crate) fn fetch_done(&mut self, token: u64) {
        if token == self.epoch {
            self.in_flight = self.in_flight.saturating_sub(1);
        }
    }

    pub(crate) fn apply(&mut self, e: Event) {
        match e {
            Event::Sink(d) => {
                self.sinks.insert(d.index, d);
            }
            Event::Source(d) if d.monitor => {
                self.sources.remove(&d.index);
            }
            Event::Source(d) => {
                self.sources.insert(d.index, d);
            }
            Event::Stream(s) if s.pid == Some(self.own_pid) => {
                self.streams.remove(&s.index);
            }
            Event::Stream(s) => {
                self.streams.insert(s.index, s);
            }
            Event::Removed(Facility::Sink, i) => {
                self.sinks.remove(&i);
            }
            Event::Removed(Facility::Source, i) => {
                self.sources.remove(&i);
            }
            Event::Removed(Facility::Stream, i) => {
                self.streams.remove(&i);
            }
            Event::Recording(r) if r.own => {
                self.recordings.remove(&r.index);
            }
            Event::Recording(r) => {
                self.recordings.insert(r.index, r);
            }
            Event::Removed(Facility::Recording, i) => {
                self.recordings.remove(&i);
            }
            Event::Server {
                default_sink,
                default_source,
            } => {
                self.default_sink = default_sink;
                self.default_source = default_source;
            }
        }
        self.dirty = true;
    }

    pub(crate) fn flush(&mut self) -> Option<Snapshot> {
        if self.in_flight > 0 || !self.dirty {
            return None;
        }
        self.dirty = false;
        Some(Snapshot {
            status: self.status,
            sinks: self.sinks.values().map(device).collect(),
            sources: self.sources.values().map(device).collect(),
            streams: self
                .streams
                .values()
                .map(|s| Stream {
                    index: s.index,
                    sink: s.sink,
                    app_name: s.app_name.clone(),
                    icon: s.icon.clone(),
                    volume: fraction(&s.cv),
                    muted: s.muted,
                    corked: s.corked,
                })
                .collect(),
            // Decided here because a source and its recording can arrive in either order.
            // `sources` holds no monitors, so a speaker capture never matches.
            recordings: self
                .recordings
                .values()
                .filter(|r| !r.corked && self.sources.contains_key(&r.source))
                .map(|r| Recording {
                    index: r.index,
                    app_name: r.app_name.clone(),
                    icon: r.icon.clone(),
                    pid: r.pid,
                })
                .collect(),
            default_sink: self.default_sink.clone(),
            default_source: self.default_source.clone(),
        })
    }

    fn default_update(&self, t: Target) -> Option<&DeviceUpdate> {
        let (map, name) = match t {
            Target::Speaker => (&self.sinks, &self.default_sink),
            Target::Mic => (&self.sources, &self.default_source),
        };
        let name = name.as_deref()?;
        map.values().find(|d| d.name == name)
    }

    /// `None` until the sink itself is known, so nothing connects to one that is not there.
    pub(crate) fn default_sink(&self) -> Option<&str> {
        self.default_update(Target::Speaker)
            .map(|d| d.name.as_str())
    }

    pub(crate) fn default_cv(&self, t: Target) -> Option<(u32, ChannelVolumes, bool)> {
        self.default_update(t).map(|d| (d.index, d.cv, d.muted))
    }

    pub(crate) fn record_write(
        &mut self,
        t: Target,
        volume: f32,
        muted: bool,
        origin: Origin,
        now: Instant,
    ) {
        self.pending.record(t, volume, muted, origin, now);
    }

    pub(crate) fn changes(&mut self, now: Instant) -> Vec<Change> {
        let mut out = Vec::new();
        for target in [Target::Speaker, Target::Mic] {
            let Some(d) = self.default_update(target) else {
                self.last.remove(&target);
                continue;
            };
            let (name, volume, muted) = (d.name.clone(), fraction(&d.cv), d.muted);
            let baseline = match self.last.get(&target) {
                Some((n, v, m)) if *n == name && *v == volume && *m == muted => continue,
                Some((n, ..)) => *n != name,
                None => true,
            };
            let origin = if baseline {
                Origin::External
            } else {
                self.pending.take(target, volume, muted, now)
            };
            self.last.insert(target, (name, volume, muted));
            out.push(Change {
                target,
                volume,
                muted,
                origin,
                baseline,
            });
        }
        out
    }

    pub(crate) fn stream_cv(&self, index: u32) -> Option<ChannelVolumes> {
        self.streams.get(&index).map(|s| s.cv)
    }
}

#[cfg(test)]
mod tests {
    use libpulse_binding::volume::Volume;

    use super::*;
    use crate::volume::to_volume;

    fn stereo() -> ChannelVolumes {
        let mut cv = ChannelVolumes::default();
        cv.set(2, Volume::NORMAL);
        cv
    }

    fn dev(index: u32, name: &str) -> DeviceUpdate {
        DeviceUpdate {
            index,
            name: name.into(),
            description: String::new(),
            icon: None,
            cv: stereo(),
            muted: false,
            monitor: false,
        }
    }

    fn stream(index: u32, pid: Option<u32>) -> StreamUpdate {
        StreamUpdate {
            index,
            sink: 1,
            app_name: "app".into(),
            icon: None,
            cv: stereo(),
            muted: false,
            corked: false,
            pid,
        }
    }

    fn monitor(index: u32, name: &str) -> DeviceUpdate {
        DeviceUpdate {
            monitor: true,
            ..dev(index, name)
        }
    }

    fn recording(index: u32, source: u32) -> RecordingUpdate {
        RecordingUpdate {
            index,
            source,
            app_name: "app".into(),
            icon: Some("icon".into()),
            corked: false,
            pid: Some(7),
            own: false,
        }
    }

    fn recording_ids(m: &mut Model) -> Vec<u32> {
        let s = m.flush().unwrap();
        s.recordings.iter().map(|r| r.index).collect()
    }

    #[test]
    fn recordings_list_real_microphone_use() {
        let listed = [Recording {
            index: 5,
            app_name: "app".into(),
            icon: Some("icon".into()),
            pid: Some(7),
        }];
        let source = Event::Source(dev(1, "mic"));
        let output = Event::Recording(recording(5, 1));
        for events in [[source.clone(), output.clone()], [output, source]] {
            let mut m = Model::new(1);
            for e in events {
                m.apply(e);
            }
            assert_eq!(m.flush().unwrap().recordings, listed);
        }
    }

    #[test]
    fn recordings_skip_what_is_not_the_microphone() {
        let mut m = Model::new(42);
        m.apply(Event::Source(dev(1, "mic")));
        m.apply(Event::Source(monitor(2, "speaker.monitor")));
        m.apply(Event::Recording(recording(5, 2)));
        m.apply(Event::Recording(RecordingUpdate {
            corked: true,
            ..recording(6, 1)
        }));
        m.apply(Event::Recording(RecordingUpdate {
            own: true,
            ..recording(7, 1)
        }));
        m.apply(Event::Recording(RecordingUpdate {
            pid: None,
            ..recording(8, 1)
        }));
        assert_eq!(recording_ids(&mut m), [8]);
    }

    #[test]
    fn claiming_our_pid_does_not_hide_a_recording() {
        let mut m = Model::new(42);
        m.apply(Event::Source(dev(1, "mic")));
        m.apply(Event::Recording(RecordingUpdate {
            pid: Some(42),
            ..recording(5, 1)
        }));
        assert_eq!(recording_ids(&mut m), [5]);
    }

    #[test]
    fn recordings_follow_changes() {
        let mut m = Model::new(1);
        m.apply(Event::Source(dev(1, "mic")));
        m.apply(Event::Source(monitor(2, "speaker.monitor")));
        let on = || Event::Recording(recording(5, 1));
        let corked = || {
            Event::Recording(RecordingUpdate {
                corked: true,
                ..recording(5, 1)
            })
        };
        let moved = Event::Recording(recording(5, 2));
        m.apply(corked());
        assert!(recording_ids(&mut m).is_empty());
        for off in [corked(), Event::Removed(Facility::Recording, 5), moved] {
            m.apply(on());
            assert_eq!(recording_ids(&mut m), [5]);
            m.apply(off);
            assert!(recording_ids(&mut m).is_empty());
        }

        m.apply(on());
        assert_eq!(recording_ids(&mut m), [5]);
        m.reset(Status::Ready);
        m.apply(Event::Source(dev(1, "mic")));
        assert!(recording_ids(&mut m).is_empty());
    }

    #[test]
    fn new_change_remove() {
        let mut m = Model::new(1);
        m.apply(Event::Sink(dev(1, "a")));
        assert_eq!(m.flush().unwrap().sinks.len(), 1);
        let mut d = dev(1, "a");
        d.muted = true;
        m.apply(Event::Sink(d));
        let s = m.flush().unwrap();
        assert_eq!(s.sinks.len(), 1);
        assert!(s.sinks[0].muted);
        m.apply(Event::Removed(Facility::Sink, 1));
        assert!(m.flush().unwrap().sinks.is_empty());
    }

    #[test]
    fn skips_monitors() {
        let mut m = Model::new(1);
        let mut d = dev(1, "a.monitor");
        d.monitor = true;
        m.apply(Event::Source(d));
        m.apply(Event::Source(dev(2, "mic")));
        let s = m.flush().unwrap();
        assert_eq!(s.sources.len(), 1);
        assert_eq!(s.sources[0].index, 2);
    }

    #[test]
    fn hides_own_streams() {
        let mut m = Model::new(42);
        m.apply(Event::Stream(stream(1, Some(42))));
        m.apply(Event::Stream(stream(2, Some(7))));
        m.apply(Event::Stream(stream(3, None)));
        let ids: Vec<u32> = m.flush().unwrap().streams.iter().map(|s| s.index).collect();
        assert_eq!(ids, [2, 3]);
    }

    #[test]
    fn flush_waits_for_fetches() {
        let mut m = Model::new(1);
        let a = m.fetch_started();
        let b = m.fetch_started();
        m.apply(Event::Sink(dev(1, "a")));
        m.fetch_done(a);
        assert!(m.flush().is_none());
        m.fetch_done(b);
        assert!(m.flush().is_some());
        assert!(m.flush().is_none());
    }

    #[test]
    fn late_fetch_done_after_reset_is_ignored() {
        let mut m = Model::new(1);
        let old = m.fetch_started();
        m.reset(Status::Unavailable);
        let new = m.fetch_started();
        m.fetch_done(old);
        assert!(m.flush().is_none());
        m.fetch_done(new);
        assert!(m.flush().is_some());
    }

    #[test]
    fn removed_default_leaves_none() {
        let mut m = Model::new(1);
        m.apply(Event::Server {
            default_sink: Some("a".into()),
            default_source: None,
        });
        m.apply(Event::Sink(dev(1, "a")));
        assert!(m.default_cv(Target::Speaker).is_some());
        m.apply(Event::Removed(Facility::Sink, 1));
        assert!(m.default_cv(Target::Speaker).is_none());
        let s = m.flush().unwrap();
        assert_eq!(s.default_sink.as_deref(), Some("a"));
        assert!(s.sinks.is_empty());
    }

    #[test]
    fn default_sink_is_named_only_while_present() {
        let mut m = Model::new(1);
        set_default_sink(&mut m, "a");
        assert_eq!(m.default_sink(), None);
        m.apply(Event::Sink(dev(1, "a")));
        assert_eq!(m.default_sink(), Some("a"));
        m.apply(Event::Removed(Facility::Sink, 1));
        assert_eq!(m.default_sink(), None);
    }

    fn set_default_sink(m: &mut Model, name: &str) {
        m.apply(Event::Server {
            default_sink: Some(name.into()),
            default_source: None,
        });
    }

    fn sink_at(index: u32, name: &str, level: f32, muted: bool) -> Event {
        let mut d = dev(index, name);
        d.cv.set(2, to_volume(level));
        d.muted = muted;
        Event::Sink(d)
    }

    fn at(m: &mut Model, now: Instant) -> Vec<Change> {
        m.flush();
        m.changes(now)
    }

    #[test]
    fn first_value_is_baseline() {
        let now = Instant::now();
        let mut m = Model::new(1);
        set_default_sink(&mut m, "a");
        m.apply(sink_at(1, "a", 0.5, false));
        let c = at(&mut m, now);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].target, Target::Speaker);
        assert!(c[0].baseline);
        assert!(at(&mut m, now).is_empty());
    }

    #[test]
    fn external_and_tagged_changes() {
        let now = Instant::now();
        let mut m = Model::new(1);
        set_default_sink(&mut m, "a");
        m.apply(sink_at(1, "a", 0.5, false));
        at(&mut m, now);
        m.apply(sink_at(1, "a", 0.6, false));
        let c = at(&mut m, now);
        assert!(!c[0].baseline);
        assert_eq!(c[0].origin, Origin::External);
        m.record_write(Target::Speaker, 0.7, false, Origin::Command, now);
        m.apply(sink_at(1, "a", 0.7, false));
        let c = at(&mut m, now);
        assert_eq!(c[0].origin, Origin::Command);
    }

    #[test]
    fn mute_only_change() {
        let now = Instant::now();
        let mut m = Model::new(1);
        set_default_sink(&mut m, "a");
        m.apply(sink_at(1, "a", 0.5, false));
        at(&mut m, now);
        m.apply(sink_at(1, "a", 0.5, true));
        let c = at(&mut m, now);
        assert_eq!(c.len(), 1);
        assert!(c[0].muted);
        assert!(!c[0].baseline);
    }

    #[test]
    fn default_switch_is_baseline() {
        let now = Instant::now();
        let mut m = Model::new(1);
        set_default_sink(&mut m, "a");
        m.apply(sink_at(1, "a", 0.5, false));
        m.apply(sink_at(2, "b", 0.3, false));
        at(&mut m, now);
        set_default_sink(&mut m, "b");
        let c = at(&mut m, now);
        assert_eq!(c.len(), 1);
        assert!(c[0].baseline);
    }

    #[test]
    fn reset_makes_next_change_baseline() {
        let now = Instant::now();
        let mut m = Model::new(1);
        set_default_sink(&mut m, "a");
        m.apply(sink_at(1, "a", 0.5, false));
        at(&mut m, now);
        m.reset(Status::Ready);
        set_default_sink(&mut m, "a");
        m.apply(sink_at(1, "a", 0.5, false));
        let c = at(&mut m, now);
        assert!(c[0].baseline);
    }

    #[test]
    fn non_default_and_streams_silent() {
        let now = Instant::now();
        let mut m = Model::new(1);
        set_default_sink(&mut m, "a");
        m.apply(sink_at(1, "a", 0.5, false));
        m.apply(sink_at(3, "c", 0.5, false));
        at(&mut m, now);
        m.apply(sink_at(3, "c", 0.9, false));
        m.apply(Event::Stream(stream(5, None)));
        assert!(at(&mut m, now).is_empty());
    }

    #[test]
    fn reset_clears() {
        let mut m = Model::new(1);
        m.apply(Event::Sink(dev(1, "a")));
        m.apply(Event::Stream(stream(2, None)));
        m.reset(Status::Unavailable);
        let s = m.flush().unwrap();
        assert_eq!(
            s,
            Snapshot {
                status: Status::Unavailable,
                ..Snapshot::default()
            }
        );
    }
}
