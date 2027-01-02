pub use marka_system::Origin;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Status {
    #[default]
    Connecting,
    Ready,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Speaker,
    Mic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Sink,
    Source,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub icon: Option<String>,
    pub volume: f32,
    pub muted: bool,
    pub channels: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stream {
    pub index: u32,
    pub sink: u32,
    pub app_name: String,
    pub icon: Option<String>,
    pub volume: f32,
    pub muted: bool,
    pub corked: bool,
}

/// A stream that is recording from a microphone right now.
#[derive(Clone, Debug, PartialEq)]
pub struct Recording {
    pub index: u32,
    pub app_name: String,
    pub icon: Option<String>,
    pub pid: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub status: Status,
    pub sinks: Vec<Device>,
    pub sources: Vec<Device>,
    pub streams: Vec<Stream>,
    pub recordings: Vec<Recording>,
    pub default_sink: Option<String>,
    pub default_source: Option<String>,
}

impl Snapshot {
    pub fn default_device(&self, t: Target) -> Option<&Device> {
        let (list, name) = match t {
            Target::Speaker => (&self.sinks, &self.default_sink),
            Target::Mic => (&self.sources, &self.default_source),
        };
        let name = name.as_deref()?;
        list.iter().find(|d| d.name == name)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub target: Target,
    pub volume: f32,
    pub muted: bool,
    pub origin: Origin,
    pub baseline: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(index: u32, name: &str) -> Device {
        Device {
            index,
            name: name.into(),
            description: String::new(),
            icon: None,
            volume: 0.5,
            muted: false,
            channels: 2,
        }
    }

    #[test]
    fn default_device_by_name() {
        let s = Snapshot {
            sinks: vec![dev(1, "a"), dev(2, "b")],
            default_sink: Some("b".into()),
            ..Snapshot::default()
        };
        assert_eq!(s.default_device(Target::Speaker).unwrap().index, 2);
        assert!(s.default_device(Target::Mic).is_none());
    }
}
