use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};

pub const EVENT_SIZE: usize = 8;
pub const PATH: &str = "/dev/rfkill";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RadioType {
    All,
    Wlan,
    Bluetooth,
    Uwb,
    Wimax,
    Wwan,
    Gps,
    Fm,
    Nfc,
    Other(u8),
}

impl RadioType {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::All,
            1 => Self::Wlan,
            2 => Self::Bluetooth,
            3 => Self::Uwb,
            4 => Self::Wimax,
            5 => Self::Wwan,
            6 => Self::Gps,
            7 => Self::Fm,
            8 => Self::Nfc,
            n => Self::Other(n),
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            Self::All => 0,
            Self::Wlan => 1,
            Self::Bluetooth => 2,
            Self::Uwb => 3,
            Self::Wimax => 4,
            Self::Wwan => 5,
            Self::Gps => 6,
            Self::Fm => 7,
            Self::Nfc => 8,
            Self::Other(n) => n,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Add,
    Del,
    Change,
    ChangeAll,
    Other(u8),
}

impl Op {
    fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Add,
            1 => Self::Del,
            2 => Self::Change,
            3 => Self::ChangeAll,
            n => Self::Other(n),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub idx: u32,
    pub kind: RadioType,
    pub op: Op,
    pub soft: bool,
    pub hard: bool,
}

/// Reads the leading `rfkill_event`; trailing `rfkill_event_ext` bytes are ignored.
pub fn parse_event(buf: &[u8]) -> Option<Event> {
    let b: &[u8; EVENT_SIZE] = buf.get(..EVENT_SIZE)?.try_into().ok()?;
    Some(Event {
        idx: u32::from_ne_bytes([b[0], b[1], b[2], b[3]]),
        kind: RadioType::from_u8(b[4]),
        op: Op::from_u8(b[5]),
        soft: b[6] != 0,
        hard: b[7] != 0,
    })
}

pub fn encode_block(kind: RadioType, soft: bool) -> [u8; EVENT_SIZE] {
    let idx = 0u32.to_ne_bytes();
    [
        idx[0],
        idx[1],
        idx[2],
        idx[3],
        kind.as_u8(),
        3,
        soft as u8,
        0,
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Radio {
    pub kind: RadioType,
    pub soft: bool,
    pub hard: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RfkillState(BTreeMap<u32, Radio>);

impl RfkillState {
    pub fn apply(&mut self, ev: &Event) {
        match ev.op {
            Op::Add | Op::Change => {
                self.0.insert(
                    ev.idx,
                    Radio {
                        kind: ev.kind,
                        soft: ev.soft,
                        hard: ev.hard,
                    },
                );
            }
            Op::Del => {
                self.0.remove(&ev.idx);
            }
            Op::ChangeAll | Op::Other(_) => {}
        }
    }

    pub fn radios(&self) -> impl Iterator<Item = (u32, Radio)> + '_ {
        self.0.iter().map(|(i, r)| (*i, *r))
    }

    pub fn blocked(&self, kind: RadioType) -> Option<bool> {
        let mut of_kind = self.0.values().filter(|r| r.kind == kind).peekable();
        of_kind.peek()?;
        Some(of_kind.all(|r| r.soft || r.hard))
    }
}

pub struct Rfkill {
    dev: smol::Async<File>,
    state: RfkillState,
}

fn decode(buf: &[u8]) -> io::Result<Event> {
    parse_event(buf).ok_or_else(|| io::ErrorKind::UnexpectedEof.into())
}

impl Rfkill {
    pub fn open() -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(PATH)?;
        let dev = smol::Async::new(file)?;
        let mut state = RfkillState::default();
        let mut buf = [0u8; EVENT_SIZE];
        loop {
            match dev.get_ref().read(&mut buf) {
                Ok(n) => match parse_event(&buf[..n]) {
                    Some(ev) => state.apply(&ev),
                    None => break,
                },
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(Self { dev, state })
    }

    pub fn state(&self) -> &RfkillState {
        &self.state
    }

    pub async fn next(&mut self) -> io::Result<Event> {
        let mut buf = [0u8; EVENT_SIZE];
        let n = self.dev.read_with(|f| (&*f).read(&mut buf)).await?;
        let ev = decode(&buf[..n])?;
        self.state.apply(&ev);
        Ok(ev)
    }

    pub async fn block(&self, kind: RadioType, soft: bool) -> io::Result<()> {
        let buf = encode_block(kind, soft);
        self.dev.write_with(|f| (&*f).write_all(&buf)).await
    }

    pub async fn block_all(&self, soft: bool) -> io::Result<()> {
        self.block(RadioType::All, soft).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(idx: u32, kind: u8, op: u8, soft: u8, hard: u8) -> Vec<u8> {
        let mut v = idx.to_ne_bytes().to_vec();
        v.extend([kind, op, soft, hard]);
        v
    }

    fn apply(state: &mut RfkillState, bytes: Vec<u8>) {
        state.apply(&parse_event(&bytes).unwrap());
    }

    #[test]
    fn parses_v1_and_ext() {
        let want = Event {
            idx: 3,
            kind: RadioType::Wlan,
            op: Op::Add,
            soft: true,
            hard: false,
        };
        let mut b = ev(3, 1, 0, 1, 0);
        assert_eq!(parse_event(&b), Some(want));
        b.push(9);
        assert_eq!(parse_event(&b), Some(want));
        assert_eq!(parse_event(&b[..7]), None);
        assert_eq!(
            parse_event(&ev(0, 42, 0, 0, 0)).unwrap().kind,
            RadioType::Other(42)
        );
    }

    #[test]
    fn short_read_is_eof() {
        assert_eq!(
            decode(&[]).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert_eq!(
            decode(&[0; 7]).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert!(decode(&ev(0, 1, 0, 0, 0)).is_ok());
    }

    #[test]
    fn encodes_per_type_and_all() {
        assert_eq!(
            encode_block(RadioType::Wlan, false),
            [0, 0, 0, 0, 1, 3, 0, 0]
        );
        assert_eq!(encode_block(RadioType::All, true), [0, 0, 0, 0, 0, 3, 1, 0]);
    }

    #[test]
    fn state_tracks_sequence() {
        let mut s = RfkillState::default();
        apply(&mut s, ev(0, 1, 0, 0, 0));
        apply(&mut s, ev(1, 2, 0, 1, 0));
        apply(&mut s, ev(0, 1, 2, 0, 1));
        apply(&mut s, ev(1, 2, 1, 0, 0));
        assert_eq!(s.blocked(RadioType::Wlan), Some(true));
        assert_eq!(s.blocked(RadioType::Bluetooth), None);
        assert_eq!(s.radios().count(), 1);
        apply(&mut s, ev(2, 1, 0, 0, 0));
        assert_eq!(s.blocked(RadioType::Wlan), Some(false));
    }

    #[test]
    #[ignore = "needs /dev/rfkill"]
    fn reads_live_state() {
        let r = Rfkill::open().unwrap();
        let sys = std::fs::read_dir("/sys/class/rfkill")
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .is_ok_and(|e| e.file_name().to_string_lossy().starts_with("rfkill"))
            })
            .count();
        assert_eq!(r.state().radios().count(), sys);
    }
}
