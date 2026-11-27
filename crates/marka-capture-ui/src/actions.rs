use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::App;
use marka_capture::desktop::Note;
use marka_capture::desktop::{Act, Desktop, act_for, xdg_open};
use marka_system::bounded;
use smol::stream::StreamExt;

use crate::services::state;

const CAP: usize = 16;
const FOLDER_LIMIT: Duration = Duration::from_secs(5);
const NOTIFY_LIMIT: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Pending(VecDeque<(u32, PathBuf)>);

impl Pending {
    pub fn remember(&mut self, id: u32, path: PathBuf) {
        if self.0.len() == CAP {
            self.0.pop_front();
        }
        self.0.push_back((id, path));
    }

    pub fn take(&mut self, id: u32) -> Option<PathBuf> {
        let at = self.0.iter().position(|(i, _)| *i == id)?;
        self.0.remove(at).map(|(_, p)| p)
    }
}

pub(crate) fn notify(cx: &mut App, note: Note, path: Option<PathBuf>) {
    let capture = state(cx);
    let Some(desktop) = capture.read(cx).desktop.clone() else {
        return log::warn!("capture: no notification service: {}", note.summary);
    };
    cx.spawn(
        async move |cx| match bounded(NOTIFY_LIMIT, desktop.notify(&note)).await {
            Ok(id) => {
                if let Some(path) = path.filter(|_| note.file_actions) {
                    cx.update(|cx| capture.update(cx, |c, _| c.pending.remember(id, path)));
                }
            }
            Err(e) => log::warn!("capture: notify: {e}"),
        },
    )
    .detach();
}

pub(crate) fn listen(cx: &mut App, desktop: Arc<Desktop>) {
    cx.spawn(async move |cx| {
        let mut actions = match desktop.actions().await {
            Ok(a) => a,
            Err(e) => return log::warn!("capture: notification actions unavailable: {e}"),
        };
        while let Some((id, key)) = actions.next().await {
            let Some(act) = act_for(&key) else { continue };
            let path = cx.update(|cx| state(cx).update(cx, |c, _| c.pending.take(id)));
            let Some(path) = path else { continue };
            match act {
                Act::Open => open(&path),
                Act::Folder => {
                    if let Err(e) = bounded(FOLDER_LIMIT, desktop.show_in_folder(&path)).await {
                        log::warn!("capture: show in folder: {e}");
                        open(path.parent().unwrap_or(&path));
                    }
                }
            }
        }
    })
    .detach();
}

fn open(path: &std::path::Path) {
    if let Err(e) = xdg_open(path) {
        log::warn!("capture: xdg-open: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_caps_at_16() {
        let mut p = Pending::default();
        for id in 0..20 {
            p.remember(id, PathBuf::from(format!("/s/{id}.png")));
        }
        assert_eq!(p.0.len(), 16);
        assert_eq!(p.take(3), None);
        assert_eq!(p.take(4), Some(PathBuf::from("/s/4.png")));
        assert_eq!(p.take(19), Some(PathBuf::from("/s/19.png")));
    }

    #[test]
    fn pending_take_once() {
        let mut p = Pending::default();
        p.remember(7, PathBuf::from("/s/a.png"));
        assert_eq!(p.take(7), Some(PathBuf::from("/s/a.png")));
        assert_eq!(p.take(7), None);
    }
}
