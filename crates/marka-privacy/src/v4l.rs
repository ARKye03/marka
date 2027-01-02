//! Apps that open a camera themselves instead of asking PipeWire for it.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::fs::{AtFlags, CWD, FileType, Statx, StatxFlags, statx};
use rustix::io::Errno;
use smol::channel::Sender;

use crate::{Device, Update, User};

/// Many apps open every camera for an instant just to list them.
const HOLD: Duration = Duration::from_secs(3);

/// Asks for cached attributes only, so a file on a hung network mount can't block the scan.
fn stat(path: &Path) -> Option<Statx> {
    let wanted = StatxFlags::TYPE | StatxFlags::UID;
    statx(CWD, path, AtFlags::STATX_DONT_SYNC, wanted).ok()
}

type DeviceNumber = (u32, u32);

fn device_number(path: &Path) -> Option<DeviceNumber> {
    let stat = stat(path)?;
    let kind = FileType::from_raw_mode(stat.stx_mode.into());
    (kind == FileType::CharacterDevice).then_some((stat.stx_rdev_major, stat.stx_rdev_minor))
}

fn is_server_name(name: &str) -> bool {
    matches!(name, "pipewire" | "wireplumber")
}

/// Any process can take any name, so the name alone is not enough to leave one out.
fn is_server_binary(exe: &Path, owner: u32) -> bool {
    fs::read_link(exe).is_ok_and(|target| {
        let name = target.file_name().and_then(OsStr::to_str);
        // The kernel adds this once an update has replaced the running binary.
        name.is_some_and(|n| is_server_name(n.strip_suffix(" (deleted)").unwrap_or(n)))
    }) && stat(exe).is_some_and(|s| s.stx_uid == owner)
}

/// The session's own PipeWire processes. Anyone can run another copy of the same binaries.
fn session_servers() -> Vec<u32> {
    let output = Command::new("systemctl")
        .args(["--user", "show", "--property=MainPID", "--value"])
        .args(["pipewire.service", "wireplumber.service"])
        .output();
    match output {
        Ok(output) => main_pids(&String::from_utf8_lossy(&output.stdout)),
        Err(e) => {
            log::debug!("privacy: cannot ask systemd for PipeWire's processes: {e}");
            vec![]
        }
    }
}

/// systemd prints 0 for a service that is not running.
fn main_pids(output: &str) -> Vec<u32> {
    let pids = output.lines().filter_map(|l| l.trim().parse().ok());
    pids.filter(|pid| *pid != 0).collect()
}

#[derive(Default)]
struct Scan {
    users: Vec<User>,
    /// The devices that some process, PipeWire's included, was seen to have open.
    explained: HashSet<DeviceNumber>,
    /// How often each character device of any kind is open in the processes that can be read.
    held: HashMap<DeviceNumber, u32>,
}

/// Whether a descriptor only names its file (`O_PATH`) and so does not open the device.
fn is_path_only(fdinfo: &Path) -> bool {
    const O_PATH: u32 = 0o10000000;
    let info = fs::read_to_string(fdinfo).unwrap_or_default();
    let flags = info.lines().find_map(|l| l.strip_prefix("flags:"));
    flags.is_some_and(|f| u32::from_str_radix(f.trim(), 8).is_ok_and(|f| f & O_PATH != 0))
}

/// The processes that have one of `devices` open, without PipeWire's own, which are `servers` and
/// run binaries that belong to `owner`. Processes of other users can't be read.
fn scan(
    proc: &Path,
    devices: &HashSet<DeviceNumber>,
    owner: u32,
    servers: impl Fn() -> Vec<u32>,
) -> Scan {
    let (mut explained, mut held) = (HashSet::new(), HashMap::new());
    let Ok(processes) = fs::read_dir(proc) else {
        return Scan::default();
    };
    let users = processes
        .flatten()
        .filter_map(|process| {
            let pid = process.file_name().to_str()?.parse().ok()?;
            let fds = fs::read_dir(process.path().join("fd")).ok()?.flatten();
            let mut cameras = HashSet::new();
            for fd in fds {
                let Some(number) = device_number(&fd.path()) else {
                    continue;
                };
                if is_path_only(&process.path().join("fdinfo").join(fd.file_name())) {
                    continue;
                }
                *held.entry(number).or_default() += 1;
                if devices.contains(&number) {
                    cameras.insert(number);
                }
            }
            if cameras.is_empty() {
                return None;
            }
            let comm = fs::read(process.path().join("comm")).ok()?;
            let name = String::from_utf8_lossy(&comm).trim_end().to_string();
            explained.extend(cameras);
            // These open the camera for an app, which PipeWire then reports.
            if is_server_name(&name)
                && is_server_binary(&process.path().join("exe"), owner)
                && servers().contains(&pid)
            {
                return None;
            }
            Some(User {
                device: Device::Camera,
                icon: Some(name.clone()),
                app_name: name,
                pid: Some(pid),
            })
        })
        .collect();
    Scan {
        users,
        explained,
        held,
    }
}

/// Stands for whoever has a camera open without a readable process that explains it.
fn unknown_user() -> User {
    User {
        device: Device::Camera,
        app_name: String::new(),
        icon: None,
        pid: None,
    }
}

struct Holder {
    user: User,
    since: Instant,
    confirmed: bool,
}

