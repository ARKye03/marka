#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClipOrigin {
    Keybind,
    Prefix,
}

pub(crate) const PREFIX: &str = ":c";

pub(crate) fn strip_prefix(content: &str) -> Option<&str> {
    let rest = content.strip_prefix(PREFIX)?;
    match rest.strip_prefix(' ') {
        Some(rest) => Some(rest),
        None => rest.is_empty().then_some(rest),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EscAction {
    Close,
    BackToSearch,
}

pub(crate) fn on_escape(origin: ClipOrigin) -> EscAction {
    match origin {
        ClipOrigin::Keybind => EscAction::Close,
        ClipOrigin::Prefix => EscAction::BackToSearch,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClipToggle {
    Open,
    Switch,
    Close,
}

/// `open` is `None` when closed, else whether clipboard mode is showing.
pub(crate) fn clip_toggle(open: Option<bool>) -> ClipToggle {
    match open {
        None => ClipToggle::Open,
        Some(false) => ClipToggle::Switch,
        Some(true) => ClipToggle::Close,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_switches() {
        assert_eq!(strip_prefix(":c "), Some(""));
        assert_eq!(strip_prefix(":c foo"), Some("foo"));
        assert_eq!(strip_prefix(":c  foo"), Some(" foo"));
        assert_eq!(strip_prefix(":c"), Some(""));
        for s in [":cx", " :c ", ":C "] {
            assert_eq!(strip_prefix(s), None, "{s:?}");
        }
    }

    #[test]
    fn escape_per_origin() {
        assert_eq!(on_escape(ClipOrigin::Keybind), EscAction::Close);
        assert_eq!(on_escape(ClipOrigin::Prefix), EscAction::BackToSearch);
    }

    #[test]
    fn keybind_toggle() {
        assert_eq!(clip_toggle(None), ClipToggle::Open);
        assert_eq!(clip_toggle(Some(false)), ClipToggle::Switch);
        assert_eq!(clip_toggle(Some(true)), ClipToggle::Close);
    }
}
