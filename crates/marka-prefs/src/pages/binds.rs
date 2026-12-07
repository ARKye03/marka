use std::path::{Path, PathBuf};

use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, Render, Window, div, prelude::*, px,
};
use marka_compositor::{Compositor, Kind};
use marka_i18n::{Msg, tr, trf};
use marka_settings::hypr::{self, Bind, Hyprland};
use marka_ui::input::TextInput;
use marka_ui::settings_store;
use marka_ui::theme::ActiveTheme;
use marka_ui::widgets::{checkbox_row, icon_button};

use super::{label, text_button};

/// Saved binds, or the hand-written `lua` imported when none are saved yet.
pub(crate) fn load(saved: &Hyprland, lua: &Path) -> Hyprland {
    if saved.binds.is_some() {
        return saved.clone();
    }
    match std::fs::read_to_string(lua) {
        Ok(text) => hypr::import(&text),
        Err(_) => Hyprland {
            binds: Some(vec![]),
            ..saved.clone()
        },
    }
}

/// Saves `h` to settings and regenerates `lua`; rows with blank keys are dropped.
pub(crate) fn apply(
    cx: &mut App,
    mut h: Hyprland,
    lua: &Path,
    backup: &Path,
) -> std::io::Result<()> {
    if let Some(binds) = &mut h.binds {
        binds.retain(|b| !b.keys.trim().is_empty());
    }
    let text = hypr::render(&h);
    settings_store::update(cx, |s| s.hyprland = h);
    hypr::write(lua, backup, &text)
}

pub(crate) struct Row {
    pub keys: Entity<TextInput>,
    pub command: Entity<TextInput>,
    pub release: bool,
    pub locked: bool,
    pub repeating: bool,
}

pub(crate) struct BindsPage {
    lua: PathBuf,
    hyprland: bool,
    pub rows: Vec<Row>,
    gesture: bool,
    started: bool,
    status: Option<Result<(), String>>,
}

impl Default for BindsPage {
    fn default() -> Self {
        Self::with_path(hypr::lua_path(), Compositor::detect().map(|c| c.kind()))
    }
}

impl BindsPage {
    pub(crate) fn with_path(lua: PathBuf, kind: Option<Kind>) -> Self {
        Self {
            lua,
            hyprland: kind == Some(Kind::Hyprland),
            rows: vec![],
            gesture: true,
            started: false,
            status: None,
        }
    }

    pub(crate) fn start(&mut self, cx: &mut Context<Self>) {
        if self.started || !self.hyprland {
            return;
        }
        self.started = true;
        let h = load(&settings_store::settings(cx).hyprland, &self.lua);
        self.gesture = h.overview_gesture;
        self.rows = h
            .binds
            .unwrap_or_default()
            .iter()
            .map(|b| row(b, cx))
            .collect();
        cx.notify();
    }

    pub(crate) fn add(&mut self, cx: &mut Context<Self>) {
        self.rows.push(row(&Bind::default(), cx));
        cx.notify();
    }

    pub(crate) fn remove(&mut self, i: usize, cx: &mut Context<Self>) {
        self.rows.remove(i);
        cx.notify();
    }

    pub(crate) fn collect(&self, cx: &App) -> Hyprland {
        Hyprland {
            overview_gesture: self.gesture,
            binds: Some(
                self.rows
                    .iter()
                    .map(|r| Bind {
                        keys: r.keys.read(cx).content().trim().to_string(),
                        command: r.command.read(cx).content().trim().to_string(),
                        release: r.release,
                        locked: r.locked,
                        repeating: r.repeating,
                    })
                    .collect(),
            ),
        }
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        if !self.hyprland {
            return;
        }
        let backup = marka_settings::state_dir().join("backup/marka.lua");
        let h = self.collect(cx);
        self.status = Some(match apply(cx, h, &self.lua, &backup) {
            Ok(()) => {
                cx.background_spawn(async {
                    match std::process::Command::new("hyprctl").arg("reload").output() {
                        Ok(o) if o.status.success() => {}
                        Ok(o) => {
                            log::warn!("hyprctl reload: {}", String::from_utf8_lossy(&o.stderr))
                        }
                        Err(e) => log::warn!("hyprctl reload: {e}"),
                    }
                })
                .detach();
                Ok(())
            }
            Err(e) => Err(e.to_string()),
        });
        self.start_fresh(cx);
    }

