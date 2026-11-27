fn present(s: Option<&str>) -> Option<&str> {
    s.filter(|s| !s.is_empty())
}

pub(crate) fn app_identity(
    name: Option<&str>,
    icon: Option<&str>,
    binary: Option<&str>,
    media: Option<&str>,
) -> (String, Option<String>) {
    let (name, icon, binary, media) = (
        present(name),
        present(icon),
        present(binary),
        present(media),
    );
    let app = name.or(binary).or(media).unwrap_or("Unknown");
    (app.to_string(), icon.or(binary).map(str::to_string))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_fallbacks() {
        assert_eq!(
            app_identity(Some("Firefox"), Some("firefox"), None, None),
            ("Firefox".into(), Some("firefox".into()))
        );
        assert_eq!(
            app_identity(None, None, Some("mpv"), Some("song.mp3")),
            ("mpv".into(), Some("mpv".into()))
        );
        assert_eq!(
            app_identity(None, None, None, Some("song.mp3")),
            ("song.mp3".into(), None)
        );
        assert_eq!(
            app_identity(None, None, None, None),
            ("Unknown".into(), None)
        );
        assert_eq!(
            app_identity(Some(""), None, Some("mpv"), None),
            ("mpv".into(), Some("mpv".into()))
        );
    }
}
