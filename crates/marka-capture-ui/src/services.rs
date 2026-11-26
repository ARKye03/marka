use std::path::PathBuf;
use std::sync::Arc;

use gpui::{AnyWindowHandle, App, Entity, Global, Task};
use marka_capture::desktop::Desktop;
use marka_capture::options::Options;
use marka_capture::record::Recording;
use marka_system::Clipboard;

use crate::actions::Pending;
use crate::phase::Phase;

pub struct Capture {
    pub phase: Phase,
    pub recording: Option<Recording>,
    pub countdown: Option<Task<()>>,
    pub overlay: Option<AnyWindowHandle>,
    pub thumbnail: Option<AnyWindowHandle>,
    pub options: Options,
    pub recorder_bin: Option<PathBuf>,
    pub desktop: Option<Arc<Desktop>>,
    pub clipboard: Option<Arc<Clipboard>>,
    pub pending: Pending,
    pub stopping: bool,
    pub kill_timer: Option<Task<()>>,
}

impl Capture {
    pub fn new(options: Options, recorder_bin: Option<PathBuf>) -> Capture {
        Capture {
            phase: Phase::Idle,
            recording: None,
            countdown: None,
            overlay: None,
            thumbnail: None,
            options,
            recorder_bin,
            desktop: None,
            clipboard: None,
            pending: Pending::default(),
            stopping: false,
            kill_timer: None,
        }
    }
}

pub(crate) struct State(pub Entity<Capture>);

impl Global for State {}

pub fn state(cx: &App) -> Entity<Capture> {
    cx.global::<State>().0.clone()
}