/// Decides when to scan and which holders have had a camera for long enough.
struct Tracker {
    hold: Duration,
    holders: Vec<Holder>,
    last_open: Option<Instant>,
    closed_since_scan_began: bool,
    scan_at: Option<Instant>,
}

impl Tracker {
    fn new(hold: Duration, now: Instant, found: Vec<User>) -> Self {
        let mut tracker = Tracker {
            hold,
            holders: vec![],
            last_open: None,
            closed_since_scan_began: false,
            scan_at: None,
        };
        if !found.is_empty() {
            // There is no telling when these were opened.
            tracker.opened(now);
            tracker.scanned(now, found);
        }
        tracker
    }

    fn opened(&mut self, now: Instant) {
        self.last_open = Some(now);
        self.scan_at.get_or_insert(now + self.hold);
    }

    fn look_again(&mut self, now: Instant) {
        self.scan_at.get_or_insert(now + self.hold);
    }

    fn closed(&mut self, now: Instant) {
        self.closed_since_scan_began = true;
        if !self.holders.is_empty() {
            self.scan_at = Some(now);
        }
    }

    /// Whether a scan is due. The caller must then report its result to `scanned`.
    fn take_due(&mut self, now: Instant) -> bool {
        let due = self.scan_at.take_if(|at| *at <= now).is_some();
        if due {
            self.closed_since_scan_began = false;
        }
        due
    }

    /// `now` is when the scan began. Opens and closes that happened during it must be reported first.
    fn scanned(&mut self, now: Instant, found: Vec<User>) {
        // An event does not tell which process it came from, so with a recent open around, only
        // those that an earlier scan saw are known to have waited.
        let settled_at = self.last_open.map(|at| at + self.hold);
        let settled = settled_at.is_none_or(|at| at <= now);
        let before = std::mem::take(&mut self.holders);
        self.holders = found
            .into_iter()
            .map(|user| {
                let known = before.iter().find(|h| h.user.pid == user.pid);
                let since = known.map_or(now, |h| h.since);
                Holder {
                    confirmed: settled
                        || known.is_some_and(|h| h.confirmed)
                        || since + self.hold <= now,
                    user,
                    since,
                }
            })
            .collect();
        if self.closed_since_scan_began && !self.holders.is_empty() {
            self.scan_at = Some(now);
        }
        if !settled {
            self.scan_at = self.scan_at.or(settled_at);
        }
    }

    fn users(&self) -> Vec<User> {
        self.holders
            .iter()
            .filter(|h| h.confirmed)
            .map(|h| h.user.clone())
            .collect()
    }
}

