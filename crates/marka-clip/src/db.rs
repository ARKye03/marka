use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use turso::{Builder, Connection, Database, IntoParams, Row};

#[derive(Debug)]
pub enum Error {
    Turso(turso::Error),
    Io(std::io::Error),
    Corrupt(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Turso(e) => write!(f, "turso: {e}"),
            Error::Io(e) => write!(f, "io: {e}"),
            Error::Corrupt(m) => write!(f, "corrupt data: {m}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Turso(e) => Some(e),
            Error::Io(e) => Some(e),
            Error::Corrupt(_) => None,
        }
    }
}

impl From<turso::Error> for Error {
    fn from(e: turso::Error) -> Self {
        Error::Turso(e)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

const SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS entries (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        hash BLOB UNIQUE,
        created_at INTEGER,
        pinned INTEGER,
        kind TEXT,
        preview TEXT,
        search_text TEXT,
        size INTEGER
    )",
    "CREATE TABLE IF NOT EXISTS items (entry_id INTEGER, mime TEXT, data BLOB)",
    "CREATE INDEX IF NOT EXISTS items_entry ON items(entry_id)",
    "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT)",
    "CREATE INDEX IF NOT EXISTS entries_fts ON entries USING fts (search_text)",
];

const SIDECARS: [&str; 4] = ["", "-wal", "-shm", "-log"];

pub struct Db {
    _db: Database,
    conn: Connection,
    _lock: Option<File>,
}

impl Db {
    pub async fn open(path: &Path) -> Result<Db> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
        }
        let lock = Self::lock(path)?;
        let mut db = match Self::open_file(path).await {
            Ok(db) => db,
            Err(Error::Turso(e)) if is_unusable_db(&e) => {
                let bak = Self::move_aside(path)?;
                log::warn!(
                    "clip db {} unusable ({e}), moved to {}",
                    path.display(),
                    bak.display()
                );
                match Self::open_file(path).await {
                    Ok(db) => db,
                    Err(e) => {
                        // A leftover would become another backup on every restart.
                        for suffix in SIDECARS {
                            let _ = fs::remove_file(sibling(path, suffix));
                        }
                        return Err(e);
                    }
                }
            }
            Err(e) => return Err(e),
        };
        db._lock = Some(lock);
        Ok(db)
    }

    pub async fn memory() -> Result<Db> {
        Self::init(":memory:").await
    }

    fn lock(path: &Path) -> Result<File> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(sibling(path, ".lock"))?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        match file.try_lock() {
            Ok(()) => Ok(file),
            Err(TryLockError::WouldBlock) => Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                format!("{} is in use by another process", path.display()),
            ))),
            Err(TryLockError::Error(e)) => Err(e.into()),
        }
    }

    pub async fn execute(&self, sql: &str, params: impl IntoParams) -> Result<u64> {
        Ok(self.conn.execute(sql, params).await?)
    }

    pub async fn query(&self, sql: &str, params: impl IntoParams) -> Result<Vec<Row>> {
        let mut rows = self.conn.query(sql, params).await?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await? {
            out.push(row);
        }
        Ok(out)
    }

    async fn open_file(path: &Path) -> Result<Db> {
        // Pre-create sidecars: turso makes them with the process umask.
        for target in [path.to_path_buf(), sibling(path, "-wal")] {
            OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(&target)?;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o600))?;
        }
        Self::init(&path.to_string_lossy()).await
    }

    async fn init(location: &str) -> Result<Db> {
        let db = Builder::new_local(location)
            .experimental_index_method(true)
            .build()
            .await?;
        let conn = db.connect()?;
        for stmt in SCHEMA {
            conn.execute(stmt, ()).await?;
        }
        Ok(Db {
            _db: db,
            conn,
            _lock: None,
        })
    }

    /// Renames the db and its sidecars to the first free `.bak`, `.bak.1`, ... name.
    fn move_aside(path: &Path) -> Result<PathBuf> {
        let bak = (0..)
            .map(|n| match n {
                0 => sibling(path, ".bak"),
                n => sibling(path, &format!(".bak.{n}")),
            })
            .find(|bak| {
                SIDECARS
                    .iter()
                    .all(|s| fs::symlink_metadata(sibling(bak, s)).is_err())
            })
            .expect("unbounded range");
        for suffix in SIDECARS {
            match fs::rename(sibling(path, suffix), sibling(&bak, suffix)) {
                Err(e) if suffix.is_empty() || e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(e.into());
                }
                _ => {}
            }
        }
        Ok(bak)
    }
}

