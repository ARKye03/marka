use std::{cmp::Reverse, future::Future};

use turso::{Row, Value};

use crate::{Db, Error, Item, Kind, Result, Snapshot, Summary};

#[derive(Clone, Debug)]
pub struct Query {
    pub text: Option<String>,
    pub kind: Option<Kind>,
    pub limit: u32,
}

/// Retention caps over unpinned entries; pinned entries never count toward either.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_entries: usize,
    pub max_total_bytes: u64,
}

impl Limits {
    pub const DEFAULT: Limits = Limits {
        max_entries: 200,
        max_total_bytes: 256 * 1024 * 1024,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inserted {
    pub id: i64,
    pub fresh: bool,
}

// Explicit `+ Send` futures so implementations stay usable from `smol::spawn`.
pub trait Store {
    fn insert(&self, snap: &Snapshot, now_ms: i64)
    -> impl Future<Output = Result<Inserted>> + Send;
    fn list(&self, q: &Query) -> impl Future<Output = Result<Vec<Summary>>> + Send;
    fn snapshot(&self, id: i64) -> impl Future<Output = Result<Option<Snapshot>>> + Send;
    fn data(&self, id: i64, mime: &str) -> impl Future<Output = Result<Option<Vec<u8>>>> + Send;
    /// Empty when the id is unknown.
    fn mimes(&self, id: i64) -> impl Future<Output = Result<Vec<String>>> + Send;
    fn touch(&self, id: i64, now_ms: i64) -> impl Future<Output = Result<()>> + Send;
    fn set_pinned(&self, id: i64, pinned: bool) -> impl Future<Output = Result<bool>> + Send;
    fn delete(&self, id: i64) -> impl Future<Output = Result<bool>> + Send;
    fn clear(&self, keep_pinned: bool) -> impl Future<Output = Result<u64>> + Send;
    /// Deletes the oldest unpinned entries until both limits hold; returns how many went.
    fn evict(&self, limits: &Limits) -> impl Future<Output = Result<u64>> + Send;
    fn count(&self) -> impl Future<Output = Result<u64>> + Send;
    fn recording(&self) -> impl Future<Output = Result<bool>> + Send;
    fn set_recording(&self, on: bool) -> impl Future<Output = Result<()>> + Send;
}

pub struct TursoStore {
    db: Db,
}

// Not safe against interleaved calls: one connection, and `insert`/`delete`/`clear` hold a
// transaction across awaits. The owner must serialize calls.
impl TursoStore {
    pub fn new(db: Db) -> TursoStore {
        TursoStore { db }
    }

    async fn list_where(
        &self,
        mut clauses: Vec<String>,
        mut params: Vec<Value>,
        q: &Query,
    ) -> Result<Vec<Summary>> {
        if let Some(kind) = q.kind {
            params.push(Value::Text(kind.as_str().into()));
            clauses.push(format!("kind = ?{}", params.len()));
        }
        params.push(Value::Integer(q.limit.into()));
        let filter = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };
        let sql = format!(
            "SELECT id, created_at, pinned, kind, preview, size FROM entries {filter} \
             ORDER BY pinned DESC, created_at DESC, id DESC LIMIT ?{}",
            params.len()
        );
        self.db
            .query(&sql, params)
            .await?
            .iter()
            .map(summary)
            .collect()
    }

    async fn begin(&self) -> Result<()> {
        self.db.execute("BEGIN", ()).await?;
        Ok(())
    }

    async fn finish<T>(&self, r: Result<T>) -> Result<T> {
        let r = match r {
            Ok(v) => self.db.execute("COMMIT", ()).await.map(|_| v),
            Err(e) => Err(e),
        };
        if r.is_err()
            && let Err(e) = self.db.execute("ROLLBACK", ()).await
        {
            log::warn!("clip rollback failed: {e}");
        }
        r
    }

    async fn insert_new(&self, snap: &Snapshot, now_ms: i64) -> Result<i64> {
        let hash = snap.hash().to_vec();
        self.db
            .execute(
                "INSERT INTO entries (hash, created_at, pinned, kind, preview, search_text, size) \
                 VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6)",
                vec![
                    Value::Blob(hash.clone()),
                    Value::Integer(now_ms),
                    Value::Text(snap.kind().as_str().into()),
                    Value::Text(snap.preview()),
                    Value::Text(snap.search_text()),
                    Value::Integer(snap.size() as i64),
                ],
            )
            .await?;
        let id = self
            .id_by_hash(&hash)
            .await?
            .ok_or_else(|| Error::Corrupt("entry missing right after insert".into()))?;
        for item in &snap.items {
            self.db
                .execute(
                    "INSERT INTO items (entry_id, mime, data) VALUES (?1, ?2, ?3)",
                    vec![
                        Value::Integer(id),
                        Value::Text(item.mime.clone()),
                        Value::Blob(item.data.clone()),
                    ],
                )
                .await?;
        }
        Ok(id)
    }

    async fn id_by_hash(&self, hash: &[u8]) -> Result<Option<i64>> {
        let rows = self
            .db
            .query(
                "SELECT id FROM entries WHERE hash = ?1",
                [Value::Blob(hash.to_vec())],
            )
            .await?;
        rows.first().map(|r| int(r, 0)).transpose()
    }

    async fn delete_where(&self, entries_where: &str) -> Result<u64> {
        self.begin().await?;
        let r = async {
            self.db
                .execute(
                    &format!(
                        "DELETE FROM items WHERE entry_id IN (SELECT id FROM entries WHERE {entries_where})"
                    ),
                    (),
                )
                .await?;
            self.db
                .execute(&format!("DELETE FROM entries WHERE {entries_where}"), ())
                .await
        }
        .await;
        self.finish(r).await
    }
}

impl Store for TursoStore {
    async fn insert(&self, snap: &Snapshot, now_ms: i64) -> Result<Inserted> {
        let hash = snap.hash();
        let moved = self
            .db
            .execute(
                "UPDATE entries SET created_at = ?1 WHERE hash = ?2",
                vec![Value::Integer(now_ms), Value::Blob(hash.to_vec())],
            )
            .await?;
        if moved > 0
            && let Some(id) = self.id_by_hash(&hash).await?
        {
            return Ok(Inserted { id, fresh: false });
        }
        self.begin().await?;
        let r = self.insert_new(snap, now_ms).await;
        let id = self.finish(r).await?;
        Ok(Inserted { id, fresh: true })
    }

