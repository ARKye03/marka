use std::collections::BTreeMap;

use libpulse_binding::volume::ChannelVolumes;

use crate::model::{Device, Snapshot, Status, Stream, Target};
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Facility {
    Sink,
    Source,
    Stream,
}

#[derive(Clone, Debug)]
pub(crate) enum Event {
    Sink(DeviceUpdate),
    Source(DeviceUpdate),
    Stream(StreamUpdate),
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
    default_sink: Option<String>,
    default_source: Option<String>,
    in_flight: u32,
    dirty: bool,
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
            default_sink: None,
            default_source: None,
            in_flight: 0,
            dirty: true,
        }
    }

    pub(crate) fn reset(&mut self, status: Status) {
        self.status = status;
        self.sinks.clear();
        self.sources.clear();
        self.streams.clear();
        self.default_sink = None;
        self.default_source = None;
        self.in_flight = 0;
        self.dirty = true;
    }

    pub(crate) fn set_status(&mut self, s: Status) {
        if self.status != s {
            self.status = s;
            self.dirty = true;
        }
    }

    pub(crate) fn fetch_started(&mut self) {
        self.in_flight += 1;
    }

    pub(crate) fn fetch_done(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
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
            default_sink: self.default_sink.clone(),
            default_source: self.default_source.clone(),
        })
    }

    pub(crate) fn default_cv(&self, t: Target) -> Option<(u32, ChannelVolumes, bool)> {
        let (map, name) = match t {
            Target::Speaker => (&self.sinks, &self.default_sink),
            Target::Mic => (&self.sources, &self.default_source),
        };
        let name = name.as_deref()?;
        map.values()
            .find(|d| d.name == name)
            .map(|d| (d.index, d.cv, d.muted))
    }

    pub(crate) fn stream_cv(&self, index: u32) -> Option<ChannelVolumes> {
        self.streams.get(&index).map(|s| s.cv)
    }
}

#[cfg(test)]
mod tests {
    use libpulse_binding::volume::Volume;

    use super::*;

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
        m.fetch_started();
        m.fetch_started();
        m.apply(Event::Sink(dev(1, "a")));
        m.fetch_done();
        assert!(m.flush().is_none());
        m.fetch_done();
        assert!(m.flush().is_some());
        assert!(m.flush().is_none());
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
