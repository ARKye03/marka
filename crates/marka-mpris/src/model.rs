use std::collections::HashMap;
use std::time::Duration;

use zbus::zvariant::{ObjectPath, OwnedValue, Value};

pub(crate) const NAMESPACE: &str = "org.mpris.MediaPlayer2";
const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";

pub(crate) type Props = HashMap<String, OwnedValue>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Playing,
    Paused,
    Stopped,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Track {
    /// Always a valid object path, as `Command::SetPosition` needs.
    pub id: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub art_url: Option<String>,
    pub length: Option<Duration>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Can {
    pub play: bool,
    pub pause: bool,
    pub previous: bool,
    pub next: bool,
    pub seek: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Player {
    /// The well-known name, such as `org.mpris.MediaPlayer2.mpv`.
    pub bus: String,
    pub identity: String,
    pub desktop_entry: Option<String>,
    pub status: Status,
    pub track: Track,
    pub can: Can,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A new player, or a new state of a known one.
    Updated(Player),
    Removed(String),
    Seeked {
        bus: String,
        position: Duration,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    PlayPause,
    Previous,
    Next,
    /// Players ignore it when `track` is no longer the current one.
    SetPosition {
        track: String,
        position: Duration,
    },
}

impl Player {
    pub(crate) fn from_props(bus: &str, root: &Props, player: &Props) -> Self {
        let track = Track::from_metadata(player.get("Metadata").map(|v| &**v));
        let can = |key| flag(player, key).unwrap_or(false);
        let can = if flag(player, "CanControl").unwrap_or(true) {
            Can {
                play: can("CanPlay"),
                pause: can("CanPause"),
                previous: can("CanGoPrevious"),
                next: can("CanGoNext"),
                seek: can("CanSeek") && track.id.is_some(),
            }
        } else {
            Can::default()
        };
        Self {
            bus: bus.into(),
            identity: root
                .get("Identity")
                .and_then(|v| text(v))
                .unwrap_or_else(|| short_name(bus).into()),
            desktop_entry: root.get("DesktopEntry").and_then(|v| text(v)),
            status: match player
                .get("PlaybackStatus")
                .and_then(|v| text(v))
                .as_deref()
            {
                Some("Playing") => Status::Playing,
                Some("Paused") => Status::Paused,
                _ => Status::Stopped,
            },
            track,
            can,
        }
    }
}

impl Track {
    fn from_metadata(metadata: Option<&Value>) -> Self {
        let mut track = Self::default();
        let Some(Value::Dict(fields)) = metadata.map(peel) else {
            return track;
        };
        for (key, value) in fields.iter() {
            let Value::Str(key) = key else { continue };
            match key.as_str() {
                "mpris:trackid" => track.id = track_id(value),
                "xesam:title" => track.title = text(value),
                "xesam:artist" => track.artist = joined(value),
                "xesam:album" => track.album = text(value),
                "mpris:artUrl" => track.art_url = text(value),
                "mpris:length" => track.length = length(value),
                _ => {}
            }
        }
        track
    }
}

/// `org.mpris.MediaPlayer2.brave.instance7` gives `brave`.
fn short_name(bus: &str) -> &str {
    let name = bus.strip_prefix(NAMESPACE).unwrap_or(bus);
    let name = name.trim_start_matches('.');
    name.split('.').next().unwrap_or(name)
}

fn peel<'a, 'v>(mut value: &'a Value<'v>) -> &'a Value<'v> {
    while let Value::Value(inner) = value {
        value = inner;
    }
    value
}

fn flag(props: &Props, key: &str) -> Option<bool> {
    match peel(props.get(key)?) {
        Value::Bool(on) => Some(*on),
        _ => None,
    }
}

fn text(value: &Value) -> Option<String> {
    match peel(value) {
        Value::Str(s) if !s.trim().is_empty() => Some(s.to_string()),
        _ => None,
    }
}

fn joined(value: &Value) -> Option<String> {
    let Value::Array(items) = peel(value) else {
        return text(value);
    };
    let names: Vec<_> = items.iter().filter_map(text).collect();
    (!names.is_empty()).then(|| names.join(", "))
}

fn track_id(value: &Value) -> Option<String> {
    let id = match peel(value) {
        Value::ObjectPath(path) => path.as_str(),
        Value::Str(s) => s.as_str(),
        _ => return None,
    };
    (id != NO_TRACK && ObjectPath::try_from(id).is_ok()).then(|| id.to_string())
}

/// The spec says `i64`, but players send every number type.
fn micros(value: &Value) -> Option<i64> {
    match peel(value) {
        Value::I64(n) => Some(*n),
        Value::U64(n) => i64::try_from(*n).ok(),
        Value::I32(n) => Some(i64::from(*n)),
        Value::U32(n) => Some(i64::from(*n)),
        Value::F64(n) if !n.is_nan() => Some(*n as i64),
        _ => None,
    }
}

/// Browsers send `i64::MAX` for endless streams, which is no length at all.
fn length(value: &Value) -> Option<Duration> {
    micros(value)
        .filter(|&n| n > 0 && n < i64::MAX)
        .map(|n| Duration::from_micros(n.unsigned_abs()))
}

pub(crate) fn position(value: &Value) -> Option<Duration> {
    micros(value).map(|n| Duration::from_micros(n.max(0).unsigned_abs()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUS: &str = "org.mpris.MediaPlayer2.brave.instance7";

    fn props<const N: usize>(entries: [(&str, Value<'static>); N]) -> Props {
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), OwnedValue::try_from(v).unwrap()))
            .collect()
    }

    fn track<const N: usize>(entries: [(&'static str, Value<'static>); N]) -> Track {
        let metadata = Value::from(HashMap::from(entries));
        Player::from_props(BUS, &props([]), &props([("Metadata", metadata)])).track
    }

    fn list(items: &[&'static str]) -> Value<'static> {
        Value::from(items.to_vec())
    }

    #[test]
    fn length_accepts_any_number_type() {
        let want = Some(Duration::from_millis(2500));
        for value in [
            Value::from(2_500_000i64),
            Value::from(2_500_000u64),
            Value::from(2_500_000f64),
            Value::from(2_500_000i32),
            Value::from(2_500_000u32),
        ] {
            let shown = format!("{value:?}");
            assert_eq!(track([("mpris:length", value)]).length, want, "{shown}");
        }
    }

    #[test]
    fn unusable_length_is_unknown() {
        for value in [
            Value::from("2500000"),
            Value::from(0i64),
            Value::from(-1i64),
            Value::from(0u64),
            Value::from(u64::MAX),
            Value::from(-5f64),
            Value::from(f64::NAN),
            Value::from(f64::INFINITY),
            // Browsers report endless streams like this.
            Value::from(i64::MAX),
        ] {
            let shown = format!("{value:?}");
            assert_eq!(track([("mpris:length", value)]).length, None, "{shown}");
        }
    }

    #[test]
    fn artist_joins_lists_and_accepts_plain_strings() {
        let artist = |v| track([("xesam:artist", v)]).artist;
        assert_eq!(artist(list(&["Ana", "Bo"])).as_deref(), Some("Ana, Bo"));
        assert_eq!(artist(list(&["", "Bo", " "])).as_deref(), Some("Bo"));
        assert_eq!(artist(Value::from("Ana")).as_deref(), Some("Ana"));
        assert_eq!(artist(list(&[])), None);
        assert_eq!(artist(list(&["", ""])), None);
        assert_eq!(artist(Value::from("")), None);
        assert_eq!(artist(Value::from(3i32)), None);
    }

    #[test]
    fn track_id_is_a_real_object_path_or_missing() {
        let id = |v| track([("mpris:trackid", v)]).id;
        let path = |p| Value::from(ObjectPath::from_static_str(p).unwrap());
        assert_eq!(id(path("/track/1")).as_deref(), Some("/track/1"));
        assert_eq!(id(Value::from("/track/1")).as_deref(), Some("/track/1"));
        let none = "/org/mpris/MediaPlayer2/TrackList/NoTrack";
        assert_eq!(id(path(none)), None);
        assert_eq!(id(Value::from(none)), None);
        assert_eq!(id(Value::from("spotify:track:1")), None);
        assert_eq!(id(Value::from("")), None);
    }

    #[test]
    fn one_bad_field_keeps_the_others() {
        let good = || {
            [
                ("mpris:trackid", Value::from("/track/1")),
                ("xesam:title", Value::from("Song")),
                ("xesam:artist", list(&["Ana"])),
                ("xesam:album", Value::from("Record")),
                ("mpris:artUrl", Value::from("file:///tmp/a.png")),
                ("mpris:length", Value::from(1_000_000i64)),
            ]
        };
        let want = Track {
            id: Some("/track/1".into()),
            title: Some("Song".into()),
            artist: Some("Ana".into()),
            album: Some("Record".into()),
            art_url: Some("file:///tmp/a.png".into()),
            length: Some(Duration::from_secs(1)),
        };
        assert_eq!(track(good()), want);
        for bad in 0..6 {
            let mut entries = good();
            entries[bad].1 = Value::from(true);
            let mut want = want.clone();
            match bad {
                0 => want.id = None,
                1 => want.title = None,
                2 => want.artist = None,
                3 => want.album = None,
                4 => want.art_url = None,
                _ => want.length = None,
            }
            assert_eq!(track(entries), want);
        }
    }

    fn can(control: Option<bool>, seek: bool, id: &'static str) -> Can {
        let mut player = props([
            ("CanPlay", Value::from(true)),
            ("CanPause", Value::from(true)),
            ("CanGoPrevious", Value::from(true)),
            ("CanGoNext", Value::from(true)),
            ("CanSeek", Value::from(seek)),
            (
                "Metadata",
                Value::from(HashMap::from([("mpris:trackid", Value::from(id))])),
            ),
        ]);
        if let Some(control) = control {
            player.insert("CanControl".into(), OwnedValue::from(control));
        }
        Player::from_props(BUS, &props([]), &player).can
    }

    #[test]
    fn seeking_needs_a_track_id() {
        let all = Can {
            play: true,
            pause: true,
            previous: true,
            next: true,
            seek: true,
        };
        let no_seek = Can { seek: false, ..all };
        assert_eq!(can(Some(true), true, "/track/1"), all);
        assert_eq!(can(None, true, "/track/1"), all);
        assert_eq!(can(Some(true), false, "/track/1"), no_seek);
        assert_eq!(can(Some(true), true, "bad id"), no_seek);
    }

    #[test]
    fn no_control_disables_everything() {
        assert_eq!(can(Some(false), true, "/track/1"), Can::default());
    }

    #[test]
    fn reads_app_and_status() {
        let root = props([
            ("Identity", Value::from("Brave")),
            ("DesktopEntry", Value::from("brave-browser")),
        ]);
        for (raw, want) in [
            ("Playing", Status::Playing),
            ("Paused", Status::Paused),
            ("Stopped", Status::Stopped),
            ("playing?", Status::Stopped),
        ] {
            let state = props([("PlaybackStatus", Value::from(raw))]);
            let player = Player::from_props(BUS, &root, &state);
            assert_eq!(player.status, want, "{raw}");
            assert_eq!(player.bus, BUS);
            assert_eq!(player.identity, "Brave");
            assert_eq!(player.desktop_entry.as_deref(), Some("brave-browser"));
        }
    }

    #[test]
    fn missing_identity_falls_back_to_the_bus_name() {
        let root = props([("Identity", Value::from("")), ("DesktopEntry", "".into())]);
        let player = Player::from_props(BUS, &root, &props([]));
        assert_eq!(player.identity, "brave");
        assert_eq!(player.desktop_entry, None);
    }

    #[test]
    fn position_accepts_zero_and_clamps_negatives() {
        assert_eq!(position(&Value::from(0i64)), Some(Duration::ZERO));
        assert_eq!(position(&Value::from(-3i64)), Some(Duration::ZERO));
        assert_eq!(
            position(&Value::from(1_500_000f64)),
            Some(Duration::from_millis(1500))
        );
        assert_eq!(position(&Value::from("1")), None);
    }
}
