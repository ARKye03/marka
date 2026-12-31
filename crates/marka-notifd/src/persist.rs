use crate::hints::ImageRef;
use crate::history::History;
use crate::markup::Markup;
use crate::model::{Icon, Notification, SoundReq, Urgency, is_icon_name};
use crate::thumb::{load_png, save_png};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").unwrap_or_default();
            PathBuf::from(home).join(".local/state")
        });
    base.join("marka")
}

pub fn history_path(dir: &Path) -> PathBuf {
    dir.join("notifications.json")
}

pub fn thumb_path(dir: &Path, id: u32) -> PathBuf {
    thumb_dir(dir).join(format!("{id}.png"))
}

fn thumb_dir(dir: &Path) -> PathBuf {
    dir.join("notifications")
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut p = OsString::from(path);
    p.push(suffix);
    PathBuf::from(p)
}

/// On-disk form of `Icon`: pixel data lives in a PNG, so a thumb is only a marker.
/// `Path` is only read from older files, and goes through the same safe loader as live paths.
#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum IconRepr {
    #[default]
    None,
    Themed(String),
    Path(PathBuf),
    Thumb(bool),
}

impl From<&Icon> for IconRepr {
    fn from(i: &Icon) -> Self {
        match i {
            Icon::None => Self::None,
            Icon::Themed(s) => Self::Themed(s.clone()),
            Icon::Thumb(_) => Self::Thumb(true),
        }
    }
}

impl IconRepr {
    fn into_icon(self, thumb: impl FnOnce() -> Icon) -> Icon {
        match self {
            Self::None | Self::Thumb(false) => Icon::None,
            Self::Themed(s) if is_icon_name(&s) => Icon::Themed(s),
            Self::Themed(_) => Icon::None,
            Self::Path(p) => ImageRef::File(p).load(),
            Self::Thumb(true) => thumb(),
        }
    }
}

/// Every field defaults, so a field added later doesn't send older files to `.bak`.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Entry {
    id: u32,
    app_name: String,
    app_icon: IconRepr,
    image: IconRepr,
    summary: String,
    body: Markup,
    urgency: Urgency,
    time: i64,
    expire_timeout: i32,
    resident: bool,
    sound: SoundReq,
    desktop_entry: Option<String>,
    sender_unit: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
struct File {
    #[serde(default)]
    next_id: u32,
    #[serde(default)]
    items: Vec<Entry>,
}

impl From<&Notification> for Entry {
    fn from(n: &Notification) -> Self {
        // Only `image` has a PNG slot per id; a thumb in `app_icon` is not persisted.
        let app_icon = match &n.app_icon {
            Icon::Thumb(_) => IconRepr::None,
            other => other.into(),
        };
        Self {
            id: n.id,
            app_name: n.app_name.clone(),
            app_icon,
            image: (&n.image).into(),
            summary: n.summary.clone(),
            body: n.body.clone(),
            urgency: n.urgency,
            time: n.time,
            expire_timeout: n.expire_timeout,
            resident: n.resident,
            sound: n.sound.clone(),
            desktop_entry: n.desktop_entry.clone(),
            sender_unit: n.sender_unit.clone(),
        }
    }
}

fn entry_into_notification(e: Entry, dir: &Path) -> Notification {
    let id = e.id;
    let mut n = Notification {
        id,
        app_name: e.app_name,
        app_icon: e.app_icon.into_icon(|| Icon::None),
        image: e
            .image
            .into_icon(|| load_png(&thumb_path(dir, id)).map_or(Icon::None, Icon::Thumb)),
        summary: e.summary,
        body: e.body,
        actions: Vec::new(),
        urgency: e.urgency,
        time: e.time,
        expire_timeout: e.expire_timeout,
        transient: false,
        resident: e.resident,
        sound: e.sound,
        desktop_entry: e.desktop_entry.filter(|s| is_icon_name(s)),
        sender_unit: e.sender_unit,
    };
    n.promote_app_icon_thumb();
    n
}

/// Never writes through an existing path or symlink.
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    remove_if_present(path)?;
    let mut f = OpenOptions::new().write(true).create_new(true).open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Empty history on any error. An unparsable file is copied to `.bak` first,
