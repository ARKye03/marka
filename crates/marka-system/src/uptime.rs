use std::time::Duration;

use marka_i18n::{Msg, trf};

pub const PROC_UPTIME: &str = "/proc/uptime";

pub fn uptime(proc_uptime: &str) -> Option<Duration> {
    let secs: f64 = proc_uptime.split_whitespace().next()?.parse().ok()?;
    (secs.is_finite() && secs >= 0.0).then(|| Duration::from_secs(secs as u64))
}

pub fn format_uptime(d: Duration) -> String {
    let mins = d.as_secs() / 60;
    let (days, hours, mins) = (mins / 1440, mins / 60 % 24, mins % 60);
    match (days, hours) {
        (0, 0) => trf(Msg::SystemUptimeMin, &[("m", &mins)]),
        (0, _) => trf(Msg::SystemUptimeHMin, &[("h", &hours), ("m", &mins)]),
        _ => trf(Msg::SystemUptimeDH, &[("d", &days), ("h", &hours)]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn parses() {
        assert_eq!(
            uptime("11520.42 40000.1\n"),
            Some(Duration::from_secs(11520))
        );
    }

    #[test]
    fn formats() {
        assert_eq!(format_uptime(Duration::from_secs(11520)), "up 3 h 12 min");
        assert_eq!(format_uptime(Duration::from_secs(720)), "up 12 min");
        assert_eq!(format_uptime(Duration::from_secs(187_200)), "up 2 d 4 h");
    }

    #[test]
    fn formats_spanish() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(
                format_uptime(Duration::from_secs(11520)),
                "activo 3 h 12 min"
            );
            assert_eq!(
                format_uptime(Duration::from_secs(187_200)),
                "activo 2 d 4 h"
            );
        });
    }
}
