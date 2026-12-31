mod counts;
mod entry;
mod exec;
pub mod icons;
mod index;
mod launch;
mod matcher;
mod rank;
mod watch;

pub use counts::LaunchCounts;
pub use entry::{AppAction, AppEntry, parse_entry};
pub use exec::split_exec;
pub use index::{ScanOptions, app_dirs, scan};
pub use launch::{Launcher, UwsmLaunch, argv, scope_name, unit_app_name, uwsm_scope_name};
pub use matcher::{AppKey, Matcher};
pub use rank::{Ranker, boosted};
pub use watch::{AppsWatcher, watch};

#[cfg(test)]
pub(crate) mod testutil {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    pub struct TempDir(PathBuf);

    impl TempDir {
        pub fn new(tag: &str) -> Self {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("marka-apps-{tag}-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }

        pub fn write(&self, rel: &str, contents: impl AsRef<[u8]>) {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, contents).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
