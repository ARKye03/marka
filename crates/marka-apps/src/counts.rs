use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LaunchCounts {
    counts: HashMap<String, u32>,
}

impl LaunchCounts {
    pub fn load(path: &Path) -> Self {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                log::warn!("launch counts {}: {e}; starting empty", path.display());
                return Self::default();
            }
        };
        match serde_json::from_str(&text) {
            Ok(counts) => Self { counts },
            Err(e) => {
                log::warn!(
                    "launch counts {} corrupt: {e}; starting empty",
                    path.display()
                );
                Self::default()
            }
        }
    }

    pub fn get(&self, id: &str) -> u32 {
        self.counts.get(id).copied().unwrap_or(0)
    }

    pub fn bump(&mut self, id: &str) {
        let c = self.counts.entry(id.to_string()).or_default();
        *c = c.saturating_add(1);
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, serde_json::to_vec(&self.counts)?)?;
        std::fs::rename(&tmp, path)
    }

    pub fn default_path() -> PathBuf {
        let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
        env("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .unwrap_or_else(|| PathBuf::from(".local/share"))
            .join("marka/launches.json")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn roundtrip() {
        let dir = TempDir::new("counts-roundtrip");
        let path = dir.path().join("launches.json");
        let mut c = LaunchCounts::default();
        c.bump("a");
        c.bump("a");
        c.bump("b");
        c.save(&path).unwrap();
        let c = LaunchCounts::load(&path);
        assert_eq!(c.get("a"), 2);
        assert_eq!(c.get("b"), 1);
        assert_eq!(c.get("z"), 0);
        assert!(!dir.path().join("launches.json.tmp").exists());
    }

    #[test]
    fn corrupt_file_loads_empty() {
        let dir = TempDir::new("counts-corrupt");
        dir.write("launches.json", "{not json");
        let c = LaunchCounts::load(&dir.path().join("launches.json"));
        assert_eq!(c.get("a"), 0);
    }

    #[test]
    fn missing_file_loads_empty() {
        let dir = TempDir::new("counts-missing");
        let c = LaunchCounts::load(&dir.path().join("nope.json"));
        assert_eq!(c, LaunchCounts::default());
    }

    #[test]
    fn missing_dir_created_on_save() {
        let dir = TempDir::new("counts-mkdir");
        let path = dir.path().join("x/y/launches.json");
        let mut c = LaunchCounts::default();
        c.bump("a");
        c.save(&path).unwrap();
        assert_eq!(LaunchCounts::load(&path).get("a"), 1);
    }

    #[test]
    fn default_path_under_data_home() {
        assert!(LaunchCounts::default_path().ends_with("marka/launches.json"));
    }
}
