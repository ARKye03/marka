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
    #[ignore = "needs system logind"]
    fn inhibit_idle_acquires_and_releases() {
        smol::block_on(async {
            let logind = Logind::connect().await.unwrap();
            let lock = logind.inhibit_idle("Marka test", "test").await;
            assert!(lock.is_ok());
        });
    }
}