/// Only errors that say the file itself is not a database; I/O, full disk, busy and the
/// catch-all `Error` keep the file where it is.
fn is_unusable_db(e: &turso::Error) -> bool {
    matches!(e, turso::Error::NotAdb(_) | turso::Error::Corrupt(_))
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use turso::Value;

    use super::*;

    const INSERT_ENTRY: &str = "INSERT INTO entries (hash, created_at, pinned, kind, preview, search_text, size) VALUES (?1, 1, 0, 'text', ?2, ?3, 1)";

    #[test]
    fn blob_round_trip() {
        smol::block_on(async {
            let db = Db::memory().await.unwrap();
            let blob: Vec<u8> = (0..1024 * 1024).map(|i| (i * 31 % 256) as u8).collect();
            assert!(std::str::from_utf8(&blob).is_err());
            db.execute(
                "INSERT INTO items (entry_id, mime, data) VALUES (1, 'application/octet-stream', ?1)",
                [Value::Blob(blob.clone())],
            )
            .await
            .unwrap();
            let rows = db
                .query("SELECT data FROM items WHERE entry_id = 1", ())
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].get_value(0).unwrap(), Value::Blob(blob));
        });
    }

    #[test]
    fn fts_search_finds_text() {
        smol::block_on(async {
            let db = Db::memory().await.unwrap();
            db.execute(INSERT_ENTRY, (vec![1u8], "p1", "hello world"))
                .await
                .unwrap();
            db.execute(INSERT_ENTRY, (vec![2u8], "p2", "goodbye moon"))
                .await
                .unwrap();
            let rows = db
                .query(
                    "SELECT preview FROM entries WHERE search_text MATCH ?1",
                    ["hello"],
                )
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].get_value(0).unwrap(), Value::Text("p1".into()));
        });
    }

    #[test]
    fn reopen_persists() {
        let _gate = crate::testbus::fork_gate();
        smol::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("clip").join("clip.db");
            {
                let db = Db::open(&path).await.unwrap();
                db.execute(INSERT_ENTRY, (vec![7u8], "kept", "kept text"))
                    .await
                    .unwrap();
            }
            let db = Db::open(&path).await.unwrap();
            let rows = db.query("SELECT preview FROM entries", ()).await.unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].get_value(0).unwrap(), Value::Text("kept".into()));
        });
    }

    #[test]
    fn file_modes() {
        smol::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("clip").join("clip.db");
            let db = Db::open(&path).await.unwrap();
            db.execute(INSERT_ENTRY, (vec![1u8], "p", "text"))
                .await
                .unwrap();
            let mode =
                |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(path.parent().unwrap()), 0o700);
            for entry in std::fs::read_dir(path.parent().unwrap()).unwrap() {
                let p = entry.unwrap().path();
                assert_eq!(mode(&p), 0o600, "{}", p.display());
            }
        });
    }

    #[test]
    fn existing_parent_dir_is_tightened() {
        smol::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path().join("share");
            let parent = data.join("marka");
            std::fs::create_dir_all(&parent).unwrap();
            std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
            drop(Db::open(&parent.join("clip.db")).await.unwrap());
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&parent), 0o700);
            assert_eq!(mode(&data), 0o755);
        });
    }

    #[test]
    fn second_open_is_refused_and_db_untouched() {
        let _gate = crate::testbus::fork_gate();
        smol::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("clip.db");
            let first = Db::open(&path).await.unwrap();
            first
                .execute(INSERT_ENTRY, (vec![1u8], "p", "text"))
                .await
                .unwrap();
            match Db::open(&path).await {
                Err(Error::Io(e)) => assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock),
                other => panic!("expected WouldBlock, got {:?}", other.map(|_| ())),
            }
            assert!(!dir.path().join("clip.db.bak").exists());
            let rows = first
                .query("SELECT count(*) FROM entries", ())
                .await
                .unwrap();
            assert_eq!(rows[0].get_value(0).unwrap(), Value::Integer(1));
            drop(first);
            assert!(Db::open(&path).await.is_ok());
        });
    }

    #[test]
    fn io_error_does_not_move_db_aside() {
        smol::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("clip.db");
            drop(Db::open(&path).await.unwrap());
            let before = std::fs::read(&path).unwrap();
            let wal = dir.path().join("clip.db-wal");
            let _ = std::fs::remove_file(&wal);
            std::fs::create_dir(&wal).unwrap();
            match Db::open(&path).await {
                Err(Error::Io(e)) => assert_ne!(e.kind(), std::io::ErrorKind::WouldBlock),
                other => panic!("expected an io error, got {:?}", other.map(|_| ())),
            }
            assert!(!dir.path().join("clip.db.bak").exists());
            assert_eq!(std::fs::read(&path).unwrap(), before);
        });
    }

    #[test]
    fn move_aside_keeps_wal() {
        smol::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("clip.db");
            std::fs::write(&path, b"garbage".repeat(1000)).unwrap();
            std::fs::write(dir.path().join("clip.db-wal"), b"wal bytes").unwrap();
            Db::open(&path).await.unwrap();
            assert!(dir.path().join("clip.db.bak").exists());
            assert_eq!(
                std::fs::read(dir.path().join("clip.db.bak-wal")).unwrap(),
                b"wal bytes"
            );
        });
    }

    #[test]
    fn corrupt_file_moves_aside() {
        smol::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("clip.db");
            let garbage = b"this is definitely not a database file, just garbage bytes".repeat(100);
            std::fs::write(&path, &garbage).unwrap();
            let db = Db::open(&path).await.unwrap();
            let rows = db.query("SELECT count(*) FROM entries", ()).await.unwrap();
            assert_eq!(rows[0].get_value(0).unwrap(), Value::Integer(0));
            assert_eq!(
                std::fs::read(dir.path().join("clip.db.bak")).unwrap(),
                garbage
            );
        });
    }

    #[test]
    fn non_corruption_turso_error_does_not_move_db_aside() {
        use std::io::ErrorKind;
        let healthy = [
            turso::Error::IoError(ErrorKind::StorageFull, "write"),
            turso::Error::IoError(ErrorKind::Other, "read"),
            turso::Error::DatabaseFull("full".into()),
            turso::Error::Busy("locked".into()),
            turso::Error::Readonly("ro".into()),
            turso::Error::Misuse("misuse".into()),
            turso::Error::Error("I/O error: No space left on device".into()),
        ];
        for e in &healthy {
            assert!(!is_unusable_db(e), "{e:?}");
        }
        assert!(is_unusable_db(&turso::Error::NotAdb("x".into())));
        assert!(is_unusable_db(&turso::Error::Corrupt("x".into())));
    }

    #[test]
    fn second_corruption_keeps_first_backup() {
        let _gate = crate::testbus::fork_gate();
        smol::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("clip.db");
            let first = b"first garbage, not a database".repeat(100);
            let second = b"second garbage, not a database".repeat(100);
            std::fs::write(&path, &first).unwrap();
            std::fs::write(dir.path().join("clip.db-wal"), b"first wal").unwrap();
            drop(Db::open(&path).await.unwrap());
            std::fs::write(&path, &second).unwrap();
            std::fs::write(dir.path().join("clip.db-wal"), b"second wal").unwrap();
            drop(Db::open(&path).await.unwrap());
            let read = |name: &str| std::fs::read(dir.path().join(name)).unwrap();
            assert_eq!(read("clip.db.bak"), first);
            assert_eq!(read("clip.db.bak-wal"), b"first wal");
            assert_eq!(read("clip.db.bak.1"), second);
            assert_eq!(read("clip.db.bak.1-wal"), b"second wal");
        });
    }
}
