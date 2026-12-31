//! The caffeine state: a held lock, its end time, and the file that outlives the process.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use smol::future::Boxed;

/// Dropping it releases the lock.
pub(crate) type Lock = Box<dyn Send>;
pub(crate) type Acquire = Box<dyn Fn() -> Boxed<Result<Lock, String>> + Send + Sync>;
/// Unix milliseconds.
pub(crate) type Clock = Box<dyn Fn() -> u64 + Send + Sync>;

/// Timers don't run while the computer sleeps, so the end time is compared to the clock this often.
const RECHECK: Duration = Duration::from_secs(30);
const INDEFINITE: &str = "indefinite";

/// End time in Unix milliseconds, `0` when off or indefinite.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Status {
    pub active: bool,
    pub until_ms: u64,
}

struct Active {
    _lock: Lock,
    until: Option<u64>,
}

pub(crate) struct Caffeine {
    clock: Clock,
    acquire: Acquire,
    file: Option<PathBuf>,
    active: Option<Active>,
}

impl Caffeine {
    /// `file` keeps the state across restarts; `None` works without saving.
    pub fn new(clock: Clock, acquire: Acquire, file: Option<PathBuf>) -> Caffeine {
        Caffeine {
            clock,
            acquire,
            file,
            active: None,
        }
    }

    /// Picks up the saved state. Fails, keeping the file, when the lock is refused.
    pub async fn resume(&mut self) -> Result<(), String> {
        let Some(until) = self.file.as_deref().and_then(load) else {
            return Ok(());
        };
        if until.is_some_and(|u| u <= (self.clock)()) {
            log::info!("caffeine ended while the daemon was down");
            self.forget();
            return Ok(());
        }
        let lock = (self.acquire)().await?;
        log::info!("caffeine resumed");
        self.active = Some(Active { _lock: lock, until });
        Ok(())
    }

    /// `secs` 0 means indefinitely. A refused lock leaves everything as it was.
    pub async fn start(&mut self, secs: u64) -> Result<(), String> {
        let lock = (self.acquire)().await?;
        let until = (secs > 0).then(|| (self.clock)().saturating_add(secs.saturating_mul(1000)));
        self.active = Some(Active { _lock: lock, until });
        self.save(until);
        Ok(())
    }

    pub fn stop(&mut self) {
        if self.active.is_some() {
            self.forget();
            self.active = None;
        }
    }

    /// Turns off when the end time has passed.
    pub fn expire(&mut self) {
        let now = (self.clock)();
        if self.until().is_some_and(|u| u <= now) {
            log::info!("caffeine ended");
            self.stop();
        }
    }

    pub fn status(&self) -> Status {
        Status {
            active: self.active.is_some(),
            until_ms: self.until().unwrap_or(0),
        }
    }

    /// How long until `expire` is due again; `None` when nothing can expire.
    pub fn next_check(&self) -> Option<Duration> {
        let left = self.until()?.saturating_sub((self.clock)());
        Some(Duration::from_millis(left).min(RECHECK))
    }

    fn until(&self) -> Option<u64> {
        self.active.as_ref()?.until
    }

    fn save(&self, until: Option<u64>) {
        let Some(file) = &self.file else { return };
        if let Err(e) = write(file, until) {
            log::warn!("cannot save {}: {e}", file.display());
            // An older state must not come back after a restart.
            self.forget();
        }
    }

    fn forget(&self) {
        let Some(file) = &self.file else { return };
        match std::fs::remove_file(file) {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                log::warn!("cannot remove {}: {e}", file.display())
            }
            _ => {}
        }
    }
}

fn write(file: &Path, until: Option<u64>) -> std::io::Result<()> {
    let text = until.map_or(INDEFINITE.to_owned(), |ms| ms.to_string());
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, text + "\n")?;
    std::fs::rename(&tmp, file)
}

/// The saved end time (`Some(None)` when indefinite), or `None` when nothing usable is saved.
fn load(file: &Path) -> Option<Option<u64>> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return None,
        Err(e) => {
            log::warn!("cannot read {}: {e}", file.display());
            return None;
        }
    };
    let saved = parse(&text);
    if saved.is_none() {
        log::warn!("ignoring damaged {}", file.display());
    }
    saved
}