    async fn list(&self, q: &Query) -> Result<Vec<Summary>> {
        let Some(text) = &q.text else {
            return self.list_where(Vec::new(), Vec::new(), q).await;
        };
        let Some(t) = terms(text) else {
            return Ok(Vec::new());
        };
        let mut clauses = vec!["kind != 'image'".to_string()];
        let mut params = Vec::new();
        if let Some(fts) = fts_query(&t.exact) {
            params.push(Value::Text(fts));
            clauses.push(format!("search_text MATCH ?{}", params.len()));
        }
        if let Some(p) = &t.partial {
            params.push(Value::Text(p.clone()));
            clauses.push(format!("instr(lower(search_text), ?{}) > 0", params.len()));
        }
        let mut hits = self.list_where(clauses, params, q).await?;

        let mut clauses = vec!["kind = 'image'".to_string()];
        let mut params = Vec::new();
        for tok in t.exact.iter().chain(&t.partial) {
            params.push(Value::Text(tok.clone()));
            let n = params.len();
            clauses.push(format!(
                "(instr('image', ?{n}) > 0 OR id IN \
                 (SELECT entry_id FROM items WHERE instr(lower(mime), ?{n}) > 0))"
            ));
        }
        hits.extend(self.list_where(clauses, params, q).await?);
        // MATCH cannot sit under OR, hence two queries merged here.
        hits.sort_by_key(|s| (Reverse(s.pinned), Reverse(s.created_at), Reverse(s.id)));
        hits.truncate(q.limit as usize);
        Ok(hits)
    }

