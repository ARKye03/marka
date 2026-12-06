use marka_i18n::{Msg, trf};
use smol::stream::{Stream, StreamExt};
use zbus::Connection;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChargeState {
    Charging,
    Discharging,
    Full,
    NotCharging,
    Unknown,
}

impl ChargeState {
    pub fn from_upower(v: u32) -> ChargeState {
        match v {
            1 => ChargeState::Charging,
            2 | 3 => ChargeState::Discharging,
            4 => ChargeState::Full,
            5 | 6 => ChargeState::NotCharging,
            _ => ChargeState::Unknown,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BatteryInfo {
    pub present: bool,
    pub percent: f64,
    pub state: ChargeState,
    pub time_to_empty: i64,
    pub time_to_full: i64,
}

fn format_duration(secs: i64) -> String {
    let minutes = (secs.saturating_add(30) / 60).max(1);
    match (minutes / 60, minutes % 60) {
        (0, m) => trf(Msg::SystemDurationMin, &[("m", &m)]),
        (h, 0) => trf(Msg::SystemDurationH, &[("h", &h)]),
        (h, m) => trf(Msg::SystemDurationHMin, &[("h", &h), ("m", &m)]),
    }
}

pub fn battery_line(b: &BatteryInfo) -> String {
    let pct = format!("{}%", b.percent.round() as i64);
    match b.state {
        ChargeState::Discharging if b.time_to_empty > 0 => {
            let time = format_duration(b.time_to_empty);
            trf(Msg::SystemBatteryLeft, &[("pct", &pct), ("time", &time)])
        }
        ChargeState::Charging if b.time_to_full > 0 => {
            let time = format_duration(b.time_to_full);
            trf(
                Msg::SystemBatteryCharging,
                &[("pct", &pct), ("time", &time)],
            )
        }
        ChargeState::Full => trf(Msg::SystemBatteryFull, &[("pct", &pct)]),
        ChargeState::NotCharging => trf(Msg::SystemBatteryNotCharging, &[("pct", &pct)]),
        _ => pct,
    }
}

#[zbus::proxy(
    interface = "org.freedesktop.UPower.Device",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower/devices/DisplayDevice",
    gen_blocking = false
)]
trait Device {
    #[zbus(property)]
    fn is_present(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn percentage(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn time_to_empty(&self) -> zbus::Result<i64>;
    #[zbus(property)]
    fn time_to_full(&self) -> zbus::Result<i64>;
    #[zbus(property)]
    fn warning_level(&self) -> zbus::Result<u32>;
}

#[zbus::proxy(
    interface = "org.freedesktop.UPower",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower",
    gen_blocking = false
)]
trait UPower {
    #[zbus(property)]
    fn on_battery(&self) -> zbus::Result<bool>;
}

/// `warning` is UPower's WarningLevel: 1 none, 2 discharging, 3 low, 4 critical, 5 action.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PowerState {
    pub present: bool,
    pub percent: f64,
    pub on_battery: bool,
    pub warning: u32,
}

pub struct Battery {
    proxy: DeviceProxy<'static>,
    upower: UPowerProxy<'static>,
}

impl Battery {
    pub async fn connect() -> zbus::Result<Battery> {
        let conn = Connection::system().await?;
        Ok(Battery {
            proxy: DeviceProxy::new(&conn).await?,
            upower: UPowerProxy::new(&conn).await?,
        })
    }

    pub async fn get(&self) -> zbus::Result<BatteryInfo> {
        let p = &self.proxy;
        Ok(BatteryInfo {
            present: p.is_present().await?,
            percent: p.percentage().await?,
            state: ChargeState::from_upower(p.state().await?),
            time_to_empty: p.time_to_empty().await?,
            time_to_full: p.time_to_full().await?,
        })
    }

    pub async fn changes(&self) -> zbus::Result<impl Stream<Item = ()> + Unpin + use<>> {
        let p = &self.proxy;
        Ok(p.receive_percentage_changed()
            .await
            .map(|_| ())
            .or(p.receive_state_changed().await.map(|_| ()))
            .or(p.receive_time_to_empty_changed().await.map(|_| ()))
            .or(p.receive_time_to_full_changed().await.map(|_| ()))
            .or(p.receive_is_present_changed().await.map(|_| ())))
    }

    pub async fn power_state(&self) -> zbus::Result<PowerState> {
        let p = &self.proxy;
        Ok(PowerState {
            present: p.is_present().await?,
            percent: p.percentage().await?,
            on_battery: self.upower.on_battery().await?,
            warning: p.warning_level().await?,
        })
    }

    pub async fn power_changes(&self) -> zbus::Result<impl Stream<Item = ()> + Unpin + use<>> {
        Ok(self
            .upower
            .receive_on_battery_changed()
            .await
            .map(|_| ())
            .or(self.proxy.receive_warning_level_changed().await.map(|_| ())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(state: ChargeState, pct: f64, tte: i64, ttf: i64) -> BatteryInfo {
        BatteryInfo {
            present: true,
            percent: pct,
            state,
            time_to_empty: tte,
            time_to_full: ttf,
        }
    }

    #[test]
    fn lines_spanish() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(
                battery_line(&b(ChargeState::Discharging, 83.4, 9600, 0)),
                "83% · quedan 2 h 40 min"
            );
            assert_eq!(
                battery_line(&b(ChargeState::Charging, 60.0, 0, 2700)),
                "60% · cargando, completa en 45 min"
            );
            assert_eq!(
                battery_line(&b(ChargeState::Full, 100.0, 0, 0)),
                "100% · carga completa"
            );
        });
    }

    #[test]
    fn discharging_line() {
        assert_eq!(
            battery_line(&b(ChargeState::Discharging, 83.4, 9600, 0)),
            "83% · 2 h 40 min left"
        );
    }

    #[test]
    fn charging_line() {
        assert_eq!(
            battery_line(&b(ChargeState::Charging, 60.0, 0, 2700)),
            "60% · charging, full in 45 min"
        );
    }

    #[test]
    fn full_line() {
        assert_eq!(
            battery_line(&b(ChargeState::Full, 100.0, 0, 0)),
            "100% · fully charged"
        );
    }

    #[test]
    fn zero_time_omits_estimate() {
        assert_eq!(
            battery_line(&b(ChargeState::Discharging, 83.0, 0, 0)),
            "83%"
        );
    }

    #[test]
    fn short_estimate_reads_one_minute() {
        assert_eq!(format_duration(10), "1 min");
        assert_eq!(
            battery_line(&b(ChargeState::Discharging, 5.0, 10, 0)),
            "5% · 1 min left"
        );
    }

    #[test]
    fn huge_estimate_does_not_overflow() {
        assert!(format_duration(i64::MAX).contains(" h"));
    }

    #[test]
    fn not_charging_line() {
        assert_eq!(
            battery_line(&b(ChargeState::NotCharging, 80.0, 0, 0)),
            "80% · not charging"
        );
    }

    #[test]
    #[ignore = "needs system UPower"]
    fn power_state_reads() {
        smol::block_on(async {
            let s = Battery::connect()
                .await
                .unwrap()
                .power_state()
                .await
                .unwrap();
            assert!((1..=5).contains(&s.warning));
        });
    }

    #[test]
    fn upower_states() {
        assert_eq!(ChargeState::from_upower(1), ChargeState::Charging);
        assert_eq!(ChargeState::from_upower(4), ChargeState::Full);
        assert_eq!(ChargeState::from_upower(6), ChargeState::NotCharging);
        assert_eq!(ChargeState::from_upower(0), ChargeState::Unknown);
    }
}