/// How often the devices of this driver are open, as the kernel counts them.
fn open_count(driver: &Path) -> Option<u32> {
    let count: u32 = fs::read_to_string(driver.join("refcnt"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    // Each module that builds on this one counts too.
    let dependents = fs::read_dir(driver.join("holders")).map_or(0, Iterator::count);
    Some(count.saturating_sub(dependents.try_into().ok()?))
}

/// What points at a camera user that no readable process explains.
#[derive(Debug, Default, PartialEq, Eq)]
struct Evidence {
    /// A camera was seen being opened and not closed.
    seen: bool,
    /// Only the kernel's count says so, and it drops a moment after the close event.
    count: bool,
    /// The kernel's count changed during the scan, so it can't be compared with what was found.
    unsettled: bool,
}

struct Camera {
    number: DeviceNumber,
    opens: u32,
}

struct Cameras {
    dev: PathBuf,
    sys: PathBuf,
    /// Drivers seen without any open camera, so that what they count later is open cameras.
    idle_drivers: HashSet<PathBuf>,
    /// Also of devices that were unplugged, which an app can still hold.
    drivers: HashMap<DeviceNumber, PathBuf>,
    /// The last close, after which the drivers may be idle.
    closed_at: Option<Instant>,
    inotify: OwnedFd,
    dev_watch: i32,
    watches: HashMap<i32, Camera>,
}

fn is_camera(name: &str) -> bool {
    name.strip_prefix("video")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

impl Cameras {
    fn watch(dev: &Path, sys: &Path) -> io::Result<Self> {
        let inotify = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
        // A new device can't be watched until udev lets the user read it, which is an `ATTRIB`.
        let flags = WatchFlags::CREATE | WatchFlags::DELETE | WatchFlags::ATTRIB;
        let dev_watch = inotify::add_watch(&inotify, dev, flags)?;
        let mut cameras = Cameras {
            dev: dev.to_path_buf(),
            sys: sys.to_path_buf(),
            idle_drivers: HashSet::new(),
            drivers: HashMap::new(),
            closed_at: None,
            inotify,
            dev_watch,
            watches: HashMap::new(),
        };
        cameras.add_new();
        cameras.note_idle_drivers();
        Ok(cameras)
    }

    fn list(&self) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(&self.dev) else {
            return vec![];
        };
        entries
            .flatten()
            .filter(|e| e.file_name().to_str().is_some_and(is_camera))
            .map(|e| e.path())
            .collect()
    }

    /// Returns whether there was any camera not watched before.
    fn add_new(&mut self) -> bool {
        let mut added = false;
        for path in self.list() {
            let flags = WatchFlags::OPEN | WatchFlags::CLOSE;
            match inotify::add_watch(&self.inotify, &path, flags) {
                Ok(watch) => {
                    if let (Entry::Vacant(entry), Some(number)) =
                        (self.watches.entry(watch), device_number(&path))
                    {
                        entry.insert(Camera { number, opens: 0 });
                        added = true;
                    }
                }
                Err(e @ (Errno::ACCESS | Errno::NOENT)) => {
                    log::debug!("privacy: cannot watch {} yet: {e}", path.display());
                }
                Err(e) => log::warn!("privacy: cannot watch {}: {e}", path.display()),
            }
        }
        added
    }

    fn read_events(&mut self, tracker: &mut Tracker) -> io::Result<()> {
        let (mut plugged, mut opened, mut closed) = (false, false, false);
        let mut buf = [MaybeUninit::uninit(); 4096];
        let mut reader = inotify::Reader::new(&self.inotify, &mut buf);
        loop {
            let event = match reader.next() {
                Ok(event) => event,
                Err(Errno::AGAIN) => break,
                Err(Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            };
            let flags = event.events();
            if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
                (plugged, opened, closed) = (true, true, true);
            } else if event.wd() == self.dev_watch {
                let name = event.file_name().and_then(|n| n.to_str().ok());
                if name.is_some_and(is_camera) {
                    let unplugged = flags.contains(ReadFlags::DELETE);
                    closed |= unplugged;
                    plugged |= !unplugged;
                }
            } else if flags.contains(ReadFlags::IGNORED) {
                self.watches.remove(&event.wd());
            } else {
                let opens = flags.contains(ReadFlags::OPEN);
                let closes = flags.intersects(ReadFlags::CLOSE_WRITE | ReadFlags::CLOSE_NOWRITE);
                if let Some(camera) = self.watches.get_mut(&event.wd()) {
                    camera.opens += u32::from(opens);
                    camera.opens = camera.opens.saturating_sub(closes.into());
                }
                opened |= opens;
                closed |= closes;
            }
        }
        let now = Instant::now();
        // An app may have opened a new camera before the watch was there.
        if (plugged && self.add_new()) || opened {
            tracker.opened(now);
        }
        if closed {
            self.closed_at = Some(now);
            tracker.closed(now);
        }
        Ok(())
    }

    fn numbers(&self) -> HashSet<DeviceNumber> {
        self.list()
            .iter()
            .filter_map(|d| device_number(d))
            .collect()
    }

    fn driver(&mut self, number: DeviceNumber) -> Option<PathBuf> {
        let (major, minor) = number;
        let device = self.sys.join(format!("dev/char/{major}:{minor}"));
        // A media controller has no `device` link and sits right below the hardware.
        let found = ["device/driver/module", "../driver/module"]
            .iter()
            .find_map(|module| fs::canonicalize(device.join(module)).ok());
        if let Some(driver) = found {
            self.drivers.insert(number, driver.clone());
            return Some(driver);
        }
        // Another device can get the number of an unplugged one.
        if device.exists() {
            self.drivers.remove(&number);
        }
        self.drivers.get(&number).cloned()
    }

    /// inotify merges equal events in a row, so closes can be missing from what was seen. Only the
    /// kernel's word that nothing is open clears it.
    fn note_idle_drivers(&mut self) {
        for number in self.numbers() {
            if let Some(driver) = self.driver(number).filter(|d| open_count(d) == Some(0)) {
                self.idle_drivers.insert(driver);
                for camera in self.watches.values_mut().filter(|c| c.number == number) {
                    camera.opens = 0;
                }
            }
        }
    }

    /// The kernel's counts that can be relied on.
    fn open_counts(&mut self) -> HashMap<PathBuf, u32> {
        self.note_idle_drivers();
        let counts = self.idle_drivers.iter();
        counts
            .filter_map(|d| Some((d.clone(), open_count(d)?)))
            .collect()
    }

    /// The cameras that were opened and not closed since they are watched.
    fn seen_open(&self) -> HashSet<DeviceNumber> {
        let open = self.watches.values().filter(|c| c.opens > 0);
        open.map(|c| c.number).collect()
    }

    /// `seen` and `counts` are from before the scan, so that what changed during it does not count.
    ///
    /// The kernel's count finds opens that inotify merged. It can't dismiss one that was seen,
    /// because a duplicated descriptor makes more opens known than there are.
    fn unexplained(
        &mut self,
        seen: &HashSet<DeviceNumber>,
        counts: &HashMap<PathBuf, u32>,
        scan: &Scan,
    ) -> Evidence {
        let mut held: HashMap<PathBuf, u32> = HashMap::new();
        for (number, times) in &scan.held {
            if let Some(driver) = self.driver(*number) {
                *held.entry(driver).or_default() += times;
            }
        }
        let counts_now = self.open_counts();
        let mut evidence = Evidence::default();
        for number in self.numbers() {
            let explained = scan.explained.contains(&number);
            if !explained && seen.contains(&number) && self.seen_open().contains(&number) {
                evidence.seen = true;
            }
            let Some(driver) = self.driver(number) else {
                continue;
            };
            if let (Some(before), Some(now)) = (counts.get(&driver), counts_now.get(&driver)) {
                let known = held.get(&driver).copied().unwrap_or(0);
                evidence.count |= *before.min(now) > known;
                evidence.unsettled |= before != now;
            }
        }
        evidence
    }

    fn wait(&self, until: Option<Instant>) -> io::Result<()> {
        let timeout = until
            .map(|at| Timespec::try_from(at.saturating_duration_since(Instant::now())))
            .transpose()
            .map_err(io::Error::other)?;
        let mut fds = [PollFd::new(&self.inotify, PollFlags::IN)];
        match poll(&mut fds, timeout.as_ref()) {
            Ok(_) | Err(Errno::INTR) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

pub(crate) fn run(tx: Sender<Update>) {
    if let Err(e) = follow(&Roots::default(), HOLD, &tx) {
        log::error!("privacy: cannot watch the cameras: {e}");
        let _ = tx.try_send(Update::Direct(vec![]));
    }
}

struct Roots {
    dev: PathBuf,
    proc: PathBuf,
    sys: PathBuf,
}

impl Default for Roots {
    fn default() -> Self {
        Roots {
            dev: "/dev".into(),
            proc: "/proc".into(),
            sys: "/sys".into(),
        }
    }
}

fn follow(roots: &Roots, hold: Duration, tx: &Sender<Update>) -> io::Result<()> {
    let look = |cameras: &Cameras| scan(&roots.proc, &cameras.numbers(), 0, session_servers);
    let (mut cameras, now) = (Cameras::watch(&roots.dev, &roots.sys)?, Instant::now());
    let mut tracker = Tracker::new(hold, now, look(&cameras).users);
    let mut last = None;
    let mut count_since = None;
    loop {
        cameras.read_events(&mut tracker)?;
        let now = Instant::now();
        if cameras.closed_at.take_if(|at| *at + hold <= now).is_some() {
            cameras.note_idle_drivers();
        }
        if tracker.take_due(now) {
            let (seen, counts) = (cameras.seen_open(), cameras.open_counts());
            let scan = look(&cameras);
            cameras.read_events(&mut tracker)?;
            let evidence = cameras.unexplained(&seen, &counts, &scan);
            if evidence.count {
                count_since.get_or_insert(now);
            } else if !evidence.unsettled {
                count_since = None;
            }
            let known = tracker.users().contains(&unknown_user());
            let mut users = scan.users;
            let waited = count_since.is_some_and(|at| at + hold <= now);
            if evidence.seen
                || (evidence.count && (known || waited))
                || (evidence.unsettled && known)
            {
                users.push(unknown_user());
            }
            tracker.scanned(now, users);
            if evidence.count || evidence.unsettled {
                tracker.look_again(now);
            }
        }
        let users = tracker.users();
        if last.as_ref() != Some(&users) {
            log::debug!("privacy: cameras opened directly by: {users:?}");
            if tx.try_send(Update::Direct(users.clone())).is_err() {
                return Ok(());
            }
            last = Some(users);
        }
        let idle_check = cameras.closed_at.map(|at| at + hold);
        cameras.wait(tracker.scan_at.into_iter().chain(idle_check).min())?;
        if tx.is_closed() {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::os::unix::fs::{MetadataExt, symlink};

    use smol::channel::{Receiver, unbounded};
    use tempfile::TempDir;

    fn process(proc: &Path, pid: u32, comm: &str, fds: &[(u32, &Path)]) {
        let dir = proc.join(pid.to_string());
        fs::create_dir_all(dir.join("fd")).unwrap();
        fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
        for (fd, target) in fds {
            symlink(target, dir.join("fd").join(fd.to_string())).unwrap();
        }
    }

    fn user(pid: u32, name: &str) -> User {
        User {
            device: Device::Camera,
            app_name: name.into(),
            icon: Some(name.into()),
            pid: Some(pid),
        }
    }

    // Creating a device needs root, so these character devices stand in for cameras.
    const VIDEO0: &str = "/dev/full";
    const VIDEO1: &str = "/dev/zero";

    fn holders(proc: &TempDir) -> Vec<User> {
        holders_except(proc, 0, &[])
    }

    fn holders_except(proc: &TempDir, owner: u32, servers: &[u32]) -> Vec<User> {
        let devices = [VIDEO0, VIDEO1].map(|d| device_number(d.as_ref()).unwrap());
        let scan = scan(proc.path(), &devices.into(), owner, || servers.to_vec());
        let mut users = scan.users;
        users.sort_by_key(|u| u.pid);
        users
    }

    #[test]
    fn holders_have_a_camera_open() {
        let proc = TempDir::new().unwrap();
        let null = Path::new("/dev/null");
        process(proc.path(), 10, "zoom", &[(0, null), (7, VIDEO0.as_ref())]);
        process(
            proc.path(),
            11,
            "ffmpeg",
            &[(3, VIDEO0.as_ref()), (4, VIDEO1.as_ref())],
        );
        process(proc.path(), 12, "vim", &[(0, null)]);
        assert_eq!(holders(&proc), [user(10, "zoom"), user(11, "ffmpeg")]);
    }

    #[test]
    fn a_camera_is_matched_by_device_and_not_by_path() {
        let proc = TempDir::new().unwrap();
        let alias = proc.path().join("alias");
        symlink(VIDEO0, &alias).unwrap();
        process(proc.path(), 10, "zoom", &[(7, &alias)]);
        let file = proc.path().join("video0");
        File::create(&file).unwrap();
        process(proc.path(), 11, "vim", &[(7, &file)]);
        assert_eq!(holders(&proc), [user(10, "zoom")]);
        assert_eq!(device_number(&file), None, "not a device");
        assert_eq!(device_number(&proc.path().join("missing")), None);
    }

    /// Adds a process that runs `exe` and has a camera open. Returns who owns `exe`.
    fn server(proc: &TempDir, pid: u32, comm: &str, exe: &str) -> u32 {
        process(proc.path(), pid, comm, &[(7, VIDEO0.as_ref())]);
        let exe = proc.path().join(exe);
        File::create(&exe).unwrap();
        symlink(&exe, proc.path().join(format!("{pid}/exe"))).unwrap();
        fs::metadata(&exe).unwrap().uid()
    }

    #[test]
    fn the_sessions_pipewire_is_never_a_holder() {
        let proc = TempDir::new().unwrap();
        server(&proc, 10, "pipewire", "pipewire");
        // How the link reads after an update replaced the running binary.
        server(&proc, 11, "pipewire", "pipewire (deleted)");
        let owner = server(&proc, 12, "wireplumber", "wireplumber");
        assert_eq!(holders_except(&proc, owner, &[10, 11, 12]), []);
    }

    #[test]
    fn another_copy_of_pipewire_is_reported() {
        let proc = TempDir::new().unwrap();
        server(&proc, 10, "pipewire", "pipewire");
        server(&proc, 11, "pipewire", "pipewire (deleted)");
        let owner = server(&proc, 12, "wireplumber", "wireplumber");
        assert_eq!(
            holders_except(&proc, owner, &[10]),
            [user(11, "pipewire"), user(12, "wireplumber")]
        );
    }

    #[test]
    fn a_service_that_is_not_running_has_no_pid() {
        assert_eq!(main_pids("834\n\n835\n"), [834, 835]);
        assert_eq!(main_pids("0\n\n835\n"), [835]);
        assert!(main_pids("").is_empty());
    }

    #[test]
    fn an_app_that_calls_itself_pipewire_is_reported() {
        let proc = TempDir::new().unwrap();
        let owner = server(&proc, 10, "pipewire", "spy");
        server(&proc, 11, "spy", "pipewire");
        process(proc.path(), 12, "pipewire", &[(7, VIDEO0.as_ref())]);
        let all = [user(10, "pipewire"), user(11, "spy"), user(12, "pipewire")];
        assert_eq!(holders_except(&proc, owner, &[10, 11, 12]), all);

        let proc = TempDir::new().unwrap();
        let owner = server(&proc, 10, "pipewire", "pipewire");
        assert_eq!(
            holders_except(&proc, owner + 1, &[10]),
            [user(10, "pipewire")],
            "someone else's file"
        );
    }

    #[test]
    fn processes_that_cannot_be_read_are_skipped() {
        let proc = TempDir::new().unwrap();
        fs::create_dir(proc.path().join("10")).unwrap();
        fs::create_dir(proc.path().join("11")).unwrap();
        fs::write(proc.path().join("11/fd"), "").unwrap();
        process(proc.path(), 12, "gone", &[(7, VIDEO0.as_ref())]);
        fs::remove_file(proc.path().join("12/comm")).unwrap();
        process(proc.path(), 13, "zoom", &[(7, VIDEO0.as_ref())]);
        fs::write(proc.path().join("uptime"), "1").unwrap();
        assert_eq!(holders(&proc), [user(13, "zoom")]);
    }

    /// A tracker on a clock that the test moves, with the apps that hold a camera right now.
    struct Sim {
        start: Instant,
        tracker: Tracker,
        open: Vec<User>,
        scans: Vec<u64>,
    }

    impl Sim {
        fn new(open: &[u32]) -> Self {
            let start = Instant::now();
            let open: Vec<User> = open.iter().map(|p| user(*p, "app")).collect();
            Sim {
                start,
                tracker: Tracker::new(HOLD, start, open.clone()),
                open,
                scans: vec![],
            }
        }

        fn at(&self, ms: u64) -> Instant {
            self.start + Duration::from_millis(ms)
        }

        fn open(&mut self, ms: u64, pid: u32) {
            self.run_to(ms);
            self.open.push(user(pid, "app"));
            self.tracker.opened(self.at(ms));
        }

        fn close(&mut self, ms: u64, pid: u32) {
            self.run_to(ms);
            self.open.retain(|u| u.pid != Some(pid));
            self.tracker.closed(self.at(ms));
            self.run_to(ms);
        }

        fn run_to(&mut self, ms: u64) {
            while let Some(due) = self.tracker.scan_at.filter(|t| *t <= self.at(ms)) {
                assert!(self.tracker.take_due(due));
                self.scans.push((due - self.start).as_millis() as u64);
                self.tracker.scanned(due, self.open.clone());
            }
        }

        fn pids(&mut self, ms: u64) -> Vec<u32> {
            self.run_to(ms);
            self.tracker.users().iter().filter_map(|u| u.pid).collect()
        }
    }

    #[test]
    fn nothing_is_scanned_while_no_camera_is_used() {
        let mut sim = Sim::new(&[]);
        assert!(sim.pids(3_600_000).is_empty());
        assert!(sim.scans.is_empty());
    }

    #[test]
    fn a_short_open_is_never_reported() {
        let mut sim = Sim::new(&[]);
        sim.open(1000, 1);
        sim.close(3999, 1);
        assert!(sim.pids(3999).is_empty());
        assert!(sim.pids(60_000).is_empty());
        assert_eq!(sim.scans, [4000]);
    }

    #[test]
    fn an_open_held_for_three_seconds_is_reported_until_it_closes() {
        let mut sim = Sim::new(&[]);
        sim.open(1000, 1);
        assert!(sim.pids(3999).is_empty());
        assert_eq!(sim.pids(4000), [1]);
        assert_eq!(sim.pids(60_000), [1]);
        sim.close(60_000, 1);
        assert!(sim.pids(60_000).is_empty());
        assert!(sim.pids(120_000).is_empty());
        assert_eq!(sim.scans, [4000, 60_000]);
    }

    #[test]
    fn a_close_by_one_app_keeps_the_other() {
        let mut sim = Sim::new(&[]);
        sim.open(0, 1);
        sim.open(0, 2);
        assert_eq!(sim.pids(3000), [1, 2]);
        sim.close(5000, 1);
        assert_eq!(sim.pids(5000), [2]);
    }

    #[test]
    fn an_app_seen_by_the_scan_for_another_still_waits_its_time() {
        let mut sim = Sim::new(&[]);
        sim.open(0, 1);
        sim.open(2500, 2);
        sim.close(2600, 1);
        assert!(sim.pids(5499).is_empty());
        assert_eq!(sim.pids(5500), [2]);

        let mut sim = Sim::new(&[]);
        sim.open(0, 1);
        sim.open(2500, 2);
        sim.close(5400, 2);
        assert!(!sim.pids(5400).contains(&2));
        assert_eq!(sim.pids(60_000), [1]);
    }

    #[test]
    fn repeated_short_opens_do_not_hide_an_app_that_holds_on() {
        let mut sim = Sim::new(&[]);
        sim.open(0, 1);
        for i in 0..10 {
            sim.open(2000 * i + 500, 2);
            sim.close(2000 * i + 600, 2);
        }
        assert_eq!(sim.pids(18_600), [1]);
    }

    #[test]
    fn a_camera_in_use_at_startup_is_checked_once_more() {
        let mut sim = Sim::new(&[1, 2]);
        assert!(sim.pids(0).is_empty());
        sim.close(1000, 2);
        assert!(sim.pids(2999).is_empty());
        assert_eq!(sim.pids(60_000), [1]);
        assert_eq!(sim.scans, [1000, 3000]);
    }

    #[test]
    fn an_open_during_a_scan_counts_as_new() {
        let start = Instant::now();
        let mut tracker = Tracker::new(HOLD, start, vec![]);
        tracker.opened(start);
        let due = start + HOLD;
        assert!(tracker.take_due(due));
        tracker.opened(due);
        tracker.scanned(due, vec![user(1, "app")]);
        assert_eq!(tracker.users(), []);
        assert_eq!(tracker.scan_at, Some(due + HOLD));
    }

    #[test]
    fn a_close_during_a_scan_causes_another() {
        let start = Instant::now();
        let mut tracker = Tracker::new(HOLD, start, vec![]);
        tracker.opened(start);
        let due = start + HOLD;
        assert!(tracker.take_due(due));
        tracker.closed(due);
        tracker.scanned(due, vec![user(1, "app")]);
        assert!(tracker.take_due(due));
        tracker.scanned(due, vec![]);
        assert_eq!(tracker.users(), []);
        assert_eq!(tracker.scan_at, None);
    }

    #[test]
    fn a_close_before_a_scan_does_not_cause_another() {
        let start = Instant::now();
        let mut tracker = Tracker::new(HOLD, start, vec![]);
        tracker.opened(start);
        tracker.closed(start);
        assert!(tracker.take_due(start + HOLD));
        tracker.scanned(start + HOLD, vec![user(1, "app")]);
        assert_eq!(tracker.scan_at, None);
    }

    fn next(rx: &Receiver<Update>) -> Vec<User> {
        let timeout = async {
            smol::Timer::after(Duration::from_secs(20)).await;
            panic!("no update");
        };
        match smol::block_on(smol::future::or(rx.recv(), timeout)) {
            Ok(Update::Direct(users)) => users,
            _ => panic!("unexpected update"),
        }
    }

    fn start(
        dev: &TempDir,
        proc: &TempDir,
        sys: &Path,
        tx: Sender<Update>,
    ) -> std::thread::JoinHandle<io::Result<()>> {
        let roots = Roots {
            dev: dev.path().to_path_buf(),
            proc: proc.path().to_path_buf(),
            sys: sys.to_path_buf(),
        };
        std::thread::spawn(move || follow(&roots, Duration::from_millis(50), &tx))
    }

    #[test]
    fn follows_cameras_present_at_start_and_plugged_in_later() {
        let (dev, proc) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let camera = |n: u32| dev.path().join(format!("video{n}"));
        symlink(VIDEO0, camera(0)).unwrap();
        let (tx, rx) = unbounded();
        let thread = start(&dev, &proc, Path::new("/none"), tx);
        assert_eq!(next(&rx), []);

        for n in [0, 1] {
            let path = camera(n);
            if n == 1 {
                symlink(VIDEO1, &path).unwrap();
            }
            process(proc.path(), 10, "zoom", &[(7, &path)]);
            let held = File::open(&path).unwrap();
            assert_eq!(next(&rx), [user(10, "zoom")], "video{n}");
            fs::remove_dir_all(proc.path().join("10")).unwrap();
            drop(held);
            assert_eq!(next(&rx), [], "video{n}");
        }

        process(proc.path(), 10, "zoom", &[(7, &camera(1))]);
        let _held = File::open(camera(1)).unwrap();
        assert_eq!(next(&rx), [user(10, "zoom")]);
        fs::remove_file(camera(1)).unwrap();
        assert_eq!(next(&rx), [], "unplugged while in use");

        drop(rx);
        drop(File::open(camera(0)).unwrap());
        thread.join().unwrap().unwrap();
    }

    #[test]
    fn a_camera_held_by_a_process_that_cannot_be_read_has_an_unknown_user() {
        let (dev, proc) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let camera = dev.path().join("video0");
        // Not a device the other tests open.
        symlink("/dev/random", &camera).unwrap();
        let (tx, rx) = unbounded();
        let thread = start(&dev, &proc, Path::new("/none"), tx);
        assert_eq!(next(&rx), []);

        let hidden = File::open(&camera).unwrap();
        assert_eq!(next(&rx), [unknown_user()]);
        drop(hidden);
        assert_eq!(next(&rx), []);

        process(proc.path(), 10, "zoom", &[(7, &camera)]);
        let _held = File::open(&camera).unwrap();
        assert_eq!(next(&rx), [user(10, "zoom")], "explained");

        drop(rx);
        drop(File::open(&camera).unwrap());
        thread.join().unwrap().unwrap();
    }

    /// Makes up a `/sys` where one driver has `cameras`. Returns its count of open devices.
    fn driver(sys: &TempDir, cameras: &[&str]) -> PathBuf {
        let (module, hardware) = (sys.path().join("module/uvc"), sys.path().join("usb"));
        fs::create_dir_all(&module).unwrap();
        fs::create_dir_all(hardware.join("driver")).unwrap();
        symlink(&module, hardware.join("driver/module")).unwrap();
        for camera in cameras {
            let dir = add_device(sys, camera, "usb/video4linux");
            symlink(&hardware, dir.join("device")).unwrap();
        }
        module.join("refcnt")
    }

    fn add_device(sys: &TempDir, device: &str, parent: &str) -> PathBuf {
        let (major, minor) = device_number(device.as_ref()).unwrap();
        let dir = sys.path().join(parent).join(format!("{major}-{minor}"));
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(sys.path().join("dev/char")).unwrap();
        symlink(&dir, sys.path().join(format!("dev/char/{major}:{minor}"))).unwrap();
        dir
    }

    #[test]
    fn a_hidden_open_that_inotify_did_not_count_has_an_unknown_user() {
        let temp = || TempDir::new().unwrap();
        let (dev, proc, sys) = (temp(), temp(), temp());
        let camera = dev.path().join("video0");
        symlink("/dev/urandom", &camera).unwrap();
        let count = driver(&sys, &["/dev/urandom"]);
        fs::write(&count, "0").unwrap();
        let (tx, rx) = unbounded();
        let thread = start(&dev, &proc, sys.path(), tx);
        assert_eq!(next(&rx), []);

        // As after two opens that came as one event, and one close.
        fs::write(&count, "1").unwrap();
        drop(File::open(&camera).unwrap());
        assert_eq!(next(&rx), [unknown_user()]);
        fs::write(&count, "0").unwrap();
        assert_eq!(next(&rx), []);

        drop(rx);
        drop(File::open(&camera).unwrap());
        thread.join().unwrap().unwrap();
    }

    /// Two cameras and another device of one driver, and the kernel's count of their opens.
    struct Driver {
        dev: TempDir,
        _sys: TempDir,
        count: PathBuf,
        cameras: Cameras,
    }

    const MEDIA: &str = "/dev/null";

    impl Driver {
        fn new(count: u32) -> Self {
            let (dev, sys) = (TempDir::new().unwrap(), TempDir::new().unwrap());
            symlink(VIDEO0, dev.path().join("video0")).unwrap();
            symlink(VIDEO1, dev.path().join("video1")).unwrap();
            let file = driver(&sys, &[VIDEO0, VIDEO1]);
            add_device(&sys, MEDIA, "usb");
            fs::write(&file, count.to_string()).unwrap();
            let cameras = Cameras::watch(dev.path(), sys.path()).unwrap();
            Driver {
                dev,
                _sys: sys,
                count: file,
                cameras,
            }
        }

        fn saw_open(&mut self, device: &str) {
            let number = device_number(device.as_ref());
            let mut watches = self.cameras.watches.values_mut();
            let camera = watches.find(|c| Some(c.number) == number).unwrap();
            camera.opens += 1;
        }

        /// What is unexplained with `count` opens, of which processes that can be read have `held`.
        fn evidence(&mut self, count: u32, held: &[&str]) -> Evidence {
            fs::write(&self.count, count.to_string()).unwrap();
            let proc = TempDir::new().unwrap();
            let fds: Vec<_> = (3..).zip(held.iter().map(Path::new)).collect();
            process(proc.path(), 10, "zoom", &fds);
            let (seen, counts) = (self.cameras.seen_open(), self.cameras.open_counts());
            let scan = scan(proc.path(), &self.cameras.numbers(), 0, Vec::new);
            self.cameras.unexplained(&seen, &counts, &scan)
        }
    }

    const NOTHING: Evidence = Evidence {
        seen: false,
        count: false,
        unsettled: false,
    };
    const COUNT: Evidence = Evidence {
        seen: false,
        count: true,
        unsettled: false,
    };

    #[test]
    fn a_count_above_the_opens_that_are_known_is_evidence() {
        let mut driver = Driver::new(0);
        assert_eq!(driver.evidence(0, &[]), NOTHING);
        assert_eq!(driver.evidence(1, &[]), COUNT);
        assert_eq!(driver.evidence(1, &[VIDEO0]), NOTHING);
        assert_eq!(driver.evidence(2, &[VIDEO0, VIDEO0]), NOTHING);
    }

    #[test]
    fn a_visible_app_on_another_camera_does_not_cover_for_a_hidden_one() {
        assert_eq!(Driver::new(0).evidence(2, &[VIDEO0]), COUNT);
    }

    #[test]
    fn another_device_of_the_driver_explains_the_count() {
        assert_eq!(Driver::new(0).evidence(1, &[MEDIA]), NOTHING);
    }

    #[test]
    fn an_unplugged_camera_that_is_still_held_explains_the_count() {
        let mut driver = Driver::new(0);
        fs::remove_file(driver.dev.path().join("video1")).unwrap();
        let (major, minor) = device_number(VIDEO1.as_ref()).unwrap();
        let gone = driver.cameras.sys.join(format!("dev/char/{major}:{minor}"));
        fs::remove_file(gone).unwrap();
        assert_eq!(driver.evidence(1, &[VIDEO1]), NOTHING);
    }

    #[test]
    fn only_an_idle_driver_clears_what_was_seen() {
        let mut driver = Driver::new(0);
        driver.saw_open(VIDEO0);
        assert!(driver.evidence(1, &[]).seen);
        // The same open twice, as after `dup` or `fork`.
        assert!(driver.evidence(2, &[VIDEO1, VIDEO1]).seen);
        assert_eq!(driver.evidence(0, &[]), NOTHING);
        assert_eq!(driver.evidence(1, &[VIDEO1]), NOTHING);
    }

    #[test]
    fn a_count_that_changed_during_the_scan_is_unsettled() {
        let mut driver = Driver::new(0);
        let before = HashMap::from([(driver.cameras.open_counts().into_keys().next().unwrap(), 1)]);
        fs::write(&driver.count, "2").unwrap();
        let evidence = driver.cameras.unexplained(
            &HashSet::new(),
            &before,
            &Scan {
                held: HashMap::from([(device_number(VIDEO0.as_ref()).unwrap(), 1)]),
                ..Scan::default()
            },
        );
        assert!(evidence.unsettled && !evidence.count);
    }

    #[test]
    fn modules_that_build_on_the_driver_are_not_opens() {
        let mut driver = Driver::new(0);
        fs::create_dir_all(driver.count.with_file_name("holders").join("alsa")).unwrap();
        assert_eq!(driver.evidence(1, &[]), NOTHING);
        assert_eq!(driver.evidence(2, &[]), COUNT);
    }

    #[test]
    fn a_reused_number_does_not_keep_the_old_driver() {
        let mut driver = Driver::new(0);
        let number = device_number(VIDEO1.as_ref()).unwrap();
        assert!(driver.cameras.driver(number).is_some());
        let (major, minor) = number;
        let link = driver.cameras.sys.join(format!("dev/char/{major}:{minor}"));
        fs::remove_file(&link).unwrap();
        assert!(driver.cameras.driver(number).is_some(), "unplugged");
        fs::create_dir(&link).unwrap();
        assert_eq!(driver.cameras.driver(number), None);
    }

    #[test]
    fn a_descriptor_that_only_names_a_camera_does_not_open_it() {
        let proc = TempDir::new().unwrap();
        process(proc.path(), 10, "zoom", &[(7, VIDEO0.as_ref())]);
        let info = proc.path().join("10/fdinfo");
        fs::create_dir(&info).unwrap();
        fs::write(info.join("7"), "pos:\t0\nflags:\t012000000\n").unwrap();
        assert_eq!(holders(&proc), []);
        fs::write(info.join("7"), "pos:\t0\nflags:\t0100002\n").unwrap();
        assert_eq!(holders(&proc), [user(10, "zoom")]);
    }

    #[test]
    fn a_count_is_not_used_until_the_driver_was_idle() {
        let mut driver = Driver::new(1);
        assert_eq!(driver.evidence(1, &[]), NOTHING);
        driver.saw_open(VIDEO0);
        assert!(driver.evidence(1, &[]).seen, "events still count");
        driver.evidence(0, &[]);
        assert_eq!(driver.evidence(1, &[]), COUNT);
    }

    #[test]
    fn a_driver_in_use_at_startup_is_checked_again_after_a_close() {
        let temp = || TempDir::new().unwrap();
        let (dev, proc, sys) = (temp(), temp(), temp());
        let camera = dev.path().join("video0");
        symlink("/dev/urandom", &camera).unwrap();
        let count = driver(&sys, &["/dev/urandom"]);
        fs::write(&count, "1").unwrap();
        let (tx, rx) = unbounded();
        let thread = start(&dev, &proc, sys.path(), tx);
        assert_eq!(next(&rx), []);

        let held = File::open(&camera).unwrap();
        assert_eq!(next(&rx), [unknown_user()]);
        drop(held);
        assert_eq!(next(&rx), []);
        // The count drops after the scan that the close caused.
        fs::write(&count, "0").unwrap();
        std::thread::sleep(Duration::from_millis(300));

        fs::write(&count, "1").unwrap();
        drop(File::open(&camera).unwrap());
        assert_eq!(next(&rx), [unknown_user()]);

        drop(rx);
        drop(File::open(&camera).unwrap());
        thread.join().unwrap().unwrap();
    }
}
