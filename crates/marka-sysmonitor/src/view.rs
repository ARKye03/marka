use std::{
    io,
    sync::Arc,
    time::{Duration, SystemTime},
};

use gpui::{
    AnyElement, Context, Div, Hsla, IntoElement, Render, SharedString, Subscription, Task, Window,
    div, prelude::*, px,
};
use marka_i18n::{Msg, tr};
use marka_sysmonitor::{History, Memory, Raw, Sample, between, size, speed};
use marka_ui::settings_store::SettingsStore;
use marka_ui::theme::{ActiveTheme, Theme};
use marka_ui::widgets::tabular_figures;

use crate::graph::graph;

const INTERVAL: Duration = Duration::from_secs(1);
/// A longer pause between readings would be drawn as if it were one second.
const MAX_GAP: Duration = Duration::from_secs(5);
const GRAPH_H: f32 = 88.;
const CORE_GRAPH_H: f32 = 32.;
const CORE_MIN_W: f32 = 80.;
/// Keeps the noise of an idle network from filling the graph. In bytes per second.
const MIN_NETWORK_SCALE: f32 = 100. * 1024.;

pub struct Reading {
    pub raw: Raw,
    /// `Raw::at` stands still while the machine sleeps, so only this shows that it did.
    pub wall: SystemTime,
}

pub type Reader = Arc<dyn Fn() -> io::Result<Reading> + Send + Sync>;

pub struct Monitor {
    history: History,
    last: Option<Reading>,
    failing: bool,
    _sampling: Task<()>,
    _language: Subscription,
}

