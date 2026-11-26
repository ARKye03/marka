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
        }
        let lock = Self::lock(path)?;
        let mut db = match Self::open_file(path).await {
            Ok(db) => db,
            Err(Error::Turso(e)) => {
                log::warn!("clip db {} unusable ({e}), moving aside", path.display());
                Self::move_aside(path)?;
                Self::open_file(path).await?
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

    fn move_aside(path: &Path) -> Result<()> {
        fs::rename(path, sibling(path, ".bak"))?;
        for suffix in ["-wal", "-shm", "-log"] {
            match fs::rename(
                sibling(path, suffix),
                sibling(path, &format!(".bak{suffix}")),
            ) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }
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
            assert!(matches!(Db::open(&path).await, Err(Error::Io(_))));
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
}
