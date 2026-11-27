use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::{Logind, Origin};

pub const SYS_ROOT: &str = "/sys/class/backlight";

#[derive(Clone, Debug, PartialEq)]
pub struct Backlight {
    pub name: String,
    pub max: u32,
}

pub const MATCH_WINDOW: Duration = Duration::from_millis(500);
const LOG_CAP: usize = 64;

/// Recent brightness writes, so a sysfs change can be traced back to who caused it.
pub struct WriteLog(VecDeque<(u32, Origin, Instant)>);

impl WriteLog {
    pub const fn new() -> Self {
        Self(VecDeque::new())
    }

    pub fn record(&mut self, raw: u32, origin: Origin, now: Instant) {
        if self.0.len() == LOG_CAP {
            self.0.pop_front();
        }
        self.0.push_back((raw, origin, now));
    }

    /// Other values stay: a coalesced slider may land on any of them.
    pub fn take(&mut self, raw: u32, now: Instant) -> Origin {
        self.0
            .retain(|&(_, _, t)| now.saturating_duration_since(t) <= MATCH_WINDOW);
        match self.0.iter().rposition(|&(r, _, _)| r == raw) {
            Some(i) => self.0.remove(i).map_or(Origin::External, |(_, o, _)| o),
            None => Origin::External,
        }
    }
}

impl Default for WriteLog {
    fn default() -> Self {
        Self::new()
    }
}

static WRITES: Mutex<WriteLog> = Mutex::new(WriteLog::new());

pub fn take_origin(raw: u32) -> Origin {
    WRITES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take(raw, Instant::now())
}

