use std::time::{Duration, Instant};

use gpui::Task;
use marka_system::{ClipState, Clipboard, bounded};

use super::mode::ClipOrigin;
use super::model::ClipModel;

pub(crate) const BUS_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const START_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const START_POLL: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PageState {
    Loading,
    Daemon(ClipState),
    Starting,
    StartFailed,
    Unavailable,
}

pub(crate) struct ClipPage {
    pub origin: ClipOrigin,
    pub model: ClipModel,
    pub state: PageState,
    pub list: Option<Task<()>>,
    pub changes: Option<Task<()>>,
    pub start: Option<Task<()>>,
}

impl ClipPage {
    pub(crate) fn new(origin: ClipOrigin) -> Self {
        Self {
            origin,
            model: ClipModel::default(),
            state: PageState::Loading,
            list: None,
            changes: None,
            start: None,
        }
    }

    pub(crate) fn needs_start(&self) -> bool {
        matches!(
            self.state,
            PageState::Daemon(ClipState::NotRunning) | PageState::StartFailed
        )
    }
}

pub(crate) async fn start_and_wait(clip: &Clipboard) -> Result<(), String> {
    bounded(BUS_TIMEOUT, clip.start_daemon()).await?;
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if bounded(BUS_TIMEOUT, clip.state()).await? != ClipState::NotRunning {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("not running after {}s", START_TIMEOUT.as_secs()));
        }
        smol::Timer::after(START_POLL).await;
    }
}
