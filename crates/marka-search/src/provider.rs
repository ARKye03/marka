use std::path::PathBuf;
use std::time::Duration;

use smol::lock::Mutex;
use zbus::Connection;
use zbus::zvariant::OwnedValue;

use crate::{SearchResult, parse_meta};

const TIMEOUT: Duration = Duration::from_secs(2);
const INI_GROUP: &str = "[Shell Search Provider]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderInfo {
    pub bus_name: String,
    pub object_path: String,
    pub desktop_id: String,
}

pub fn parse_provider_ini(contents: &str) -> Option<ProviderInfo> {
    let mut in_group = false;
    let (mut bus, mut path, mut desktop, mut version) = (None, None, None, None);
    for line in contents.lines().map(str::trim) {
        if line.starts_with('[') {
            in_group = line == INI_GROUP;
        } else if in_group && let Some((k, v)) = line.split_once('=') {
            let v = v.trim().to_string();
            match k.trim() {
                "BusName" => bus = Some(v),
                "ObjectPath" => path = Some(v),
                "DesktopId" => desktop = Some(v),
                "Version" => version = Some(v),
                _ => {}
            }
        }
    }
    if version.as_deref() != Some("2") {
        return None;
    }
    Some(ProviderInfo {
        bus_name: bus.filter(|b| !b.is_empty())?,
        object_path: path.filter(|p| !p.is_empty())?,
        desktop_id: desktop.unwrap_or_default(),
    })
}

pub fn find_provider(ini_name: &str, data_dirs: &[PathBuf]) -> Option<ProviderInfo> {
    data_dirs.iter().find_map(|dir| {
        let path = dir.join("gnome-shell/search-providers").join(ini_name);
        let contents = std::fs::read_to_string(path).ok()?;
        parse_provider_ini(&contents)
    })
}

#[zbus::proxy(interface = "org.gnome.Shell.SearchProvider2", gen_blocking = false)]
trait SearchProvider2 {
    fn get_initial_result_set(&self, terms: &[String]) -> zbus::Result<Vec<String>>;

    fn get_result_metas(
        &self,
        ids: &[String],
    ) -> zbus::Result<Vec<std::collections::HashMap<String, OwnedValue>>>;

    fn activate_result(&self, id: &str, terms: &[String], timestamp: u32) -> zbus::Result<()>;
}

#[derive(Debug)]
pub struct SearchProvider {
    info: ProviderInfo,
    proxy: Mutex<Option<SearchProvider2Proxy<'static>>>,
}

impl SearchProvider {
    pub fn new(info: ProviderInfo) -> Self {
        Self {
            info,
            proxy: Mutex::new(None),
        }
    }

    pub async fn search(&self, terms: &[String]) -> zbus::Result<Vec<SearchResult>> {
        with_timeout(async {
            let proxy = self.proxy().await?;
            let ids = proxy.get_initial_result_set(terms).await?;
            if ids.is_empty() {
                return Ok(Vec::new());
            }
            let metas = proxy.get_result_metas(&ids).await?;
            Ok(metas.iter().map(parse_meta).collect())
        })
        .await
    }

    pub async fn activate(&self, id: &str, terms: &[String]) -> zbus::Result<()> {
        with_timeout(async { self.proxy().await?.activate_result(id, terms, 0).await }).await
    }

    async fn proxy(&self) -> zbus::Result<SearchProvider2Proxy<'static>> {
        let mut slot = self.proxy.lock().await;
        if let Some(p) = slot.as_ref() {
            return Ok(p.clone());
        }
        let conn = Connection::session().await?;
        let proxy = SearchProvider2Proxy::builder(&conn)
            .destination(self.info.bus_name.clone())?
            .path(self.info.object_path.clone())?
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await?;
        *slot = Some(proxy.clone());
        Ok(proxy)
    }
}

