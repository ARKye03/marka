use std::ffi::{OsStr, OsString};
use std::future::Future;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustix::fs::{Access, access};
use rustix::process::{Pid, Signal, kill_process};
use smol::future::or;
use smol::io::AsyncReadExt;
use smol::process::Command;

use crate::options::{Audio, Options};

pub const STOP_GRACE: Duration = Duration::from_secs(5);
const DRAIN_GRACE: Duration = Duration::from_millis(500);
const TAIL_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// No `-o`: wl-screenrec picks its default output.
    Default,
    Output(String),
    Region {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    },
}

pub fn args(o: &Options, t: &Target, path: &Path) -> Vec<OsString> {
    let mut a: Vec<OsString> = vec!["-f".into(), path.into()];
    match t {
        Target::Default => {}
        Target::Output(name) => a.extend(["-o".into(), name.into()]),
        Target::Region { x, y, w, h } => {
            a.extend(["-g".into(), format!("{x},{y} {w}x{h}").into()]);
        }
    }
    if !o.show_cursor {
        a.push("--no-cursor".into());
    }
    match o.audio {
        Audio::System => a.extend([
            "--audio".into(),
            "--audio-device".into(),
            "@DEFAULT_MONITOR@".into(),
        ]),
        Audio::Microphone => a.push("--audio".into()),
        Audio::None => {}
    }
    a
}

fn executable(p: &Path) -> bool {
    p.is_file() && access(p, Access::EXEC_OK).is_ok()
}

pub fn find_binary(exe_dir: Option<&Path>, path_var: Option<&OsStr>) -> Option<PathBuf> {
    exe_dir
        .into_iter()
        .map(Path::to_path_buf)
        .chain(path_var.into_iter().flat_map(std::env::split_paths))
        .map(|d| d.join("wl-screenrec"))
        .find(|p| executable(p))
}

pub fn locate() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    find_binary(
        exe.as_deref().and_then(Path::parent),
        std::env::var_os("PATH").as_deref(),
    )
}

#[derive(Default)]
pub struct Tail(Vec<u8>);

impl Tail {
    pub fn push(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
        let excess = self.0.len().saturating_sub(TAIL_BYTES);
        self.0.drain(..excess);
    }

    pub fn last_line(&self) -> Option<String> {
        String::from_utf8_lossy(&self.0)
            .lines()
            .map(str::trim)
            .rfind(|l| !l.is_empty())
            .map(str::to_owned)
    }
}

pub fn format_elapsed(d: Duration) -> String {
    let s = d.as_secs();
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Saved(PathBuf),
    Failed { path: PathBuf, reason: String },
    Killed(PathBuf),
}

#[derive(Default)]
struct Flags {
    interrupted: AtomicBool,
    killed: AtomicBool,
    exited: AtomicBool,
}

/// A parent that died before `setpriv` armed the signal never triggers it, so `sh` checks for that.
const PARENT_GUARD: &str = r#"[ "$PPID" = "$1" ] || exit 1; shift; exec "$@""#;

fn tied_to(parent: u32, bin: &Path, args: Vec<OsString>) -> Command {
    let mut cmd = Command::new("setpriv");
    cmd.args(["--pdeathsig", "INT", "--", "sh", "-c", PARENT_GUARD, "sh"])
        .arg(parent.to_string())
        .arg(bin)
        .args(args);
    cmd
}

/// Control handle; the exit future from `start` is the only owner of the child.
/// The spawning thread must outlive the recording: the child gets SIGINT when it dies.
pub struct Recording {
    pid: u32,
    path: PathBuf,
    flags: Arc<Flags>,
}

impl Recording {
    pub fn start(
        bin: &Path,
        args: Vec<OsString>,
        path: PathBuf,
    ) -> io::Result<(Recording, impl Future<Output = Outcome> + Send + 'static)> {
        if !executable(bin) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} is not an executable file", bin.display()),
            ));
        }
        let mut cmd = tied_to(std::process::id(), bin, args);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn()?;
        let pid = child.id();
        let tail = Arc::new(Mutex::new(Tail::default()));
        let mut stderr = child.stderr.take();
        let reader = smol::spawn({
            let tail = tail.clone();
            async move {
                let Some(stderr) = stderr.as_mut() else {
                    return;
                };
                let mut buf = [0u8; 1024];
                while let Ok(n) = stderr.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    tail.lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push(&buf[..n]);
                }
            }
        });
        let flags = Arc::new(Flags::default());
        let rec = Recording {
            pid,
            path: path.clone(),
            flags: flags.clone(),
        };
        let exit = async move {
            let status = child.status().await;
            flags.exited.store(true, Ordering::SeqCst);
            // A grandchild can hold the pipe open, so the drain is bounded.
            or(reader, async {
                smol::Timer::after(DRAIN_GRACE).await;
            })
            .await;
            let reason = || match &status {
                Err(e) => e.to_string(),
                Ok(s) => tail
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .last_line()
                    .unwrap_or_else(|| match (s.code(), s.signal()) {
                        (Some(c), _) => format!("exit status {c}"),
                        (_, Some(sig)) => format!("terminated by signal {sig}"),
                        _ => "exited abnormally".into(),
                    }),
            };
            if flags.killed.load(Ordering::SeqCst) {
                return Outcome::Killed(path);
            }
            let ours = flags.interrupted.load(Ordering::SeqCst);
            match &status {
                Ok(s) if s.success() || (ours && s.signal() == Some(Signal::INT.as_raw())) => {
                    Outcome::Saved(path)
                }
                _ => Outcome::Failed {
                    reason: reason(),
                    path,
                },
            }
        };
        Ok((rec, exit))
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn interrupt(&self) {
        self.flags.interrupted.store(true, Ordering::SeqCst);
        self.signal(Signal::INT);
    }

    pub fn kill(&self) {
        self.flags.killed.store(true, Ordering::SeqCst);
        self.signal(Signal::KILL);
    }

    fn signal(&self, sig: Signal) {
        if self.flags.exited.load(Ordering::SeqCst) {
            return;
        }
        if let Some(pid) = i32::try_from(self.pid).ok().and_then(Pid::from_raw) {
            let _ = kill_process(pid, sig);
        }
    }
}

