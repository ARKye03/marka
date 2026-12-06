use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use smol::stream::StreamExt;
use zbus::zvariant::{OwnedObjectPath, Value};
use zbus::{Connection, MatchRule, MessageStream};

use crate::AppEntry;

const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
const JOB_TIMEOUT: Duration = Duration::from_secs(2);

pub fn scope_name(id: &str, salt: u32) -> String {
    format!("app-marka-{}-{salt:08x}.scope", systemd_escape(id))
}

fn systemd_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, b) in s.bytes().enumerate() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'.');
        if keep && !(i == 0 && b == b'.') {
            out.push(b as char);
        } else {
            out.push_str(&format!("\\x{b:02x}"));
        }
    }
    out
}

/// Mirrors uwsm's `simple_systemd_escape(s, false)`.
fn uwsm_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '/' => out.push('-'),
            '.' | '_' | '0'..=':' | 'A'..='Z' | 'a'..='z' => out.push(c),
            _ => {
                for b in c.encode_utf8(&mut [0; 4]).bytes() {
                    out.push_str(&format!("\\x{b:02x}"));
                }
            }
        }
    }
    out
}

/// Cuts an escaped part to fit `limit` as uwsm does: a `\xNN` that doesn't fit ends the part.
fn uwsm_cut(part: &str, mut used: usize, limit: usize) -> String {
    let b = part.as_bytes();
    let mut frags: Vec<&str> = Vec::new();
    let (mut start, mut i) = (0, 0);
    while i < b.len() {
        if b[i] == b'\\' && b.get(i + 1) == Some(&b'x') && i + 4 <= b.len() {
            frags.push(&part[start..i]);
            frags.push(&part[i..i + 4]);
            i += 4;
            start = i;
        } else {
            i += 1;
        }
    }
    frags.push(&part[start..]);
    let mut out = String::new();
    for f in frags {
        if f.len() + used < limit {
            out.push_str(f);
            used += f.len();
        } else {
            if !f.starts_with("\\x") {
                out.push_str(&f[..limit.saturating_sub(used).min(f.len())]);
            }
            break;
        }
    }
    out
}

/// `app-<desktop>-<cmd>-<suffix>.scope` as `uwsm app` names it; the entry id stands in for `<cmd>`.
pub fn uwsm_scope_name(desktop_env: Option<&str>, id: &str, suffix: &str) -> String {
    const STATIC: usize = 15 + "scope".len();
    let xcd = desktop_env.filter(|v| !v.is_empty()).unwrap_or("uwsm");
    let mut desktop = uwsm_escape(xcd.split(':').next().unwrap_or_default());
    let mut cmd = uwsm_escape(id.strip_suffix(".desktop").unwrap_or(id));
    if STATIC + desktop.len() > 127 {
        desktop = uwsm_cut(&desktop, STATIC, 127);
    }
    if STATIC + desktop.len() + cmd.len() > 255 {
        cmd = uwsm_cut(&cmd, STATIC + desktop.len(), 255);
    }
    format!("app-{desktop}-{cmd}-{suffix}.scope")
}

pub fn uwsm_service_argv(prog: &str, app: &AppEntry) -> Vec<String> {
    let id = app.id.strip_suffix(".desktop").unwrap_or(&app.id);
    let target = match &app.action {
        Some(action) => format!("{id}.desktop:{action}"),
        None => format!("{id}.desktop"),
    };
    [prog, "app", "-t", "service", "--"]
        .into_iter()
        .map(String::from)
        .chain([target])
        .collect()
}

