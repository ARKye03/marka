use gpui::App;
use marka_audio::{Origin, Snapshot, Status, Target};
use marka_ipc::{MicOp, Request, VolumeOp};

use crate::store::store;

#[derive(Debug, PartialEq)]
pub(crate) enum Op {
    Step(Target, f32),
    ToggleMute(Target),
}

pub(crate) fn op_for(req: &Request) -> Option<Op> {
    let percent = |n: &u8| f32::from(*n) / 100.0;
    match req {
        Request::Volume(VolumeOp::Up(n)) => Some(Op::Step(Target::Speaker, percent(n))),
        Request::Volume(VolumeOp::Down(n)) => Some(Op::Step(Target::Speaker, -percent(n))),
        Request::Volume(VolumeOp::Mute) => Some(Op::ToggleMute(Target::Speaker)),
        Request::Mic(MicOp::Mute) => Some(Op::ToggleMute(Target::Mic)),
        _ => None,
    }
}

pub(crate) fn check(s: &Snapshot, t: Target) -> Result<(), String> {
    if s.status != Status::Ready {
        return Err("audio service unavailable".into());
    }
    if s.default_device(t).is_none() {
        return Err(match t {
            Target::Speaker => "no output device",
            Target::Mic => "no input device",
        }
        .into());
    }
    Ok(())
}

pub(crate) fn handle(req: &Request, cx: &mut App) -> Result<(), String> {
    let op = op_for(req).ok_or("unsupported request")?;
    let store = store(cx);
    let s = store.read(cx);
    let (Op::Step(target, _) | Op::ToggleMute(target)) = op;
    check(&s.snapshot, target)?;
    match op {
        Op::Step(t, delta) => s.audio.step(t, delta, Origin::Command),
        Op::ToggleMute(t) => s.audio.toggle_mute(t, Origin::Command),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use marka_audio::Device;

    use super::*;

    #[test]
    fn maps_requests() {
        let op = |r| op_for(&r);
        assert_eq!(
            op(Request::Volume(VolumeOp::Up(10))),
            Some(Op::Step(Target::Speaker, 0.10))
        );
        assert_eq!(
            op(Request::Volume(VolumeOp::Down(5))),
            Some(Op::Step(Target::Speaker, -0.05))
        );
        assert_eq!(
            op(Request::Volume(VolumeOp::Mute)),
            Some(Op::ToggleMute(Target::Speaker))
        );
        assert_eq!(
            op(Request::Mic(MicOp::Mute)),
            Some(Op::ToggleMute(Target::Mic))
        );
        assert_eq!(op(Request::Quit), None);
    }

    fn device(name: &str) -> Device {
        Device {
            index: 1,
            name: name.into(),
            description: String::new(),
            icon: None,
            volume: 0.5,
            muted: false,
            channels: 2,
        }
    }

    #[test]
    fn check_needs_default() {
        let unavailable = Err("audio service unavailable".to_string());
        for status in [Status::Connecting, Status::Unavailable] {
            let s = Snapshot {
                status,
                ..Snapshot::default()
            };
            assert_eq!(check(&s, Target::Speaker), unavailable);
        }
        let bare = Snapshot {
            status: Status::Ready,
            ..Snapshot::default()
        };
        assert_eq!(
            check(&bare, Target::Speaker),
            Err("no output device".into())
        );
        assert_eq!(check(&bare, Target::Mic), Err("no input device".into()));
        let full = Snapshot {
            status: Status::Ready,
            sinks: vec![device("out")],
            sources: vec![device("in")],
            default_sink: Some("out".into()),
            default_source: Some("in".into()),
            ..Snapshot::default()
        };
        assert_eq!(check(&full, Target::Speaker), Ok(()));
        assert_eq!(check(&full, Target::Mic), Ok(()));
    }
}
