use std::time::Duration;

use zbus::fdo::DBusProxy;
use zbus::names::BusName;

use crate::bounded;

/// The innermost systemd scope or service in the contents of a `/proc/<pid>/cgroup`.
pub fn unit_from_cgroup(cgroup: &str) -> Option<String> {
    cgroup
        .lines()
        .find_map(|l| l.strip_prefix("0::"))?
        .rsplit('/')
        .find(|s| s.ends_with(".scope") || s.ends_with(".service"))
        // systemd puts one `_` before names that could clash with cgroup files, like `io.*`.
        .map(|s| s.strip_prefix('_').unwrap_or(s).to_owned())
}

/// The systemd unit of the process behind `bus_name`.
pub async fn unit_of(dbus: &DBusProxy<'_>, bus_name: &str, limit: Duration) -> Option<String> {
    let cgroup = bounded(limit, async {
        let name = BusName::try_from(bus_name)?;
        let pid = dbus.get_connection_unix_process_id(name).await?;
        Ok::<_, zbus::Error>(smol::fs::read_to_string(format!("/proc/{pid}/cgroup")).await?)
    })
    .await
    .inspect_err(|e| log::debug!("no process for {bus_name}: {e}"))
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
        assert_eq!(
            unit(&format!("0::{slices}/_io.github.Foo.service\n")).as_deref(),
            Some("io.github.Foo.service")
        );
        assert_eq!(
            unit(&format!("0::{slices}/__own.service\n")).as_deref(),
            Some("_own.service")
        );
        for none in ["0::/\n", "0::/user.slice/plain\n", "1:cpu:/a.scope\n", ""] {
            assert_eq!(unit(none), None, "{none:?}");
        }
    }
}
