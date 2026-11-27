use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    AnyElement, AppContext as _, Context, Div, Entity, Hsla, IntoElement, Render, Subscription,
    Window, div, img, prelude::*, px,
};
use marka_apps::icons::resolve;
use marka_audio::{Device, Kind, Origin, Snapshot, Stream, Target, display_fraction};
use marka_ui::{
    popover::{menu_item, menu_label, popover},
    settings_store,
    slider::{Slider, SliderEvent},
    theme::{self, ActiveTheme, Theme},
    widgets::{icon, icon_button, icon_button_state},
};

use crate::format::{degraded, level_icon, percent};
use crate::store::{set_master, set_stream, store, toggle_mute};

const MASTER: [Target; 2] = [Target::Speaker, Target::Mic];
const PERCENT_W: f32 = 44.;
const CHECKBOX: f32 = 18.;

pub struct AudioPage {
    master: [Entity<Slider>; 2],
    streams: HashMap<u32, Entity<Slider>>,
    move_open: Option<u32>,
    icons: HashMap<String, Option<PathBuf>>,
    _sub: Subscription,
}

pub fn page(cx: &mut gpui::App) -> Entity<AudioPage> {
    let audio = store(cx);
    if let Some(page) = audio.read(cx).page.clone() {
        return page;
    }
    let page = cx.new(AudioPage::new);
    audio.update(cx, |s, _| s.page = Some(page.clone()));
    page
}

fn label(d: &Device) -> String {
    if d.description.is_empty() {
        d.name.clone()
    } else {
        d.description.clone()
    }
}

pub(crate) fn move_targets(s: &Snapshot, stream: &Stream) -> Vec<(u32, String, bool)> {
    s.sinks
        .iter()
        .map(|d| (d.index, label(d), d.index == stream.sink))
        .collect()
}

impl AudioPage {
    fn new(cx: &mut Context<Self>) -> Self {
        let master = MASTER.map(|target| {
            let slider = cx.new(|cx| Slider::new(0., cx));
            cx.subscribe(&slider, move |_, _, e: &SliderEvent, cx| {
                if let SliderEvent::Changed(f) = e {
                    set_master(cx, target, *f);
                }
            })
            .detach();
            slider
        });
        let mut page = Self {
            master,
            streams: HashMap::new(),
            move_open: None,
            icons: HashMap::new(),
            _sub: cx.observe(&store(cx), |this, _, cx| {
                this.sync(cx);
                cx.notify();
            }),
        };
        page.sync(cx);
        page
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        let (snap, max) = {
            let s = store(cx).read(cx);
            (s.snapshot.clone(), s.max)
        };
        for (slider, target) in self.master.iter().zip(MASTER) {
            let frac = snap
                .default_device(target)
                .map_or(0., |d| display_fraction(d.volume, max));
            slider.update(cx, |s, cx| s.set_value(frac, cx));
        }
        self.streams
            .retain(|i, _| snap.streams.iter().any(|s| s.index == *i));
        for st in &snap.streams {
            let frac = display_fraction(st.volume, max);
            let index = st.index;
            match self.streams.get(&index) {
                Some(slider) => slider.update(cx, |s, cx| s.set_value(frac, cx)),
                None => {
                    let slider = cx.new(|cx| Slider::new(frac, cx));
                    cx.subscribe(&slider, move |_, _, e: &SliderEvent, cx| {
                        if let SliderEvent::Changed(f) = e {
                            set_stream(cx, index, *f);
                        }
                    })
                    .detach();
                    self.streams.insert(index, slider);
                }
            }
            if let Some(name) = &st.icon
                && !self.icons.contains_key(name)
            {
                self.icons.insert(name.clone(), resolve(name));
            }
        }
        if self
            .move_open
            .is_some_and(|i| !self.streams.contains_key(&i))
        {
            self.move_open = None;
        }
    }

