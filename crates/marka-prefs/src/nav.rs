use marka_i18n::{Msg, tr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    Personalize,
    System,
    Services,
}

impl Group {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Group::Personalize => tr(Msg::PrefsNavPersonalize),
            Group::System => tr(Msg::PrefsNavSystem),
            Group::Services => tr(Msg::PrefsNavServices),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Section {
    Appearance,
    Wallpaper,
    Bar,
    Dock,
    Display,
    Lock,
    Idle,
    Picker,
    Sound,
    Notifications,
    Binds,
    Session,
    Clipboard,
    Calendar,
}

impl Section {
    pub(crate) const ALL: [Section; 14] = [
        Section::Appearance,
        Section::Wallpaper,
        Section::Bar,
        Section::Dock,
        Section::Display,
        Section::Lock,
        Section::Idle,
        Section::Picker,
        Section::Sound,
        Section::Notifications,
        Section::Binds,
        Section::Session,
        Section::Clipboard,
        Section::Calendar,
    ];

    pub(crate) fn label(self) -> &'static str {
        tr(match self {
            Section::Appearance => Msg::PrefsNavAppearance,
            Section::Wallpaper => Msg::PrefsNavWallpaper,
            Section::Bar => Msg::PrefsNavBar,
            Section::Dock => Msg::PrefsNavDock,
            Section::Display => Msg::PrefsNavDisplay,
            Section::Lock => Msg::PrefsNavLock,
            Section::Idle => Msg::PrefsNavIdle,
            Section::Picker => Msg::PrefsNavPicker,
            Section::Sound => Msg::PrefsNavSound,
            Section::Notifications => Msg::NotificationsTitle,
            Section::Binds => Msg::PrefsNavBinds,
            Section::Session => Msg::PrefsNavSession,
            Section::Clipboard => Msg::QuickmenuClipboard,
            Section::Calendar => Msg::PrefsNavCalendar,
        })
    }

    pub(crate) fn icon(self) -> &'static str {
        match self {
            Section::Appearance => "icons/sun.svg",
            Section::Wallpaper => "icons/image.svg",
            Section::Bar => "icons/browser.svg",
            Section::Dock => "icons/apps.svg",
            Section::Display => "icons/brightness.svg",
            Section::Lock => "icons/lock.svg",
            Section::Idle => "icons/moon.svg",
            Section::Picker => "icons/pipette.svg",
            Section::Sound => "icons/volume.svg",
            Section::Notifications => "icons/bell.svg",
            Section::Binds => "icons/keyboard.svg",
            Section::Session => "icons/power.svg",
            Section::Clipboard => "icons/clipboard.svg",
            Section::Calendar => "icons/calendar.svg",
        }
    }

    pub(crate) fn group(self) -> Group {
        match self {
            Section::Appearance | Section::Wallpaper | Section::Bar | Section::Dock => {
                Group::Personalize
            }
            Section::Display
            | Section::Lock
            | Section::Idle
            | Section::Picker
            | Section::Sound
            | Section::Notifications
            | Section::Binds
            | Section::Session => Group::System,
            Section::Clipboard | Section::Calendar => Group::Services,
        }
    }
}

/// Sections in sidebar order, split into consecutive groups.
pub(crate) fn grouped() -> Vec<(Group, Vec<Section>)> {
    let mut out: Vec<(Group, Vec<Section>)> = Vec::new();
    for s in Section::ALL {
        match out.last_mut() {
            Some((g, items)) if *g == s.group() => items.push(s),
            _ => out.push((s.group(), vec![s])),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_grouped_in_order() {
        use Section::*;
        assert_eq!(
            grouped(),
            vec![
                (Group::Personalize, vec![Appearance, Wallpaper, Bar, Dock]),
                (
                    Group::System,
                    vec![
                        Display,
                        Lock,
                        Idle,
                        Picker,
                        Sound,
                        Notifications,
                        Binds,
                        Session
                    ]
                ),
                (Group::Services, vec![Clipboard, Calendar]),
            ]
        );
        assert_eq!(Group::Personalize.label(), "PERSONALIZE");
        assert_eq!(Group::System.label(), "SYSTEM");
        assert_eq!(Group::Services.label(), "SERVICES");
    }

    #[test]
    fn labels_follow_language() {
        marka_i18n::with_lang(marka_i18n::Lang::Es, || {
            assert_eq!(Section::Session.label(), "Sesión");
            assert_eq!(Section::Notifications.label(), "Notificaciones");
            assert_eq!(Section::Calendar.label(), "Calendario");
            assert_eq!(Group::Personalize.label(), "PERSONALIZAR");
        });
        assert_eq!(Section::Session.label(), "Session");
    }
}
