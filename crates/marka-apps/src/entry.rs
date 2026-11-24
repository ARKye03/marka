use std::path::PathBuf;

use crate::exec::split_exec;

#[derive(Debug, Clone, PartialEq)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub generic_name: Option<String>,
    pub comment: Option<String>,
    pub keywords: Vec<String>,
    pub exec: Vec<String>,
    pub icon_name: Option<String>,
    pub icon: Option<PathBuf>,
    pub terminal: bool,
    pub path: Option<PathBuf>,
}

/// `desktop` may be a colon-separated list, as in `XDG_CURRENT_DESKTOP`.
pub fn parse_entry(id: &str, contents: &str, desktop: &str) -> Option<AppEntry> {
    let mut in_group = false;
    let mut found_group = false;
    let mut name = None;
    let mut generic_name = None;
    let mut comment = None;
    let mut keywords = Vec::new();
    let mut exec = None;
    let mut icon_name = None;
    let mut terminal = false;
    let mut path = None;
    let mut is_app = false;
    let mut hidden = false;
    let mut only_show_in = None;
    let mut not_show_in = None;

    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_group = line == "[Desktop Entry]";
            found_group |= in_group;
            continue;
        }
        if !in_group {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let unescaped = unescape(value.trim());
        let value = unescaped.as_str();
        match key {
            "Type" => is_app = value == "Application",
            "Name" => name = Some(value.to_string()),
            "GenericName" => generic_name = non_empty(value),
            "Comment" => comment = non_empty(value),
            "Keywords" => keywords = list(value),
            "Exec" => exec = Some(value.to_string()),
            "Icon" => icon_name = non_empty(value),
            "Path" => path = non_empty(value).map(PathBuf::from),
            "Terminal" => terminal = value == "true",
            "NoDisplay" | "Hidden" => hidden |= value == "true",
            "OnlyShowIn" => only_show_in = Some(list(value)),
            "NotShowIn" => not_show_in = Some(list(value)),
            _ => {}
        }
    }

    if !found_group || !is_app || hidden {
        return None;
    }
    let current: Vec<&str> = desktop.split(':').filter(|s| !s.is_empty()).collect();
    let matches = |l: &[String]| l.iter().any(|d| current.contains(&d.as_str()));
    if only_show_in.is_some_and(|l| !matches(&l)) || not_show_in.is_some_and(|l| matches(&l)) {
        return None;
    }
    let name = name.filter(|n| !n.is_empty())?;
    let exec = split_exec(&exec?)?;

    Some(AppEntry {
        id: id.to_string(),
        name,
        generic_name,
        comment,
        keywords,
        exec,
        icon_name,
        icon: None,
        terminal,
        path,
    })
}

/// Desktop Entry string escapes. Applied before `Exec` quoting rules, per the spec.
fn unescape(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

fn list(s: &str) -> Vec<String> {
    s.split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "[Desktop Entry]\nType=Application\nName=Foo\nExec=foo %u\n";

    fn with(extra: &str) -> String {
        format!("{BASE}{extra}\n")
    }

    #[test]
    fn ok_entry() {
        let src = "# comment\n[Desktop Entry]\nType=Application\nName=Foo\nName[es]=Fu\n\
                   GenericName=Thing\nComment=Does things\nKeywords=a;b;\n\
                   Exec=foo --bar %U\nIcon=foo-icon\nPath=/opt/foo\n";
        let e = parse_entry("foo", src, "Hyprland").unwrap();
        assert_eq!(
            e,
            AppEntry {
                id: "foo".into(),
                name: "Foo".into(),
                generic_name: Some("Thing".into()),
                comment: Some("Does things".into()),
                keywords: vec!["a".into(), "b".into()],
                exec: vec!["foo".into(), "--bar".into()],
                icon_name: Some("foo-icon".into()),
                icon: None,
                terminal: false,
                path: Some("/opt/foo".into()),
            }
        );
    }

    #[test]
    fn filtered() {
        let cases = [
            with("NoDisplay=true"),
            with("Hidden=true"),
            with("OnlyShowIn=GNOME;KDE;"),
            with("NotShowIn=GNOME;Hyprland;"),
            "[Desktop Entry]\nType=Link\nName=Foo\nExec=foo\n".into(),
            "[Desktop Entry]\nType=Application\nName=Foo\n".into(),
            "[Desktop Entry]\nType=Application\nName=Foo\nExec=\"foo\n".into(),
            "Type=Application\nName=Foo\nExec=foo\n".into(),
            "[Other]\nType=Application\nName=Foo\nExec=foo\n".into(),
        ];
        for c in cases {
            assert!(parse_entry("foo", &c, "Hyprland").is_none(), "{c}");
        }
    }

    #[test]
    fn show_in_matches_any_desktop_component() {
        let only = with("OnlyShowIn=Hyprland;");
        assert!(parse_entry("foo", &only, "Hyprland").is_some());
        assert!(parse_entry("foo", &only, "sway:Hyprland").is_some());
        assert!(parse_entry("foo", &only, "sway:GNOME").is_none());
        let not = with("NotShowIn=Hyprland;");
        assert!(parse_entry("foo", &not, "sway:Hyprland").is_none());
        assert!(parse_entry("foo", &not, "sway").is_some());
    }

    #[test]
    fn wine_style_exec_is_unescaped_before_quoting() {
        let src = with(
            r#"Exec=env WINEPREFIX="/home/u/.wine" wine C:\\windows\\command\\start.exe /Unix %f"#,
        )
        .replace("Exec=foo %u\n", "");
        let e = parse_entry("w", &src, "Hyprland").unwrap();
        assert_eq!(
            e.exec,
            [
                "env",
                "WINEPREFIX=/home/u/.wine",
                "wine",
                r"C:\windows\command\start.exe",
                "/Unix"
            ]
        );
    }

    #[test]
    fn string_values_are_unescaped() {
        let src = "[Desktop Entry]\nType=Application\nName=A\\sB\nComment=x\\\\y\\nz\nExec=foo \"a\\sb\"\n";
        let e = parse_entry("a", src, "Hyprland").unwrap();
        assert_eq!(e.name, "A B");
        assert_eq!(e.comment.as_deref(), Some("x\\y\nz"));
        assert_eq!(e.exec, ["foo", "a b"]);
    }

    #[test]
    fn keys_outside_desktop_entry_group_ignored() {
        let src = format!("{BASE}\n[Desktop Action new]\nName=X\nExec=other\n");
        let e = parse_entry("foo", &src, "Hyprland").unwrap();
        assert_eq!(e.name, "Foo");
        assert_eq!(e.exec, ["foo"]);
    }
}
