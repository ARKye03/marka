use marka_i18n::{Msg, tr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModeId {
    Clipboard,
    Windows,
    Emoji,
}

impl ModeId {
    pub(crate) const ALL: &[ModeId] = &[ModeId::Clipboard, ModeId::Windows, ModeId::Emoji];

    pub(crate) fn prefix(self) -> &'static str {
        match self {
            ModeId::Clipboard => ":c",
            ModeId::Windows => ":win",
            ModeId::Emoji => ":emo",
        }
    }

    pub(crate) fn description(self) -> &'static str {
        match self {
            ModeId::Clipboard => tr(Msg::RunnerModeClipboard),
            ModeId::Windows => tr(Msg::RunnerModeWindows),
            ModeId::Emoji => tr(Msg::RunnerModeEmoji),
        }
    }

    pub(crate) fn icon(self) -> &'static str {
        match self {
            ModeId::Clipboard => "icons/clipboard.svg",
            ModeId::Windows => "icons/capture-window.svg",
            ModeId::Emoji => "icons/emoji.svg",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    Keybind,
    Prefix,
}

/// The mode `content` switches to and what follows its prefix.
pub(crate) fn split_prefix(content: &str) -> Option<(ModeId, &str)> {
    ModeId::ALL.iter().find_map(|&mode| {
        let rest = content.strip_prefix(mode.prefix())?;
        match rest.strip_prefix(' ') {
            Some(rest) => Some((mode, rest)),
            None => rest.is_empty().then_some((mode, rest)),
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EscAction {
    Close,
    BackToSearch,
}

pub(crate) fn on_escape(origin: Origin) -> EscAction {
    match origin {
        Origin::Keybind => EscAction::Close,
        Origin::Prefix => EscAction::BackToSearch,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToggleAction {
    Open,
    Switch,
    Close,
}

/// `open` is `None` when closed, else the mode showing (`Some(None)` is search).
pub(crate) fn toggle_action(open: Option<Option<ModeId>>, want: ModeId) -> ToggleAction {
    match open {
        None => ToggleAction::Open,
        Some(showing) if showing == Some(want) => ToggleAction::Close,
        Some(_) => ToggleAction::Switch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_switches() {
        let clip = |rest| Some((ModeId::Clipboard, rest));
        assert_eq!(split_prefix(":c "), clip(""));
        assert_eq!(split_prefix(":c foo"), clip("foo"));
        assert_eq!(split_prefix(":c  foo"), clip(" foo"));
        assert_eq!(split_prefix(":c"), clip(""));
        for s in ["", ":", ":cx", " :c ", ":C "] {
            assert_eq!(split_prefix(s), None, "{s:?}");
        }
        assert_eq!(split_prefix(":win fire"), Some((ModeId::Windows, "fire")));
        assert_eq!(split_prefix(":wi"), None);
    }

    #[test]
    fn escape_per_origin() {
        assert_eq!(on_escape(Origin::Keybind), EscAction::Close);
        assert_eq!(on_escape(Origin::Prefix), EscAction::BackToSearch);
    }

    #[test]
    fn keybind_toggle() {
        let want = ModeId::Clipboard;
        assert_eq!(toggle_action(None, want), ToggleAction::Open);
        assert_eq!(toggle_action(Some(None), want), ToggleAction::Switch);
        assert_eq!(toggle_action(Some(Some(want)), want), ToggleAction::Close);
    }
}
