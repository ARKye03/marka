use zbus::Connection;

#[zbus::proxy(
    interface = "org.freedesktop.systemd1.Manager",
    default_service = "org.freedesktop.systemd1",
    default_path = "/org/freedesktop/systemd1",
    gen_blocking = false
)]
trait Systemd {
    fn start_unit(&self, name: &str, mode: &str) -> zbus::Result<zbus::zvariant::OwnedObjectPath>;
}

/// Starts a user unit, without waiting for it to be up.
pub(crate) async fn start_unit(conn: &Connection, unit: &str) -> zbus::Result<()> {
    SystemdProxy::new(conn)
        .await?
        .start_unit(unit, "replace")
        .await?;
    Ok(())
}
