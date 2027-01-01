//! Everything Vincennes remembers, in one SQLite file. The API key is never among it.

use crate::artifacts::{Artifact, Draft, Files, Version};
use crate::chats::{Chat, ChatSummary, FileData, Message};
use crate::checks::Verdict;
use crate::error::{CoreError, Result};
use crate::labserve::Kind;
use crate::util::{cap, clean, lock, new_id, now, today};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

/// Each entry moves the file from version n to n + 1. Never edit one that has shipped.
const MIGRATIONS: &[&str] = &["
CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE chats (
  id TEXT PRIMARY KEY, title TEXT NOT NULL, model TEXT, system TEXT, options TEXT NOT NULL,
  pinned INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
CREATE TABLE messages (
  seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
  chat TEXT NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
  status TEXT NOT NULL, text TEXT NOT NULL, body TEXT NOT NULL);
CREATE INDEX messages_chat ON messages(chat, seq);
CREATE TABLE attachments (
  message TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  position INTEGER NOT NULL, name TEXT NOT NULL, mime TEXT NOT NULL, data BLOB NOT NULL,
  PRIMARY KEY (message, position));
CREATE TABLE artifacts (
  id TEXT PRIMARY KEY, title TEXT NOT NULL, kind TEXT NOT NULL, entry TEXT NOT NULL, source TEXT NOT NULL,
  current INTEGER NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
CREATE TABLE versions (
  artifact TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
  number INTEGER NOT NULL, note TEXT NOT NULL, created_at TEXT NOT NULL, report TEXT, files TEXT NOT NULL,
  PRIMARY KEY (artifact, number));
CREATE TABLE docs (
  kind TEXT NOT NULL, id TEXT NOT NULL, title TEXT NOT NULL, created_at TEXT NOT NULL,
  summary TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY (kind, id));
CREATE INDEX docs_newest ON docs(kind, created_at);
CREATE TABLE spend (day TEXT PRIMARY KEY, usd REAL NOT NULL, calls INTEGER NOT NULL, unpriced INTEGER NOT NULL);
"];

pub const SCHEMA: usize = MIGRATIONS.len();

impl From<rusqlite::Error> for CoreError {
    fn from(error: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode::*;
        let message = match error.sqlite_error_code() {
            Some(DiskFull) => "Your Mac's disk is full, so Vincennes can't save.",
            Some(DatabaseCorrupt | NotADatabase) => "Vincennes' database is damaged.",
            Some(ReadOnly | CannotOpen | PermissionDenied) => "Vincennes can't write to its data folder.",
            Some(DatabaseBusy | DatabaseLocked) => "Another copy of Vincennes is using this data.",
            _ => "Vincennes couldn't read or save its data.",
        };
        CoreError::internal(message)
    }
}

fn unreadable<E>(_: E) -> CoreError {
    CoreError::internal("Something saved earlier can't be read.")
}

fn to_text(value: &impl Serialize) -> Result<String> {
    serde_json::to_string(value).map_err(unreadable)
}

fn from_text<T: DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(unreadable)
}

/// A LIKE pattern that matches the text literally, anywhere.
fn like(query: &str) -> String {
    let mut out = String::from("%");
    for c in query.trim().chars().take(200) {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

fn snippet(text: &str, query: &str) -> String {
    let query = query.trim().to_lowercase();
    // Lower-casing can change byte positions, so look for the place by characters.
    let chars: Vec<char> = text.chars().take(200_000).collect();
    let wanted: Vec<char> = query.chars().collect();
    let same = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    let at = chars.windows(wanted.len().max(1)).position(|w| w.iter().zip(&wanted).all(|(a, b)| same(*a, *b))).unwrap_or(0);
    let start = at.saturating_sub(40);
    let part: String = chars[start..].iter().take(140).collect();
    format!("{}{}", if start > 0 { "…" } else { "" }, clean(&part, 140))
}

pub struct Store(Mutex<Connection>);

#[derive(Debug, Default, Clone, Copy)]
pub struct Spent {
    pub usd: f64,
    pub calls: u64,
    pub unpriced: u64,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let mut db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(3))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.pragma_update(None, "foreign_keys", true)?;
        let version: usize = db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?.try_into().unwrap_or(0);
        if version > SCHEMA {
            return Err(CoreError::internal("This data was saved by a newer Vincennes. Please update the app."));
        }
        for (i, step) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = db.transaction()?;
            tx.execute_batch(step)?;
            tx.pragma_update(None, "user_version", (i + 1) as i64)?;
            tx.commit()?;
        }
        Ok(Self(Mutex::new(db)))
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        lock(&self.0)
    }

    // Key and value -----------------------------------------------------------------------------

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let text: Option<String> = self.db().query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0)).optional()?;
        text.map(|t| from_text(&t)).transpose()
    }

    pub fn set(&self, key: &str, value: &impl Serialize) -> Result<()> {
        self.db().execute("INSERT OR REPLACE INTO kv VALUES (?1, ?2)", params![key, to_text(value)?])?;
        Ok(())
    }

    pub fn remove(&self, key: &str) -> Result<()> {
        self.db().execute("DELETE FROM kv WHERE key = ?1", [key])?;
        Ok(())
    }

    // Documents: runs, relays, jobs, assets and prompts --------------------------------------------

    /// `body` needs `id` and `created_at`.
    pub fn put_doc(&self, kind: &str, title: &str, summary: &impl Serialize, body: &impl Serialize) -> Result<()> {
        let value = serde_json::to_value(body).map_err(unreadable)?;
        self.db().execute(
            "INSERT INTO docs VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (kind, id) DO UPDATE SET title = excluded.title, summary = excluded.summary, body = excluded.body",
            params![kind, value["id"].as_str(), title, value["created_at"].as_str(), to_text(summary)?, value.to_string()],
        )?;
        Ok(())
    }

    pub fn doc<T: DeserializeOwned>(&self, kind: &str, id: &str) -> Result<T> {
        let text: Option<String> =
            self.db().query_row("SELECT body FROM docs WHERE kind = ?1 AND id = ?2", [kind, id], |r| r.get(0)).optional()?;
        from_text(&text.ok_or_else(|| CoreError::not_found(kind))?)
    }

    /// Newest first.
    pub fn docs<T: DeserializeOwned>(&self, kind: &str) -> Result<Vec<T>> {
        self.column(kind, "body")
    }

    pub fn summaries<T: DeserializeOwned>(&self, kind: &str) -> Result<Vec<T>> {
        self.column(kind, "summary")
    }

    fn column<T: DeserializeOwned>(&self, kind: &str, column: &str) -> Result<Vec<T>> {
        let db = self.db();
        let mut query = db.prepare(&format!("SELECT {column} FROM docs WHERE kind = ?1 ORDER BY created_at DESC, rowid DESC"))?;
        let rows = query.query_map([kind], |r| r.get::<_, String>(0))?;
        rows.map(|r| from_text(&r?)).collect()
    }

    pub fn delete_doc(&self, kind: &str, id: &str) -> Result<()> {
        match self.db().execute("DELETE FROM docs WHERE kind = ?1 AND id = ?2", [kind, id])? {
            0 => Err(CoreError::not_found(kind)),
            _ => Ok(()),
        }
    }

    // Spending ------------------------------------------------------------------------------------

    /// Counts a call. Without a listed price, `usd` is an estimate and the call is counted as such too.
    pub fn add_spend(&self, usd: f64, priced: bool) -> Result<()> {
        self.db().execute(
            "INSERT INTO spend VALUES (?1, ?2, 1, ?3) ON CONFLICT (day) DO UPDATE SET
             usd = usd + excluded.usd, calls = calls + 1, unpriced = unpriced + excluded.unpriced",
            params![today(), usd, !priced],
        )?;
        Ok(())
    }

    pub fn spent_today(&self) -> Result<Spent> {
        let row = self
            .db()
            .query_row("SELECT usd, calls, unpriced FROM spend WHERE day = ?1", [today()], |r| {
                Ok(Spent { usd: r.get(0)?, calls: r.get::<_, i64>(1)? as u64, unpriced: r.get::<_, i64>(2)? as u64 })
            })
            .optional()?;
        Ok(row.unwrap_or_default())
    }

    // Chats -----------------------------------------------------------------------------------------

    pub fn put_chat(&self, chat: &Chat) -> Result<()> {
        self.db().execute(
            "INSERT INTO chats VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT (id) DO UPDATE SET
             title = excluded.title, model = excluded.model, system = excluded.system, options = excluded.options,
             pinned = excluded.pinned, updated_at = excluded.updated_at",
            params![chat.id, chat.title, chat.model, chat.system, to_text(&chat.options)?, chat.pinned, chat.created_at, chat.updated_at],
        )?;
        Ok(())
    }

    fn chat_row(row: &Row<'_>) -> rusqlite::Result<(Chat, String)> {
        let chat = Chat {
            id: row.get(0)?,
            title: row.get(1)?,
            model: row.get(2)?,
            system: row.get(3)?,
            options: Default::default(),
            pinned: row.get(5)?,
            created_at: row.get(6)?,
            updated_at: row.get(7)?,
            messages: Vec::new(),
        };
        Ok((chat, row.get(4)?))
    }

    /// The chat with its messages, oldest first.
    pub fn chat(&self, id: &str) -> Result<Chat> {
        let db = self.db();
        let (mut chat, options) = db
            .query_row("SELECT * FROM chats WHERE id = ?1", [id], Self::chat_row)
            .optional()?
            .ok_or_else(|| CoreError::not_found("chat"))?;
        chat.options = from_text(&options)?;
        let mut query = db.prepare("SELECT body FROM messages WHERE chat = ?1 ORDER BY seq")?;
        let rows = query.query_map([id], |r| r.get::<_, String>(0))?;
        chat.messages = rows.map(|r| from_text(&r?)).collect::<Result<_>>()?;
        Ok(chat)
    }

    pub fn chats(&self, query: Option<&str>) -> Result<Vec<ChatSummary>> {
        let db = self.db();
        let pattern = query.map(str::trim).filter(|q| !q.is_empty()).map(like);
        let mut statement = db.prepare(
            r"SELECT c.*, (SELECT substr(text, 1, 400) FROM messages m WHERE m.chat = c.id ORDER BY seq DESC LIMIT 1) FROM chats c
              WHERE ?1 IS NULL OR c.title LIKE ?1 ESCAPE '\'
                 OR EXISTS (SELECT 1 FROM messages m WHERE m.chat = c.id AND m.text LIKE ?1 ESCAPE '\')
              ORDER BY c.updated_at DESC, c.rowid DESC",
        )?;
        let rows = statement.query_map([pattern], |r| Ok((Self::chat_row(r)?, r.get::<_, Option<String>>(8)?)))?;
        rows.map(|row| {
            let ((chat, options), last) = row?;
            Ok(ChatSummary {
                id: chat.id,
                title: chat.title,
                model: chat.model,
                system: chat.system,
                options: from_text(&options)?,
                pinned: chat.pinned,
                created_at: chat.created_at,
                updated_at: chat.updated_at,
                preview: clean(&last.unwrap_or_default(), 160),
            })
        })
        .collect()
    }

    pub fn delete_chat(&self, id: &str) -> Result<()> {
        match self.db().execute("DELETE FROM chats WHERE id = ?1", [id])? {
            0 => Err(CoreError::not_found("chat")),
            _ => Ok(()),
        }
    }

    pub fn add_message(&self, chat: &str, message: &Message, files: &[FileData]) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute(
            "INSERT INTO messages (id, chat, status, text, body) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![message.id, chat, message.status.as_str(), message.text, to_text(message)?],
        )?;
        for (i, file) in files.iter().enumerate() {
            tx.execute(
                "INSERT INTO attachments VALUES (?1, ?2, ?3, ?4, ?5)",
                params![message.id, i as i64, file.name, file.mime, file.data],
            )?;
        }
        tx.execute("UPDATE chats SET updated_at = ?2 WHERE id = ?1", params![chat, now()])?;
        tx.commit()?;
        Ok(())
    }

    /// Does nothing when the message was deleted meanwhile.
    pub fn save_message(&self, message: &Message) -> Result<()> {
        self.db().execute(
            "UPDATE messages SET status = ?2, text = ?3, body = ?4 WHERE id = ?1",
            params![message.id, message.status.as_str(), message.text, to_text(message)?],
        )?;
        Ok(())
    }

    pub fn delete_message(&self, id: &str) -> Result<()> {
        self.db().execute("DELETE FROM messages WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn attachments(&self, message: &str) -> Result<Vec<FileData>> {
        let db = self.db();
        let mut query = db.prepare("SELECT name, mime, data FROM attachments WHERE message = ?1 ORDER BY position")?;
        let rows = query.query_map([message], |r| Ok(FileData { name: r.get(0)?, mime: r.get(1)?, data: r.get(2)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn streaming_messages(&self) -> Result<Vec<Message>> {
        let db = self.db();
        let mut query = db.prepare("SELECT body FROM messages WHERE status = 'streaming'")?;
        let rows = query.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| from_text(&r?)).collect()
    }

    // Artifacts -------------------------------------------------------------------------------------

    pub fn create_artifact(&self, draft: &Draft, source: &Value, note: &str) -> Result<Artifact> {
        let (id, at) = (new_id()?, now());
        {
            let mut db = self.db();
            let tx = db.transaction()?;
            tx.execute(
                "INSERT INTO artifacts VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?6)",
                params![id, draft.title, to_text(&draft.kind)?, draft.entry, source.to_string(), at],
            )?;
            tx.execute("INSERT INTO versions VALUES (?1, 1, ?2, ?3, NULL, ?4)", params![id, note, at, to_text(&draft.files)?])?;
            tx.commit()?;
        }
        self.artifact(&id)
    }

    /// Adds a version and makes it current.
    pub fn add_version(&self, id: &str, files: &Files, kind: Kind, entry: &str, note: &str) -> Result<Artifact> {
        {
            let mut db = self.db();
            let tx = db.transaction()?;
            let last: Option<u32> = tx.query_row("SELECT max(number) FROM versions WHERE artifact = ?1", [id], |r| r.get(0))?;
            let number = last.ok_or_else(|| CoreError::not_found("artifact"))? + 1;
            let at = now();
            tx.execute("INSERT INTO versions VALUES (?1, ?2, ?3, ?4, NULL, ?5)", params![id, number, note, at, to_text(files)?])?;
            tx.execute(
                "UPDATE artifacts SET current = ?2, updated_at = ?3, kind = ?4, entry = ?5 WHERE id = ?1",
                params![id, number, at, to_text(&kind)?, entry],
            )?;
            tx.commit()?;
        }
        self.artifact(id)
    }

    /// Changes the files of a version that has not been tested yet.
    pub fn rewrite_version(&self, id: &str, number: u32, files: &Files, kind: Kind, entry: &str) -> Result<()> {
        let db = self.db();
        db.execute("UPDATE versions SET files = ?3 WHERE artifact = ?1 AND number = ?2", params![id, number, to_text(files)?])?;
        db.execute(
            "UPDATE artifacts SET kind = ?2, entry = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, to_text(&kind)?, entry, now()],
        )?;
        Ok(())
    }

    pub fn artifact(&self, id: &str) -> Result<Artifact> {
        let db = self.db();
        let (mut artifact, kind, source) = db
            .query_row("SELECT * FROM artifacts WHERE id = ?1", [id], |r| {
                let artifact = Artifact {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    kind: Kind::Text,
                    entry: r.get(3)?,
                    source: Value::Null,
                    versions: Vec::new(),
                    current: r.get(5)?,
                    created_at: r.get(6)?,
                    updated_at: r.get(7)?,
                };
                Ok((artifact, r.get::<_, String>(2)?, r.get::<_, String>(4)?))
            })
            .optional()?
            .ok_or_else(|| CoreError::not_found("artifact"))?;
        artifact.kind = from_text(&kind)?;
        artifact.source = from_text(&source)?;
        let mut query = db.prepare("SELECT number, note, created_at, report FROM versions WHERE artifact = ?1 ORDER BY number")?;
        let rows = query.query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, Option<String>>(3)?)))?;
        for row in rows {
            let (number, note, created_at, report) = row?;
            let report = report.map(|r| from_text(&r)).transpose()?;
            artifact.versions.push(Version { number, note, created_at, report });
        }
        Ok(artifact)
    }

    pub fn artifacts(&self, query: Option<&str>) -> Result<Vec<Artifact>> {
        let ids: Vec<String> = {
            let db = self.db();
            let pattern = query.map(str::trim).filter(|q| !q.is_empty()).map(like);
            let mut statement =
                db.prepare(r"SELECT id FROM artifacts WHERE ?1 IS NULL OR title LIKE ?1 ESCAPE '\' ORDER BY updated_at DESC, rowid DESC")?;
            let rows = statement.query_map([pattern], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        ids.iter().map(|id| self.artifact(id)).collect()
    }

    /// The files of a version, or of the current one. Also says which number it was.
    pub fn files(&self, id: &str, version: Option<u32>) -> Result<(u32, Files)> {
        let row: Option<(u32, String)> = self
            .db()
            .query_row(
                "SELECT number, files FROM versions v JOIN artifacts a ON a.id = v.artifact WHERE a.id = ?1 AND v.number = coalesce(?2, a.current)",
                params![id, version],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (number, files) = row.ok_or_else(|| CoreError::not_found(if version.is_some() { "version" } else { "artifact" }))?;
        Ok((number, from_text(&files)?))
    }

    pub fn rename_artifact(&self, id: &str, title: &str) -> Result<Artifact> {
        self.db().execute("UPDATE artifacts SET title = ?2, updated_at = ?3 WHERE id = ?1", params![id, title, now()])?;
        self.artifact(id)
    }

    pub fn delete_artifact(&self, id: &str) -> Result<()> {
        match self.db().execute("DELETE FROM artifacts WHERE id = ?1", [id])? {
            0 => Err(CoreError::not_found("artifact")),
            _ => Ok(()),
        }
    }

    pub fn set_current(&self, id: &str, number: u32) -> Result<Artifact> {
        self.files(id, Some(number))?;
        self.db().execute("UPDATE artifacts SET current = ?2, updated_at = ?3 WHERE id = ?1", params![id, number, now()])?;
        self.artifact(id)
    }

    pub fn set_report(&self, id: &str, number: u32, verdict: &Verdict) -> Result<()> {
        self.db().execute("UPDATE versions SET report = ?3 WHERE artifact = ?1 AND number = ?2", params![id, number, to_text(verdict)?])?;
        Ok(())
    }

    // Search ------------------------------------------------------------------------------------------

    pub fn search(&self, query: &str) -> Result<Vec<Value>> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let pattern = like(query);
        let db = self.db();
        let mut out = Vec::new();
        let mut collect = |kind: &str, sql: &str| -> Result<()> {
            let mut statement = db.prepare(sql)?;
            let rows = statement
                .query_map([&pattern], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))?;
            for row in rows {
                let (id, title, text) = row?;
                out.push(json!({"type": kind, "id": id, "snippet": snippet(text.as_deref().unwrap_or(&title), query), "title": cap(&title, 200)}));
            }
            Ok(())
        };
        collect(
            "chat",
            r"SELECT c.id, c.title, (SELECT text FROM messages m WHERE m.chat = c.id AND m.text LIKE ?1 ESCAPE '\' ORDER BY seq DESC LIMIT 1) AS hit
              FROM chats c WHERE c.title LIKE ?1 ESCAPE '\' OR hit IS NOT NULL ORDER BY c.updated_at DESC LIMIT 40",
        )?;
        collect("artifact", r"SELECT id, title, NULL FROM artifacts WHERE title LIKE ?1 ESCAPE '\' ORDER BY updated_at DESC LIMIT 40")?;
        for (kind, text) in [("run", "coalesce(json_extract(body, '$.result'), title)"), ("prompt", "json_extract(body, '$.body')")] {
            collect(
                kind,
                &format!(
                    r"SELECT id, title, {text} FROM docs WHERE kind = '{kind}' AND (title LIKE ?1 ESCAPE '\' OR {text} LIKE ?1 ESCAPE '\') ORDER BY created_at DESC LIMIT 40"
                ),
            )?;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open() -> (Store, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        (Store::open(&dir.path().join("t.db")).unwrap(), dir)
    }

    #[test]
    fn reopening_keeps_data_and_newer_files_are_refused() {
        let (store, dir) = open();
        store.set("a", &1).unwrap();
        drop(store);
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        assert_eq!(store.get::<i32>("a").unwrap(), Some(1));
        store.db().pragma_update(None, "user_version", 99).unwrap();
        drop(store);
        assert!(Store::open(&dir.path().join("t.db")).is_err_and(|e| e.message.contains("newer")));
    }

    #[test]
    fn wal_and_foreign_keys_are_on() {
        let (store, _dir) = open();
        let mode: String = store.db().pragma_query_value(None, "journal_mode", |r| r.get(0)).unwrap();
        let keys: i64 = store.db().pragma_query_value(None, "foreign_keys", |r| r.get(0)).unwrap();
        assert_eq!((mode.as_str(), keys), ("wal", 1));
    }

    #[test]
    fn like_is_literal() {
        assert_eq!(like(" 50%_\\ "), "%50\\%\\_\\\\%");
    }

    #[test]
    fn snippets_show_the_hit() {
        let text = format!("{} İstanbul NEEDLE end", "x ".repeat(200));
        assert!(snippet(&text, "needle").contains("NEEDLE"));
        assert_eq!(snippet("", "q"), "");
    }

    #[test]
    fn spending_adds_up() {
        let (store, _dir) = open();
        store.add_spend(0.5, true).unwrap();
        store.add_spend(0.25, false).unwrap();
        let s = store.spent_today().unwrap();
        assert_eq!((s.usd, s.calls, s.unpriced), (0.75, 2, 1));
    }
}