/// SIGINT, then SIGKILL after `STOP_GRACE`.
pub async fn stop(rec: &Recording, exit: impl Future<Output = Outcome>) -> Outcome {
    stop_with(rec, exit, STOP_GRACE).await
}

pub(crate) async fn stop_with(
    rec: &Recording,
    exit: impl Future<Output = Outcome>,
    grace: Duration,
) -> Outcome {
    rec.interrupt();
    let mut exit = Box::pin(exit);
    let early = or(async { Some((&mut exit).await) }, async {
        smol::Timer::after(grace).await;
        None
    })
    .await;
    match early {
        Some(outcome) => outcome,
        None => {
            rec.kill();
            exit.await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    const FAST: Duration = Duration::from_millis(200);

    fn start(
        script: &str,
    ) -> (
        Recording,
        impl Future<Output = Outcome> + Send + 'static,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("fake.sh");
        std::fs::write(&file, script).unwrap();
        let (rec, exit) = Recording::start(
            Path::new("/bin/sh"),
            vec![file.into()],
            dir.path().join("out.mp4"),
        )
        .unwrap();
        (rec, exit, dir)
    }

    fn opts(cursor: bool, audio: Audio) -> Options {
        Options {
            show_cursor: cursor,
            audio,
            ..Options::default()
        }
    }

    fn strs(a: Vec<OsString>) -> Vec<String> {
        a.into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn default_target_has_no_selector() {
        let p = Path::new("/tmp/o.mp4");
        assert_eq!(
            strs(args(&opts(true, Audio::None), &Target::Default, p)),
            ["-f", "/tmp/o.mp4"]
        );
    }

    #[test]
    fn args_matrix() {
        let p = Path::new("/tmp/o.mp4");
        let region = Target::Region {
            x: 10,
            y: 20,
            w: 300,
            h: 200,
        };
        assert_eq!(
            strs(args(&opts(false, Audio::System), &region, p)),
            [
                "-f",
                "/tmp/o.mp4",
                "-g",
                "10,20 300x200",
                "--no-cursor",
                "--audio",
                "--audio-device",
                "@DEFAULT_MONITOR@"
            ]
        );
        let out = Target::Output("DP-1".into());
        assert_eq!(
            strs(args(&opts(true, Audio::Microphone), &out, p)),
            ["-f", "/tmp/o.mp4", "-o", "DP-1", "--audio"]
        );
        assert!(!strs(args(&opts(true, Audio::None), &out, p)).contains(&"--audio".into()));
    }

    fn fake_bin(dir: &Path, mode: u32) {
        let p = dir.join("wl-screenrec");
        std::fs::write(&p, "").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn find_binary_prefers_exe_dir() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fake_bin(a.path(), 0o755);
        fake_bin(b.path(), 0o755);
        assert_eq!(
            find_binary(Some(a.path()), Some(b.path().as_os_str())),
            Some(a.path().join("wl-screenrec"))
        );
    }

    #[test]
    fn find_binary_falls_back_to_path() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fake_bin(b.path(), 0o755);
        let path = std::env::join_paths([a.path(), b.path()]).unwrap();
        assert_eq!(
            find_binary(Some(a.path()), Some(&path)),
            Some(b.path().join("wl-screenrec"))
        );
    }

    #[test]
    fn find_binary_none() {
        let a = tempfile::tempdir().unwrap();
        assert_eq!(
            find_binary(Some(a.path()), Some(a.path().as_os_str())),
            None
        );
        assert_eq!(find_binary(None, None), None);
        fake_bin(a.path(), 0o644);
        assert_eq!(find_binary(Some(a.path()), None), None);
    }

    #[test]
    fn tail_keeps_last_line() {
        let mut t = Tail::default();
        t.push(&vec![b'x'; 10 * 1024]);
        t.push(b"\nboom\n");
        assert_eq!(t.last_line().as_deref(), Some("boom"));
        assert_eq!(t.0.len(), TAIL_BYTES);
        assert_eq!(Tail::default().last_line(), None);
    }

    #[test]
    fn elapsed_format() {
        let f = |s| format_elapsed(Duration::from_secs(s));
        assert_eq!(f(0), "00:00");
        assert_eq!(f(65), "01:05");
        assert_eq!(f(3599), "59:59");
        assert_eq!(f(3600), "1:00:00");
        assert_eq!(f(3725), "1:02:05");
    }

    #[test]
    fn stop_sigint_finishes() {
        smol::block_on(async {
            let (rec, exit, dir) = start("trap 'exit 0' INT; while :; do sleep 0.05; done");
            smol::Timer::after(Duration::from_millis(200)).await;
            let t = Instant::now();
            assert_eq!(
                stop(&rec, exit).await,
                Outcome::Saved(dir.path().join("out.mp4"))
            );
            assert!(t.elapsed() < Duration::from_secs(2));
        });
    }

    #[test]
    fn untrapped_sigint_after_stop_is_saved() {
        smol::block_on(async {
            let (rec, exit, dir) = start("exec sleep 5");
            smol::Timer::after(Duration::from_millis(100)).await;
            assert_eq!(
                stop(&rec, exit).await,
                Outcome::Saved(dir.path().join("out.mp4"))
            );
        });
    }

    #[test]
    fn exit_nonzero_fails() {
        smol::block_on(async {
            let (_rec, exit, dir) = start("echo 'bad device' >&2; exit 1");
            assert_eq!(
                exit.await,
                Outcome::Failed {
                    path: dir.path().join("out.mp4"),
                    reason: "bad device".into()
                }
            );
        });
    }

    #[test]
    fn ignores_sigint_gets_killed() {
        smol::block_on(async {
            let (rec, exit, dir) = start("trap '' INT; while :; do sleep 0.05; done");
            smol::Timer::after(Duration::from_millis(200)).await;
            assert_eq!(
                stop_with(&rec, exit, FAST).await,
                Outcome::Killed(dir.path().join("out.mp4"))
            );
        });
    }

    #[test]
    fn dies_mid_run() {
        smol::block_on(async {
            let (_rec, exit, _dir) = start("sleep 0.1; exit 3");
            assert!(matches!(
                exit.await,
                Outcome::Failed { reason, .. } if reason == "exit status 3"
            ));
        });
    }

    #[test]
    fn signals_after_exit_are_noops() {
        smol::block_on(async {
            let (rec, exit, _dir) = start("exit 0");
            exit.await;
            rec.interrupt();
            rec.kill();
        });
    }

    #[test]
    fn missing_recorder_is_err() {
        let result = Recording::start(
            Path::new("/nonexistent/wl-screenrec"),
            Vec::new(),
            PathBuf::from("/nonexistent/out.mp4"),
        );
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn recorder_this_user_cannot_execute_is_err() {
        let dir = tempfile::tempdir().unwrap();
        fake_bin(dir.path(), 0o611);
        let bin = dir.path().join("wl-screenrec");
        assert_eq!(find_binary(Some(dir.path()), None), None);
        assert!(Recording::start(&bin, Vec::new(), dir.path().join("out.mp4")).is_err());
    }

    #[test]
    fn recorder_does_not_start_once_the_parent_is_gone() {
        let run = |parent| {
            let out = tied_to(parent, Path::new("/bin/echo"), vec!["a b".into()]).output();
            smol::block_on(out).unwrap()
        };
        assert_eq!(run(std::process::id()).stdout, b"a b\n");
        let orphan = run(0);
        assert_eq!(orphan.status.code(), Some(1));
        assert!(orphan.stdout.is_empty());
    }

    #[test]
    fn child_survives_spawning_scope() {
        let (rec, exit, _dir) = start("exec sleep 5");
        let mut exit = Box::pin(exit);
        smol::block_on(async {
            let early = or(async { Some((&mut exit).await) }, async {
                smol::Timer::after(Duration::from_millis(300)).await;
                None
            })
            .await;
            assert_eq!(early, None, "child died while the spawning thread lived");
            rec.kill();
            exit.await;
        });
    }

    #[test]
    fn child_gets_sigint_when_spawning_thread_exits() {
        let (rec, exit, _dir) = std::thread::spawn(|| {
            let started = start("exec sleep 5");
            let comm = format!("/proc/{}/comm", started.0.pid());
            let deadline = Instant::now() + Duration::from_secs(2);
            while std::fs::read_to_string(&comm).unwrap().trim_end() != "sleep" {
                assert!(Instant::now() < deadline, "recorder never started");
                std::thread::sleep(Duration::from_millis(1));
            }
            started
        })
        .join()
        .unwrap();
        let t = Instant::now();
        let outcome = smol::block_on(exit);
        assert!(t.elapsed() < Duration::from_secs(3));
        assert!(matches!(outcome, Outcome::Failed { .. }), "{outcome:?}");
        drop(rec);
    }
}