    async fn snapshot(&self, id: i64) -> Result<Option<Snapshot>> {
        let rows = self
            .db
            .query(
                "SELECT mime, data FROM items WHERE entry_id = ?1 ORDER BY rowid",
                [id],
            )
            .await?;
        if rows.is_empty() {
            return Ok(None);
        }
        let items = rows
            .iter()
            .map(|r| {
                Ok(Item {
                    mime: text_col(r, 0)?,
                    data: blob(r, 1)?,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Some(Snapshot { items }))
    }

    async fn data(&self, id: i64, mime: &str) -> Result<Option<Vec<u8>>> {
        let rows = self
            .db
            .query(
                "SELECT data FROM items WHERE entry_id = ?1 AND mime = ?2 LIMIT 1",
                vec![Value::Integer(id), Value::Text(mime.into())],
            )
            .await?;
        rows.first().map(|r| blob(r, 0)).transpose()
    }

    async fn mimes(&self, id: i64) -> Result<Vec<String>> {
        self.db
            .query(
                "SELECT mime FROM items WHERE entry_id = ?1 ORDER BY rowid",
                [id],
            )
            .await?
            .iter()
            .map(|r| text_col(r, 0))
            .collect()
    }

    async fn touch(&self, id: i64, now_ms: i64) -> Result<()> {
        self.db
            .execute(
                "UPDATE entries SET created_at = ?1 WHERE id = ?2",
                [now_ms, id],
            )
            .await?;
        Ok(())
    }

    async fn set_pinned(&self, id: i64, pinned: bool) -> Result<bool> {
        let n = self
            .db
            .execute(
                "UPDATE entries SET pinned = ?1 WHERE id = ?2",
                [i64::from(pinned), id],
            )
            .await?;
        Ok(n > 0)
    }

    async fn delete(&self, id: i64) -> Result<bool> {
        Ok(self.delete_where(&format!("id = {id}")).await? > 0)
    }

    async fn clear(&self, keep_pinned: bool) -> Result<u64> {
        self.delete_where(if keep_pinned { "pinned = 0" } else { "1 = 1" })
            .await
    }

    async fn evict(&self, limits: &Limits) -> Result<u64> {
        let rows = self
            .db
            .query(
                "SELECT id, size FROM entries WHERE pinned = 0 ORDER BY created_at ASC, id ASC",
                (),
            )
            .await?;
        let mut count = rows.len();
        let mut total = rows.iter().try_fold(0u64, |acc, r| {
            Ok::<_, Error>(acc.saturating_add(int(r, 1)?.max(0) as u64))
        })?;
        let mut doomed = Vec::new();
        for r in &rows {
            if count <= limits.max_entries && total <= limits.max_total_bytes {
                break;
            }
            doomed.push(int(r, 0)?.to_string());
            count -= 1;
            total = total.saturating_sub(int(r, 1)?.max(0) as u64);
        }
        if doomed.is_empty() {
            return Ok(0);
        }
        self.delete_where(&format!("pinned = 0 AND id IN ({})", doomed.join(",")))
            .await
    }

    async fn count(&self) -> Result<u64> {
        let rows = self.db.query("SELECT count(*) FROM entries", ()).await?;
        Ok(int(&rows[0], 0)?.max(0) as u64)
    }

    async fn recording(&self) -> Result<bool> {
        let rows = self
            .db
            .query("SELECT value FROM meta WHERE key = 'recording'", ())
            .await?;
        match rows.first() {
            Some(r) => Ok(text_col(r, 0)? != "0"),
            None => Ok(true),
        }
    }

    async fn set_recording(&self, on: bool) -> Result<()> {
        self.begin().await?;
        let r = async {
            self.db
                .execute("DELETE FROM meta WHERE key = 'recording'", ())
                .await?;
            self.db
                .execute(
                    "INSERT INTO meta (key, value) VALUES ('recording', ?1)",
                    [if on { "1" } else { "0" }],
                )
                .await
        }
        .await;
        self.finish(r).await.map(|_| ())
    }
}

struct Terms {
    exact: Vec<String>,
    partial: Option<String>,
}

/// Tokens split on non-alphanumerics; unless the text ends in whitespace the last token is a
/// lowercased prefix-in-progress and matched by substring instead of as a full FTS term.
fn terms(text: &str) -> Option<Terms> {
    let mut exact: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect();
    let partial = if text.ends_with(char::is_whitespace) {
        None
    } else {
        exact.pop()
    };
    (partial.is_some() || !exact.is_empty()).then_some(Terms { exact, partial })
}

/// Maps exact tokens to `+"tok" +"tok"` (all terms required); the quotes neutralize
/// `AND`/`OR`/`NOT` and tokens carry no punctuation, so nothing reaches the FTS parser raw.
fn fts_query(exact: &[String]) -> Option<String> {
    (!exact.is_empty()).then(|| {
        exact
            .iter()
            .map(|t| format!("+\"{t}\""))
            .collect::<Vec<_>>()
            .join(" ")
    })
}

fn corrupt(row_col: usize, want: &str, got: &Value) -> Error {
    Error::Corrupt(format!("column {row_col}: expected {want}, got {got:?}"))
}

fn int(r: &Row, i: usize) -> Result<i64> {
    match r.get_value(i)? {
        Value::Integer(n) => Ok(n),
        v => Err(corrupt(i, "integer", &v)),
    }
}

fn text_col(r: &Row, i: usize) -> Result<String> {
    match r.get_value(i)? {
        Value::Text(s) => Ok(s),
        v => Err(corrupt(i, "text", &v)),
    }
}

fn blob(r: &Row, i: usize) -> Result<Vec<u8>> {
    match r.get_value(i)? {
        Value::Blob(b) => Ok(b),
        v => Err(corrupt(i, "blob", &v)),
    }
}

fn summary(r: &Row) -> Result<Summary> {
    let kind = text_col(r, 3)?;
    Ok(Summary {
        id: int(r, 0)?,
        created_at: int(r, 1)?,
        pinned: int(r, 2)? != 0,
        kind: Kind::parse(&kind).ok_or_else(|| Error::Corrupt(format!("unknown kind {kind:?}")))?,
        preview: text_col(r, 4)?,
        size: int(r, 5)?.max(0) as u64,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn item(mime: &str, data: &[u8]) -> Item {
        Item {
            mime: mime.into(),
            data: data.to_vec(),
        }
    }

    fn text(s: &str) -> Snapshot {
        Snapshot::new(vec![item("text/plain", s.as_bytes())]).unwrap()
    }

    fn image(bytes: &[u8]) -> Snapshot {
        Snapshot::new(vec![item("image/png", bytes)]).unwrap()
    }

    fn q(text: Option<&str>, kind: Option<Kind>) -> Query {
        Query {
            text: text.map(Into::into),
            kind,
            limit: 100,
        }
    }

    async fn store() -> TursoStore {
        TursoStore::new(Db::memory().await.unwrap())
    }

    fn ids(v: &[Summary]) -> Vec<i64> {
        v.iter().map(|s| s.id).collect()
    }

    async fn raw_count(s: &TursoStore, table: &str) -> i64 {
        let rows =
            s.db.query(&format!("SELECT count(*) FROM {table}"), ())
                .await
                .unwrap();
        match rows[0].get_value(0).unwrap() {
            Value::Integer(n) => n,
            v => panic!("{v:?}"),
        }
    }

    #[test]
    fn insert_then_list_newest_first() {
        smol::block_on(async {
            let s = store().await;
            let a = s.insert(&text("a"), 10).await.unwrap();
            let b = s.insert(&text("b"), 20).await.unwrap();
            let c = s.insert(&text("c"), 15).await.unwrap();
            assert!(a.fresh && b.fresh && c.fresh);
            let list = s.list(&q(None, None)).await.unwrap();
            assert_eq!(ids(&list), vec![b.id, c.id, a.id]);
            let top = &list[0];
            assert_eq!(top.created_at, 20);
            assert_eq!(top.kind, Kind::Text);
            assert_eq!(top.preview, "b");
            assert_eq!(top.size, 1);
            assert!(!top.pinned);
        });
    }

    #[test]
    fn duplicate_moves_to_top_not_fresh() {
        smol::block_on(async {
            let s = store().await;
            let a = s.insert(&text("a"), 10).await.unwrap();
            let b = s.insert(&text("b"), 20).await.unwrap();
            let again = s.insert(&text("a"), 30).await.unwrap();
            assert_eq!(
                again,
                Inserted {
                    id: a.id,
                    fresh: false
                }
            );
            assert_eq!(s.count().await.unwrap(), 2);
            assert_eq!(raw_count(&s, "items").await, 2);
            let list = s.list(&q(None, None)).await.unwrap();
            assert_eq!(ids(&list), vec![a.id, b.id]);
            assert_eq!(list[0].created_at, 30);
            let hits = s.list(&q(Some("a"), None)).await.unwrap();
            assert_eq!(ids(&hits), vec![a.id]);
        });
    }

    #[test]
    fn list_pinned_first_without_query() {
        smol::block_on(async {
            let s = store().await;
            let a = s.insert(&text("a"), 10).await.unwrap().id;
            let b = s.insert(&text("b"), 20).await.unwrap().id;
            let c = s.insert(&text("c"), 30).await.unwrap().id;
            assert!(s.set_pinned(a, true).await.unwrap());
            let list = s.list(&q(None, None)).await.unwrap();
            assert_eq!(ids(&list), vec![a, c, b]);
            assert!(list[0].pinned);
            assert!(s.set_pinned(a, true).await.unwrap());
            assert!(!s.set_pinned(9999, true).await.unwrap());
            assert!(s.set_pinned(a, false).await.unwrap());
            let list = s.list(&q(None, None)).await.unwrap();
            assert_eq!(ids(&list), vec![c, b, a]);
        });
    }

    #[test]
    fn search_keeps_pins_first() {
        smol::block_on(async {
            let s = store().await;
            let a1 = s.insert(&text("a1"), 10).await.unwrap().id;
            let a2 = s.insert(&text("a2"), 20).await.unwrap().id;
            s.set_pinned(a1, true).await.unwrap();
            let hits = s.list(&q(Some("a"), None)).await.unwrap();
            assert_eq!(ids(&hits), vec![a1, a2]);
        });
    }

    #[test]
    fn pins_survive_limit() {
        smol::block_on(async {
            let s = store().await;
            let mut first = 0;
            for i in 0..5 {
                let id = s.insert(&text(&format!("e{i}")), i).await.unwrap().id;
                if i == 0 {
                    first = id;
                }
            }
            s.set_pinned(first, true).await.unwrap();
            let mut query = q(None, None);
            query.limit = 2;
            let hits = s.list(&query).await.unwrap();
            assert_eq!(hits.len(), 2);
            assert_eq!(hits[0].id, first);
        });
    }

    #[test]
    fn partial_last_token() {
        smol::block_on(async {
            let s = store().await;
            let hello = s.insert(&text("hello"), 1).await.unwrap().id;
            let help = s.insert(&text("help me"), 2).await.unwrap().id;
            s.insert(&text("world"), 3).await.unwrap();
            let hw = s.insert(&text("hello world"), 4).await.unwrap().id;
            let hits = s.list(&q(Some("hel"), None)).await.unwrap();
            assert_eq!(ids(&hits), vec![hw, help, hello]);
            let hits = s.list(&q(Some("HEL"), None)).await.unwrap();
            assert_eq!(ids(&hits), vec![hw, help, hello]);
            let hits = s.list(&q(Some("hello wor"), None)).await.unwrap();
            assert_eq!(ids(&hits), vec![hw]);
            assert!(s.list(&q(Some("hel "), None)).await.unwrap().is_empty());
            let hits = s.list(&q(Some("hello "), None)).await.unwrap();
            assert_eq!(ids(&hits), vec![hw, hello]);
        });
    }

    #[test]
    fn punctuation_only_query_is_empty() {
        smol::block_on(async {
            let s = store().await;
            let ab = s.insert(&text("a b"), 1).await.unwrap().id;
            s.insert(&image(b"i"), 2).await.unwrap();
            for odd in ["%", "_", "'", ":", "---", "🙂"] {
                assert!(
                    s.list(&q(Some(odd), None)).await.unwrap().is_empty(),
                    "{odd:?}"
                );
            }
            let hits = s.list(&q(Some("a_b"), None)).await.unwrap();
            assert_eq!(ids(&hits), vec![ab]);
        });
    }

    #[test]
    fn image_matches_kind_and_mime() {
        smol::block_on(async {
            let s = store().await;
            let t = s.insert(&text("png notes"), 1).await.unwrap().id;
            let i = s.insert(&image(b"i"), 2).await.unwrap().id;
            assert_eq!(
                ids(&s.list(&q(Some("png"), None)).await.unwrap()),
                vec![i, t]
            );
            for term in ["image", "ima"] {
                assert_eq!(ids(&s.list(&q(Some(term), None)).await.unwrap()), vec![i]);
            }
            assert!(s.list(&q(Some("jpeg"), None)).await.unwrap().is_empty());
            assert_eq!(
                ids(&s.list(&q(Some("image png"), None)).await.unwrap()),
                vec![i]
            );
        });
    }

    #[test]
    fn text_search_misses_images() {
        smol::block_on(async {
            let s = store().await;
            s.insert(&image(b"png bytes"), 1).await.unwrap();
            assert!(s.list(&q(Some("hello"), None)).await.unwrap().is_empty());
            let by_kind = s.list(&q(None, Some(Kind::Image))).await.unwrap();
            assert_eq!(by_kind.len(), 1);
        });
    }

    #[test]
    fn kind_filter_applies_to_search() {
        smol::block_on(async {
            let s = store().await;
            let t = s.insert(&text("png notes"), 1).await.unwrap().id;
            let i = s.insert(&image(b"i"), 2).await.unwrap().id;
            let hits = s.list(&q(Some("png"), Some(Kind::Image))).await.unwrap();
            assert_eq!(ids(&hits), vec![i]);
            let hits = s.list(&q(Some("png"), Some(Kind::Text))).await.unwrap();
            assert_eq!(ids(&hits), vec![t]);
        });
    }

    #[test]
    fn search_matches_text_and_html_text() {
        smol::block_on(async {
            let s = store().await;
            let plain = s.insert(&text("a haystack"), 1).await.unwrap().id;
            let html =
                Snapshot::new(vec![item("text/html", b"<p><b>needle</b> here</p>")]).unwrap();
            let rich = s.insert(&html, 2).await.unwrap().id;
            let hits = s.list(&q(Some("needle"), None)).await.unwrap();
            assert_eq!(ids(&hits), vec![rich]);
            assert_eq!(hits[0].kind, Kind::Rich);
            let hits = s.list(&q(Some("HAYSTACK"), None)).await.unwrap();
            assert_eq!(ids(&hits), vec![plain]);
            let hits = s.list(&q(Some("here needle"), None)).await.unwrap();
            assert_eq!(ids(&hits), vec![rich]);
            assert!(
                s.list(&q(Some("needle zzz"), None))
                    .await
                    .unwrap()
                    .is_empty()
            );
        });
    }

    #[test]
    fn search_odd_input_never_errors() {
        smol::block_on(async {
            let s = store().await;
            let id = s.insert(&text("say a\"b and foo.bar"), 1).await.unwrap().id;
            for odd in [
                "a\"b", "foo*(", "(", ")", "\"", "\"\"", "*", "+", "-", "-needle", "AND", "OR",
                "NOT", "a AND", "text:x", "x^2", "\\", "[a TO b]", "{", "~", "", "   ", "é\u{0}",
            ] {
                let r = s.list(&q(Some(odd), None)).await;
                assert!(r.is_ok(), "{odd:?}: {:?}", r.err());
            }
            let hits = s.list(&q(Some("a\"b"), None)).await.unwrap();
            assert_eq!(ids(&hits), vec![id]);
            let hits = s.list(&q(Some("foo*("), None)).await.unwrap();
            assert_eq!(ids(&hits), vec![id]);
            assert!(s.list(&q(Some("*"), None)).await.unwrap().is_empty());
            assert!(s.list(&q(Some("   "), None)).await.unwrap().is_empty());
        });
    }

    #[test]
    fn kind_filter() {
        smol::block_on(async {
            let s = store().await;
            let t = s.insert(&text("t"), 1).await.unwrap().id;
            let i = s.insert(&image(b"i"), 2).await.unwrap().id;
            assert_eq!(
                ids(&s.list(&q(None, Some(Kind::Text))).await.unwrap()),
                vec![t]
            );
            assert_eq!(
                ids(&s.list(&q(None, Some(Kind::Image))).await.unwrap()),
                vec![i]
            );
            assert_eq!(
                ids(&s.list(&q(Some("t"), Some(Kind::Text))).await.unwrap()),
                vec![t]
            );
            assert!(
                s.list(&q(Some("t"), Some(Kind::Image)))
                    .await
                    .unwrap()
                    .is_empty()
            );
        });
    }

    #[test]
    fn snapshot_round_trips_all_items() {
        smol::block_on(async {
            let s = store().await;
            let snap = Snapshot::new(vec![
                item("text/plain", b"plain"),
                item("text/html", b"<i>rich</i>"),
                item("image/png", &[0, 159, 146, 150, 255]),
            ])
            .unwrap();
            let id = s.insert(&snap, 1).await.unwrap().id;
            let got = s.snapshot(id).await.unwrap().unwrap();
            assert_eq!(got, snap);
            assert_eq!(got.hash(), snap.hash());
            assert!(s.snapshot(id + 1).await.unwrap().is_none());
        });
    }

    #[test]
    fn data_returns_requested_mime() {
        smol::block_on(async {
            let s = store().await;
            let snap = Snapshot::new(vec![
                item("text/plain", b"plain"),
                item("text/html", b"<i>rich</i>"),
            ])
            .unwrap();
            let id = s.insert(&snap, 1).await.unwrap().id;
            assert_eq!(
                s.data(id, "text/html").await.unwrap().unwrap(),
                b"<i>rich</i>"
            );
            assert_eq!(s.data(id, "text/plain").await.unwrap().unwrap(), b"plain");
            assert!(s.data(id, "image/png").await.unwrap().is_none());
            assert!(s.data(id + 1, "text/plain").await.unwrap().is_none());
        });
    }

    #[test]
    fn mimes_in_stored_order() {
        smol::block_on(async {
            let s = store().await;
            let snap = Snapshot::new(vec![
                item("text/html", b"<i>rich</i>"),
                item("text/plain", b"plain"),
            ])
            .unwrap();
            let id = s.insert(&snap, 1).await.unwrap().id;
            assert_eq!(s.mimes(id).await.unwrap(), ["text/html", "text/plain"]);
            assert!(s.mimes(id + 1).await.unwrap().is_empty());
        });
    }

    #[test]
    fn delete_removes_items() {
        smol::block_on(async {
            let s = store().await;
            let snap = Snapshot::new(vec![
                item("text/plain", b"plain"),
                item("text/html", b"<i>rich</i>"),
            ])
            .unwrap();
            let keep = s.insert(&text("keep"), 1).await.unwrap().id;
            let id = s.insert(&snap, 2).await.unwrap().id;
            assert_eq!(raw_count(&s, "items").await, 3);
            assert!(s.delete(id).await.unwrap());
            assert!(!s.delete(id).await.unwrap());
            assert_eq!(raw_count(&s, "items").await, 1);
            assert_eq!(s.count().await.unwrap(), 1);
            assert!(s.snapshot(id).await.unwrap().is_none());
            assert!(s.snapshot(keep).await.unwrap().is_some());
            assert!(s.list(&q(Some("plain"), None)).await.unwrap().is_empty());
            let again = s.insert(&snap, 3).await.unwrap();
            assert!(again.fresh);
        });
    }

    #[test]
    fn clear_keep_pinned() {
        smol::block_on(async {
            let s = store().await;
            let a = s.insert(&text("a"), 1).await.unwrap().id;
            s.insert(&text("b"), 2).await.unwrap();
            s.insert(&image(b"c"), 3).await.unwrap();
            s.set_pinned(a, true).await.unwrap();
            assert_eq!(s.clear(true).await.unwrap(), 2);
            assert_eq!(ids(&s.list(&q(None, None)).await.unwrap()), vec![a]);
            assert_eq!(raw_count(&s, "items").await, 1);
        });
    }

    #[test]
    fn clear_all() {
        smol::block_on(async {
            let s = store().await;
            let a = s.insert(&text("a"), 1).await.unwrap().id;
            s.insert(&text("b"), 2).await.unwrap();
            s.set_pinned(a, true).await.unwrap();
            assert_eq!(s.clear(false).await.unwrap(), 2);
            assert_eq!(s.count().await.unwrap(), 0);
            assert_eq!(raw_count(&s, "items").await, 0);
            assert_eq!(s.clear(false).await.unwrap(), 0);
        });
    }

    #[test]
    fn ids_not_reused_after_clear() {
        smol::block_on(async {
            let s = store().await;
            let first = s.insert(&text("a"), 1).await.unwrap().id;
            s.clear(false).await.unwrap();
            let second = s.insert(&text("b"), 2).await.unwrap().id;
            assert!(second > first);
            let third = s.insert(&text("c"), 3).await.unwrap().id;
            s.delete(third).await.unwrap();
            assert!(s.insert(&text("d"), 4).await.unwrap().id > third);
        });
    }

    #[test]
    fn touch_moves_to_top() {
        smol::block_on(async {
            let s = store().await;
            let a = s.insert(&text("a"), 1).await.unwrap().id;
            let b = s.insert(&text("b"), 2).await.unwrap().id;
            s.touch(a, 3).await.unwrap();
            assert_eq!(ids(&s.list(&q(None, None)).await.unwrap()), vec![a, b]);
        });
    }

    #[test]
    fn recording_default_true_and_persists() {
        let _gate = crate::testbus::fork_gate();
        smol::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("clip.db");
            {
                let s = TursoStore::new(Db::open(&path).await.unwrap());
                assert!(s.recording().await.unwrap());
                s.set_recording(false).await.unwrap();
                assert!(!s.recording().await.unwrap());
                s.set_recording(false).await.unwrap();
            }
            let s = TursoStore::new(Db::open(&path).await.unwrap());
            assert!(!s.recording().await.unwrap());
            s.set_recording(true).await.unwrap();
            assert!(s.recording().await.unwrap());
        });
    }

    #[test]
    fn limit_applies() {
        smol::block_on(async {
            let s = store().await;
            for i in 0..5 {
                s.insert(&text(&format!("needle {i}")), i).await.unwrap();
            }
            let mut query = q(None, None);
            query.limit = 2;
            assert_eq!(s.list(&query).await.unwrap().len(), 2);
            query.text = Some("needle".into());
            let hits = s.list(&query).await.unwrap();
            assert_eq!(hits.len(), 2);
            assert_eq!(hits[0].created_at, 4);
            query.limit = 0;
            assert!(s.list(&query).await.unwrap().is_empty());
        });
    }

    #[test]
    fn failed_transaction_rolls_back() {
        smol::block_on(async {
            let s = store().await;
            s.begin().await.unwrap();
            let id = s.insert_new(&text("x"), 1).await.unwrap();
            assert!(id > 0);
            let r: Result<()> = s.finish(Err(Error::Corrupt("boom".into()))).await;
            assert!(r.is_err());
            assert_eq!(s.count().await.unwrap(), 0);
            assert_eq!(raw_count(&s, "items").await, 0);
            assert!(s.insert(&text("x"), 2).await.unwrap().fresh);
        });
    }

    fn limits(max_entries: usize, max_total_bytes: u64) -> Limits {
        Limits {
            max_entries,
            max_total_bytes,
        }
    }

    #[test]
    fn default_limits() {
        assert_eq!(Limits::DEFAULT.max_entries, 200);
        assert_eq!(Limits::DEFAULT.max_total_bytes, 256 * 1024 * 1024);
    }

    #[test]
    fn evict_by_count_oldest_first() {
        smol::block_on(async {
            let s = store().await;
            let a = s.insert(&text("a"), 10).await.unwrap().id;
            let b = s.insert(&text("b"), 30).await.unwrap().id;
            let c = s.insert(&text("c"), 20).await.unwrap().id;
            let d = s.insert(&text("d"), 40).await.unwrap().id;
            assert_eq!(s.evict(&limits(2, u64::MAX)).await.unwrap(), 2);
            assert_eq!(ids(&s.list(&q(None, None)).await.unwrap()), vec![d, b]);
            assert_eq!(raw_count(&s, "items").await, 2);
            assert!(s.snapshot(a).await.unwrap().is_none());
            assert!(s.snapshot(c).await.unwrap().is_none());
            assert!(s.list(&q(Some("a"), None)).await.unwrap().is_empty());
        });
    }

    #[test]
    fn evict_ties_break_by_id() {
        smol::block_on(async {
            let s = store().await;
            let a = s.insert(&text("a"), 5).await.unwrap().id;
            let b = s.insert(&text("b"), 5).await.unwrap().id;
            let c = s.insert(&text("c"), 5).await.unwrap().id;
            assert_eq!(s.evict(&limits(1, u64::MAX)).await.unwrap(), 2);
            assert_eq!(ids(&s.list(&q(None, None)).await.unwrap()), vec![c]);
            assert!(a < b && b < c);
        });
    }

    #[test]
    fn evict_by_bytes() {
        smol::block_on(async {
            let s = store().await;
            let a = s.insert(&image(&[0; 40]), 1).await.unwrap().id;
            let b = s.insert(&image(&[1; 40]), 2).await.unwrap().id;
            let c = s.insert(&image(&[2; 40]), 3).await.unwrap().id;
            assert_eq!(s.evict(&limits(100, 100)).await.unwrap(), 1);
            assert_eq!(ids(&s.list(&q(None, None)).await.unwrap()), vec![c, b]);
            assert!(s.snapshot(a).await.unwrap().is_none());
            assert_eq!(s.evict(&limits(100, 79)).await.unwrap(), 1);
            assert_eq!(ids(&s.list(&q(None, None)).await.unwrap()), vec![c]);
            assert_eq!(s.evict(&limits(100, 0)).await.unwrap(), 1);
            assert_eq!(s.count().await.unwrap(), 0);
            assert_eq!(raw_count(&s, "items").await, 0);
        });
    }

    #[test]
    fn evict_until_both_limits_hold() {
        smol::block_on(async {
            let s = store().await;
            s.insert(&image(&[0; 10]), 1).await.unwrap();
            s.insert(&image(&[1; 10]), 2).await.unwrap();
            let c = s.insert(&image(&[2; 90]), 3).await.unwrap().id;
            let d = s.insert(&image(&[3; 10]), 4).await.unwrap().id;
            assert_eq!(s.evict(&limits(3, 100)).await.unwrap(), 2);
            assert_eq!(ids(&s.list(&q(None, None)).await.unwrap()), vec![d, c]);
        });
    }

    #[test]
    fn evict_spares_pinned() {
        smol::block_on(async {
            let s = store().await;
            let p1 = s.insert(&image(&[9; 500]), 1).await.unwrap().id;
            let p2 = s.insert(&text("p2"), 2).await.unwrap().id;
            let a = s.insert(&image(&[0; 10]), 3).await.unwrap().id;
            let b = s.insert(&image(&[1; 10]), 4).await.unwrap().id;
            let c = s.insert(&image(&[2; 10]), 5).await.unwrap().id;
            s.set_pinned(p1, true).await.unwrap();
            s.set_pinned(p2, true).await.unwrap();
            assert_eq!(s.evict(&limits(2, 20)).await.unwrap(), 1);
            let list = s.list(&q(None, None)).await.unwrap();
            assert_eq!(ids(&list), vec![p2, p1, c, b]);
            assert!(s.snapshot(a).await.unwrap().is_none());
            assert_eq!(s.evict(&limits(0, 0)).await.unwrap(), 2);
            assert_eq!(ids(&s.list(&q(None, None)).await.unwrap()), vec![p2, p1]);
            assert!(s.snapshot(p1).await.unwrap().is_some());
            assert_eq!(raw_count(&s, "items").await, 2);
        });
    }

    #[test]
    fn evict_noop_within_limits() {
        smol::block_on(async {
            let s = store().await;
            s.insert(&text("a"), 1).await.unwrap();
            s.insert(&image(&[0; 10]), 2).await.unwrap();
            assert_eq!(s.evict(&limits(2, 11)).await.unwrap(), 0);
            assert_eq!(s.evict(&Limits::DEFAULT).await.unwrap(), 0);
            assert_eq!(s.count().await.unwrap(), 2);
            let empty = store().await;
            assert_eq!(empty.evict(&limits(0, 0)).await.unwrap(), 0);
        });
    }

    #[test]
    fn futures_are_send() {
        smol::block_on(async {
            let s = Arc::new(store().await);
            let s2 = Arc::clone(&s);
            let task = smol::spawn(async move {
                let a = s2.insert(&text("a"), 1).await?;
                s2.list(&q(Some("a"), None)).await.map(|l| (a, l.len()))
            });
            let (a, n) = task.await.unwrap();
            assert!(a.fresh);
            assert_eq!(n, 1);
        });
    }
}