pub fn argv(app: &AppEntry) -> Vec<String> {
    let mut v = Vec::with_capacity(app.exec.len() + 1);
    if app.terminal {
        v.push("xdg-terminal-exec".to_string());
    }
    v.extend(app.exec.iter().cloned());
    v
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UwsmLaunch {
    Off,
    Scope,
    Service,
}

#[derive(Debug, Clone)]
pub enum Launcher {
    Systemd { conn: Connection, uwsm: bool },
    Direct,
}

impl Launcher {
    pub async fn detect() -> Launcher {
        match systemd_connection().await {
            Ok(conn) => {
                let uwsm = marka_system::uwsm::session_active(&conn).await;
                Launcher::Systemd { conn, uwsm }
            }
            Err(e) => {
                log::info!("systemd user manager unavailable ({e}); launching directly");
                Launcher::Direct
            }
        }
    }

    pub async fn launch(&self, app: &AppEntry, mode: UwsmLaunch) -> io::Result<()> {
        self.launch_pid(app, mode).await.map(drop)
    }

    pub(crate) async fn launch_pid(&self, app: &AppEntry, mode: UwsmLaunch) -> io::Result<u32> {
        let mut service = false;
        let result = match self {
            Launcher::Systemd { conn, uwsm } => {
                let mode = if *uwsm { mode } else { UwsmLaunch::Off };
                if mode == UwsmLaunch::Service {
                    match launch_service("uwsm", app).await {
                        Ok(child) => {
                            service = true;
                            Ok(child)
                        }
                        Err(e) => {
                            log::warn!("uwsm app for {}: {e}; using a scope", app.id);
                            launch_in_scope(conn, app, true).await
                        }
                    }
                } else {
                    launch_in_scope(conn, app, mode == UwsmLaunch::Scope).await
                }
            }
            Launcher::Direct => launch_direct(app).await,
        };
        let child = result.inspect_err(|e| log::warn!("launching {}: {e}", app.id))?;
        let pid = child.id();
        let id = app.id.clone();
        smol::spawn(async move {
            let mut child = child;
            match child.status().await {
                Ok(status) if service && !status.success() => {
                    log::warn!("uwsm app for {id} exited with {status}");
                }
                _ => {}
            }
        })
        .detach();
        Ok(pid)
    }
}

async fn systemd_connection() -> zbus::Result<Connection> {
    let conn = Connection::session().await?;
    conn.call_method(
        Some(SYSTEMD),
        SYSTEMD_PATH,
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &(MANAGER, "Version"),
    )
    .await?;
    Ok(conn)
}

fn command(app: &AppEntry) -> io::Result<std::process::Command> {
    let argv = argv(app);
    let (prog, args) = argv
        .split_first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty Exec"))?;
    let mut cmd = std::process::Command::new(prog);
    cmd.args(args);
    if let Some(dir) = app
        .path
        .clone()
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
    {
        cmd.current_dir(dir);
    }
    Ok(cmd)
}

async fn spawn(cmd: std::process::Command) -> io::Result<smol::process::Child> {
    let mut cmd = smol::process::Command::from(cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    smol::unblock(move || cmd.spawn()).await
}

async fn launch_direct(app: &AppEntry) -> io::Result<smol::process::Child> {
    let mut cmd = command(app)?;
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    spawn(cmd).await
}

async fn launch_service(prog: &str, app: &AppEntry) -> io::Result<smol::process::Child> {
    let argv = uwsm_service_argv(prog, app);
    let mut cmd = std::process::Command::new(prog);
    cmd.args(&argv[1..]);
    spawn(cmd).await
}

fn cloexec_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    unsafe { Ok((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))) }
}

// The child must be in the scope before it execs, but `spawn` only returns
// after exec, so the parent can't learn the pid from it in time. Instead the
// child reports its pid on pipe A and blocks reading pipe B until the scope
// exists. If the parent drops B's write end, the read hits EOF and the child
// proceeds unregistered rather than hanging.
async fn launch_in_scope(
    conn: &Connection,
    app: &AppEntry,
    uwsm: bool,
) -> io::Result<smol::process::Child> {
    let mut cmd = command(app)?;
    let (a_read, a_write) = cloexec_pipe()?;
    let (b_read, b_write) = cloexec_pipe()?;
    let (ar, aw) = (a_read.as_raw_fd(), a_write.as_raw_fd());
    let (br, bw) = (b_read.as_raw_fd(), b_write.as_raw_fd());
    unsafe {
        cmd.pre_exec(move || {
            libc::close(ar);
            libc::close(bw);
            libc::setsid();
            let pid = libc::getpid().to_ne_bytes();
            libc::write(aw, pid.as_ptr().cast(), pid.len());
            libc::close(aw);
            let mut byte = 0u8;
            while libc::read(br, (&raw mut byte).cast(), 1) < 0
                && *libc::__errno_location() == libc::EINTR
            {}
            libc::close(br);
            Ok(())
        });
    }

    let spawned = smol::spawn(async move {
        let r = spawn(cmd).await;
        // Only now: closing A's write end earlier would give a false EOF, and
        // keeping it open after a failed fork would block the pid read.
        drop((a_write, b_read));
        r
    });
    let pid = smol::unblock(move || {
        let mut buf = [0u8; 4];
        File::from(a_read)
            .read_exact(&mut buf)
            .map(|_| i32::from_ne_bytes(buf) as u32)
    })
    .await;

    if let Ok(pid) = pid
        && let Err(e) = start_scope(conn, app, pid, uwsm).await
    {
        log::warn!("StartTransientUnit for {}: {e}", app.id);
    }
    let _ = File::from(b_write).write_all(&[1]);
    spawned.await
}

