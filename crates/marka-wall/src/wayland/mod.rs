use std::sync::Arc;

use crate::render::{Frame, Scale};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    NoDisplay,
    NoProtocol,
    Lost,
}

/// The thread starts as `Starting`; only changes are reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Starting,
    Ready,
    Unavailable(Unavailable),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputInfo {
    pub name: String,
    pub description: String,
    pub logical: (u32, u32),
    pub scale: Scale,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Status(Status),
    /// Sent when an output appears and whenever its size or scale changes.
    Output(OutputInfo),
    OutputGone(String),
}

#[derive(Clone, Debug)]
pub enum Command {
    Paint { output: String, frame: Arc<Frame> },
    Clear { output: String },
}
