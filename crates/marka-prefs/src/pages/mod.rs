pub(crate) mod appearance;
pub(crate) mod bar;
pub(crate) mod binds;
pub(crate) mod calendar;
pub(crate) mod clipboard;
pub(crate) mod display;
pub(crate) mod dock;
pub(crate) mod idle;
pub(crate) mod lock;
pub(crate) mod notifications;
pub(crate) mod picker;
pub(crate) mod session;
pub(crate) mod sound;
pub(crate) mod wallpaper;

use gpui::{AnyElement, App, Div, ElementId, Entity, IntoElement, Stateful, div, prelude::*, px};
use marka_ui::slider::Slider;
use marka_ui::theme::{Theme, ThemeDef};
use marka_ui::widgets::icon_button_state;

use self::binds::BindsPage;
use self::calendar::CalendarPage;
use self::clipboard::ClipPage;
use self::idle::IdlePage;
use self::lock::LockPage;
use self::session::SessionPage;
use self::wallpaper::WallPage;

use crate::nav::Section;

#[allow(clippy::too_many_arguments)]
pub(crate) fn render(
    section: Section,
    themes: &[ThemeDef],
    night: &Entity<Slider>,
    wall: &Entity<WallPage>,
    clip: &Entity<ClipPage>,
    calendar: &Entity<CalendarPage>,
    binds: &Entity<BindsPage>,
    lock: &Entity<LockPage>,
    idle: &Entity<IdlePage>,
    session: &Entity<SessionPage>,
    t: &Theme,
    cx: &App,
) -> AnyElement {
    match section {
        Section::Appearance => appearance::render(themes, t, cx).into_any_element(),
        Section::Bar => bar::render(t, cx).into_any_element(),
        Section::Dock => dock::render(t, cx).into_any_element(),
        Section::Display => display::render(t, night, cx).into_any_element(),
        Section::Lock => lock.clone().into_any_element(),
        Section::Idle => idle.clone().into_any_element(),
        Section::Picker => picker::render(t, cx).into_any_element(),
        Section::Sound => sound::render(t, cx).into_any_element(),
        Section::Notifications => notifications::render(t, cx).into_any_element(),
        Section::Wallpaper => wall.clone().into_any_element(),
        Section::Clipboard => clip.clone().into_any_element(),
        Section::Calendar => calendar.clone().into_any_element(),
        Section::Binds => binds.clone().into_any_element(),
        Section::Session => session.clone().into_any_element(),
    }
}

pub(crate) fn label(t: &Theme, text: &'static str) -> impl IntoElement {
    div()
        .flex_none()
        .text_xs()
        .text_color(t.palette.muted_foreground)
        .child(text)
}

pub(crate) fn text_button(
    t: &Theme,
    id: impl Into<ElementId>,
    icon: &'static str,
    text: &'static str,
    enabled: bool,
) -> Stateful<Div> {
    icon_button_state(t, id, icon, false, !enabled)
        .flex_none()
        .gap(px(t.shape.padding))
        .pr(px(t.shape.padding * 2.))
        .text_sm()
        .child(text)
}

#[cfg(test)]
pub(crate) mod test_util {
    use gpui::App;
    use marka_settings::Mode;
    use marka_ui::{settings_store, theme};

    pub(crate) fn init(cx: &mut App, dir: &std::path::Path) {
        settings_store::init(cx, dir.join("settings.toml"), dir.join("dock.json"));
        theme::apply(cx, theme::builtin(), Mode::Dark);
    }
}