async fn with_timeout<T>(fut: impl Future<Output = zbus::Result<T>>) -> zbus::Result<T> {
    smol::future::or(fut, async {
        smol::Timer::after(TIMEOUT).await;
        log::warn!("search provider call timed out");
        Err(zbus::Error::Failure("timeout".into()))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const NAUTILUS_INI: &str = "[Shell Search Provider]\n\
DesktopId=org.gnome.Nautilus.desktop\n\
BusName=org.gnome.Nautilus\n\
ObjectPath=/org/gnome/Nautilus/SearchProvider\n\
Version=2\n";

    fn data_roots() -> Vec<PathBuf> {
        let mut v = Vec::new();
        if let Some(h) = std::env::var_os("XDG_DATA_HOME") {
            v.push(PathBuf::from(h));
        } else if let Some(h) = std::env::var_os("HOME") {
            v.push(PathBuf::from(h).join(".local/share"));
        }
        let dirs = std::env::var("XDG_DATA_DIRS")
            .unwrap_or_else(|_| "/usr/local/share:/usr/share".to_string());
        v.extend(dirs.split(':').filter(|d| !d.is_empty()).map(PathBuf::from));
        v
    }

    #[test]
    fn nautilus_ini() {
        let p = parse_provider_ini(NAUTILUS_INI).unwrap();
        assert_eq!(p.bus_name, "org.gnome.Nautilus");
        assert_eq!(p.object_path, "/org/gnome/Nautilus/SearchProvider");
        assert_eq!(p.desktop_id, "org.gnome.Nautilus.desktop");
    }

    #[test]
    fn ini_without_version_2_rejected() {
        let no_version = NAUTILUS_INI.replace("Version=2\n", "");
        assert!(parse_provider_ini(&no_version).is_none());
        let v1 = NAUTILUS_INI.replace("Version=2", "Version=1");
        assert!(parse_provider_ini(&v1).is_none());
    }

    #[test]
    fn ini_tolerates_garbage() {
        assert!(parse_provider_ini("").is_none());
        assert!(parse_provider_ini("\u{0}\u{1}=\n[[[").is_none());
        let wrong_group = NAUTILUS_INI.replace("Shell Search Provider", "Other");
        assert!(parse_provider_ini(&wrong_group).is_none());
        let no_bus = NAUTILUS_INI.replace("BusName=org.gnome.Nautilus\n", "");
        assert!(parse_provider_ini(&no_bus).is_none());
        let commented = format!("# hi\n\n{NAUTILUS_INI}[Other]\nVersion=9\n");
        assert!(parse_provider_ini(&commented).is_some());
    }

    #[test]
    fn find_provider_searches_dirs_in_order() {
        let tmp = std::env::temp_dir().join(format!("marka-search-test-{}", std::process::id()));
        let a = tmp.join("a");
        let b = tmp.join("b");
        let sp = |root: &PathBuf| root.join("gnome-shell/search-providers");
        std::fs::create_dir_all(sp(&a)).unwrap();
        std::fs::create_dir_all(sp(&b)).unwrap();
        std::fs::write(sp(&a).join("x.ini"), "garbage").unwrap();
        std::fs::write(sp(&b).join("x.ini"), NAUTILUS_INI).unwrap();
        let found = find_provider("x.ini", &[tmp.join("missing"), a, b]);
        std::fs::remove_dir_all(&tmp).unwrap();
        assert_eq!(found.unwrap().bus_name, "org.gnome.Nautilus");
        assert!(find_provider("nope.ini", &[]).is_none());
    }

    #[test]
    #[ignore]
    fn live_nautilus() {
        let info = find_provider("org.gnome.Nautilus.search-provider.ini", &data_roots())
            .expect("nautilus provider ini");
        let provider = SearchProvider::new(info);
        let t = Instant::now();
        let mut res = Vec::new();
        for term in ["Documents", "marka", "Downloads", "config"] {
            res = smol::block_on(provider.search(&[term.to_string()])).unwrap();
            println!(
                "live_nautilus: {term:?} -> {} results in {:?}",
                res.len(),
                t.elapsed()
            );
            if !res.is_empty() {
                break;
            }
        }
        for r in res.iter().take(3) {
            println!("  {r:?}");
        }
        if let Some(first) = res.first() {
            assert!(!first.id.is_empty());
            assert!(!first.name.is_empty());
        }
    }

    #[test]
    #[ignore]
    fn absent_provider_errors_fast() {
        let provider = SearchProvider::new(ProviderInfo {
            bus_name: "org.marka.Nope".into(),
            object_path: "/org/marka/Nope".into(),
            desktop_id: String::new(),
        });
        let t = Instant::now();
        let res = smol::block_on(provider.search(&["x".to_string()]));
        let elapsed = t.elapsed();
        println!("absent_provider: {res:?} in {elapsed:?}");
        assert!(res.is_err());
        assert!(elapsed < Duration::from_millis(2500));
    }
}
