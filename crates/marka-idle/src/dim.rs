use std::path::Path;

use marka_system::backlight::SYS_ROOT;
use marka_system::{Backlight, Logind};

pub fn dim_target(bl: Option<&Backlight>, raw: u32) -> Option<u32> {
    let dimmed = (u64::from(raw) * 30 / 100) as u32;
    Some(dimmed.max(bl?.to_raw(0.0)))
}

/// Dims the backlight and restores the brightness it saw before the first dim.
pub struct Dimmer {
    bl: Option<Backlight>,
    saved: Option<u32>,
}

impl Dimmer {
    pub fn find() -> Self {
        let bl = Backlight::find(Path::new(SYS_ROOT));
        if bl.is_none() {
            log::info!("no backlight, dim disabled");
        }
        Self { bl, saved: None }
    }

    pub fn dim(&mut self, logind: &Logind) {
        let Some(bl) = self.bl.clone() else { return };
        let raw = match bl.read(Path::new(SYS_ROOT)) {
            Ok(raw) => raw,
            Err(e) => return log::warn!("dim: cannot read brightness: {e}"),
        };
        let Some(target) = self.begin(raw) else {
            return;
        };
        if let Err(e) = smol::block_on(logind.set_brightness("backlight", &bl.name, target)) {
            log::warn!("dim: {e}");
            self.saved = None;
        }
    }

    pub fn undim(&mut self, logind: &Logind) {
        let (Some(bl), Some(raw)) = (&self.bl, self.saved.take()) else {
            return;
        };
        if let Err(e) = smol::block_on(logind.set_brightness("backlight", &bl.name, raw)) {
            log::warn!("undim: {e}");
        }
    }

    /// The engine may repeat Dim while dimmed; only the first, undimmed value is saved.
    fn begin(&mut self, raw: u32) -> Option<u32> {
        if self.saved.is_some() {
            return None;
        }
        let target = dim_target(self.bl.as_ref(), raw).filter(|&t| t < raw)?;
        self.saved = Some(raw);
        Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dim_target_without_backlight_is_none() {
        assert_eq!(dim_target(None, 500), None);
    }

    #[test]
    fn dim_target_is_30_percent_with_floor() {
        let bl = Backlight {
            name: "x".into(),
            max: 1000,
        };
        assert_eq!(dim_target(Some(&bl), 500), Some(150));
        assert_eq!(dim_target(Some(&bl), 20), Some(10));
    }

    fn dimmer() -> Dimmer {
        Dimmer {
            bl: Some(Backlight {
                name: "x".into(),
                max: 1000,
            }),
            saved: None,
        }
    }

    #[test]
    fn repeated_dim_keeps_first_saved_value() {
        let mut d = dimmer();
        assert_eq!(d.begin(500), Some(150));
        assert_eq!(d.begin(150), None);
        assert_eq!(d.saved.take(), Some(500));
    }

    #[test]
    fn never_dims_upward() {
        let mut d = dimmer();
        assert_eq!(d.begin(8), None);
        assert_eq!(d.saved, None);
    }
}
