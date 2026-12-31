use std::time::Duration;

use marka_system::bounded;
use zbus::fdo::DBusProxy;
use zbus::names::BusName;

use crate::ItemId;

/// The innermost systemd scope or service in the contents of a `/proc/<pid>/cgroup`.
pub(crate) fn unit_from_cgroup(cgroup: &str) -> Option<String> {
    cgroup
        .lines()
        .find_map(|l| l.strip_prefix("0::"))?
        .rsplit('/')
        .find(|s| s.ends_with(".scope") || s.ends_with(".service"))
        .map(str::to_owned)
}

/// The systemd unit of the process that owns the item.
pub(crate) async fn unit_of(dbus: &DBusProxy<'_>, id: &ItemId, limit: Duration) -> Option<String> {
    let cgroup = bounded(limit, async {
        let name = BusName::try_from(id.bus.as_str())?;
        let pid = dbus.get_connection_unix_process_id(name).await?;
        Ok::<_, zbus::Error>(smol::fs::read_to_string(format!("/proc/{pid}/cgroup")).await?)
    })
    .await
    .inspect_err(|e| log::debug!("tray: no process for {id}: {e}"))
    .ok()?;
    unit_from_cgroup(&cgroup)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn innermost_unit() {
        let unit = |s: &str| unit_from_cgroup(s);
        let slices = "/user.slice/user-1000.slice/user@1000.service/app.slice";
        assert_eq!(
            unit(&format!("0::{slices}/app-discord-97609.scope\n")).as_deref(),
            Some("app-discord-97609.scope")
        );
        assert_eq!(
            unit(&format!("0::{slices}/marka.service/sub/group\n")).as_deref(),
            Some("marka.service")
        );
        assert_eq!(
            unit("1:name=systemd:/old.scope\n0::/new.scope\n").as_deref(),
            Some("new.scope")
        );
        for none in ["0::/\n", "0::/user.slice/plain\n", "1:cpu:/a.scope\n", ""] {
            assert_eq!(unit(none), None, "{none:?}");
        }
    }
}
