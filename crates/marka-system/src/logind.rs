use smol::stream::{Stream, StreamExt};
use zbus::Connection;

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1",
    gen_blocking = false
)]
trait Manager {
    fn power_off(&self, interactive: bool) -> zbus::Result<()>;
    fn reboot(&self, interactive: bool) -> zbus::Result<()>;
    fn suspend(&self, interactive: bool) -> zbus::Result<()>;
    fn hibernate(&self, interactive: bool) -> zbus::Result<()>;
    fn can_hibernate(&self) -> zbus::Result<String>;
    fn inhibit(
        &self,
        what: &str,
        who: &str,
        why: &str,
        mode: &str,
    ) -> zbus::Result<zbus::zvariant::OwnedFd>;

    fn get_session(&self, id: &str) -> zbus::Result<zbus::zvariant::OwnedObjectPath>;

    fn get_session_by_pid(&self, pid: u32) -> zbus::Result<zbus::zvariant::OwnedObjectPath>;

    #[zbus(property)]
    fn block_inhibited(&self) -> zbus::Result<String>;

    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Session",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1/session/auto",
    gen_blocking = false
)]
trait Session {
    fn lock(&self) -> zbus::Result<()>;
    fn terminate(&self) -> zbus::Result<()>;
    fn set_brightness(&self, subsystem: &str, name: &str, value: u32) -> zbus::Result<()>;
    fn set_locked_hint(&self, locked: bool) -> zbus::Result<()>;

    #[zbus(property)]
    fn locked_hint(&self) -> zbus::Result<bool>;

    #[zbus(signal, name = "Lock")]
    fn lock_signal(&self) -> zbus::Result<()>;
}

pub fn has_idle(block_inhibited: &str) -> bool {
    block_inhibited.split(':').any(|what| what == "idle")
}

/// Holds a logind inhibitor lock; dropping it releases the lock.
pub struct Inhibitor {
    _fd: zbus::zvariant::OwnedFd,
}

pub struct Logind {
    conn: Connection,
}

impl Logind {
    pub async fn connect() -> zbus::Result<Logind> {
        Ok(Logind {
            conn: Connection::system().await?,
        })
    }

    pub async fn power_off(&self) -> zbus::Result<()> {
        log::info!("logind: power_off");
        ManagerProxy::new(&self.conn).await?.power_off(true).await
    }

    pub async fn reboot(&self) -> zbus::Result<()> {
        log::info!("logind: reboot");
        ManagerProxy::new(&self.conn).await?.reboot(true).await
    }

    pub async fn suspend(&self) -> zbus::Result<()> {
        log::info!("logind: suspend");
        ManagerProxy::new(&self.conn).await?.suspend(true).await
    }

    pub async fn hibernate(&self) -> zbus::Result<()> {
        log::info!("logind: hibernate");
        ManagerProxy::new(&self.conn).await?.hibernate(true).await
    }

    pub async fn can_hibernate(&self) -> zbus::Result<bool> {
        let answer = ManagerProxy::new(&self.conn).await?.can_hibernate().await?;
        Ok(answer == "yes")
    }

    pub async fn inhibit_idle(&self, who: &str, why: &str) -> zbus::Result<Inhibitor> {
        log::info!("logind: inhibit idle");
        let fd = ManagerProxy::new(&self.conn)
            .await?
            .inhibit("idle", who, why, "block")
            .await?;
        Ok(Inhibitor { _fd: fd })
    }

    pub async fn inhibit_sleep_delay(&self, who: &str, why: &str) -> zbus::Result<Inhibitor> {
        log::info!("logind: inhibit sleep (delay)");
        let fd = ManagerProxy::new(&self.conn)
            .await?
            .inhibit("sleep", who, why, "delay")
            .await?;
        Ok(Inhibitor { _fd: fd })
    }

    pub async fn idle_inhibited(&self) -> zbus::Result<bool> {
        let list = ManagerProxy::new(&self.conn)
            .await?
            .block_inhibited()
            .await?;
        Ok(has_idle(&list))
    }

    pub async fn locked_hint(&self) -> zbus::Result<bool> {
        SessionProxy::new(&self.conn).await?.locked_hint().await
    }

    pub async fn prepare_for_sleep(&self) -> zbus::Result<impl Stream<Item = bool>> {
        let stream = ManagerProxy::new(&self.conn)
            .await?
            .receive_prepare_for_sleep()
            .await?;
        Ok(stream.filter_map(|signal| match signal.args() {
            Ok(args) => Some(args.start),
            Err(err) => {
                log::warn!("logind: bad PrepareForSleep args: {err}");
                None
            }
        }))
    }

    pub async fn lock_requests(&self) -> zbus::Result<impl Stream<Item = ()>> {
        // logind emits Lock on the real session path; the "auto" alias only resolves for calls.
        let manager = ManagerProxy::new(&self.conn).await?;
        let path = match manager.get_session_by_pid(std::process::id()).await {
            Ok(path) => path,
            Err(_) => manager.get_session("auto").await?,
        };
        let stream = SessionProxy::builder(&self.conn)
            .path(path)?
            .build()
            .await?
            .receive_lock_signal()
            .await?;
        Ok(stream.map(|_| ()))
    }

    pub async fn lock(&self) -> zbus::Result<()> {
        log::info!("logind: lock");
        SessionProxy::new(&self.conn).await?.lock().await
    }

    pub async fn terminate(&self) -> zbus::Result<()> {
        log::info!("logind: terminate");
        SessionProxy::new(&self.conn).await?.terminate().await
    }

    pub async fn set_locked_hint(&self, locked: bool) -> zbus::Result<()> {
        log::info!("logind: set_locked_hint {locked}");
        SessionProxy::new(&self.conn)
            .await?
            .set_locked_hint(locked)
            .await
    }

    pub async fn set_brightness(
        &self,
        subsystem: &str,
        name: &str,
        value: u32,
    ) -> zbus::Result<()> {
        SessionProxy::new(&self.conn)
            .await?
            .set_brightness(subsystem, name, value)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_idle_parses_list() {
        assert!(has_idle("sleep:idle:handle-lid-switch"));
        assert!(!has_idle("sleep:shutdown"));
        assert!(!has_idle(""));
        assert!(!has_idle("idleness"));
    }

    #[test]
    #[ignore = "needs system logind"]
    fn reads_inhibited_and_hint() {
        smol::block_on(async {
            let logind = Logind::connect().await.unwrap();
            assert!(logind.idle_inhibited().await.is_ok());
            assert!(logind.locked_hint().await.is_ok());
        });
    }

    #[test]
    #[ignore = "needs system logind"]
    fn inhibit_idle_acquires_and_releases() {
        smol::block_on(async {
            let logind = Logind::connect().await.unwrap();
            let lock = logind.inhibit_idle("Marka test", "test").await;
            assert!(lock.is_ok());
        });
    }
}
