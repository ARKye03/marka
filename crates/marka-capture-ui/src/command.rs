use marka_capture::options::Mode;
use marka_ipc::{CaptureMode, CaptureOp};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Busy {
    pub recording: bool,
    pub counting: bool,
    pub recorder: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    Toolbar {
        mode: Option<Mode>,
        delay: Option<u32>,
    },
    Now {
        mode: Mode,
        delay: Option<u32>,
    },
    Stop,
}

pub fn plan(op: &CaptureOp, busy: Busy) -> Result<Plan, String> {
    let (mode, record, delay) = match op {
        CaptureOp::Stop => {
            return if busy.recording || busy.counting {
                Ok(Plan::Stop)
            } else {
                Err("nothing to stop".into())
            };
        }
        CaptureOp::Toolbar => (None, false, None),
        CaptureOp::Shot {
            mode,
            record,
            delay,
        } => (Some(mode), *record, *delay),
    };
    if record && mode == Some(&CaptureMode::Window) {
        return Err("window recording is not supported".into());
    }
    if busy.counting {
        return Err("countdown running".into());
    }
    if record && busy.recording {
        return Err("already recording".into());
    }
    if record && !busy.recorder {
        return Err("wl-screenrec not installed".into());
    }
    let pick = |shot, rec| if record { rec } else { shot };
    Ok(match mode {
        None => Plan::Toolbar {
            mode: None,
            delay: None,
        },
        Some(CaptureMode::Screen) => Plan::Now {
            mode: pick(Mode::ShotScreen, Mode::RecordScreen),
            delay,
        },
        Some(CaptureMode::Region) => Plan::Toolbar {
            mode: Some(pick(Mode::ShotRegion, Mode::RecordRegion)),
            delay,
        },
        Some(CaptureMode::Window) => Plan::Toolbar {
            mode: Some(Mode::ShotWindow),
            delay,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDLE: Busy = Busy {
        recording: false,
        counting: false,
        recorder: true,
    };
    const RECORDING: Busy = Busy {
        recording: true,
        ..IDLE
    };
    const COUNTING: Busy = Busy {
        counting: true,
        ..IDLE
    };
    const NO_RECORDER: Busy = Busy {
        recorder: false,
        ..IDLE
    };

    fn shot(mode: CaptureMode, record: bool, delay: Option<u32>) -> CaptureOp {
        CaptureOp::Shot {
            mode,
            record,
            delay,
        }
    }

    fn toolbar(mode: Mode, delay: Option<u32>) -> Result<Plan, String> {
        Ok(Plan::Toolbar {
            mode: Some(mode),
            delay,
        })
    }

    fn now(mode: Mode, delay: Option<u32>) -> Result<Plan, String> {
        Ok(Plan::Now { mode, delay })
    }

    fn err(msg: &str) -> Result<Plan, String> {
        Err(msg.into())
    }

    #[test]
    fn mappings() {
        use CaptureMode::{Region, Screen, Window};
        let table = [
            (
                CaptureOp::Toolbar,
                IDLE,
                Ok(Plan::Toolbar {
                    mode: None,
                    delay: None,
                }),
            ),
            (
                CaptureOp::Toolbar,
                RECORDING,
                Ok(Plan::Toolbar {
                    mode: None,
                    delay: None,
                }),
            ),
            (shot(Screen, false, None), IDLE, now(Mode::ShotScreen, None)),
            (
                shot(Screen, false, Some(3)),
                IDLE,
                now(Mode::ShotScreen, Some(3)),
            ),
            (
                shot(Screen, true, Some(3)),
                IDLE,
                now(Mode::RecordScreen, Some(3)),
            ),
            (
                shot(Screen, true, None),
                NO_RECORDER,
                err("wl-screenrec not installed"),
            ),
            (
                shot(Screen, false, None),
                NO_RECORDER,
                now(Mode::ShotScreen, None),
            ),
            (
                shot(Region, false, None),
                IDLE,
                toolbar(Mode::ShotRegion, None),
            ),
            (
                shot(Region, false, Some(5)),
                IDLE,
                toolbar(Mode::ShotRegion, Some(5)),
            ),
            (
                shot(Region, true, Some(2)),
                IDLE,
                toolbar(Mode::RecordRegion, Some(2)),
            ),
            (
                shot(Window, false, None),
                IDLE,
                toolbar(Mode::ShotWindow, None),
            ),
            (
                shot(Window, false, Some(4)),
                IDLE,
                toolbar(Mode::ShotWindow, Some(4)),
            ),
            (
                shot(Window, true, None),
                IDLE,
                err("window recording is not supported"),
            ),
            (
                shot(Window, true, None),
                RECORDING,
                err("window recording is not supported"),
            ),
            (
                shot(Screen, true, None),
                RECORDING,
                err("already recording"),
            ),
            (
                shot(Region, true, None),
                RECORDING,
                err("already recording"),
            ),
            (
                shot(Screen, false, None),
                RECORDING,
                now(Mode::ShotScreen, None),
            ),
            (CaptureOp::Stop, IDLE, err("nothing to stop")),
            (CaptureOp::Stop, NO_RECORDER, err("nothing to stop")),
            (CaptureOp::Stop, RECORDING, Ok(Plan::Stop)),
            (CaptureOp::Stop, COUNTING, Ok(Plan::Stop)),
            (CaptureOp::Toolbar, COUNTING, err("countdown running")),
            (
                shot(Screen, false, None),
                COUNTING,
                err("countdown running"),
            ),
            (shot(Region, true, None), COUNTING, err("countdown running")),
            (
                shot(Window, false, None),
                COUNTING,
                err("countdown running"),
            ),
        ];
        for (op, busy, want) in table {
            assert_eq!(plan(&op, busy), want, "{op:?} while {busy:?}");
        }
    }
}