impl Monitor {
    pub fn new(reader: Reader, window: &mut Window, cx: &mut Context<Self>) -> Self {
        window.set_window_title(tr(Msg::SysmonitorTitle));
        let language = cx.observe_global_in::<SettingsStore>(window, |_, window, _| {
            window.set_window_title(tr(Msg::SysmonitorTitle));
        });
        let sampling = cx.spawn(async move |this, cx| {
            loop {
                let reader = reader.clone();
                let read = cx.background_spawn(async move { reader() }).await;
                let updated = this.update(cx, |this, cx| {
                    if let Some(e) = this.record(read) {
                        log::warn!("cannot read the system figures: {e}");
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
                cx.background_executor().timer(INTERVAL).await;
            }
        });
        Self {
            history: History::default(),
            last: None,
            failing: false,
            _sampling: sampling,
            _language: language,
        }
    }

    /// Returns the error to report: only the first of several in a row.
    fn record(&mut self, read: io::Result<Reading>) -> Option<io::Error> {
        let now = match read {
            Ok(now) => now,
            Err(e) => return (!std::mem::replace(&mut self.failing, true)).then_some(e),
        };
        self.failing = false;
        if let Some(last) = &self.last {
            let awake = now.raw.at.saturating_duration_since(last.raw.at);
            let wall = now.wall.duration_since(last.wall).unwrap_or_default();
            if awake.max(wall) > MAX_GAP {
                self.history = History::default();
            } else {
                self.history.push(between(&last.raw, &now.raw));
            }
        }
        self.last = Some(now);
        None
    }

    fn cpu(&self, t: &Theme, columns: u16) -> impl IntoElement {
        let primary = t.palette.primary;
        let latest = self.history.latest();
        // The highest core can go offline; its graph stays while it has something to show.
        let cores = self.history.series(|s| s.cores.len() as f32);
        let cores = cores.into_iter().fold(0., f32::max) as usize;
        let core = |n: usize| {
            let usage = move |s: &Sample| s.cores.get(n).copied().unwrap_or(0.);
            div()
                .debug_selector(move || format!("core-{n}"))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(framed(
                    t,
                    CORE_GRAPH_H,
                    vec![(self.history.series(usage), primary)],
                    1.,
                ))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .text_xs()
                        .text_color(t.palette.muted_foreground)
                        .child(n.to_string())
                        .children(latest.map(|s| percent(usage(s)))),
                )
        };
        section(
            t,
            "cpu",
            Msg::SysmonitorCpu,
            latest.map(|s| percent(s.cpu).into_any_element()),
        )
        .child(framed(
            t,
            GRAPH_H,
            vec![(self.history.series(|s| s.cpu), primary)],
            1.,
        ))
        .when(cores > 0, |d| {
            d.child(
                div()
                    .grid()
                    .grid_cols(columns.min(cores as u16))
                    .gap(px(t.shape.gap))
                    .children((0..cores).map(core)),
            )
        })
    }

    fn memory(
        &self,
        t: &Theme,
        selector: &'static str,
        title: Msg,
        figures: fn(&Memory) -> (u64, u64),
    ) -> impl IntoElement {
        let values = self.history.series(|s| {
            let (used, total) = figures(&s.mem);
            if total == 0 {
                return 0.;
            }
            (used as f64 / total as f64) as f32
        });
        let latest = self.history.latest().map(|s| {
            let (used, total) = figures(&s.mem);
            format!("{} / {}", size(used), size(total)).into_any_element()
        });
        section(t, selector, title, latest).child(framed(
            t,
            GRAPH_H,
            vec![(values, t.palette.primary)],
            1.,
        ))
    }

    fn network(&self, t: &Theme) -> impl IntoElement {
        let p = t.palette;
        let down = self.history.series(|s| s.down as f32);
        let up = self.history.series(|s| s.up as f32);
        let scale = scale_of_network(&down, &up);
        let latest = self.history.latest().map(|s| {
            div()
                .flex()
                .flex_wrap()
                .justify_end()
                .gap_x(px(2. * t.shape.gap))
                .child(legend(p.primary, Msg::SysmonitorDownload, s.down))
                .child(legend(p.muted_foreground, Msg::SysmonitorUpload, s.up))
                .into_any_element()
        });
        section(t, "network", Msg::SysmonitorNetwork, latest).child(framed(
            t,
            GRAPH_H,
            vec![(up, p.muted_foreground), (down, p.primary)],
            scale,
        ))
    }
}

impl Render for Monitor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let p = t.palette;
        let (padding, gap) = (2. * t.shape.padding, t.shape.gap);
        let width = f32::from(window.viewport_size().width) - 2. * padding;
        let columns = ((width + gap) / (CORE_MIN_W + gap)).max(1.) as u16;
        let has_swap = self.history.latest().is_some_and(|s| s.mem.swap_total > 0);
        div()
            .id("sysmonitor")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2. * gap))
            .p(px(padding))
            .bg(p.background.alpha(1.))
            .text_color(p.foreground)
            .text_sm()
            .font_features(tabular_figures())
            .when_some(t.font.clone(), |d, f| d.font_family(f))
            .child(self.cpu(t, columns))
            .child(self.memory(t, "memory", Msg::SysmonitorMemory, |m| (m.used, m.total)))
            .when(has_swap, |d| {
                d.child(self.memory(t, "swap", Msg::SysmonitorSwap, |m| {
                    (m.swap_used, m.swap_total)
                }))
            })
            .child(self.network(t))
    }
}

fn section(t: &Theme, selector: &'static str, title: Msg, value: Option<AnyElement>) -> Div {
    div()
        .debug_selector(|| selector.into())
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(t.shape.gap))
        .child(
            div()
                .flex()
                .justify_between()
                .gap(px(t.shape.gap))
                .child(tr(title))
                .children(value),
        )
}

fn framed(t: &Theme, height: f32, lines: Vec<(Vec<f32>, Hsla)>, max: f32) -> impl IntoElement {
    div()
        .w_full()
        .h(px(height))
        .overflow_hidden()
        .rounded(px(t.shape.inner_radius()))
        .border(px(t.shape.border_width))
        .border_color(t.palette.border)
        .bg(t.palette.surface)
        .py(px(1.))
        .child(graph(lines, max))
}

fn legend(color: Hsla, label: Msg, bytes_per_s: f64) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(div().size(px(8.)).rounded_full().bg(color))
        .child(tr(label))
        .child(speed(bytes_per_s))
}

fn percent(fraction: f32) -> SharedString {
    format!("{}%", (fraction * 100.).round()).into()
}

