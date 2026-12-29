use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::entry::{AppEntry, parse_entry};
use crate::icons;

/// Covers a hovered dock icon on a scale 2 output.
const ICON_SIZE: u16 = 128;
const MAX_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq)]
pub struct ScanOptions {
    pub desktop: String,
    pub terminal_exec: bool,
}

impl ScanOptions {
    pub fn detect() -> Self {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP")
            .ok()
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| "Hyprland".into());
        Self {
            desktop,
            terminal_exec: on_path("xdg-terminal-exec"),
        }
    }
}

fn on_path(bin: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
}

pub fn app_dirs() -> Vec<PathBuf> {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let home = env("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    let system = env("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());

    let mut seen = HashSet::new();
    home.into_iter()
        .chain(
            system
                .split(':')
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
        )
        .map(|d| d.join("applications"))
        .filter(|d| d.is_dir() && seen.insert(d.clone()))
        .collect()
}

pub fn scan(dirs: &[PathBuf], opts: &ScanOptions) -> Vec<AppEntry> {
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for dir in dirs {
        let mut files = Vec::new();
        collect(dir, dir, 0, &mut files);
        files.sort();
        for (id, path) in files {
            let Ok(bytes) = fs::read(&path) else { continue };
            let Ok(text) = String::from_utf8(bytes) else {
                log::debug!("skipping non-UTF-8 desktop file {}", path.display());
                continue;
            };
            // Claim the id even if the entry is hidden: a hidden override must shadow later dirs.
            if !seen.insert(id.clone()) {
                continue;
            }
            let Some(mut app) = parse_entry(&id, &text, &opts.desktop) else {
                continue;
            };
            if app.terminal && !opts.terminal_exec {
                continue;
            }
            app.icon = app
                .icon_name
                .as_deref()
                .and_then(|name| icons::resolve_sized(name, ICON_SIZE));
            apps.push(app);
        }
    }
    apps.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    apps
}

fn collect(root: &Path, dir: &Path, depth: usize, out: &mut Vec<(String, PathBuf)>) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, depth + 1, out);
        } else if path.extension().is_some_and(|e| e == "desktop") {
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let id = rel
                .with_extension("")
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("-");
            out.push((id, path));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn opts(terminal_exec: bool) -> ScanOptions {
        ScanOptions {
            desktop: "Hyprland".into(),
            terminal_exec,
        }
    }

    fn app(name: &str, extra: &str) -> String {
        format!("[Desktop Entry]\nType=Application\nName={name}\nExec=run\n{extra}")
    }

    #[test]
    fn first_dir_wins_on_same_id() {
        let t = TempDir::new("first");
        t.write("home/applications/foo.desktop", app("Home", ""));
        t.write("sys/applications/foo.desktop", app("Sys", ""));
        let dirs = [
            t.path().join("home/applications"),
            t.path().join("sys/applications"),
        ];
        let apps = scan(&dirs, &opts(true));
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "Home");
    }

    #[test]
    fn hidden_override_shadows_later_dir() {
        let t = TempDir::new("shadow");
        t.write(
            "home/applications/foo.desktop",
            app("Home", "NoDisplay=true\n"),
        );
        t.write("sys/applications/foo.desktop", app("Sys", ""));
        let dirs = [
            t.path().join("home/applications"),
            t.path().join("sys/applications"),
        ];
        assert!(scan(&dirs, &opts(true)).is_empty());
    }

    #[test]
    fn subdir_id() {
        let t = TempDir::new("subdir");
        t.write("sys/applications/kde4/foo.desktop", app("Foo", ""));
        let apps = scan(&[t.path().join("sys/applications")], &opts(true));
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].id, "kde4-foo");
    }

    #[test]
    fn malformed_files_skipped() {
        let t = TempDir::new("malformed");
        let d = "apps";
        t.write(
            &format!("{d}/bad-utf8.desktop"),
            [0xff, 0xfe, 0x00, 0x80, 0xc3, 0x28],
        );
        t.write(
            &format!("{d}/garbage.desktop"),
            "][=== not a desktop file\n\0\n",
        );
        t.write(
            &format!("{d}/unclosed.desktop"),
            "[Desktop Entry]\nType=Application\nName=U\nExec=\"foo\n",
        );
        t.write(
            &format!("{d}/noexec.desktop"),
            "[Desktop Entry]\nType=Application\nName=N\n",
        );
        t.write(&format!("{d}/good.desktop"), app("Good", ""));
        let apps = scan(&[t.path().join(d)], &opts(true));
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].id, "good");
    }

    #[test]
    fn terminal_apps_hidden_without_terminal_exec() {
        let t = TempDir::new("term");
        t.write("apps/htop.desktop", app("Htop", "Terminal=true\n"));
        let dirs = [t.path().join("apps")];
        assert!(scan(&dirs, &opts(false)).is_empty());
        let apps = scan(&dirs, &opts(true));
        assert_eq!(apps.len(), 1);
        assert!(apps[0].terminal);
    }

    #[test]
    fn sorted_by_name_and_absolute_icon_resolved() {
        let t = TempDir::new("sorted");
        let icon = t.path().join("icon.png");
        t.write("icon.png", "x");
        t.write(
            "apps/b.desktop",
            app("beta", &format!("Icon={}\n", icon.display())),
        );
        t.write("apps/a.desktop", app("Zed", ""));
        t.write("apps/c.desktop", app("Alpha", ""));
        let apps = scan(&[t.path().join("apps")], &opts(true));
        let names: Vec<_> = apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "beta", "Zed"]);
        assert_eq!(apps[1].icon.as_deref(), Some(icon.as_path()));
    }

    #[test]
    #[ignore]
    fn live_scan() {
        let apps = scan(&app_dirs(), &ScanOptions::detect());
        let with_icon = apps.iter().filter(|a| a.icon.is_some()).count();
        println!("apps: {}, with icon: {}", apps.len(), with_icon);
        for a in apps.iter().filter(|a| a.icon.is_none()) {
            println!("no icon: {} {:?}", a.id, a.icon_name);
        }
    }
}
