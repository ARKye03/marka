use std::path::PathBuf;
use std::time::Duration;

use notify_debouncer_mini::notify::{self, RecommendedWatcher, RecursiveMode};
use notify_debouncer_mini::{DebounceEventResult, DebouncedEventBatch, Debouncer, new_debouncer};

pub struct AppsWatcher {
    _debouncer: Debouncer<RecommendedWatcher>,
}

pub fn watch(
    dirs: Vec<PathBuf>,
    on_change: impl Fn() + Send + 'static,
) -> notify::Result<AppsWatcher> {
    let mut debouncer = new_debouncer(
        Duration::from_millis(500),
        move |res: DebounceEventResult| match res {
            Ok(DebouncedEventBatch::Events(events)) => {
                if events
                    .iter()
                    .any(|e| e.path.extension().is_some_and(|x| x == "desktop"))
                {
                    on_change();
                }
            }
            Ok(_) => on_change(),
            Err(e) => log::debug!("desktop watcher error: {e}"),
        },
    )?;
    let mut watched = 0;
    let mut last_err = None;
    for dir in &dirs {
        match debouncer.watcher().watch(dir, RecursiveMode::Recursive) {
            Ok(()) => watched += 1,
            Err(e) => {
                log::warn!("cannot watch {}: {e}", dir.display());
                last_err = Some(e);
            }
        }
    }
    if watched == 0
        && let Some(e) = last_err
    {
        return Err(e);
    }
    Ok(AppsWatcher {
        _debouncer: debouncer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::sync::mpsc;

    #[test]
    fn unwatchable_dir_does_not_abort_others() {
        let t = TempDir::new("watch-partial");
        let (tx, rx) = mpsc::channel();
        let dirs = vec![t.path().join("missing"), t.path().to_path_buf()];
        let _w = watch(dirs, move || {
            let _ = tx.send(());
        })
        .unwrap();
        t.write("a.desktop", "[Desktop Entry]\n");
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
    }

    #[test]
    fn errors_when_no_dir_watchable() {
        let t = TempDir::new("watch-none");
        assert!(watch(vec![t.path().join("missing")], || {}).is_err());
    }

    #[test]
    fn fires_only_for_desktop_files() {
        let t = TempDir::new("watch");
        let (tx, rx) = mpsc::channel();
        let _w = watch(vec![t.path().to_path_buf()], move || {
            let _ = tx.send(());
        })
        .unwrap();

        t.write("notes.txt", "x");
        assert!(rx.recv_timeout(Duration::from_millis(1500)).is_err());

        t.write("a.desktop", "[Desktop Entry]\n");
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
    }
}