    fn close_move(&mut self, cx: &mut Context<Self>) {
        self.move_open = None;
        cx.notify();
    }

    fn app_row(&self, t: &Theme, snap: &Snapshot, st: &Stream, cx: &mut Context<Self>) -> Div {
        let index = st.index;
        let open = self.move_open == Some(index);
        let this = cx.entity().downgrade();
        let mut swap = icon_button_state(
            t,
            ("stream-move", index as usize),
            "icons/swap.svg",
            open,
            false,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            // The popover's outside-click dismiss runs first, so this sets rather than toggles.
            this.move_open = Some(index);
            cx.notify();
        }));
        if open {
            let items = move_targets(snap, st)
                .into_iter()
                .map(|(sink, name, current)| {
                    let this = this.clone();
                    menu_item(
                        t,
                        ("move-target", sink as usize),
                        name,
                        current,
                        move |_, _, cx| {
                            store(cx).read(cx).audio.move_stream(index, sink);
                            this.update(cx, |p, cx| p.close_move(cx)).ok();
                        },
                    )
                    .into_any_element()
                })
                .collect();
            let dismiss = this.clone();
            swap = swap.child(popover(
                t,
                ("move-menu", index as usize),
                items,
                move |_, cx| {
                    dismiss.update(cx, |p, cx| p.close_move(cx)).ok();
                },
            ));
        }
        let mute_icon = if st.muted {
            "icons/volume-mute.svg"
        } else {
            "icons/volume.svg"
        };
        let muted = st.muted;
        let slider = self.streams.get(&index).cloned();
        div()
            .flex()
            .flex_col()
            .gap(px(t.shape.gap))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.shape.gap))
                    .child(app_icon(
                        st.icon
                            .as_ref()
                            .and_then(|n| self.icons.get(n))
                            .cloned()
                            .flatten(),
                        t.palette.foreground,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .truncate()
                            .child(st.app_name.clone()),
                    )
                    .child(icon_button(
                        t,
                        ("stream-mute", index as usize),
                        mute_icon,
                        move |_, _, cx| {
                            store(cx).read(cx).audio.set_stream_mute(index, !muted);
                        },
                    ))
                    .child(swap),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.shape.gap))
                    .child(div().flex_1().children(slider))
                    .child(percent_label(percent(st.volume))),
            )
    }
}

fn percent_label(text: String) -> Div {
    div()
        .w(px(PERCENT_W))
        .flex()
        .justify_end()
        .text_sm()
        .child(text)
}

fn app_icon(path: Option<PathBuf>, color: Hsla) -> AnyElement {
    let fallback = move || icon("icons/media.svg", color).into_any_element();
    match path {
        Some(p) => img(p)
            .size(px(theme::ICON))
            .flex_none()
            .with_fallback(fallback)
            .into_any_element(),
        None => fallback(),
    }
}

fn master_row(
    t: &Theme,
    id: &'static str,
    target: Target,
    icon_path: &'static str,
    slider: &Entity<Slider>,
    volume: f32,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(t.shape.gap))
        .child(icon_button(t, id, icon_path, move |_, _, cx| {
            toggle_mute(cx, target, Origin::Ui)
        }))
        .child(div().flex_1().child(slider.clone()))
        .child(percent_label(percent(volume)))
}