/// since the next save overwrites it.
pub fn load(dir: &Path) -> History {
    let path = history_path(dir);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                log::warn!("notifd: ignoring {}: {e}", path.display());
            }
            return History::new(1);
        }
    };
    let file = match serde_json::from_slice::<File>(&bytes) {
        Ok(f) => f,
        Err(e) => {
            let bak = sibling(&path, ".bak");
            match write_new(&bak, &bytes) {
                Ok(()) => log::warn!(
                    "notifd: ignoring {}: {e}; backed up to {}",
                    path.display(),
                    bak.display()
                ),
                Err(be) => log::warn!(
                    "notifd: ignoring {}: {e}; backup to {} failed: {be}",
                    path.display(),
                    bak.display()
                ),
            }
            return History::new(1);
        }
    };
    let next_id = file
        .items
        .iter()
        .map(|e| e.id.saturating_add(1))
        .fold(file.next_id.max(1), u32::max);
    let mut h = History::new(next_id);
    // File order is newest first; upsert oldest first to rebuild it, deduping and capping.
    for e in file.items.into_iter().rev().filter(|e| e.id != 0) {
        h.upsert(entry_into_notification(e, dir));
    }
    h
}

fn is_thumb(i: &Icon) -> bool {
    matches!(i, Icon::Thumb(_))
}

fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

fn write_thumb(dir: &Path, n: &Notification) -> io::Result<()> {
    let Icon::Thumb(t) = &n.image else {
        return Ok(());
    };
    let path = thumb_path(dir, n.id);
    match std::fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() => {
            // A replaced notification reuses its id, so the PNG may be stale.
            if load_png(&path).as_ref() == Some(t) {
                return Ok(());
            }
        }
        Ok(m) if m.is_dir() => return Err(io::Error::other("thumb path is a directory")),
        Ok(_) => std::fs::remove_file(&path)?,
        Err(_) => {}
    }
    let tmp = sibling(&path, ".tmp");
    remove_if_present(&tmp)?;
    let res = save_png(t, &tmp).and_then(|()| std::fs::rename(&tmp, &path));
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

fn remove_orphans(tdir: &Path, keep: &HashSet<String>) {
    let Ok(rd) = std::fs::read_dir(tdir) else {
        return;
    };
    for ent in rd.flatten() {
        let Ok(name) = ent.file_name().into_string() else {
            continue;
        };
        let digits = name
            .strip_suffix(".png")
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
        let removable = ent.file_type().is_ok_and(|t| !t.is_dir());
        if digits
            && removable
            && !keep.contains(&name)
            && let Err(e) = std::fs::remove_file(ent.path())
        {
            log::warn!("notifd: removing {}: {e}", ent.path().display());
        }
    }
}