pub struct BacklightWatch(#[allow(dead_code)] RecommendedWatcher);

fn read_u32(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

impl Backlight {
    pub fn find(root: &Path) -> Option<Backlight> {
        let mut names: Vec<String> = std::fs::read_dir(root)
            .ok()?
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect();
        names.sort();
        names.into_iter().find_map(|name| {
            let max = read_u32(&root.join(&name).join("max_brightness"))?;
            (max > 0).then_some(Backlight { name, max })
        })
    }

    pub fn read(&self, root: &Path) -> io::Result<u32> {
        read_u32(&root.join(&self.name).join("brightness"))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid brightness"))
    }

    /// Fires on writes to the sysfs file (brightnessctl, logind). Dropping the watch stops it.
    pub fn watch(
        &self,
        root: &Path,
        on_change: impl Fn() + Send + 'static,
    ) -> notify::Result<BacklightWatch> {
        let mut w =
            notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
                Ok(e) if matches!(e.kind, EventKind::Modify(_)) => on_change(),
                Ok(_) => {}
                Err(e) => log::debug!("backlight watcher error: {e}"),
            })?;
        w.watch(
            &root.join(&self.name).join("brightness"),
            RecursiveMode::NonRecursive,
        )?;
        Ok(BacklightWatch(w))
    }

    /// Records the write before sending it so the watcher can attribute the sysfs change.
    pub async fn set(&self, logind: &Logind, raw: u32, origin: Origin) -> zbus::Result<()> {
        WRITES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record(raw, origin, Instant::now());
        logind.set_brightness("backlight", &self.name, raw).await
    }

    pub fn to_fraction(&self, raw: u32) -> f32 {
        raw as f32 / self.max as f32
    }

    fn min_raw(&self) -> u32 {
        (self.max / 100).max(1)
    }

    pub fn min_fraction(&self) -> f32 {
        self.to_fraction(self.min_raw())
    }

    /// Never returns below 1% of max: raw 0 turns the panel fully off.
    pub fn to_raw(&self, f: f32) -> u32 {
        let f = if f.is_nan() { 0.0 } else { f.clamp(0.0, 1.0) };
        ((f * self.max as f32).round() as u32).max(self.min_raw())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_reads() {
        let d = tempfile::tempdir().unwrap();
        let b = d.path().join("intel_backlight");
        std::fs::create_dir(&b).unwrap();
        std::fs::write(b.join("max_brightness"), "19393\n").unwrap();
        std::fs::write(b.join("brightness"), "9696\n").unwrap();
        let bl = Backlight::find(d.path()).unwrap();
        assert_eq!(
            bl,
            Backlight {
                name: "intel_backlight".into(),
                max: 19393
            }
        );
        assert_eq!(bl.read(d.path()).unwrap(), 9696);
    }

    #[test]
    fn watch_fires_on_write() {
        let d = tempfile::tempdir().unwrap();
        let b = d.path().join("bl");
        std::fs::create_dir(&b).unwrap();
        std::fs::write(b.join("max_brightness"), "100\n").unwrap();
        std::fs::write(b.join("brightness"), "10\n").unwrap();
        let bl = Backlight::find(d.path()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let _w = bl
            .watch(d.path(), move || {
                let _ = tx.send(());
            })
            .unwrap();
        std::fs::write(b.join("brightness"), "50\n").unwrap();
        rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn none_without_devices() {
        assert!(Backlight::find(tempfile::tempdir().unwrap().path()).is_none());
    }

    #[test]
    fn fraction_math() {
        let bl = Backlight {
            name: "x".into(),
            max: 200,
        };
        assert_eq!(bl.to_raw(0.5), 100);
        assert_eq!(bl.to_raw(1.7), 200);
        assert_eq!(bl.to_raw(0.001), 2);
        assert_eq!(bl.to_raw(0.0), 2);
        assert_eq!(bl.to_raw(-3.0), 2);
        assert!((bl.to_fraction(50) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn floors_at_one_percent() {
        let bl = Backlight {
            name: "x".into(),
            max: 96000,
        };
        assert_eq!(bl.to_raw(0.0), 960);
        assert_eq!(bl.to_raw(f32::NAN), 960);
        assert_eq!(bl.to_raw(f32::NEG_INFINITY), 960);
        assert_eq!(bl.to_raw(0.005), 960);
        assert_eq!(bl.to_raw(1.0), 96000);
        assert!((bl.min_fraction() - 0.01).abs() < 1e-6);
    }

    fn at(t: Instant, ms: u64) -> Instant {
        t + Duration::from_millis(ms)
    }

    #[test]
    fn match_takes_origin() {
        let (mut log, t0) = (WriteLog::new(), Instant::now());
        log.record(50, Origin::Command, t0);
        assert_eq!(log.take(50, at(t0, 100)), Origin::Command);
    }

    #[test]
    fn mismatch_is_external() {
        let (mut log, t0) = (WriteLog::new(), Instant::now());
        log.record(50, Origin::Ui, t0);
        assert_eq!(log.take(51, t0), Origin::External);
    }

    #[test]
    fn expired_is_external() {
        let (mut log, t0) = (WriteLog::new(), Instant::now());
        log.record(50, Origin::Ui, t0);
        assert_eq!(log.take(50, at(t0, 501)), Origin::External);
    }

    #[test]
    fn entry_used_once() {
        let (mut log, t0) = (WriteLog::new(), Instant::now());
        log.record(50, Origin::Command, t0);
        assert_eq!(log.take(50, t0), Origin::Command);
        assert_eq!(log.take(50, t0), Origin::External);
    }

    #[test]
    fn newest_wins() {
        let (mut log, t0) = (WriteLog::new(), Instant::now());
        log.record(50, Origin::Ui, t0);
        log.record(50, Origin::Command, at(t0, 10));
        assert_eq!(log.take(50, at(t0, 20)), Origin::Command);
    }

    #[test]
    fn coalesced_writes_all_match() {
        let (mut log, t0) = (WriteLog::new(), Instant::now());
        for raw in [10, 20, 30] {
            log.record(raw, Origin::Ui, t0);
        }
        assert_eq!(log.take(30, t0), Origin::Ui);
        assert_eq!(log.take(20, t0), Origin::Ui);
    }

    #[test]
    fn log_is_capped() {
        let (mut log, t0) = (WriteLog::new(), Instant::now());
        for raw in 0..100 {
            log.record(raw, Origin::Ui, t0);
        }
        assert_eq!(log.take(0, t0), Origin::External);
        assert_eq!(log.take(99, t0), Origin::Ui);
    }

    #[test]
    fn floor_is_at_least_one_raw() {
        let bl = Backlight {
            name: "x".into(),
            max: 50,
        };
        assert_eq!(bl.to_raw(0.0), 1);
        assert_eq!(bl.to_raw(f32::NAN), 1);
        assert!((bl.min_fraction() - 0.02).abs() < 1e-6);
    }
}