    /// Rebuilds rows from what was saved, so dropped blank rows disappear.
    fn start_fresh(&mut self, cx: &mut Context<Self>) {
        self.started = false;
        self.start(cx);
    }

    fn toggle(&mut self, i: usize, flag: fn(&mut Row) -> &mut bool, cx: &mut Context<Self>) {
        let f = flag(&mut self.rows[i]);
        *f = !*f;
        cx.notify();
    }
}

fn row(b: &Bind, cx: &mut App) -> Row {
    let input = |text: &str, placeholder: &'static str, cx: &mut App| {
        cx.new(|cx| {
            let mut i = TextInput::new(placeholder, cx);
            i.set_content(text.to_string(), cx);
            i
        })
    };
    Row {
        keys: input(&b.keys, "SUPER + V", cx),
        command: input(&b.command, "marka toggle clipboard", cx),
        release: b.release,
        locked: b.locked,
        repeating: b.repeating,
    }
}

impl Render for BindsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let (p, s) = (t.palette, t.shape);
        let this = cx.entity().downgrade();
        let field = |input: &Entity<TextInput>| {
            div()
                .min_w_0()
                .p(px(s.padding))
                .rounded(px(s.inner_radius()))
                .border(px(s.border_width))
                .border_color(p.border)
                .bg(p.surface)
                .text_sm()
                .child(input.clone())
        };
        let mut list = div().flex().flex_col().gap(px(s.gap));
        for (i, r) in self.rows.iter().enumerate() {
            let flag =
                |id: &'static str, text: &'static str, on: bool, f: fn(&mut Row) -> &mut bool| {
                    let this = this.clone();
                    checkbox_row(&t, (id, i), text, on, move |cx| {
                        this.update(cx, |page, cx| page.toggle(i, f, cx)).ok();
                    })
                };
            let del = this.clone();
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(s.padding))
                    .p(px(s.padding))
                    .rounded(px(s.radius))
                    .border(px(s.border_width))
                    .border_color(p.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(s.padding))
                            .child(field(&r.keys).flex_1())
                            .child(icon_button(
                                &t,
                                ("bind-del", i),
                                "icons/trash.svg",
                                move |_, _, cx| {
                                    del.update(cx, |page, cx| page.remove(i, cx)).ok();
                                },
                            )),
                    )
                    .child(field(&r.command))
                    .child(
                        div()
                            .flex()
                            .gap(px(s.padding))
                            .child(flag(
                                "bind-release",
                                tr(Msg::PrefsBindsOnRelease),
                                r.release,
                                |r| &mut r.release,
                            ))
                            .child(flag(
                                "bind-locked",
                                tr(Msg::PrefsBindsLocked),
                                r.locked,
                                |r| &mut r.locked,
                            ))
                            .child(flag(
                                "bind-repeat",
                                tr(Msg::PrefsBindsRepeat),
                                r.repeating,
                                |r| &mut r.repeating,
                            )),
                    ),
            );
        }
        if !self.hyprland {
            return div().child(label(&t, tr(Msg::PrefsBindsOtherCompositor)));
        }
        let gesture = this.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(s.gap))
            .child(label(&t, tr(Msg::PrefsBindsGenerated)))
            .child(checkbox_row(
                &t,
                "overview-gesture",
                tr(Msg::PrefsBindsGesture),
                self.gesture,
                move |cx| {
                    gesture
                        .update(cx, |page, cx| {
                            page.gesture = !page.gesture;
                            cx.notify();
                        })
                        .ok();
                },
            ))
            .child(list)
            .child(
                div()
                    .flex()
                    .gap(px(s.gap))
                    .child(
                        text_button(
                            &t,
                            "bind-add",
                            "icons/keyboard.svg",
                            tr(Msg::PrefsBindsAdd),
                            true,
                        )
                        .on_click(cx.listener(|page, _, _, cx| page.add(cx))),
                    )
                    .child(
                        text_button(
                            &t,
                            "bind-apply",
                            "icons/check.svg",
                            tr(Msg::PrefsBindsApply),
                            true,
                        )
                        .on_click(cx.listener(|page, _, _, cx| page.apply(cx))),
                    ),
            )
            .when_some(self.status.as_ref(), |d, status| {
                let path = self.lua.display();
                let text = match status {
                    Ok(()) => trf(Msg::PrefsBindsWrote, &[("path", &path)]),
                    Err(e) => trf(Msg::PrefsBindsWriteFailed, &[("path", &path), ("error", e)]),
                };
                d.child(div().text_xs().text_color(p.muted_foreground).child(text))
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use marka_compositor::Kind;
    use marka_settings::Settings;

    use super::*;
    use crate::pages::test_util::init;

    fn bind(keys: &str) -> Bind {
        Bind {
            keys: keys.into(),
            command: "c".into(),
            ..Bind::default()
        }
    }

    #[test]
    fn load_imports_hand_written_file_once() {
        let d = tempfile::tempdir().unwrap();
        let lua = d.path().join("marka.lua");
        std::fs::write(&lua, "hl.bind(\"A\", hl.dsp.exec_cmd(\"c\"))\n").unwrap();
        let h = load(&Hyprland::default(), &lua);
        assert_eq!(h.binds, Some(vec![bind("A")]));
        assert!(!h.overview_gesture);
        let saved = Hyprland {
            overview_gesture: true,
            binds: Some(vec![bind("B")]),
        };
        assert_eq!(load(&saved, &lua), saved);
        assert_eq!(
            load(&Hyprland::default(), &d.path().join("none.lua")).binds,
            Some(vec![])
        );
    }

    #[gpui::test]
    fn apply_saves_settings_and_writes_lua(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let lua = d.path().join("hypr/marka.lua");
        let h = Hyprland {
            overview_gesture: false,
            binds: Some(vec![bind("A"), bind("  ")]),
        };
        cx.update(|cx| {
            init(cx, d.path());
            apply(cx, h, &lua, &d.path().join("bak")).unwrap();
        });
        let saved = Settings::load(&d.path().join("settings.toml")).hyprland;
        assert_eq!(saved.binds, Some(vec![bind("A")]), "blank keys are dropped");
        let text = std::fs::read_to_string(&lua).unwrap();
        assert!(
            text.contains(r#"hl.bind("A", hl.dsp.exec_cmd("c"))"#),
            "{text}"
        );
    }

    #[gpui::test]
    fn page_edits_round_trip_through_rows(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let lua = d.path().join("marka.lua");
        std::fs::write(
            &lua,
            "hl.bind(\"A\", hl.dsp.exec_cmd(\"c\"), { release = true })\n",
        )
        .unwrap();
        let page = cx.update(|cx| {
            init(cx, d.path());
            cx.new(|_| BindsPage::with_path(lua.clone(), Some(Kind::Hyprland)))
        });
        page.update(cx, |p, cx| {
            p.start(cx);
            p.add(cx);
            p.rows[1].locked = true;
            p.rows[1].keys.update(cx, |i, cx| i.set_content("B", cx));
            p.rows[1].command.update(cx, |i, cx| i.set_content("d", cx));
            let h = p.collect(cx);
            assert_eq!(
                h.binds.unwrap(),
                vec![
                    Bind {
                        release: true,
                        ..bind("A")
                    },
                    Bind {
                        keys: "B".into(),
                        command: "d".into(),
                        locked: true,
                        ..Bind::default()
                    },
                ]
            );
            p.remove(0, cx);
            assert_eq!(p.rows.len(), 1);
        });
    }

    #[gpui::test]
    fn binds_page_inert_without_hyprland(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let lua = d.path().join("hypr/marka.lua");
        let page = cx.update(|cx| {
            init(cx, d.path());
            cx.new(|_| BindsPage::with_path(lua.clone(), Some(Kind::Fht)))
        });
        page.update(cx, |p, cx| {
            p.start(cx);
            p.apply(cx);
            assert!(p.rows.is_empty());
        });
        assert!(!lua.exists());
    }
}
