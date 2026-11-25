use marka_ui::{theme, tile};

/// Inherited by the whole panel so text rows have a known height.
pub(crate) const LINE: f32 = 20.;
pub(crate) const BORDER: f32 = 1.;
pub(crate) const ICON_BUTTON_H: f32 = theme::ICON + 2. * theme::PILL_PAD + 2. * BORDER;
pub(crate) const HEADER_H: f32 = ICON_BUTTON_H;
pub(crate) const TILE_ROWS: usize = 3;
pub(crate) const TILES_H: f32 =
    TILE_ROWS as f32 * tile::HEIGHT + (TILE_ROWS - 1) as f32 * theme::GAP;
pub(crate) const DIVIDER_H: f32 = 1.;
pub(crate) const BRIGHTNESS_H: f32 = theme::ICON;
pub(crate) const BATTERY_H: f32 = LINE;
/// Segmented control: outer and item padding around one line, plus its border.
pub(crate) const PROFILES_H: f32 = LINE + 4. * theme::PILL_PAD + 2. * BORDER;
pub(crate) const DEGRADED_H: f32 = LINE;
pub(crate) const SESSION_H: f32 = 2. * LINE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Visible {
    pub brightness: bool,
    pub battery: bool,
    pub profiles: bool,
    /// The "Performance limited" note under the profiles row.
    pub degraded: bool,
}

#[cfg(test)]
impl Visible {
    pub(crate) const ALL: Visible = Visible {
        brightness: true,
        battery: true,
        profiles: true,
        degraded: false,
    };
}

/// Height of the hardware section, or `None` when every row is hidden.
pub(crate) fn hardware_height(v: Visible) -> Option<f32> {
    stack(
        [
            (v.brightness, BRIGHTNESS_H),
            (v.battery, BATTERY_H),
            (v.profiles, PROFILES_H),
            (v.profiles && v.degraded, DEGRADED_H),
        ]
        .into_iter()
        .filter_map(|(shown, h)| shown.then_some(h)),
    )
}

/// Window height for the main page; sub-pages render inside the same size.
pub(crate) fn main_height(v: Visible) -> f32 {
    let hardware = hardware_height(v)
        .map(|h| [h, DIVIDER_H])
        .into_iter()
        .flatten();
    let rows = [HEADER_H, TILES_H, DIVIDER_H]
        .into_iter()
        .chain(hardware)
        .chain([SESSION_H]);
    stack(rows).unwrap_or(0.) + 2. * (theme::GAP + BORDER)
}

/// Sum of `rows` with a `GAP` between each, or `None` for no rows.
fn stack(rows: impl Iterator<Item = f32>) -> Option<f32> {
    rows.fold(None, |acc, h| Some(acc.map_or(h, |a| a + theme::GAP + h)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_layout() {
        // border 2 + padding 20 + header 32 + tiles 188 + divider 1 + hardware 102
        // + divider 1 + session 40 + 5 gaps 50
        assert_eq!(hardware_height(Visible::ALL), Some(102.));
        assert_eq!(main_height(Visible::ALL), 436.);
    }

    #[test]
    fn hidden_rows_shrink() {
        let no_battery = Visible {
            battery: false,
            ..Visible::ALL
        };
        assert_eq!(main_height(no_battery), 406.);
        let none = Visible {
            brightness: false,
            battery: false,
            profiles: false,
            degraded: true,
        };
        assert_eq!(hardware_height(none), None);
        assert_eq!(main_height(none), 313.);
    }

    #[test]
    fn degraded_note_adds_a_line() {
        let degraded = Visible {
            degraded: true,
            ..Visible::ALL
        };
        assert_eq!(main_height(degraded), 466.);
    }
}
