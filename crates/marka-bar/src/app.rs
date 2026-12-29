use gpui::SharedString;
use marka_apps::Matcher;
use marka_i18n::{Msg, tr};

pub(crate) fn app_name(class: Option<&str>, matcher: &Matcher) -> SharedString {
    let Some(class) = class else {
        return SharedString::new_static(tr(Msg::DockUnknown));
    };
    match matcher.lookup(class, "") {
        Some(app) => app.name.clone().into(),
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
