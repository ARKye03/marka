#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    Personalize,
    System,
    Services,
}

impl Group {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Group::Personalize => "PERSONALIZE",
            Group::System => "SYSTEM",
            Group::Services => "SERVICES",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Section {
    Appearance,
    Wallpaper,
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
}

impl Section {
    pub(crate) const ALL: [Section; 12] = [
        Section::Appearance,
        Section::Wallpaper,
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
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Section::Appearance => "Appearance",
            Section::Wallpaper => "Wallpaper",
            Section::Dock => "Dock",
            Section::Display => "Display",
            Section::Lock => "Lock",
            Section::Idle => "Idle",
            Section::Picker => "Colour picker",
            Section::Sound => "Sound",
            Section::Notifications => "Notifications",
            Section::Binds => "Keybinds",
            Section::Session => "Session",
            Section::Clipboard => "Clipboard",
        }
    }

    pub(crate) fn icon(self) -> &'static str {
        match self {
            Section::Appearance => "icons/sun.svg",
            Section::Wallpaper => "icons/image.svg",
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
        }
    }

    pub(crate) fn group(self) -> Group {
        match self {
            Section::Appearance | Section::Wallpaper | Section::Dock => Group::Personalize,
            Section::Display
            | Section::Lock
            | Section::Idle
            | Section::Picker
            | Section::Sound
            | Section::Notifications
            | Section::Binds
            | Section::Session => Group::System,
            Section::Clipboard => Group::Services,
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
                (Group::Personalize, vec![Appearance, Wallpaper, Dock]),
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
                (Group::Services, vec![Clipboard]),
            ]
        );
        assert_eq!(Group::Personalize.label(), "PERSONALIZE");
        assert_eq!(Group::System.label(), "SYSTEM");
        assert_eq!(Group::Services.label(), "SERVICES");
    }
}
