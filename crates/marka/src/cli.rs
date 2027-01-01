use clap::error::ErrorKind;
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use marka_ipc::{
    BrightnessOp, CaptureMode, CaptureOp, MicOp, OsdOp, Reply, Request, SendError, VolumeOp,
};

pub const NO_REPLY: &str = "marka did not reply (try `marka restart`)";

#[derive(Parser)]
#[command(
    version,
    about = "Marka desktop shell",
    args_conflicts_with_subcommands = true
)]
pub struct Cli {
    /// Toggle a window (same as `toggle <WINDOW>`)
    #[arg(short = 't', value_name = "WINDOW", value_parser = window_name)]
    toggle: Option<String>,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Toggle a window
    Toggle {
        #[arg(value_parser = window_name)]
        window: String,
    },
    /// Count a key tap; two within 400 ms toggle the window
    Tap {
        #[arg(value_parser = window_name)]
        window: String,
    },
    /// Quit the running shell
    Quit,
    /// Restart the running shell
    Restart,
    /// Reload settings and theme
    Reload,
    /// Change or mute the output volume
    #[command(subcommand)]
    Volume(StepMute),
    /// Mute the microphone
    #[command(subcommand)]
    Mic(MicCmd),
    /// Change the screen brightness
    #[command(subcommand)]
    Brightness(Step),
    /// Take a screenshot or recording
    Capture {
        target: Option<CaptureTarget>,
        /// Record video instead of a screenshot
        #[arg(long)]
        record: bool,
        /// Wait N seconds before capturing
        #[arg(long, value_name = "N")]
        delay: Option<u32>,
    },
    /// Show an on-screen indicator
    #[command(subcommand)]
    Osd(OsdCmd),
}

#[derive(Subcommand)]
enum StepMute {
    /// Raise by N percent
    Up(Amount),
    /// Lower by N percent
    Down(Amount),
    /// Toggle mute
    Mute,
}

#[derive(Subcommand)]
enum Step {
    /// Raise by N percent
    Up(Amount),
    /// Lower by N percent
    Down(Amount),
}

#[derive(clap::Args)]
struct Amount {
    #[arg(value_name = "N", default_value_t = 5, value_parser = clap::value_parser!(u8).range(1..=100))]
    n: u8,
}

#[derive(Subcommand)]
enum MicCmd {
    /// Toggle mute
    Mute,
}

#[derive(Subcommand)]
enum OsdCmd {
    /// Show the caps lock state
    #[command(name = "capslock")]
    CapsLock,
}

#[derive(Clone, Copy, ValueEnum)]
enum CaptureTarget {
    Screen,
    Window,
    Region,
    Stop,
}

fn window_name(s: &str) -> Result<String, String> {
    if s.is_empty() || s.contains(char::is_whitespace) {
        return Err("window name must be non-empty and contain no whitespace".into());
    }
    Ok(s.to_owned())
}

impl Cli {
    pub fn request(self) -> Result<Option<Request>, clap::Error> {
        if let Some(window) = self.toggle {
            return Ok(Some(Request::Toggle(window)));
        }
        let Some(cmd) = self.command else {
            return Ok(None);
        };
        Ok(Some(match cmd {
            Cmd::Toggle { window } => Request::Toggle(window),
            Cmd::Tap { window } => Request::Tap(window),
            Cmd::Quit => Request::Quit,
            Cmd::Restart => Request::Restart,
            Cmd::Reload => Request::Reload,
            Cmd::Volume(StepMute::Up(a)) => Request::Volume(VolumeOp::Up(a.n)),
            Cmd::Volume(StepMute::Down(a)) => Request::Volume(VolumeOp::Down(a.n)),
            Cmd::Volume(StepMute::Mute) => Request::Volume(VolumeOp::Mute),
            Cmd::Mic(MicCmd::Mute) => Request::Mic(MicOp::Mute),
            Cmd::Brightness(Step::Up(a)) => Request::Brightness(BrightnessOp::Up(a.n)),
            Cmd::Brightness(Step::Down(a)) => Request::Brightness(BrightnessOp::Down(a.n)),
            Cmd::Capture {
                target,
                record,
                delay,
            } => Request::Capture(capture_op(target, record, delay)?),
            Cmd::Osd(OsdCmd::CapsLock) => Request::Osd(OsdOp::CapsLock),
        }))
    }
}

