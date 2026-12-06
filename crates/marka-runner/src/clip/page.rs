use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::Task;
use marka_i18n::Msg;
use marka_system::{
    ClipState, Clipboard, bounded,
    clipboard::{EntryKind, best_mime},
};

use super::mode::ClipOrigin;
use super::model::{CLIP_WIDTH, ClipModel, FILTER_H, LIST_W};
use super::preview::{Body, PreviewCache, body};
use crate::model::ENTRY_H;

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
    pub preview: Option<(i64, Body)>,
    pub preview_task: Option<Task<()>>,
    pub cache: PreviewCache,
    #[cfg(test)]
    pub fake: Option<Fake>,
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
            preview: None,
            preview_task: None,
            cache: PreviewCache::default(),
            #[cfg(test)]
            fake: None,
        }
    }

    pub(crate) fn needs_start(&self) -> bool {
        matches!(
            self.state,
            PageState::Daemon(ClipState::NotRunning) | PageState::StartFailed
        )
    }
}

pub(crate) const FOOTER_H: f32 = 28.;
pub(crate) const PANE_W: f32 = CLIP_WIDTH - LIST_W;

pub(crate) fn pane_height() -> f32 {
    super::model::clip_height() - ENTRY_H - FILTER_H - FOOTER_H
}

#[derive(Clone)]
pub(crate) enum Source {
    Bus(Arc<Clipboard>),
    #[cfg(test)]
    Fake(Fake),
}

#[cfg(test)]
pub(crate) type Fake = Arc<dyn Fn(i64) -> (Vec<String>, Vec<u8>) + Send + Sync>;

async fn fetch_raw(source: &Source, id: i64, kind: EntryKind) -> Option<(String, Vec<u8>)> {
    match source {
        Source::Bus(clip) => {
            let warn = |e: String| log::warn!("clipboard: preview {id}: {e}");
            let mimes = bounded(BUS_TIMEOUT, clip.mimes(id))
                .await
                .map_err(warn)
                .ok()?;
            let mime = best_mime(kind, &mimes)?.to_owned();
            let data = bounded(BUS_TIMEOUT, clip.data(id, &mime))
                .await
                .map_err(warn)
                .ok()?;
            Some((mime, data))
        }
        #[cfg(test)]
        Source::Fake(fake) => {
            let (mimes, data) = fake(id);
            Some((best_mime(kind, &mimes)?.to_owned(), data))
        }
    }
}

/// The flag says whether the body is worth caching (failures to fetch are not).
pub(crate) async fn fetch(
    source: Source,
    id: i64,
    kind: EntryKind,
    max_w: u32,
    max_h: u32,
) -> (Body, bool) {
    match fetch_raw(&source, id, kind).await {
        Some((mime, data)) => (body(kind, &mime, &data, max_w, max_h), true),
        None => (Body::Message(Msg::RunnerPreviewUnavailable), false),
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