fn salt() -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u32)
        .unwrap_or(0);
    nanos ^ std::process::id()
}

async fn start_scope(conn: &Connection, app: &AppEntry, pid: u32, uwsm: bool) -> zbus::Result<()> {
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(SYSTEMD)?
        .path(SYSTEMD_PATH)?
        .interface(MANAGER)?
        .member("JobRemoved")?
        .build();
    let mut jobs = MessageStream::for_match_rule(rule, conn, None).await?;
    // systemd only emits job signals while some client is subscribed.
    let _ = conn
        .call_method(Some(SYSTEMD), SYSTEMD_PATH, Some(MANAGER), "Subscribe", &())
        .await;

    let props: Vec<(&str, Value)> = vec![
        ("PIDs", Value::from(vec![pid])),
        ("Slice", Value::from("app-graphical.slice")),
        ("Description", Value::from(app.name.as_str())),
        ("CollectMode", Value::from("inactive-or-failed")),
    ];
    let aux: Vec<(&str, Vec<(&str, Value)>)> = Vec::new();
    let name = if uwsm {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
        uwsm_scope_name(desktop.as_deref(), &app.id, &format!("{:08x}", salt()))
    } else {
        scope_name(&app.id, salt())
    };
    let reply = conn
        .call_method(
            Some(SYSTEMD),
            SYSTEMD_PATH,
            Some(MANAGER),
            "StartTransientUnit",
            &(name.as_str(), "fail", props, aux),
        )
        .await?;
    let job: OwnedObjectPath = reply.body().deserialize()?;

    let wait = async {
        while let Some(msg) = jobs.next().await {
            let msg = msg?;
            let (_, path, _, result): (u32, OwnedObjectPath, String, String) =
                msg.body().deserialize()?;
            if path == job {
                if result != "done" {
                    log::warn!("scope {name} job finished with {result}");
                }
                return Ok(());
            }
        }
        Ok(())
    };
    let timeout = async {
        smol::Timer::after(JOB_TIMEOUT).await;
        log::warn!("scope {name}: no JobRemoved within {JOB_TIMEOUT:?}");
        Ok(())
    };
    // No Unsubscribe: a shared connection may have overlapping launches waiting.
    smol::future::or(wait, timeout).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(exec: &[&str]) -> AppEntry {
        let mut a = crate::rank::app("marka-test", "Marka Test");
        a.exec = exec.iter().map(|s| s.to_string()).collect();
        a
    }

    #[test]
    fn scope_names() {
        assert_eq!(
            scope_name("org.gnome.Nautilus", 0xabcd),
            "app-marka-org.gnome.Nautilus-0000abcd.scope"
        );
        assert_eq!(
            scope_name("nm-applet", 1),
            r"app-marka-nm\x2dapplet-00000001.scope"
        );
        assert_eq!(
            scope_name("kde4-foo bar", 1),
            r"app-marka-kde4\x2dfoo\x20bar-00000001.scope"
        );
        assert_eq!(
            scope_name(".hidden", 2),
            r"app-marka-\x2ehidden-00000002.scope"
        );
        assert_eq!(scope_name("é", 3), r"app-marka-\xc3\xa9-00000003.scope");
    }

    #[test]
    fn uwsm_scope_name_matches_uwsm() {
        let n = |de: Option<&str>, id: &str| uwsm_scope_name(de, id, "deadbeef");
        assert_eq!(
            n(Some("Hyprland"), "firefox"),
            "app-Hyprland-firefox-deadbeef.scope"
        );
        assert_eq!(
            n(Some("fht-compositor:wlroots"), "org.gnome.Nautilus.desktop"),
            r"app-fht\x2dcompositor-org.gnome.Nautilus-deadbeef.scope"
        );
        assert_eq!(n(None, "foo"), "app-uwsm-foo-deadbeef.scope");
        assert_eq!(n(Some(""), "foo"), "app-uwsm-foo-deadbeef.scope");
        assert_eq!(n(None, "café"), r"app-uwsm-caf\xc3\xa9-deadbeef.scope");
        assert_eq!(n(None, "a-b/c d"), r"app-uwsm-a\x2db-c\x20d-deadbeef.scope");
        assert_eq!(n(None, ".hidden"), "app-uwsm-.hidden-deadbeef.scope");
    }

    #[test]
    fn uwsm_scope_name_cuts_long_parts() {
        let long = "x".repeat(300);
        let name = uwsm_scope_name(Some(&long), &long, "deadbeef");
        let desktop = name
            .strip_prefix("app-")
            .unwrap()
            .split('-')
            .next()
            .unwrap();
        assert_eq!(desktop.len(), 127 - 20);
        assert_eq!(name.len(), 255);
    }

    #[test]
    fn uwsm_service_argv_with_action() {
        let mut a = app(&["firefox"]);
        a.id = "firefox".into();
        a.action = Some("new-window".into());
        assert_eq!(
            uwsm_service_argv("uwsm", &a),
            [
                "uwsm",
                "app",
                "-t",
                "service",
                "--",
                "firefox.desktop:new-window"
            ]
        );
        a.action = None;
        assert_eq!(uwsm_service_argv("uwsm", &a)[5], "firefox.desktop");
        a.id = "org.x.Y.desktop".into();
        assert_eq!(uwsm_service_argv("uwsm", &a)[5], "org.x.Y.desktop");
    }

    #[test]
    fn missing_uwsm_is_spawn_error() {
        smol::block_on(async {
            assert!(
                launch_service("/nonexistent/uwsm", &app(&["foo"]))
                    .await
                    .is_err()
            );
        })
    }

    #[test]
    fn argv_terminal() {
        let mut a = app(&["htop"]);
        assert_eq!(argv(&a), ["htop"]);
        a.terminal = true;
        assert_eq!(argv(&a), ["xdg-terminal-exec", "htop"]);
    }

    #[test]
    fn missing_binary_is_err() {
        smol::block_on(async {
            assert!(
                Launcher::Direct
                    .launch(&app(&["/nonexistent/bin"]), UwsmLaunch::Off)
                    .await
                    .is_err()
            );
            assert!(
                Launcher::Direct
                    .launch(&app(&[]), UwsmLaunch::Off)
                    .await
                    .is_err()
            );
        })
    }

    #[test]
    #[ignore = "needs a systemd user session bus"]
    fn lands_in_scope() {
        smol::block_on(async {
            let launcher = Launcher::detect().await;
            assert!(
                matches!(launcher, Launcher::Systemd { .. }),
                "no systemd user manager"
            );
            let pid = launcher
                .launch_pid(&app(&["sleep", "3"]), UwsmLaunch::Off)
                .await
                .unwrap();
            let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
            println!("pid {pid} cgroup: {cgroup}");
            assert!(cgroup.contains(r"app-marka-marka\x2dtest-"), "{cgroup}");
            assert!(cgroup.contains("app-graphical.slice"), "{cgroup}");
        })
    }

    #[test]
    #[ignore = "needs a systemd user session bus"]
    fn missing_binary_is_err_systemd() {
        smol::block_on(async {
            let launcher = Launcher::detect().await;
            assert!(matches!(launcher, Launcher::Systemd { .. }));
            assert!(
                launcher
                    .launch(&app(&["/nonexistent/bin"]), UwsmLaunch::Off)
                    .await
                    .is_err()
            );
        })
    }
}