fn capture_op(
    target: Option<CaptureTarget>,
    record: bool,
    delay: Option<u32>,
) -> Result<CaptureOp, clap::Error> {
    let mode = match target {
        None if !record && delay.is_none() => return Ok(CaptureOp::Toolbar),
        Some(CaptureTarget::Stop) if record || delay.is_some() => {
            return Err(Cli::command().error(
                ErrorKind::ArgumentConflict,
                "`stop` cannot be combined with --record or --delay",
            ));
        }
        Some(CaptureTarget::Stop) => return Ok(CaptureOp::Stop),
        Some(CaptureTarget::Screen) => CaptureMode::Screen,
        Some(CaptureTarget::Window) => CaptureMode::Window,
        None | Some(CaptureTarget::Region) => CaptureMode::Region,
    };
    Ok(CaptureOp::Shot {
        mode,
        record,
        delay,
    })
}

pub struct Outcome {
    pub code: u8,
    pub stderr: Option<String>,
}

pub fn outcome(req: &Request, sent: Result<Reply, SendError>) -> Outcome {
    let fail = |msg: &str| Outcome {
        code: 1,
        stderr: Some(msg.to_owned()),
    };
    let done = Outcome {
        code: 0,
        stderr: None,
    };
    let quit = matches!(req, Request::Quit);
    let down = matches!(req, Request::Quit | Request::Restart);
    match sent {
        Ok(Reply::Ok) => done,
        Ok(Reply::Err(m)) => fail(&format!("marka: {m}")),
        Err(SendError::Connect(_)) if quit => done,
        Err(SendError::Connect(_)) => fail("marka is not running"),
        Err(SendError::Closed) if down => done,
        Err(SendError::Closed) | Err(SendError::Timeout) => fail(NO_REPLY),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(args: &[&str]) -> Result<Option<Request>, clap::Error> {
        Cli::try_parse_from(std::iter::once("marka").chain(args.iter().copied()))?.request()
    }

    fn code(args: &[&str]) -> i32 {
        req(args).unwrap_err().exit_code()
    }

    fn some(args: &[&str]) -> Request {
        req(args).unwrap().unwrap()
    }

    #[test]
    fn no_args_runs_shell() {
        assert_eq!(req(&[]).unwrap(), None);
    }

    #[test]
    fn t_alias_equals_toggle() {
        let want = Request::Toggle("runner".into());
        assert_eq!(some(&["-t", "runner"]), want);
        assert_eq!(some(&["toggle", "runner"]), want);
        assert_eq!(code(&["-t", "x", "toggle", "y"]), 2);
    }

    #[test]
    fn window_names_reject_whitespace() {
        assert_eq!(code(&["-t", "a b"]), 2);
        assert_eq!(code(&["-t", "a\u{a0}b"]), 2);
        assert_eq!(code(&["toggle", ""]), 2);
        assert_eq!(code(&["toggle", " "]), 2);
    }

    #[test]
    fn tap_takes_a_window_name() {
        assert_eq!(some(&["tap", "emoji"]), Request::Tap("emoji".into()));
        assert_eq!(code(&["tap", "a b"]), 2);
        assert_eq!(code(&["tap"]), 2);
    }

    #[test]
    fn steps_default_and_range() {
        assert_eq!(some(&["volume", "up"]), Request::Volume(VolumeOp::Up(5)));
        assert_eq!(
            some(&["volume", "down", "10"]),
            Request::Volume(VolumeOp::Down(10))
        );
        assert_eq!(
            some(&["brightness", "up", "100"]),
            Request::Brightness(BrightnessOp::Up(100))
        );
        assert_eq!(
            some(&["brightness", "down"]),
            Request::Brightness(BrightnessOp::Down(5))
        );
        assert_eq!(some(&["volume", "mute"]), Request::Volume(VolumeOp::Mute));
        assert_eq!(some(&["mic", "mute"]), Request::Mic(MicOp::Mute));
        let bad: [&[&str]; 3] = [
            &["volume", "up", "0"],
            &["volume", "up", "101"],
            &["brightness", "mute"],
        ];
        for args in bad {
            assert_eq!(code(args), 2, "{args:?}");
        }
    }

    #[test]
    fn capture_forms() {
        let shot = |mode, record, delay| {
            Request::Capture(CaptureOp::Shot {
                mode,
                record,
                delay,
            })
        };
        assert_eq!(some(&["capture"]), Request::Capture(CaptureOp::Toolbar));
        assert_eq!(
            some(&["capture", "region", "--record", "--delay", "3"]),
            shot(CaptureMode::Region, true, Some(3))
        );
        assert_eq!(
            some(&["capture", "screen"]),
            shot(CaptureMode::Screen, false, None)
        );
        assert_eq!(
            some(&["capture", "window"]),
            shot(CaptureMode::Window, false, None)
        );
        assert_eq!(
            some(&["capture", "--record"]),
            shot(CaptureMode::Region, true, None)
        );
        assert_eq!(
            some(&["capture", "--delay", "2"]),
            shot(CaptureMode::Region, false, Some(2))
        );
        assert_eq!(
            some(&["capture", "stop"]),
            Request::Capture(CaptureOp::Stop)
        );
        assert_eq!(code(&["capture", "stop", "--record"]), 2);
        assert_eq!(code(&["capture", "stop", "--delay", "1"]), 2);
        assert_eq!(code(&["capture", "frob"]), 2);
    }

    #[test]
    fn osd_and_core() {
        assert_eq!(some(&["osd", "capslock"]), Request::Osd(OsdOp::CapsLock));
        assert_eq!(some(&["quit"]), Request::Quit);
        assert_eq!(some(&["restart"]), Request::Restart);
        assert_eq!(some(&["reload"]), Request::Reload);
    }

    #[test]
    fn outcome_table() {
        let o = |req: &Request, sent| {
            let out = outcome(req, sent);
            (out.code, out.stderr)
        };
        let connect = || SendError::Connect(std::io::ErrorKind::NotFound.into());
        let msg = |s: &str| Some(s.to_owned());
        type Row = (u8, Option<String>);
        let cases: [(Request, [Row; 5]); 3] = [
            (
                Request::Quit,
                [
                    (0, None),
                    (1, msg("marka: boom")),
                    (0, None),
                    (0, None),
                    (1, msg(NO_REPLY)),
                ],
            ),
            (
                Request::Restart,
                [
                    (0, None),
                    (1, msg("marka: boom")),
                    (1, msg("marka is not running")),
                    (0, None),
                    (1, msg(NO_REPLY)),
                ],
            ),
            (
                Request::Reload,
                [
                    (0, None),
                    (1, msg("marka: boom")),
                    (1, msg("marka is not running")),
                    (1, msg(NO_REPLY)),
                    (1, msg(NO_REPLY)),
                ],
            ),
        ];
        for (request, want) in cases {
            let sent = [
                Ok(Reply::Ok),
                Ok(Reply::Err("boom".into())),
                Err(connect()),
                Err(SendError::Closed),
                Err(SendError::Timeout),
            ];
            for (sent, want) in sent.into_iter().zip(want) {
                let label = format!("{request:?} {sent:?}");
                assert_eq!(o(&request, sent), want, "{label}");
            }
        }
    }
}