fn scale_of_network(down: &[f32], up: &[f32]) -> f32 {
    down.iter()
        .chain(up)
        .copied()
        .fold(MIN_NETWORK_SCALE, f32::max)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, VecDeque};
    use std::sync::Mutex;
    use std::time::Instant;

    use gpui::{Entity, TestAppContext, VisualTestContext};
    use marka_i18n::{Lang, with_lang};
    use marka_settings::{Mode, Settings};
    use marka_sysmonitor::CpuTicks;
    use marka_ui::settings_store::{self, SettingsStore};
    use marka_ui::theme;

    use super::*;

    #[derive(Clone)]
    struct Machine {
        readings: Arc<Mutex<VecDeque<io::Result<Reading>>>>,
        start: (Instant, SystemTime),
        cores: u64,
        swap_total: u64,
    }

    impl Machine {
        fn new() -> Self {
            Self {
                readings: Arc::default(),
                start: (Instant::now(), SystemTime::UNIX_EPOCH),
                cores: 2,
                swap_total: 0,
            }
        }

        /// Every core is busy half of the time.
        fn reads(&self, awake: u64, asleep: u64) {
            let ticks = CpuTicks {
                busy: 100 + awake * 50,
                idle: 100 + awake * 50,
            };
            let raw = Raw {
                cpus: vec![ticks; self.cores as usize + 1],
                mem: Memory {
                    total: 1000,
                    used: 500,
                    swap_total: self.swap_total,
                    swap_used: self.swap_total / 2,
                },
                net: BTreeMap::new(),
                at: self.start.0 + Duration::from_secs(awake),
            };
            let wall = self.start.1 + Duration::from_secs(awake + asleep);
            self.push(Ok(Reading { raw, wall }));
        }

        fn fails(&self) {
            self.push(Err(io::ErrorKind::InvalidData.into()));
        }

        fn push(&self, reading: io::Result<Reading>) {
            self.readings.lock().unwrap().push_back(reading);
        }

        fn open(&self, cx: &mut TestAppContext) -> (Entity<Monitor>, VisualTestContext) {
            cx.update(|cx| {
                theme::apply(cx, theme::builtin(), Mode::Dark);
                cx.set_global(SettingsStore::in_memory(
                    Settings::default(),
                    "".into(),
                    None,
                    "".into(),
                ));
            });
            let readings = self.readings.clone();
            let reader: Reader = Arc::new(move || {
                let next = readings.lock().unwrap().pop_front();
                next.unwrap_or_else(|| Err(io::ErrorKind::UnexpectedEof.into()))
            });
            let (view, cx) = cx.add_window_view(|window, cx| Monitor::new(reader, window, cx));
            cx.run_until_parked();
            (view, cx)
        }
    }

    fn tick(cx: &mut VisualTestContext) {
        cx.advance_clock(Duration::from_secs(1));
        cx.run_until_parked_with_frame();
    }

    fn cpu(view: &Entity<Monitor>, cx: &mut VisualTestContext) -> Vec<f32> {
        view.read_with(cx, |view, _| view.history.series(|s| s.cpu))
    }

    #[gpui::test]
    fn two_readings_make_a_sample(cx: &mut TestAppContext) {
        let machine = Machine::new();
        machine.reads(0, 0);
        machine.reads(1, 0);
        let (view, mut cx) = machine.open(cx);
        assert!(cpu(&view, &mut cx).is_empty());
        assert!(cx.debug_bounds("cpu").is_some());
        assert!(cx.debug_bounds("core-0").is_none());
        tick(&mut cx);
        assert_eq!(cpu(&view, &mut cx), [0.5]);
        assert!(cx.debug_bounds("core-1").is_some());
        assert!(cx.debug_bounds("core-2").is_none());
    }

    #[gpui::test]
    fn errors_keep_the_old_values(cx: &mut TestAppContext) {
        let machine = Machine::new();
        machine.reads(0, 0);
        machine.reads(1, 0);
        machine.fails();
        machine.reads(3, 0);
        let (view, mut cx) = machine.open(cx);
        tick(&mut cx);
        tick(&mut cx);
        assert_eq!(cpu(&view, &mut cx), [0.5]);
        assert!(cx.debug_bounds("core-0").is_some());
        tick(&mut cx);
        assert_eq!(cpu(&view, &mut cx), [0.5, 0.5]);
    }

    #[gpui::test]
    fn only_the_first_error_in_a_row_is_reported(cx: &mut TestAppContext) {
        let (view, mut cx) = Machine::new().open(cx);
        let machine = Machine::new();
        machine.reads(0, 0);
        machine.fails();
        machine.fails();
        machine.reads(3, 0);
        machine.fails();
        let reported: Vec<bool> = machine
            .readings
            .lock()
            .unwrap()
            .drain(..)
            .map(|read| view.update(&mut cx, |view, _| view.record(read).is_some()))
            .collect();
        assert_eq!(reported, [false, true, false, false, true]);
    }

    #[gpui::test]
    fn sleeping_clears_the_history(cx: &mut TestAppContext) {
        let machine = Machine::new();
        machine.reads(0, 0);
        machine.reads(1, 0);
        machine.reads(2, 3600);
        machine.reads(3, 3600);
        let (view, mut cx) = machine.open(cx);
        tick(&mut cx);
        assert_eq!(cpu(&view, &mut cx).len(), 1);
        tick(&mut cx);
        assert!(cpu(&view, &mut cx).is_empty());
        tick(&mut cx);
        assert_eq!(cpu(&view, &mut cx).len(), 1);
    }

    #[gpui::test]
    fn no_swap(cx: &mut TestAppContext) {
        let machine = Machine::new();
        machine.reads(0, 0);
        machine.reads(1, 0);
        let (_, mut cx) = machine.open(cx);
        tick(&mut cx);
        assert!(cx.debug_bounds("memory").is_some());
        assert!(cx.debug_bounds("swap").is_none());
    }

    #[gpui::test]
    fn swap_is_shown(cx: &mut TestAppContext) {
        let machine = Machine {
            swap_total: 100,
            ..Machine::new()
        };
        machine.reads(0, 0);
        machine.reads(1, 0);
        let (_, mut cx) = machine.open(cx);
        tick(&mut cx);
        assert!(cx.debug_bounds("swap").is_some());
    }

    #[gpui::test]
    fn many_cores_wrap_inside_the_window(cx: &mut TestAppContext) {
        let machine = Machine {
            cores: 64,
            ..Machine::new()
        };
        machine.reads(0, 0);
        machine.reads(1, 0);
        let (_, mut cx) = machine.open(cx);
        cx.simulate_resize(gpui::size(px(400.), px(300.)));
        tick(&mut cx);
        let first = cx.debug_bounds("core-0").unwrap();
        let last = cx.debug_bounds("core-63").unwrap();
        assert!(first.size.width >= px(60.), "{first:?}");
        assert!(last.right() <= px(400.), "{last:?}");
        assert!(last.top() > first.bottom(), "{last:?}");
        let network = cx.debug_bounds("network").unwrap();
        assert!(network.top() >= last.bottom(), "{network:?}");
    }

    #[gpui::test]
    fn title_follows_the_language(cx: &mut TestAppContext) {
        let (_, mut cx) = Machine::new().open(cx);
        assert_eq!(cx.window_title().as_deref(), Some("System Monitor"));
        with_lang(Lang::Es, || {
            cx.update(|_, cx| settings_store::preview(cx, |_| {}));
            cx.run_until_parked();
        });
        assert_eq!(cx.window_title().as_deref(), Some("Monitor del sistema"));
    }

    #[test]
    fn scale_of_network_is_the_top_speed_or_100_kib() {
        let idle = 100. * 1024.;
        assert_eq!(scale_of_network(&[], &[]), idle);
        assert_eq!(scale_of_network(&[10.], &[20.]), idle);
        assert_eq!(scale_of_network(&[1e6, 3e6], &[2e6]), 3e6);
        assert_eq!(scale_of_network(&[1.], &[2e6, 1.]), 2e6);
    }
}
