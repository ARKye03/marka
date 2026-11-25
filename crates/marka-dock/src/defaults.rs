use std::path::PathBuf;

pub(crate) fn pick_defaults(
    terminal: Option<String>,
    browser: Option<String>,
    files: Option<String>,
    installed: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in [terminal, browser, files].into_iter().flatten() {
        if installed(&id) && !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

pub(crate) fn should_seed(pinned: &Option<Vec<String>>, index_len: usize) -> bool {
    pinned.is_none() && index_len > 0
}

pub(crate) fn first_terminal(list: &str) -> Option<String> {
    list.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('-'))
        .map(|l| l.strip_prefix('+').unwrap_or(l))
        // `id.desktop:action` selects a desktop action; the pin needs the bare id
        .map(|l| l.split(':').next().unwrap_or(l).trim())
        .find(|l| !l.is_empty())
        .map(str::to_string)
}

fn terminal_list_paths() -> Vec<PathBuf> {
    let env_path = |var: &str| std::env::var_os(var).filter(|v| !v.is_empty());
    let mut dirs = Vec::new();
    match env_path("XDG_CONFIG_HOME") {
        Some(home) => dirs.push(PathBuf::from(home)),
        None => {
            if let Some(home) = env_path("HOME") {
                dirs.push(PathBuf::from(home).join(".config"));
            }
        }
    }
    match env_path("XDG_CONFIG_DIRS") {
        Some(list) => dirs.extend(std::env::split_paths(&list)),
        None => dirs.push(PathBuf::from("/etc/xdg")),
    }
    dirs.into_iter()
        .map(|d| d.join("xdg-terminals.list"))
        .collect()
}

async fn query_default(mime: &str) -> Option<String> {
    let out = smol::process::Command::new("xdg-mime")
        .args(["query", "default", mime])
        .output()
        .await
        .ok()?;
    let id = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !id.is_empty()).then_some(id)
}

pub(crate) async fn system_defaults() -> (Option<String>, Option<String>, Option<String>) {
    let terminal = terminal_list_paths()
        .into_iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .find_map(|list| first_terminal(&list));
    let browser = query_default("x-scheme-handler/https").await;
    let files = query_default("inode/directory").await;
    (terminal, browser, files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_filters_and_dedupes() {
        let picked = pick_defaults(
            Some("foot.desktop".into()),
            Some("firefox.desktop".into()),
            Some("firefox.desktop".into()),
            |id| id == "firefox.desktop",
        );
        assert_eq!(picked, vec!["firefox.desktop".to_string()]);
    }

    #[test]
    fn no_seed_without_index() {
        assert!(!should_seed(&None, 0));
        assert!(should_seed(&None, 5));
        assert!(!should_seed(&Some(vec![]), 5));
    }

    #[test]
    fn terminal_list_parse() {
        assert_eq!(
            first_terminal("# c\n\n-foot.desktop\nkitty.desktop\n"),
            Some("kitty.desktop".into())
        );
        assert_eq!(
            first_terminal("+alacritty.desktop"),
            Some("alacritty.desktop".into())
        );
        assert_eq!(first_terminal("# only\n"), None);
    }
}
