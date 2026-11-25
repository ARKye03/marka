use std::collections::HashMap;
use std::sync::Arc;

use marka_apps::AppEntry;

pub(crate) struct Matcher {
    by_exact_id: HashMap<String, Arc<AppEntry>>,
    // Rule order: ID, StartupWMClass, last ID segment, exec basename.
    rules: [HashMap<String, Arc<AppEntry>>; 4],
}

fn id_stem(id: &str) -> &str {
    id.strip_suffix(".desktop").unwrap_or(id)
}

fn insert_first(map: &mut HashMap<String, Arc<AppEntry>>, key: &str, app: &Arc<AppEntry>) {
    if !key.is_empty() {
        map.entry(key.to_lowercase()).or_insert_with(|| app.clone());
    }
}

impl Matcher {
    pub(crate) fn new(apps: &[Arc<AppEntry>]) -> Self {
        let mut sorted: Vec<&Arc<AppEntry>> = apps.iter().collect();
        sorted.sort_by(|a, b| a.id.cmp(&b.id));

        let mut by_exact_id = HashMap::new();
        let mut rules: [HashMap<String, Arc<AppEntry>>; 4] = Default::default();
        for app in sorted {
            by_exact_id
                .entry(app.id.clone())
                .or_insert_with(|| app.clone());
            let stem = id_stem(&app.id);
            insert_first(&mut rules[0], stem, app);
            if let Some(class) = &app.startup_wm_class {
                insert_first(&mut rules[1], class, app);
            }
            insert_first(&mut rules[2], stem.rsplit('.').next().unwrap_or(stem), app);
            if let Some(cmd) = app.exec.first() {
                insert_first(&mut rules[3], cmd.rsplit('/').next().unwrap_or(cmd), app);
            }
        }
        Self { by_exact_id, rules }
    }

    pub(crate) fn lookup(&self, class: &str, initial_class: &str) -> Option<Arc<AppEntry>> {
        let keys = [class.to_lowercase(), initial_class.to_lowercase()];
        self.rules.iter().find_map(|rule| {
            keys.iter()
                .filter(|k| !k.is_empty())
                .find_map(|k| rule.get(k))
                .cloned()
        })
    }

    pub(crate) fn by_id(&self, id: &str) -> Option<Arc<AppEntry>> {
        self.by_exact_id.get(id).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use marka_apps::parse_entry;

    fn app(id: &str, extra: &str, exec: &str) -> Arc<AppEntry> {
        let src = format!("[Desktop Entry]\nType=Application\nName={id}\nExec={exec}\n{extra}\n");
        Arc::new(parse_entry(id, &src, "Hyprland").unwrap())
    }

    fn id_of(m: &Matcher, class: &str, initial: &str) -> Option<String> {
        m.lookup(class, initial).map(|a| a.id.clone())
    }

    #[test]
    fn matches_id() {
        let m = Matcher::new(&[
            app("firefox.desktop", "", "firefox"),
            app("org.gnome.Nautilus.desktop", "", "nautilus"),
        ]);
        assert_eq!(id_of(&m, "firefox", ""), Some("firefox.desktop".into()));
        assert_eq!(id_of(&m, "Firefox", ""), Some("firefox.desktop".into()));
        assert_eq!(
            id_of(&m, "org.gnome.Nautilus", ""),
            Some("org.gnome.Nautilus.desktop".into())
        );
        assert_eq!(
            id_of(&m, "nautilus", ""),
            Some("org.gnome.Nautilus.desktop".into())
        );
    }

    #[test]
    fn matches_wm_class() {
        let m = Matcher::new(&[app(
            "idea.desktop",
            "StartupWMClass=jetbrains-idea",
            "idea.sh",
        )]);
        assert_eq!(id_of(&m, "jetbrains-idea", ""), Some("idea.desktop".into()));
    }

    #[test]
    fn matches_exec() {
        let m = Matcher::new(&[app("code-oss.desktop", "", "/usr/bin/code %F")]);
        assert_eq!(id_of(&m, "Code", ""), Some("code-oss.desktop".into()));
    }

    #[test]
    fn initial_class_fallback() {
        let m = Matcher::new(&[app("firefox.desktop", "", "firefox")]);
        assert_eq!(
            id_of(&m, "weird", "firefox"),
            Some("firefox.desktop".into())
        );
    }

    #[test]
    fn tie_is_deterministic() {
        let m = Matcher::new(&[
            app("kitty-open.desktop", "", "kitty"),
            app("kitty.desktop", "", "kitty"),
        ]);
        assert_eq!(id_of(&m, "kitty", ""), Some("kitty.desktop".into()));

        let m = Matcher::new(&[app("b.desktop", "", "tool"), app("a.desktop", "", "tool")]);
        assert_eq!(id_of(&m, "tool", ""), Some("a.desktop".into()));
    }

    #[test]
    fn no_match() {
        let m = Matcher::new(&[app("firefox.desktop", "", "firefox")]);
        assert_eq!(id_of(&m, "xyz", ""), None);
        assert_eq!(id_of(&m, "", ""), None);
    }

    #[test]
    fn by_id_lookup() {
        let m = Matcher::new(&[app("firefox.desktop", "", "firefox")]);
        assert!(m.by_id("firefox.desktop").is_some());
        assert!(m.by_id("nope.desktop").is_none());
    }
}
