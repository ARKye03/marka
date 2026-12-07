use gpui::{
    App, Context, IntoElement, Render, SharedString, Subscription, Window, div, prelude::*, px,
};
use marka_i18n::{Msg, tr, trf};
use marka_settings::UnitKind;
use marka_system::uwsm::{self, SERVICES, Session};
use marka_system::{BUS_TIMEOUT, bounded};
use marka_ui::segmented::segmented;
use marka_ui::settings_store::{self, SettingsStore};
use marka_ui::theme::ActiveTheme;
use marka_ui::widgets::{checkbox_row, icon};
use zbus::Connection;

use super::label;

pub(crate) fn set_launch(cx: &mut App, on: bool) {
    settings_store::update(cx, |s| s.uwsm.launch = on);
}

pub(crate) fn set_unit(cx: &mut App, unit: UnitKind) {
    settings_store::update(cx, |s| s.uwsm.unit = unit);
}

async fn read_units(conn: &Connection) -> Vec<bool> {
    let mut out = Vec::new();
    for unit in SERVICES {
        out.push(
            bounded(BUS_TIMEOUT, uwsm::unit_enabled(conn, unit))
                .await
                .inspect_err(|e| log::warn!("{unit}: read enablement: {e}"))
                .unwrap_or(false),
        );
    }
    out
}

enum Failure {
    Unit(String),
    Default(String),
}

pub(crate) struct SessionPage {
    started: bool,
    conn: Option<Connection>,
    active: bool,
    units: Vec<bool>,
    sessions: Vec<Session>,
    default: Option<String>,
    autostart: bool,
    error: Option<Failure>,
    _sub: Subscription,
}

impl SessionPage {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            started: false,
            conn: None,
            active: false,
            units: vec![false; SERVICES.len()],
            sessions: vec![],
            default: None,
            autostart: false,
            error: None,
            _sub: cx.observe_global::<SettingsStore>(|_, cx| cx.notify()),
        }
    }

    pub(crate) fn start(&mut self, cx: &mut Context<Self>) {
        if self.started {
            return;
        }
        self.started = true;
        let (config_home, config, data) = uwsm::xdg_dirs();
        self.sessions = uwsm::sessions(&data);
        self.default = uwsm::default_id(&config, &data);
        self.autostart = config_home.join("autostart/marka.desktop").exists();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let conn = match bounded(BUS_TIMEOUT, Connection::session()).await {
                Ok(c) => c,
                Err(e) => {
                    log::warn!("session bus unavailable: {e}");
                    return;
                }
            };
            let active = uwsm::session_active(&conn).await;
            let units = read_units(&conn).await;
            this.update(cx, |page, cx| {
                page.conn = Some(conn);
                page.active = active;
                page.units = units;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn toggle(&mut self, i: usize, on: bool, cx: &mut Context<Self>) {
        let Some(conn) = self.conn.clone() else {
            return;
        };
        let unit = SERVICES[i];
        cx.spawn(async move |this, cx| {
            let res = bounded(BUS_TIMEOUT, uwsm::set_unit_enabled(&conn, unit, on)).await;
            let units = read_units(&conn).await;
            this.update(cx, |page, cx| {
                page.units = units;
                page.error = res.err().map(|e| Failure::Unit(format!("{unit}: {e}")));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn pick(&mut self, id: String, cx: &mut Context<Self>) {
        match uwsm::set_default_id(&uwsm::xdg_dirs().0, &id) {
            Ok(()) => {
                self.default = Some(id);
                self.error = None;
            }
            Err(e) => self.error = Some(Failure::Default(e.to_string())),
        }
        cx.notify();
    }
}

impl Render for SessionPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let (p, s) = (t.palette, t.shape);
        let u = settings_store::settings(cx).uwsm.clone();
        let launch = u.launch;
        let hint = |text: &'static str| {
            div()
                .flex_none()
                .text_xs()
                .text_color(p.muted_foreground)
                .child(text)
        };
        let item = |k, text: &'static str| (k, "icons/power.svg", SharedString::from(text));
        let page = cx.entity();
        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(s.gap))
            .child(checkbox_row(
                &t,
                "uwsm-launch",
                tr(Msg::PrefsSessionLaunch),
                launch,
                move |cx| set_launch(cx, !launch),
            ))
            .child(label(&t, tr(Msg::PrefsSessionUnitType)))
            .child(div().when(!launch, |d| d.opacity(0.5)).child(segmented(
                &t,
                "uwsm-unit",
                vec![
                    item(UnitKind::Scope, "Scope"),
                    item(UnitKind::Service, "Service"),
                ],
                Some(u.unit),
                move |k, _, cx| {
                    if launch {
                        set_unit(cx, k);
                    }
                },
            )));
        if !self.active {
            col = col.child(hint(tr(Msg::PrefsSessionLaunchHint)));
        }
        col = col.child(label(&t, tr(Msg::PrefsSessionDefaultCompositor)));
        for session in &self.sessions {
            let current = self.default.as_deref() == Some(session.id.as_str());
            let id = session.id.clone();
            col = col.child(
                div()
                    .id(SharedString::from(session.id.clone()))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(s.padding))
                    .py(px(s.gap))
                    .rounded(px(s.radius))
                    .cursor_pointer()
                    .text_sm()
                    .map(|d| {
                        if current {
                            d.bg(p.primary).text_color(p.primary_foreground)
                        } else {
                            d.hover(|s| s.bg(p.foreground.opacity(0.12)))
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.pick(id.clone(), cx)))
                    .child(session.name.clone())
                    .when(current, |d| {
                        d.child(icon("icons/check.svg", p.primary_foreground).size(px(14.)))
                    }),
            );
        }
        col = col.child(label(&t, tr(Msg::PrefsSessionStartAtLogin)));
        for (i, unit) in SERVICES.iter().enumerate() {
            let on = self.units.get(i).copied().unwrap_or(false);
            let page = page.clone();
            col = col.child(checkbox_row(&t, *unit, *unit, on, move |cx| {
                page.update(cx, |this, cx| this.toggle(i, !on, cx));
            }));
        }
        if !self.active {
            col = col.child(hint(tr(Msg::PrefsSessionLoginHint)));
        }
        if self.units.first() == Some(&true) && self.autostart {
            col = col.child(hint(tr(Msg::PrefsSessionAutostartHint)));
        }
        col.children(self.error.as_ref().map(|e| {
            let text = match e {
                Failure::Unit(text) => text.clone(),
                Failure::Default(e) => trf(Msg::PrefsSessionDefaultError, &[("error", e)]),
            };
            div()
                .flex_none()
                .text_xs()
                .text_color(p.destructive)
                .child(text)
        }))
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use marka_settings::{Settings, UnitKind};

    use super::*;
    use crate::nav::{Group, Section};
    use crate::pages::test_util::init;

    #[gpui::test]
    fn set_launch_saves(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            init(cx, dir.path());
            set_launch(cx, false);
        });
        assert!(
            !Settings::load(&dir.path().join("settings.toml"))
                .uwsm
                .launch
        );
    }

    #[gpui::test]
    fn set_unit_saves(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            init(cx, dir.path());
            set_unit(cx, UnitKind::Service);
        });
        assert_eq!(
            Settings::load(&dir.path().join("settings.toml")).uwsm.unit,
            UnitKind::Service
        );
    }

    #[test]
    fn session_section_in_system_group() {
        assert_eq!(Section::Session.group(), Group::System);
    }
}
