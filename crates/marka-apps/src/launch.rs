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

pub fn argv(app: &AppEntry) -> Vec<String> {
    let mut v = Vec::with_capacity(app.exec.len() + 1);
    if app.terminal {
        v.push("xdg-terminal-exec".to_string());
    }
    v.extend(app.exec.iter().cloned());
    v
}

#[derive(Debug, Clone)]
pub enum Launcher {
    Systemd(Connection),
    Direct,
}

impl Launcher {
    pub async fn detect() -> Launcher {
        match systemd_connection().await {
            Ok(conn) => Launcher::Systemd(conn),
            Err(e) => {
                log::info!("systemd user manager unavailable ({e}); launching directly");
                Launcher::Direct
            }
        }
    }

    pub async fn launch(&self, app: &AppEntry) -> io::Result<()> {
        self.launch_pid(app).await.map(drop)
    }

    pub(crate) async fn launch_pid(&self, app: &AppEntry) -> io::Result<u32> {
        let result = match self {
            Launcher::Systemd(conn) => launch_in_scope(conn, app).await,
            Launcher::Direct => launch_direct(app).await,
        };
        let child = result.inspect_err(|e| log::warn!("launching {}: {e}", app.id))?;
        let pid = child.id();
        smol::spawn(async move {
            let mut child = child;
            let _ = child.status().await;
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
async fn launch_in_scope(conn: &Connection, app: &AppEntry) -> io::Result<smol::process::Child> {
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
        && let Err(e) = start_scope(conn, app, pid).await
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

async fn start_scope(conn: &Connection, app: &AppEntry, pid: u32) -> zbus::Result<()> {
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
    let name = scope_name(&app.id, salt());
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
                    .launch(&app(&["/nonexistent/bin"]))
                    .await
                    .is_err()
            );
            assert!(Launcher::Direct.launch(&app(&[])).await.is_err());
        })
    }

    #[test]
    #[ignore = "needs a systemd user session bus"]
    fn lands_in_scope() {
        smol::block_on(async {
            let launcher = Launcher::detect().await;
            assert!(
                matches!(launcher, Launcher::Systemd(_)),
                "no systemd user manager"
            );
            let pid = launcher.launch_pid(&app(&["sleep", "3"])).await.unwrap();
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
            assert!(matches!(launcher, Launcher::Systemd(_)));
            assert!(launcher.launch(&app(&["/nonexistent/bin"])).await.is_err());
        })
    }
}
