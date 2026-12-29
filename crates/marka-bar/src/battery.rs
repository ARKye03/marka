use std::sync::Arc;

use gpui::{Context, FontFeatures, IntoElement, Render, Task, Window, div, prelude::*, px};
use marka_system::{Battery, BatteryInfo, ChargeState, battery_line, next_burst};
use marka_ui::{
    theme::ActiveTheme,
    widgets::{icon, pill},
};

fn label(b: &BatteryInfo, expanded: bool) -> String {
    if expanded {
        battery_line(b)
    } else {
        format!("{}%", b.percent.round() as i64)
    }
}

fn icon_path(s: ChargeState) -> &'static str {
    match s {
        ChargeState::Charging => "icons/battery-charging.svg",
        _ => "icons/battery.svg",
    }
}

pub struct BatteryPill {
    info: Option<BatteryInfo>,
    expanded: bool,
    _watch: Task<()>,
}

impl BatteryPill {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let watch = cx.spawn(async move |this, cx| {
            let battery = match Battery::connect().await {
                Ok(b) => b,
                Err(e) => return log::warn!("battery unavailable: {e}"),
            };
            let mut changes = match battery.changes().await {
                Ok(c) => c,
                Err(e) => return log::warn!("battery changes: {e}"),
            };
            loop {
                match battery.get().await {
                    Ok(info) => {
                        let info = info.present.then_some(info);
                        let updated = this.update(cx, |this, cx| {
                            if this.info != info {
                                this.info = info;
                                cx.notify();
                            }
                        });
                        if updated.is_err() {
                            return;
                        }
                    }
                    Err(e) => log::warn!("battery: {e}"),
                }
                if !next_burst(&mut changes).await {
                    return;
                }
            }
        });
        Self {
            info: None,
            expanded: false,
            _watch: watch,
        }
    }

    pub(crate) fn has_battery(&self) -> bool {
        self.info.is_some()
    }
}

impl Render for BatteryPill {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(b) = &self.info else {
            return div().into_any_element();
        };
        let t = cx.theme();
        pill(t)
            .id("battery")
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.expanded = !this.expanded;
                cx.notify();
            }))
            .h(px(t.shape.control_height()))
            .px_2()
            .whitespace_nowrap()
            .gap(px(t.shape.padding))
            .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
            .text_color(t.palette.foreground)
            .child(icon(icon_path(b.state), t.palette.foreground))
            .child(label(b, self.expanded))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn discharging(time_to_empty: i64) -> BatteryInfo {
        BatteryInfo {
            present: true,
            percent: 83.4,
            state: ChargeState::Discharging,
            time_to_empty,
            time_to_full: 0,
        }
    }

    #[test]
    fn label_collapsed_and_expanded() {
        let b = discharging(9600);
        assert_eq!(label(&b, false), "83%");
        assert_eq!(label(&b, true), "83% · 2 h 40 min left");
        let unknown = discharging(0);
        assert_eq!(label(&unknown, false), "83%");
        assert_eq!(label(&unknown, true), "83%");
    }

    #[test]
    fn icon_follows_charge_state() {
        assert_eq!(
            icon_path(ChargeState::Charging),
            "icons/battery-charging.svg"
        );
        for s in [
            ChargeState::Discharging,
            ChargeState::Full,
            ChargeState::NotCharging,
            ChargeState::Unknown,
        ] {
            assert_eq!(icon_path(s), "icons/battery.svg");
        }
    }
}