/// JSON is written atomically (tmp + rename) before orphan PNGs are removed.
/// Thumbnail failures are logged, not fatal.
pub fn save(dir: &Path, h: &History) -> io::Result<()> {
    // A debounced save can still be running when the next one starts; both use the same tmp paths.
    static SAVING: Mutex<()> = Mutex::new(());
    let _guard = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    std::fs::create_dir_all(dir)?;
    let tdir = thumb_dir(dir);
    let has_thumbs = h.items().iter().any(|n| is_thumb(&n.image));
    let thumbs_ok = if is_real_dir(&tdir) {
        true
    } else if std::fs::symlink_metadata(&tdir).is_err() {
        !has_thumbs || std::fs::create_dir(&tdir).is_ok()
    } else {
        log::warn!(
            "notifd: {} is not a directory; skipping thumbnails",
            tdir.display()
        );
        false
    };

    if thumbs_ok {
        for n in h.items() {
            if let Err(e) = write_thumb(dir, n) {
                log::warn!("notifd: thumbnail {}: {e}", n.id);
            }
        }
    }

    let file = File {
        next_id: h.next_id(),
        items: h.items().iter().map(Entry::from).collect(),
    };
    let path = history_path(dir);
    let tmp = sibling(&path, ".tmp");
    write_new(&tmp, &serde_json::to_vec_pretty(&file)?)?;
    std::fs::rename(&tmp, &path)?;

    if thumbs_ok && is_real_dir(&tdir) {
        let keep: HashSet<String> = h
            .items()
            .iter()
            .filter(|n| is_thumb(&n.image))
            .map(|n| format!("{}.png", n.id))
            .collect();
        remove_orphans(&tdir, &keep);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::sample;
    use crate::markup;
    use crate::model::{Icon, SoundReq, Thumb, Urgency};
    use crate::thumb::load_png;

    fn thumb(seed: u8) -> Thumb {
        Thumb {
            width: 2,
            height: 1,
            bgra: vec![seed, 2, 3, 255, 5, 6, 7, 255].into(),
        }
    }

    fn with_thumb(id: u32, seed: u8) -> crate::model::Notification {
        let mut n = sample(id, "t");
        n.image = Icon::Thumb(thumb(seed));
        n
    }

    fn ids(h: &History) -> Vec<u32> {
        h.items().iter().map(|n| n.id).collect()
    }

    fn read_json(dir: &Path) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(history_path(dir)).unwrap()).unwrap()
    }

    fn write_json(dir: &Path, v: &serde_json::Value) {
        std::fs::write(history_path(dir), v.to_string()).unwrap();
    }

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::new(1);
        let mut a = sample(1, "first");
        a.body = markup::parse("<b>bold</b> text");
        a.actions = vec![("default".into(), "Open".into())];
        a.app_icon = Icon::Themed("mail".into());
        a.urgency = Urgency::Critical;
        a.sound = SoundReq::File("/x.ogg".into());
        a.desktop_entry = Some("mail".into());
        a.sender_unit = Some("app-mail-1.scope".into());
        a.resident = true;
        a.transient = true;
        h.upsert(a.clone());
        h.upsert(sample(2, "second"));
        h.set_next_id(9);
        save(dir.path(), &h).unwrap();

        let back = load(dir.path());
        assert_eq!(ids(&back), [2, 1]);
        assert_eq!(back.next_id(), 9);
        let b = back.get(1).unwrap();
        assert_eq!(b.summary, "first");
        assert_eq!(b.body, a.body);
        assert_eq!(b.app_icon, a.app_icon);
        assert_eq!(b.urgency, Urgency::Critical);
        assert_eq!(b.sound, a.sound);
        assert_eq!(b.sender_unit, a.sender_unit);
        assert!(b.resident);
        assert!(!b.transient);
        assert!(back.items().iter().all(|n| n.actions.is_empty()));
    }

    #[test]
    fn history_without_sender_unit_loads() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::new(1);
        let mut n = sample(1, "old");
        n.sender_unit = Some("app-mail-1.scope".into());
        h.upsert(n);
        save(dir.path(), &h).unwrap();
        let mut v = read_json(dir.path());
        let entry = v["items"][0].as_object_mut().unwrap();
        assert!(entry.remove("sender_unit").is_some());
        write_json(dir.path(), &v);

        let back = load(dir.path());
        assert_eq!(back.get(1).unwrap().summary, "old");
        assert_eq!(back.get(1).unwrap().sender_unit, None);
    }

    #[test]
    fn legacy_path_icons_load_through_safe_loader() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("a.png");
        image::RgbaImage::new(300, 300).save(&png).unwrap();
        let entry = |id: u32, app_icon: &Path, image: &str| {
            let mut e = serde_json::to_value(Entry::from(&sample(id, "x"))).unwrap();
            e["app_icon"] = serde_json::json!({ "path": app_icon });
            e["image"] = serde_json::json!({ "path": image });
            e
        };
        write_json(
            dir.path(),
            &serde_json::json!({
                "next_id": 3,
                "items": [entry(2, Path::new("/dev/zero"), "/dev/zero"), entry(1, &png, "/missing.png")],
            }),
        );
        let back = load(dir.path());
        let z = back.get(2).unwrap();
        assert_eq!((&z.app_icon, &z.image), (&Icon::None, &Icon::None));
        let a = back.get(1).unwrap();
        assert_eq!(a.app_icon, Icon::None);
        assert!(matches!(&a.image, Icon::Thumb(t) if (t.width, t.height) == (64, 64)));
    }

    #[test]
    fn concurrent_saves_do_not_collide() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::new(1);
        h.upsert(with_thumb(1, 1));
        let h = std::sync::Arc::new(h);
        let workers: Vec<_> = (0..4)
            .map(|_| {
                let (dir, h) = (dir.path().to_path_buf(), h.clone());
                std::thread::spawn(move || (0..100).map(|_| save(&dir, &h)).find(|r| r.is_err()))
            })
            .collect();
        for w in workers {
            assert!(w.join().unwrap().is_none(), "a save failed");
        }
        assert_eq!(ids(&load(dir.path())), [1]);
    }

    #[test]
    fn entries_without_id_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        write_json(
            dir.path(),
            &serde_json::json!({ "next_id": 3, "items": [{ "summary": "no id" }, { "id": 2, "summary": "ok" }] }),
        );
        assert_eq!(ids(&load(dir.path())), [2]);
    }

    #[test]
    fn legacy_path_like_names_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        write_json(
            dir.path(),
            &serde_json::json!({ "next_id": 2, "items": [{
                "id": 1,
                "app_icon": { "themed": "../../../../tmp/x" },
                "desktop_entry": "/dev/zero",
            }] }),
        );
        let n = load(dir.path()).get(1).cloned().unwrap();
        assert_eq!((n.app_icon, n.desktop_entry), (Icon::None, None));
    }

    #[test]
    fn entries_missing_fields_still_load() {
        let dir = tempfile::tempdir().unwrap();
        write_json(
            dir.path(),
            &serde_json::json!({ "next_id": 2, "items": [{ "id": 1, "summary": "old" }] }),
        );
        let back = load(dir.path());
        assert_eq!(back.get(1).unwrap().summary, "old");
        assert!(!dir.path().join("notifications.json.bak").exists());
    }

    #[test]
    fn thumb_written_and_reloaded() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::new(1);
        h.upsert(with_thumb(4, 1));
        save(dir.path(), &h).unwrap();
        assert!(thumb_path(dir.path(), 4).is_file());
        assert_eq!(
            read_json(dir.path())["items"][0]["image"],
            serde_json::json!({"thumb": true})
        );

        let back = load(dir.path());
        assert_eq!(back.get(4).unwrap().image, Icon::Thumb(thumb(1)));
    }

    #[test]
    fn replace_with_different_thumb_rewrites_png() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::new(1);
        h.upsert(with_thumb(1, 1));
        save(dir.path(), &h).unwrap();
        h.upsert(with_thumb(1, 9));
        save(dir.path(), &h).unwrap();
        assert_eq!(load_png(&thumb_path(dir.path(), 1)), Some(thumb(9)));
        assert_eq!(
            load(dir.path()).get(1).unwrap().image,
            Icon::Thumb(thumb(9))
        );
    }

    #[test]
    fn unchanged_thumb_not_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::new(1);
        h.upsert(with_thumb(1, 1));
        save(dir.path(), &h).unwrap();
        let path = thumb_path(dir.path(), 1);
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        save(dir.path(), &h).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            before
        );
    }

    #[test]
    fn replace_without_image_removes_png() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::new(1);
        h.upsert(with_thumb(1, 1));
        save(dir.path(), &h).unwrap();
        h.upsert(sample(1, "plain"));
        save(dir.path(), &h).unwrap();
        assert!(!thumb_path(dir.path(), 1).exists());
        assert_eq!(load(dir.path()).get(1).unwrap().image, Icon::None);
    }

    #[test]
    fn missing_png_keeps_entry_without_image() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::new(1);
        h.upsert(with_thumb(4, 1));
        h.upsert(sample(5, "other"));
        save(dir.path(), &h).unwrap();
        std::fs::remove_file(thumb_path(dir.path(), 4)).unwrap();

        let back = load(dir.path());
        assert_eq!(ids(&back), [5, 4]);
        assert_eq!(back.get(4).unwrap().image, Icon::None);
        assert!(!dir.path().join("notifications.json.bak").exists());
    }

    #[test]
    fn corrupt_png_keeps_entry_without_image() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::new(1);
        h.upsert(with_thumb(4, 1));
        save(dir.path(), &h).unwrap();
        std::fs::write(thumb_path(dir.path(), 4), b"not a png").unwrap();
        assert_eq!(load(dir.path()).get(4).unwrap().image, Icon::None);
    }

    #[test]
    fn orphan_png_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::new(1);
        h.upsert(with_thumb(1, 1));
        h.upsert(with_thumb(2, 2));
        save(dir.path(), &h).unwrap();
        let tdir = dir.path().join("notifications");
        std::fs::write(tdir.join("keep.txt"), b"x").unwrap();
        std::fs::write(tdir.join("5.png.bak"), b"x").unwrap();
        std::fs::write(tdir.join("abc.png"), b"x").unwrap();
        std::fs::write(tdir.join("9.png"), b"x").unwrap();
        std::fs::create_dir(tdir.join("7.png")).unwrap();

        h.remove(1);
        save(dir.path(), &h).unwrap();
        assert!(!thumb_path(dir.path(), 1).exists());
        assert!(!tdir.join("9.png").exists());
        assert!(thumb_path(dir.path(), 2).is_file());
        for keep in ["keep.txt", "5.png.bak", "abc.png", "7.png"] {
            assert!(tdir.join(keep).exists(), "{keep} was deleted");
        }
    }

    #[test]
    fn replaced_entry_without_thumb_drops_png() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::new(1);
        h.upsert(with_thumb(1, 1));
        save(dir.path(), &h).unwrap();
        h.upsert(sample(1, "plain"));
        save(dir.path(), &h).unwrap();
        assert!(!thumb_path(dir.path(), 1).exists());
    }

    #[test]
    fn missing_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let h = load(&dir.path().join("nope"));
        assert!(h.items().is_empty());
        assert_eq!(h.next_id(), 1);
    }

    #[test]
    fn corrupt_file_backed_up() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(history_path(dir.path()), "{").unwrap();
        let h = load(dir.path());
        assert!(h.items().is_empty());
        assert_eq!(h.next_id(), 1);
        let bak = dir.path().join("notifications.json.bak");
        assert_eq!(std::fs::read_to_string(bak).unwrap(), "{");
    }

    #[test]
    fn wrong_shape_backed_up() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(history_path(dir.path()), r#"{"items":[{"id":"x"}]}"#).unwrap();
        assert!(load(dir.path()).items().is_empty());
        assert!(dir.path().join("notifications.json.bak").exists());
    }

    #[test]
    fn next_id_never_repeats() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::new(1);
        h.upsert(sample(10, "a"));
        save(dir.path(), &h).unwrap();
        let mut v = read_json(dir.path());
        v["next_id"] = 3.into();
        write_json(dir.path(), &v);
        assert_eq!(load(dir.path()).next_id(), 11);

        v["next_id"] = 0.into();
        v["items"] = serde_json::json!([]);
        write_json(dir.path(), &v);
        assert_eq!(load(dir.path()).next_id(), 1);
    }

    #[test]
    fn load_drops_id_zero_dedupes_and_caps() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::new(1);
        h.upsert(sample(1, "a"));
        save(dir.path(), &h).unwrap();
        let mut v = read_json(dir.path());
        let tmpl = v["items"][0].clone();
        let items: Vec<_> = [0u32, 5, 5]
            .into_iter()
            .chain(100..230)
            .map(|id| {
                let mut e = tmpl.clone();
                e["id"] = id.into();
                e
            })
            .collect();
        v["items"] = items.into();
        write_json(dir.path(), &v);
        let back = load(dir.path());
        assert_eq!(back.items().len(), 100);
        assert!(back.items().iter().all(|n| n.id != 0));
        assert_eq!(back.items()[0].id, 5);
        assert_eq!(back.next_id(), 230);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_thumb_dir_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("9.png"), b"keep").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("notifications")).unwrap();
        let mut h = History::new(1);
        h.upsert(with_thumb(1, 1));
        save(dir.path(), &h).unwrap();
        assert!(!outside.path().join("1.png").exists());
        assert_eq!(
            std::fs::read(outside.path().join("9.png")).unwrap(),
            b"keep"
        );
        assert_eq!(ids(&load(dir.path())), [1]);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_png_not_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("victim");
        std::fs::write(&target, b"keep").unwrap();
        std::fs::create_dir(dir.path().join("notifications")).unwrap();
        std::os::unix::fs::symlink(&target, thumb_path(dir.path(), 1)).unwrap();
        let mut h = History::new(1);
        h.upsert(with_thumb(1, 1));
        save(dir.path(), &h).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"keep");
        assert!(
            thumb_path(dir.path(), 1)
                .symlink_metadata()
                .unwrap()
                .is_file()
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_tmp_not_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("victim");
        std::fs::write(&target, b"keep").unwrap();
        std::os::unix::fs::symlink(&target, dir.path().join("notifications.json.tmp")).unwrap();
        let mut h = History::new(1);
        h.upsert(sample(1, "a"));
        save(dir.path(), &h).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"keep");
        assert_eq!(ids(&load(dir.path())), [1]);
    }
}