/// The final newline proves that the value is whole.
fn parse(text: &str) -> Option<Option<u64>> {
    match text.strip_suffix('\n')? {
        INDEFINITE => Some(None),
        ms => ms.parse().ok().map(Some),
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
    use std::sync::{Arc, Mutex};

    use super::*;

    /// A clock and lock source the test controls; `log` records locks taken and released.
    #[derive(Clone, Default)]
    pub(crate) struct Fake {
        pub now: Arc<AtomicU64>,
        pub refuse: Arc<AtomicBool>,
        pub log: Arc<Mutex<Vec<&'static str>>>,
    }

    struct Held(Arc<Mutex<Vec<&'static str>>>);

    impl Drop for Held {
        fn drop(&mut self) {
            self.0.lock().unwrap().push("release");
        }
    }

    impl Fake {
        pub fn at(now: u64) -> Fake {
            let fake = Fake::default();
            fake.now.store(now, SeqCst);
            fake
        }

        pub fn caffeine(&self, file: Option<PathBuf>) -> Caffeine {
            let now = self.now.clone();
            let (refuse, log) = (self.refuse.clone(), self.log.clone());
            let acquire = move || {
                let result = if refuse.load(SeqCst) {
                    Err("refused".to_owned())
                } else {
                    log.lock().unwrap().push("take");
                    Ok(Box::new(Held(log.clone())) as Lock)
                };
                Box::pin(async move { result }) as Boxed<_>
            };
            Caffeine::new(Box::new(move || now.load(SeqCst)), Box::new(acquire), file)
        }

        pub fn set(&self, now: u64) {
            self.now.store(now, SeqCst);
        }

        pub fn refuse(&self, on: bool) {
            self.refuse.store(on, SeqCst);
        }

        pub fn log(&self) -> Vec<&'static str> {
            self.log.lock().unwrap().clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use smol::block_on;
    use tempfile::tempdir;

    use super::fake::Fake;
    use super::*;

    const T: u64 = 1_800_000_000_000;
    const OFF: Status = Status {
        active: false,
        until_ms: 0,
    };

    fn on(until_ms: u64) -> Status {
        Status {
            active: true,
            until_ms,
        }
    }

    #[test]
    fn start_sets_the_end_time() {
        let fake = Fake::at(T);
        let mut c = fake.caffeine(None);
        assert_eq!(c.status(), OFF);
        block_on(c.start(900)).unwrap();
        assert_eq!(c.status(), on(T + 900_000));
        block_on(c.start(0)).unwrap();
        assert_eq!(c.status(), on(0));
    }

    #[test]
    fn restart_takes_the_new_lock_before_releasing_the_old() {
        let fake = Fake::at(T);
        let mut c = fake.caffeine(None);
        block_on(c.start(900)).unwrap();
        block_on(c.start(3600)).unwrap();
        assert_eq!(c.status(), on(T + 3_600_000));
        assert_eq!(fake.log(), ["take", "take", "release"]);
    }

    #[test]
    fn refused_lock_changes_nothing() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("state");
        let fake = Fake::at(T);
        let mut c = fake.caffeine(Some(file.clone()));

        fake.refuse(true);
        assert!(block_on(c.start(900)).is_err());
        assert_eq!(c.status(), OFF);
        assert!(!file.exists());

        fake.refuse(false);
        block_on(c.start(900)).unwrap();
        let saved = std::fs::read(&file).unwrap();
        fake.refuse(true);
        assert!(block_on(c.start(3600)).is_err());
        assert_eq!(c.status(), on(T + 900_000));
        assert_eq!(std::fs::read(&file).unwrap(), saved);
        assert_eq!(fake.log(), ["take"]);
    }

    #[test]
    fn expires_at_the_end_time() {
        let fake = Fake::at(T);
        let mut c = fake.caffeine(None);
        block_on(c.start(900)).unwrap();
        fake.set(T + 899_999);
        c.expire();
        assert_eq!(c.status(), on(T + 900_000));
        fake.set(T + 900_000);
        c.expire();
        assert_eq!(c.status(), OFF);
        assert_eq!(fake.log(), ["take", "release"]);
    }

    #[test]
    fn expires_after_a_clock_jump_unless_indefinite() {
        let fake = Fake::at(T);
        let mut c = fake.caffeine(None);
        block_on(c.start(900)).unwrap();
        fake.set(T + 86_400_000);
        c.expire();
        assert_eq!(c.status(), OFF);

        block_on(c.start(0)).unwrap();
        fake.set(T + 860_400_000);
        c.expire();
        assert_eq!(c.status(), on(0));
    }

    #[test]
    fn stop_releases_the_lock_once() {
        let fake = Fake::at(T);
        let mut c = fake.caffeine(None);
        block_on(c.start(0)).unwrap();
        c.stop();
        assert_eq!(c.status(), OFF);
        c.stop();
        assert_eq!(c.status(), OFF);
        assert_eq!(fake.log(), ["take", "release"]);
    }

    #[test]
    fn huge_duration_saturates() {
        let fake = Fake::at(T);
        let mut c = fake.caffeine(None);
        block_on(c.start(u64::MAX)).unwrap();
        c.expire();
        assert_eq!(c.status(), on(u64::MAX));
        assert_eq!(c.next_check(), Some(Duration::from_secs(30)));
    }

    #[test]
    fn checks_at_least_every_thirty_seconds_while_timed() {
        let fake = Fake::at(T);
        let mut c = fake.caffeine(None);
        assert_eq!(c.next_check(), None);
        block_on(c.start(900)).unwrap();
        assert_eq!(c.next_check(), Some(Duration::from_secs(30)));
        fake.set(T + 890_000);
        assert_eq!(c.next_check(), Some(Duration::from_secs(10)));
        fake.set(T + 990_000);
        assert_eq!(c.next_check(), Some(Duration::ZERO));
        block_on(c.start(0)).unwrap();
        assert_eq!(c.next_check(), None);
    }

    #[test]
    fn resumes_with_the_original_end_time() {
        let dir = tempdir().unwrap();
        let file = Some(dir.path().join("state"));
        block_on(Fake::at(T).caffeine(file.clone()).start(7200)).unwrap();

        let fake = Fake::at(T + 60_000);
        let mut c = fake.caffeine(file);
        block_on(c.resume()).unwrap();
        assert_eq!(c.status(), on(T + 7_200_000));
        assert_eq!(fake.log(), ["take"]);
    }

    #[test]
    fn resumes_indefinite() {
        let dir = tempdir().unwrap();
        let file = Some(dir.path().join("state"));
        block_on(Fake::at(T).caffeine(file.clone()).start(0)).unwrap();

        let mut c = Fake::at(T + 86_400_000).caffeine(file);
        block_on(c.resume()).unwrap();
        assert_eq!(c.status(), on(0));
    }

    #[test]
    fn resume_after_the_end_stays_off() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("state");
        block_on(Fake::at(T).caffeine(Some(file.clone())).start(900)).unwrap();

        let fake = Fake::at(T + 900_000);
        let mut c = fake.caffeine(Some(file.clone()));
        block_on(c.resume()).unwrap();
        assert_eq!(c.status(), OFF);
        assert!(fake.log().is_empty());
        assert!(!file.exists());
    }

    #[test]
    fn refused_resume_fails_and_keeps_the_file() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("state");
        block_on(Fake::at(T).caffeine(Some(file.clone())).start(900)).unwrap();

        let fake = Fake::at(T);
        fake.refuse(true);
        let mut c = fake.caffeine(Some(file.clone()));
        assert!(block_on(c.resume()).is_err());
        assert_eq!(c.status(), OFF);
        fake.refuse(false);
        block_on(c.resume()).unwrap();
        assert_eq!(c.status(), on(T + 900_000));
    }

    #[test]
    fn damaged_file_means_off() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("state");
        let resume = || {
            let mut c = Fake::at(T).caffeine(Some(file.clone()));
            block_on(c.resume()).unwrap();
            c.status()
        };
        assert_eq!(resume(), OFF, "missing");
        for secs in [0, 900] {
            block_on(Fake::at(T).caffeine(Some(file.clone())).start(secs)).unwrap();
            let whole = std::fs::read(&file).unwrap();
            for len in 0..whole.len() {
                std::fs::write(&file, &whole[..len]).unwrap();
                assert_eq!(resume(), OFF, "{secs} s cut to {len} bytes");
            }
        }
        for garbage in [&b"\xff\xfe\0"[..], b"garbage\n", b"-5\n", b"\n"] {
            std::fs::write(&file, garbage).unwrap();
            assert_eq!(resume(), OFF, "{garbage:?}");
        }
    }

    #[test]
    fn stop_and_expiry_remove_the_file() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("state");
        let fake = Fake::at(T);
        let mut c = fake.caffeine(Some(file.clone()));
        block_on(c.start(900)).unwrap();
        assert!(file.exists());
        c.stop();
        assert!(!file.exists());

        block_on(c.start(900)).unwrap();
        fake.set(T + 900_000);
        c.expire();
        assert!(!file.exists());
    }

    #[test]
    fn unwritable_directory_still_turns_on() {
        let dir = tempdir().unwrap();
        let mut c = Fake::at(T).caffeine(Some(dir.path().join("missing/state")));
        block_on(c.start(900)).unwrap();
        assert_eq!(c.status(), on(T + 900_000));
    }
}
