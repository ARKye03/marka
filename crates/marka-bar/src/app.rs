use gpui::{
    App, Context, Empty, Entity, IntoElement, Render, SharedString, WeakEntity, Window, canvas,
    div, prelude::*, px,
};
use marka_apps::{AppEntry, Matcher};
use marka_compositor::Window as AppWindow;
use marka_i18n::{Msg, tr};
use marka_runner::AppIndex;
use marka_ui::{theme::ActiveTheme, widgets::pill};

use crate::{
    app_menu::{self, AppMenu, Target},
    store::CompositorStore,
};

const NAME_MAX_W: f32 = 160.;

/// The focused app's name; clicking it opens the app menu.
pub(crate) struct AppName {
    pub store: Entity<CompositorStore>,
    matcher: Matcher,
    /// Left edge in the bar, so the menu opens under it; less when the menu would not fit.
    pub left: f32,
    /// While it lives, its target's name is shown: opening it can take focus off the app.
    menu: WeakEntity<AppMenu>,
}

impl AppName {
    pub fn new(store: Entity<CompositorStore>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        // The index is only set after the bar opens, so the first pass may find none.
        cx.observe_global::<AppIndex>(|this, cx| {
            this.matcher = matcher(cx);
            cx.notify();
        })
        .detach();
        Self {
            store,
            matcher: matcher(cx),
            left: 0.,
            menu: WeakEntity::new_invalid(),
        }
    }

    pub fn name(&self, cx: &App) -> Option<SharedString> {
        if let Some(menu) = self.menu.upgrade() {
            return Some(menu.read(cx).target.name.clone());
        }
        let state = &self.store.read(cx).state;
        state
            .active_id
            .is_some()
            .then(|| app_name(state.active_class.as_deref(), &self.matcher))
    }

    pub fn target(&self, active_id: &str, windows: &[AppWindow]) -> Option<Target> {
        app_menu::target(active_id, windows, &self.matcher)
    }

    pub fn menu_opened(&mut self, menu: &Entity<AppMenu>, cx: &mut Context<Self>) {
        self.menu = menu.downgrade();
        cx.observe_release(menu, |_, _, cx| cx.notify()).detach();
        cx.notify();
    }
}

impl Render for AppName {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(name) = self.name(cx) else {
            return Empty.into_any_element();
        };
        let t = cx.theme();
        let hover = t.palette.foreground.opacity(0.12);
        let gap = t.shape.gap;
        let this = cx.entity();
        let anchor = canvas(
            move |bounds, window, cx| {
                let viewport_w = f32::from(window.viewport_size().width);
                let left = app_menu::menu_left(f32::from(bounds.left()), viewport_w, gap);
                this.update(cx, |this, _| this.left = left)
            },
            |_, _, _, _| (),
        )
        .absolute()
        .size_full();
        pill(t)
            .id("app-name")
            .relative()
            .h(px(t.shape.control_height()))
            .px_2()
            .cursor_pointer()
            .hover(|s| s.bg(hover))
            .on_hover(|hovered, _, cx| app_menu::name_hovered(*hovered, cx))
            .on_click(cx.listener(|_, _, _, cx| {
                let this = cx.entity();
                // Deferred: this opens or closes a window from inside the bar's dispatch.
                cx.defer(move |cx| app_menu::toggle(this, cx));
            }))
            .child(anchor)
            .child(
                div()
                    .max_w(px(NAME_MAX_W))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(name),
            )
            .into_any_element()
    }
}

fn matcher(cx: &App) -> Matcher {
    Matcher::new(cx.try_global::<AppIndex>().map_or(&[], |i| &i.apps))
}

pub(crate) fn app_name(class: Option<&str>, matcher: &Matcher) -> SharedString {
    let class = class.unwrap_or_default();
    display_name(matcher.lookup(class, "").as_deref(), class)
}

pub(crate) fn display_name(entry: Option<&AppEntry>, class: &str) -> SharedString {
    match entry {
        Some(app) => app.name.clone().into(),
        None if class.is_empty() => SharedString::new_static(tr(Msg::DockUnknown)),
        None => class.to_owned().into(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use marka_apps::parse_entry;

    use super::*;

    fn matcher() -> Matcher {
        let src = "[Desktop Entry]\nType=Application\nName=Brave\nExec=brave\n";
        let brave = parse_entry("brave-browser", src, "Hyprland").unwrap();
        Matcher::new(&[Arc::new(brave)])
    }

    #[test]
    fn known_class_uses_entry_name() {
        assert_eq!(app_name(Some("brave-browser"), &matcher()), "Brave");
    }

    #[test]
    fn unknown_class_is_shown_as_is() {
        assert_eq!(app_name(Some("my.tool"), &matcher()), "my.tool");
    }

    #[test]
    fn missing_class_is_unknown() {
        assert_eq!(app_name(None, &matcher()), tr(Msg::DockUnknown));
    }
}
