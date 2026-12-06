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
    pub startup_wm_class: Option<String>,
    pub actions: Vec<AppAction>,
    /// Desktop action this entry was derived from by `for_action`.
    pub action: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppAction {
    pub id: String,
    pub name: String,
    pub exec: Vec<String>,
}

impl AppEntry {
    /// Keeps `id` so launch counts and scopes still use the app ID.
    pub fn for_action(&self, action: &AppAction) -> AppEntry {
        AppEntry {
            exec: action.exec.clone(),
            action: Some(action.id.clone()),
            ..self.clone()
        }
    }
}

/// `desktop` may be a colon-separated list, as in `XDG_CURRENT_DESKTOP`.
pub fn parse_entry(id: &str, contents: &str, desktop: &str) -> Option<AppEntry> {
    enum Group {
        Entry,
        Action,
        Other,
    }
    let mut group = Group::Other;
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
    let mut startup_wm_class = None;
    let mut action_ids = Vec::new();
    let mut raw_actions: Vec<(String, Option<String>, Option<String>)> = Vec::new();

    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            group = if line == "[Desktop Entry]" {
                found_group = true;
                Group::Entry
            } else if let Some(id) = line
                .strip_prefix("[Desktop Action ")
                .and_then(|r| r.strip_suffix(']'))
            {
                raw_actions.push((id.trim().to_string(), None, None));
                Group::Action
            } else {
                Group::Other
            };
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let unescaped = unescape(value.trim());
        let value = unescaped.as_str();
        match &group {
            Group::Entry => {}
            Group::Action => {
                if let Some((_, aname, aexec)) = raw_actions.last_mut() {
                    match key {
                        "Name" => *aname = non_empty(value),
                        "Exec" => *aexec = non_empty(value),
                        _ => {}
                    }
                }
                continue;
            }
            Group::Other => continue,
        }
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
            "StartupWMClass" => startup_wm_class = non_empty(value),
            "Actions" => action_ids = list(value),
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
    let actions = action_ids
        .iter()
        .filter_map(|id| {
            let (_, name, exec) = raw_actions.iter().find(|(rid, ..)| rid == id)?;
            Some(AppAction {
                id: id.clone(),
                name: name.clone()?,
                exec: split_exec(exec.as_deref()?)?,
            })
        })
        .collect();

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
        startup_wm_class,
        actions,
        action: None,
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
                startup_wm_class: None,
                actions: vec![],
                action: None,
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

    #[test]
    fn wm_class_parsed() {
        let e = parse_entry("foo", &with("StartupWMClass=Foo-bin"), "Hyprland").unwrap();
        assert_eq!(e.startup_wm_class.as_deref(), Some("Foo-bin"));
    }

    #[test]
    fn actions_parsed() {
        let src = format!(
            "{BASE}Actions=new;private;\n\n[Desktop Action new]\nName=New Window\nExec=foo --new\n\n\
             [Desktop Action private]\nName=Private\nExec=foo --private %u\n"
        );
        let e = parse_entry("foo", &src, "Hyprland").unwrap();
        assert_eq!(
            e.actions,
            [
                AppAction {
                    id: "new".into(),
                    name: "New Window".into(),
                    exec: vec!["foo".into(), "--new".into()],
                },
                AppAction {
                    id: "private".into(),
                    name: "Private".into(),
                    exec: vec!["foo".into(), "--private".into()],
                },
            ]
        );
    }

    #[test]
    fn actions_follow_actions_key_order() {
        let src = format!(
            "{BASE}Actions=b;a;\n[Desktop Action a]\nName=A\nExec=a\n[Desktop Action b]\nName=B\nExec=b\n"
        );
        let e = parse_entry("foo", &src, "Hyprland").unwrap();
        let ids: Vec<_> = e.actions.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["b", "a"]);
    }

    #[test]
    fn actions_skip_unlisted_and_broken() {
        let src = format!(
            "{BASE}Actions=ok;noexec;noname;\n\
             [Desktop Action ok]\nName=Ok\nExec=ok\n\
             [Desktop Action unlisted]\nName=U\nExec=u\n\
             [Desktop Action noexec]\nName=NoExec\n\
             [Desktop Action noname]\nExec=n\n"
        );
        let e = parse_entry("foo", &src, "Hyprland").unwrap();
        let ids: Vec<_> = e.actions.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["ok"]);
    }

    #[test]
    fn for_action_replaces_exec_only() {
        let e = parse_entry("foo", &with("Actions=n;"), "Hyprland").unwrap();
        let action = AppAction {
            id: "n".into(),
            name: "N".into(),
            exec: vec!["foo".into(), "--n".into()],
        };
        let a = e.for_action(&action);
        assert_eq!(a.id, "foo");
        assert_eq!(a.action.as_deref(), Some("n"));
        assert_eq!(a.exec, ["foo", "--n"]);
        assert_eq!(a.name, e.name);
    }
}
