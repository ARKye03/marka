pub mod backlight;
pub mod battery;
pub mod caffeine;
pub mod calendar;
pub mod clipboard;
pub mod coalesce;
pub mod logind;
pub mod profiles;
pub mod rfkill;
pub mod uptime;
pub mod uwsm;
pub mod wallpaper;

mod bounded;
mod origin;
mod systemd;
#[cfg(test)]
mod testbus;
mod unit;

pub use backlight::{Backlight, BacklightWatch};
pub use battery::{Battery, BatteryInfo, ChargeState, PowerState, battery_line};
pub use bounded::{BUS_TIMEOUT, bounded, next_burst};
pub use caffeine::{Caffeine, CaffeineStatus};
pub use calendar::{CalAccount, CalAgenda, CalEvent, CalInfo, CalState, Calendar};
pub use clipboard::{ClipState, ClipUi, Clipboard, Toggle, apply_read, run_toggle, toggle_action};
pub use coalesce::Coalescer;
pub use logind::{Inhibitor, Logind};
pub use origin::Origin;
pub use profiles::{PowerProfiles, Profile, ProfilesInfo, degraded_message};
pub use rfkill::{RadioType, Rfkill, RfkillState};
pub use unit::{unit_from_cgroup, unit_of};
pub use uptime::{format_uptime, uptime};
pub use wallpaper::{Output, WallState, Wallpaper};

/// marka-lock's exit code when another locker already holds the session; 1 stays real failures.
pub const LOCK_ALREADY_LOCKED: u8 = 2;

/// Log level for a non-zero marka-lock exit: already locked is routine.
pub fn lock_exit_level(code: Option<i32>) -> log::Level {
    if code == Some(i32::from(LOCK_ALREADY_LOCKED)) {
        log::Level::Info
    } else {
        log::Level::Warn
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn already_locked_logs_quietly() {
        assert_eq!(lock_exit_level(Some(2)), log::Level::Info);
        assert_eq!(lock_exit_level(Some(1)), log::Level::Warn);
        assert_eq!(lock_exit_level(None), log::Level::Warn);
    }
}