fn device_rows(
    t: &Theme,
    title: &'static str,
    prefix: &'static str,
    kind: Kind,
    devices: &[Device],
    default: Option<&str>,
) -> Vec<AnyElement> {
    if devices.is_empty() {
        return Vec::new();
    }
    let mut rows = vec![menu_label(t, title).into_any_element()];
    for d in devices {
        let name = d.name.clone();
        let current = default == Some(d.name.as_str());
        rows.push(
            div()
                .id((prefix, d.index as usize))
                .flex()
                .items_center()
                .gap(px(t.shape.gap))
                .px(px(t.shape.padding))
                .py(px(t.shape.gap))
                .rounded(px(t.shape.radius))
                .cursor_pointer()
                .hover(|s| s.bg(t.palette.foreground.opacity(0.12)))
                .on_click(move |_, _, cx| {
                    store(cx).read(cx).audio.set_default(kind, name.clone());
                })
                .child(if current {
                    icon("icons/check.svg", t.palette.foreground).into_any_element()
                } else {
                    div().size(px(theme::ICON)).flex_none().into_any_element()
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .truncate()
                        .child(label(d)),
                )
                .into_any_element(),
        );
    }
    rows
}

fn boost_row(t: &Theme, on: bool) -> impl IntoElement {
    let p = t.palette;
    div()
        .id("audio-boost")
        .flex_none()
        .flex()
        .items_center()
        .justify_between()
        .px(px(t.shape.padding))
        .py(px(t.shape.gap))
        .rounded(px(t.shape.radius))
        .cursor_pointer()
        .hover(|s| s.bg(p.foreground.opacity(0.12)))
        .on_click(|_, _, cx| settings_store::update(cx, |s| s.audio_boost = !s.audio_boost))
        .child(div().text_sm().child("Allow above 100%"))
        .child(
            div()
                .size(px(CHECKBOX))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(t.shape.inner_radius().max(3.)))
                .border(px(t.shape.border_width))
                .border_color(if on { p.primary } else { p.border })
                .when(on, |d| {
                    d.bg(p.primary).child(
                        icon("icons/check.svg", p.primary_foreground).size(px(CHECKBOX - 4.)),
                    )
                }),
        )
}

impl Render for AudioPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let snap = store(cx).read(cx).snapshot.clone();
        let boost = settings_store::settings(cx).audio_boost;
        let mut body = div()
            .id("audio-lists")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(t.shape.gap));

        if degraded(&snap) {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(t.palette.muted_foreground)
                    .child("PipeWire/PulseAudio not running"),
            );
        } else {
            for (target, slider) in MASTER.into_iter().zip(&self.master) {
                let Some(d) = snap.default_device(target) else {
                    continue;
                };
                let (id, icon_path) = match target {
                    Target::Speaker => ("master-speaker", level_icon(&snap)),
                    Target::Mic if d.muted => ("master-mic", "icons/mic-off.svg"),
                    Target::Mic => ("master-mic", "icons/mic.svg"),
                };
                body = body.child(master_row(&t, id, target, icon_path, slider, d.volume));
            }
            body = body
                .children(device_rows(
                    &t,
                    "Output",
                    "sink",
                    Kind::Sink,
                    &snap.sinks,
                    snap.default_sink.as_deref(),
                ))
                .children(device_rows(
                    &t,
                    "Input",
                    "source",
                    Kind::Source,
                    &snap.sources,
                    snap.default_source.as_deref(),
                ));
            if !snap.streams.is_empty() {
                body = body.child(menu_label(&t, "Apps"));
                for st in &snap.streams {
                    body = body.child(self.app_row(&t, &snap, st, cx));
                }
            }
        }

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(t.shape.gap))
            .child(body)
            .child(boost_row(&t, boost))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink(index: u32, description: &str) -> Device {
        Device {
            index,
            name: format!("sink{index}"),
            description: description.into(),
            icon: None,
            volume: 1.0,
            muted: false,
            channels: 2,
        }
    }

    #[test]
    fn move_targets_mark_current() {
        let snap = Snapshot {
            sinks: vec![sink(1, "Speakers"), sink(2, "WH-1000XM4")],
            ..Snapshot::default()
        };
        let stream = Stream {
            index: 9,
            sink: 2,
            app_name: "app".into(),
            icon: None,
            volume: 1.0,
            muted: false,
            corked: false,
        };
        assert_eq!(
            move_targets(&snap, &stream),
            vec![
                (1, "Speakers".to_string(), false),
                (2, "WH-1000XM4".to_string(), true)
            ]
        );
    }
}
