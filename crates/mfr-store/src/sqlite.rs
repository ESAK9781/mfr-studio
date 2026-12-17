//! Native SQLite backend: a WAL database with FTS5 search shared with `mfr-mcp`.
//!
//! The schema is versioned through `PRAGMA user_version`; see [`LocalStore::migrate`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use directories::ProjectDirs;
use mfr_core::{MfrDocument, PersonRecord};
use rusqlite::{Connection, OptionalExtension, Row, params};
use uuid::Uuid;

use crate::{
    AppSettings, CustomTemplate, Result, SCHEMA_VERSION, StoreError, document_body_text, parse_ts,
    person_search_text, seal_file_name, sort_personnel, ts,
};

/// Directory (inside the app data directory) holding uploaded unit seals.
pub fn seals_dir() -> Result<PathBuf> {
    let dirs = ProjectDirs::from("mil", "mfrstudio", "MFRStudio").ok_or(StoreError::NoDataDir)?;
    Ok(dirs.data_local_dir().join("seals"))
}

/// Validates the PNG/JPEG at `src` and copies it into `dest_dir` as `<filename>` so the
/// seal keeps working if the original file moves. An existing, different file with the same
/// name is never overwritten (`name-2.png`, `name-3.png`, ...). Returns the stored path.
pub fn import_seal_into(dest_dir: &Path, src: &Path) -> Result<PathBuf> {
    let meta = std::fs::metadata(src)?;
    if meta.len() > mfr_core::MAX_SEAL_BYTES {
        return Err(seal_file_name(&src.to_string_lossy(), &[]).unwrap_err());
    }
    let bytes = std::fs::read(src)?;
    import_seal_bytes_into(dest_dir, &src.to_string_lossy(), &bytes)
}

/// [`import_seal_into`] for bytes that are already in memory (`original_name` only supplies
/// the file name).
pub fn import_seal_bytes_into(dest_dir: &Path, original_name: &str, bytes: &[u8]) -> Result<PathBuf> {
    let (stem, ext) = seal_file_name(original_name, bytes)?;
    std::fs::create_dir_all(dest_dir)?;
    let mut dest = dest_dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while dest.exists() {
        if std::fs::read(&dest).is_ok_and(|existing| existing == bytes) {
            return Ok(dest);
        }
        dest = dest_dir.join(format!("{stem}-{n}.{ext}"));
        n += 1;
    }
    std::fs::write(&dest, bytes)?;
    Ok(dest)
}

/// [`import_seal_into`] targeting the platform `seals/` directory.
pub fn import_seal(src: &Path) -> Result<PathBuf> {
    import_seal_into(&seals_dir()?, src)
}

/// Builds a safe FTS5 `MATCH` expression: every whitespace-separated token becomes a quoted
/// prefix term (AND-ed together), so user input can never be parsed as FTS5 syntax.
fn fts_match_expr(query: &str) -> Option<String> {
    let terms: Vec<String> = query
        .split_whitespace()
        .filter(|t| t.chars().any(char::is_alphanumeric))
        .map(|t| format!("\"{}\"*", t.replace('"', "\"\"")))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

fn escape_like(token: &str) -> String {
    token
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

// ---------------------------------------------------------------------------------------------
// Connection-level helpers (shared by single statements and transactions)
// ---------------------------------------------------------------------------------------------

fn index_document(conn: &Connection, doc: &MfrDocument) -> Result<()> {
    let id = doc.id.to_string();
    conn.execute("DELETE FROM documents_fts WHERE id = ?1", params![id])?;
    conn.execute(
        "INSERT INTO documents_fts (id, subject, body, memorandum_for, tags) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            id,
            doc.subject,
            document_body_text(doc),
            doc.memorandum_for.join(" "),
            doc.tags.join(" ")
        ],
    )?;
    Ok(())
}

fn write_person(conn: &Connection, person: &PersonRecord) -> Result<()> {
    let id = person.id.to_string();
    if person.is_default_author {
        conn.execute(
            "UPDATE personnel SET is_default_author = 0 WHERE is_default_author = 1 AND id != ?1",
            params![id],
        )?;
    }
    conn.execute(
        r#"
        INSERT INTO personnel (id, search_text, is_default_author, use_count, last_used_at, payload, updated_at)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
        ON CONFLICT(id) DO UPDATE SET
            search_text = excluded.search_text,
            is_default_author = excluded.is_default_author,
            use_count = excluded.use_count,
            last_used_at = excluded.last_used_at,
            payload = excluded.payload,
            updated_at = excluded.updated_at
        "#,
        params![
            id,
            person_search_text(person),
            person.is_default_author,
            person.use_count,
            person.last_used_at.map(ts),
            serde_json::to_string(person)?,
            ts(Utc::now())
        ],
    )?;
    Ok(())
}

fn default_author_id(conn: &Connection) -> Result<Option<Uuid>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT id FROM personnel WHERE is_default_author = 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(raw.and_then(|s| Uuid::parse_str(&s).ok()))
}

/// Columns: payload, is_default_author, use_count, last_used_at.
const PERSON_COLUMNS: &str = "payload, is_default_author, use_count, last_used_at";

/// The dedicated columns are authoritative for default-author / frecency state; the JSON
/// payload only carries the descriptive fields.
fn person_from_row(row: &Row<'_>) -> rusqlite::Result<(String, bool, u32, Option<String>)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
}

fn hydrate_person(raw: (String, bool, u32, Option<String>)) -> Result<PersonRecord> {
    let (payload, is_default, use_count, last_used) = raw;
    let mut person: PersonRecord = serde_json::from_str(&payload)?;
    person.is_default_author = is_default;
    person.use_count = use_count;
    person.last_used_at = last_used.as_deref().and_then(parse_ts);
    Ok(person)
}

pub struct LocalStore {
    conn: Connection,
}

impl LocalStore {
    /// Opens (or creates) the default platform SQLite database.
    pub fn open_default() -> Result<Self> {
        let dirs = ProjectDirs::from("mil", "mfrstudio", "MFRStudio").ok_or(StoreError::NoDataDir)?;
        let data_dir = dirs.data_local_dir();
        std::fs::create_dir_all(data_dir)?;
        let db_path: PathBuf = data_dir.join("mfr_studio.db");
        Self::open_path(&db_path)
    }

    /// Opens an in-memory store (ideal for tests).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    pub fn open_path(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode = WAL;")?;
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    /// Current schema version (`PRAGMA user_version`).
    pub fn schema_version(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?)
    }

    /// SQLite `PRAGMA data_version` counter.
    ///
    /// Increments whenever *another* database connection (for example, an external
    /// `mfr-mcp` process) commits a write to the database file. Writes made through
    /// this connection itself do not change its own `data_version`.
    pub fn data_version(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("PRAGMA data_version", [], |row| row.get(0))?)
    }

    /// Applies pending migrations atomically.
    ///
    /// * v1 — `documents` and `personnel` tables (the original unversioned schema).
    /// * v2 — FTS5 `documents_fts`, `personnel.last_used_at` + single-default-author unique
    ///   index, `custom_templates`, `autosave_snapshots`. Existing rows are backfilled.
    fn migrate(&self) -> Result<()> {
        let version = self.schema_version()?;
        if version > SCHEMA_VERSION {
            return Err(StoreError::UnsupportedSchema {
                found: version,
                supported: SCHEMA_VERSION,
            });
        }
        if version == SCHEMA_VERSION {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        if version < 1 {
            tx.execute_batch(
                r#"
                CREATE TABLE IF NOT EXISTS documents (
                    id          TEXT PRIMARY KEY,
                    subject     TEXT NOT NULL,
                    kind        TEXT NOT NULL,
                    payload     TEXT NOT NULL,
                    updated_at  TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS personnel (
                    id                TEXT PRIMARY KEY,
                    search_text       TEXT NOT NULL,
                    is_default_author INTEGER NOT NULL DEFAULT 0,
                    use_count         INTEGER NOT NULL DEFAULT 0,
                    payload           TEXT NOT NULL,
                    updated_at        TEXT NOT NULL
                );
                "#,
            )?;
        }
        if version < 2 {
            Self::migrate_v2(&tx)?;
        }
        if version < 3 {
            Self::migrate_v3(&tx)?;
        }
        tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
        tx.commit()?;
        Ok(())
    }

    fn migrate_v2(tx: &Connection) -> Result<()> {
        tx.execute_batch(
            r#"
            ALTER TABLE personnel ADD COLUMN last_used_at TEXT;
            -- Legacy data may hold several defaults; keep only the most recently updated one.
            UPDATE personnel SET is_default_author = 0
             WHERE is_default_author = 1
               AND id != (SELECT id FROM personnel WHERE is_default_author = 1
                          ORDER BY updated_at DESC, id LIMIT 1);
            CREATE UNIQUE INDEX personnel_single_default
                ON personnel (is_default_author) WHERE is_default_author = 1;

            CREATE VIRTUAL TABLE documents_fts USING fts5(
                id UNINDEXED, subject, body, memorandum_for, tags,
                tokenize = 'unicode61 remove_diacritics 2'
            );

            CREATE TABLE custom_templates (
                id          TEXT PRIMARY KEY,
                name        TEXT NOT NULL UNIQUE COLLATE NOCASE,
                description TEXT NOT NULL DEFAULT '',
                payload     TEXT NOT NULL,
                created_at  TEXT NOT NULL,
                updated_at  TEXT NOT NULL
            );

            CREATE TABLE autosave_snapshots (
                document_id TEXT PRIMARY KEY,
                seq         INTEGER NOT NULL,
                payload     TEXT NOT NULL,
                saved_at    TEXT NOT NULL
            );
            CREATE INDEX autosave_seq ON autosave_snapshots (seq DESC);
            "#,
        )?;

        // Backfill the full-text index from pre-existing documents.
        let payloads: Vec<String> = {
            let mut stmt = tx.prepare("SELECT payload FROM documents")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for payload in payloads {
            if let Ok(doc) = serde_json::from_str::<MfrDocument>(&payload) {
                index_document(tx, &doc)?;
            }
        }

        // Backfill last_used_at from the serialized person payloads.
        let people: Vec<(String, String)> = {
            let mut stmt = tx.prepare("SELECT id, payload FROM personnel")?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (id, payload) in people {
            if let Some(last) = serde_json::from_str::<PersonRecord>(&payload)
                .ok()
                .and_then(|p| p.last_used_at)
            {
                tx.execute(
                    "UPDATE personnel SET last_used_at = ?1 WHERE id = ?2",
                    params![ts(last), id],
                )?;
            }
        }
        Ok(())
    }

    fn migrate_v3(tx: &Connection) -> Result<()> {
        tx.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS app_settings (
                id         INTEGER PRIMARY KEY CHECK (id = 1),
                payload    TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            ALTER TABLE documents ADD COLUMN file_path TEXT;
            CREATE INDEX IF NOT EXISTS documents_file_path_idx
                ON documents (file_path) WHERE file_path IS NOT NULL;
            "#,
        )?;
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // Documents
    // -----------------------------------------------------------------------------------------

    /// Inserts or updates a document and its full-text index entry atomically.
    pub fn save_document(&self, doc: &MfrDocument) -> Result<()> {
        let payload = serde_json::to_string(doc)?;
        let kind = format!("{:?}", doc.kind);
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            r#"
            INSERT INTO documents (id, subject, kind, payload, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(id) DO UPDATE SET
                subject = excluded.subject,
                kind = excluded.kind,
                payload = excluded.payload,
                updated_at = excluded.updated_at
            "#,
            params![doc.id.to_string(), doc.subject, kind, payload, ts(Utc::now())],
        )?;
        index_document(&tx, doc)?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_document(&self, id: Uuid) -> Result<Option<MfrDocument>> {
        let payload: Option<String> = self
            .conn
            .query_row(
                "SELECT payload FROM documents WHERE id = ?1",
                params![id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(payload.map(|p| serde_json::from_str(&p)).transpose()?)
    }

    /// All documents, most recently saved first.
    pub fn list_documents(&self) -> Result<Vec<MfrDocument>> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM documents ORDER BY updated_at DESC, rowid DESC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut docs = Vec::new();
        for row in rows {
            docs.push(serde_json::from_str(&row?)?);
        }
        Ok(docs)
    }

    /// Deletes a document along with its search index entry and any autosave snapshot.
    pub fn delete_document(&self, id: Uuid) -> Result<()> {
        let id = id.to_string();
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM documents WHERE id = ?1", params![id])?;
        tx.execute("DELETE FROM documents_fts WHERE id = ?1", params![id])?;
        tx.execute("DELETE FROM autosave_snapshots WHERE document_id = ?1", params![id])?;
        tx.commit()?;
        Ok(())
    }

    /// Associates (or clears) a native `.mfr` file path for an existing document row.
    pub fn set_document_file_path(&self, id: Uuid, path: Option<&Path>) -> Result<()> {
        let path_str = path.map(|p| p.to_string_lossy().into_owned());
        self.conn.execute(
            "UPDATE documents SET file_path = ?1 WHERE id = ?2",
            params![path_str, id.to_string()],
        )?;
        Ok(())
    }

    /// Returns the bound `.mfr` file path for `id`, if one has been recorded.
    pub fn get_document_file_path(&self, id: Uuid) -> Result<Option<PathBuf>> {
        let raw: Option<Option<String>> = self
            .conn
            .query_row(
                "SELECT file_path FROM documents WHERE id = ?1",
                params![id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(raw.flatten().filter(|s| !s.is_empty()).map(PathBuf::from))
    }

    /// Returns all recorded `document_id -> .mfr file_path` associations.
    pub fn list_document_file_paths(&self) -> Result<HashMap<Uuid, PathBuf>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, file_path FROM documents WHERE file_path IS NOT NULL AND file_path != ''")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut map = HashMap::new();
        for row in rows {
            let (id_raw, path_raw) = row?;
            if let Ok(id) = Uuid::parse_str(&id_raw) {
                map.insert(id, PathBuf::from(path_raw));
            }
        }
        Ok(map)
    }

    /// Looks up a stored document by its bound `.mfr` file path.
    pub fn find_document_by_file_path(&self, path: &Path) -> Result<Option<MfrDocument>> {
        let path_str = path.to_string_lossy();
        let payload: Option<String> = self
            .conn
            .query_row(
                "SELECT payload FROM documents WHERE file_path = ?1 LIMIT 1",
                params![path_str.as_ref()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(payload.map(|p| serde_json::from_str(&p)).transpose()?)
    }

    // -----------------------------------------------------------------------------------------
    // Application settings
    // -----------------------------------------------------------------------------------------

    /// Loads persisted [`AppSettings`], returning defaults if none have been saved yet.
    pub fn get_app_settings(&self) -> Result<AppSettings> {
        let payload: Option<String> = self
            .conn
            .query_row(
                "SELECT payload FROM app_settings WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        match payload {
            Some(raw) => Ok(serde_json::from_str(&raw)?),
            None => Ok(AppSettings::default()),
        }
    }

    /// Persists [`AppSettings`] atomically (single singleton row `id = 1`).
    pub fn save_app_settings(&self, settings: &AppSettings) -> Result<()> {
        let payload = serde_json::to_string(settings)?;
        self.conn.execute(
            r#"
            INSERT INTO app_settings (id, payload, updated_at)
            VALUES (1, ?1, ?2)
            ON CONFLICT(id) DO UPDATE SET
                payload = excluded.payload,
                updated_at = excluded.updated_at
            "#,
            params![payload, ts(Utc::now())],
        )?;
        Ok(())
    }

    /// Full-text search over subject, body text, `MEMORANDUM FOR` recipients and tags.
    ///
    /// Each whitespace-separated word is a prefix match and all words must match
    /// (`"fuel pol"` finds a document containing "fuel" and "policy"). Results are ranked by
    /// BM25 with the subject weighted highest. A blank query returns [`Self::list_documents`].
    pub fn search_documents(&self, query: &str) -> Result<Vec<MfrDocument>> {
        if query.trim().is_empty() {
            return self.list_documents();
        }
        let Some(expr) = fts_match_expr(query) else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare(
            r#"
            SELECT d.payload
              FROM documents_fts
              JOIN documents d ON d.id = documents_fts.id
             WHERE documents_fts MATCH ?1
             ORDER BY bm25(documents_fts, 0.0, 10.0, 1.0, 3.0, 3.0), d.updated_at DESC
            "#,
        )?;
        let rows = stmt.query_map(params![expr], |row| row.get::<_, String>(0))?;
        let mut docs = Vec::new();
        for row in rows {
            docs.push(serde_json::from_str(&row?)?);
        }
        Ok(docs)
    }

    // -----------------------------------------------------------------------------------------
    // Personnel cache
    // -----------------------------------------------------------------------------------------

    /// Inserts or updates a person. If `person.is_default_author` is set, every other
    /// person's default flag is cleared in the same transaction.
    pub fn upsert_person(&self, person: &PersonRecord) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        write_person(&tx, person)?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_person(&self, id: Uuid) -> Result<Option<PersonRecord>> {
        let raw = self
            .conn
            .query_row(
                &format!("SELECT {PERSON_COLUMNS} FROM personnel WHERE id = ?1"),
                params![id.to_string()],
                person_from_row,
            )
            .optional()?;
        raw.map(hydrate_person).transpose()
    }

    /// Returns `true` if a person was deleted.
    pub fn delete_person(&self, id: Uuid) -> Result<bool> {
        let n = self
            .conn
            .execute("DELETE FROM personnel WHERE id = ?1", params![id.to_string()])?;
        Ok(n > 0)
    }

    pub fn get_default_author(&self) -> Result<Option<PersonRecord>> {
        let raw = self
            .conn
            .query_row(
                &format!("SELECT {PERSON_COLUMNS} FROM personnel WHERE is_default_author = 1"),
                [],
                person_from_row,
            )
            .optional()?;
        raw.map(hydrate_person).transpose()
    }

    /// Atomically makes `id` the single default author (all others are cleared).
    /// Fails with [`StoreError::NotFound`] — leaving the previous default untouched — if
    /// the person does not exist.
    pub fn set_default_author(&self, id: Uuid) -> Result<()> {
        let id_text = id.to_string();
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE personnel SET is_default_author = 0 WHERE is_default_author = 1 AND id != ?1",
            params![id_text],
        )?;
        let n = tx.execute(
            "UPDATE personnel SET is_default_author = 1 WHERE id = ?1",
            params![id_text],
        )?;
        if n == 0 {
            // Dropping `tx` rolls the clearing UPDATE back.
            return Err(StoreError::NotFound(format!("person {id}")));
        }
        tx.commit()?;
        Ok(())
    }

    /// Records that a person was just inserted into a document (frecency bookkeeping).
    pub fn record_person_use(&self, id: Uuid) -> Result<()> {
        self.record_person_use_at(id, Utc::now())
    }

    /// [`Self::record_person_use`] with an explicit timestamp (deterministic tests).
    pub fn record_person_use_at(&self, id: Uuid, now: DateTime<Utc>) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE personnel SET use_count = MIN(use_count + 1, 4294967295), last_used_at = ?1 WHERE id = ?2",
            params![ts(now), id.to_string()],
        )?;
        if n == 0 {
            return Err(StoreError::NotFound(format!("person {id}")));
        }
        Ok(())
    }

    /// Every cached person ordered for the picker (see [`Self::search_personnel`]).
    pub fn list_personnel(&self) -> Result<Vec<PersonRecord>> {
        self.search_personnel("")
    }

    /// Case-insensitive search over name, rank, office symbol, duty title, org and email.
    /// Every whitespace-separated word must match somewhere. Results are ordered with the
    /// default author first, then by frecency, then alphabetically by name.
    pub fn search_personnel(&self, query: &str) -> Result<Vec<PersonRecord>> {
        self.search_personnel_at(query, Utc::now())
    }

    /// [`Self::search_personnel`] with an explicit "now" for frecency (deterministic tests).
    pub fn search_personnel_at(&self, query: &str, now: DateTime<Utc>) -> Result<Vec<PersonRecord>> {
        let tokens: Vec<String> = query
            .split_whitespace()
            .map(|t| format!("%{}%", escape_like(&t.to_lowercase())))
            .collect();
        let mut sql = format!("SELECT {PERSON_COLUMNS} FROM personnel");
        for i in 0..tokens.len() {
            sql.push_str(if i == 0 { " WHERE " } else { " AND " });
            sql.push_str(&format!("search_text LIKE ?{} ESCAPE '\\'", i + 1));
        }
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(tokens.iter()), person_from_row)?;
        let mut people = Vec::new();
        for row in rows {
            people.push(hydrate_person(row?)?);
        }
        sort_personnel(&mut people, now);
        Ok(people)
    }

    /// Pretty JSON array of every cached person, for team sharing / backup.
    pub fn export_personnel_json(&self) -> Result<String> {
        let mut people = self.list_personnel()?;
        people.sort_by_key(|p| (p.last_name.to_lowercase(), p.first_name.to_lowercase(), p.id));
        Ok(serde_json::to_string_pretty(&people)?)
    }

    /// Imports a JSON array produced by [`Self::export_personnel_json`]; returns the number of
    /// records processed.
    ///
    /// The import is idempotent (upsert by id) and all-or-nothing. It never changes which
    /// person is the local default author: an imported default flag is honored only when no
    /// default exists yet.
    pub fn import_personnel_json(&self, json: &str) -> Result<usize> {
        let people: Vec<PersonRecord> = serde_json::from_str(json)?;
        let tx = self.conn.unchecked_transaction()?;
        for mut person in people.iter().cloned() {
            person.is_default_author = match default_author_id(&tx)? {
                Some(current) => current == person.id,
                None => person.is_default_author,
            };
            write_person(&tx, &person)?;
        }
        tx.commit()?;
        Ok(people.len())
    }

    // -----------------------------------------------------------------------------------------
    // Custom templates
    // -----------------------------------------------------------------------------------------

    /// Saves `doc` as a reusable template. A template with the same name (case-insensitive)
    /// is replaced in place and keeps its id and creation time.
    pub fn save_custom_template(
        &self,
        name: &str,
        description: &str,
        doc: &MfrDocument,
    ) -> Result<CustomTemplate> {
        let name = name.trim();
        let now = ts(Utc::now());
        self.conn.execute(
            r#"
            INSERT INTO custom_templates (id, name, description, payload, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?5)
            ON CONFLICT(name) DO UPDATE SET
                description = excluded.description,
                payload = excluded.payload,
                updated_at = excluded.updated_at
            "#,
            params![
                Uuid::new_v4().to_string(),
                name,
                description,
                serde_json::to_string(doc)?,
                now
            ],
        )?;
        self.conn
            .query_row(
                "SELECT id, name, description, payload, created_at, updated_at FROM custom_templates WHERE name = ?1",
                params![name],
                template_row,
            )
            .map_err(StoreError::from)
            .and_then(hydrate_template)
    }

    /// All custom templates ordered by name.
    pub fn list_custom_templates(&self) -> Result<Vec<CustomTemplate>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, description, payload, created_at, updated_at FROM custom_templates ORDER BY name",
        )?;
        let rows = stmt.query_map([], template_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(hydrate_template(row?)?);
        }
        Ok(out)
    }

    /// Returns `true` if a template was deleted.
    pub fn delete_custom_template(&self, id: Uuid) -> Result<bool> {
        let n = self.conn.execute(
            "DELETE FROM custom_templates WHERE id = ?1",
            params![id.to_string()],
        )?;
        Ok(n > 0)
    }

    // -----------------------------------------------------------------------------------------
    // Autosave / crash recovery
    // -----------------------------------------------------------------------------------------

    /// Stores the latest in-progress state of `doc` (one snapshot per document; older ones
    /// are overwritten). Does not touch the saved document library entry.
    pub fn save_autosave(&self, doc: &MfrDocument) -> Result<()> {
        self.conn.execute(
            r#"
            INSERT INTO autosave_snapshots (document_id, seq, payload, saved_at)
            VALUES (?1, (SELECT COALESCE(MAX(seq), 0) + 1 FROM autosave_snapshots), ?2, ?3)
            ON CONFLICT(document_id) DO UPDATE SET
                seq = excluded.seq,
                payload = excluded.payload,
                saved_at = excluded.saved_at
            "#,
            params![doc.id.to_string(), serde_json::to_string(doc)?, ts(Utc::now())],
        )?;
        Ok(())
    }

    /// The most recently autosaved document across the whole store, if any.
    pub fn load_latest_autosave(&self) -> Result<Option<MfrDocument>> {
        let payload: Option<String> = self
            .conn
            .query_row(
                "SELECT payload FROM autosave_snapshots ORDER BY seq DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(payload.map(|p| serde_json::from_str(&p)).transpose()?)
    }

    /// Removes the snapshot for one document (call after a successful explicit save / close).
    pub fn clear_autosave(&self, document_id: Uuid) -> Result<()> {
        self.conn.execute(
            "DELETE FROM autosave_snapshots WHERE document_id = ?1",
            params![document_id.to_string()],
        )?;
        Ok(())
    }
    // -----------------------------------------------------------------------------------------
    // Seals
    // -----------------------------------------------------------------------------------------

    /// Stores an uploaded seal image (validated PNG/JPEG) and returns its seal key: a path in
    /// the app data `seals/` directory that [`mfr_core::SealImage::load`] understands.
    pub fn import_seal_bytes(&self, original_name: &str, bytes: &[u8]) -> Result<String> {
        let path = import_seal_bytes_into(&seals_dir()?, original_name, bytes)?;
        Ok(path.to_string_lossy().into_owned())
    }
}

type TemplateRow = (String, String, String, String, String, String);

fn template_row(row: &Row<'_>) -> rusqlite::Result<TemplateRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}

fn hydrate_template(raw: TemplateRow) -> Result<CustomTemplate> {
    let (id, name, description, payload, created, updated) = raw;
    let id = Uuid::parse_str(&id).map_err(|e| {
        StoreError::Sqlite(rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            Box::new(e),
        ))
    })?;
    Ok(CustomTemplate {
        id,
        name,
        description,
        document: serde_json::from_str(&payload)?,
        created_at: parse_ts(&created).unwrap_or_else(Utc::now),
        updated_at: parse_ts(&updated).unwrap_or_else(Utc::now),
    })
}

#[cfg(test)]
mod tests {
    //! SQLite-specific behavior (migrations, cross-connection sync, on-disk seals). The shared
    //! behavioral suite lives in `contract.rs`.
    use super::*;
    use mfr_core::{Branch, Paragraph, Rank};

    fn person(first: &str, last: &str, office: &str) -> PersonRecord {
        PersonRecord {
            id: Uuid::new_v4(),
            first_name: first.into(),
            middle_initial: None,
            last_name: last.into(),
            suffix: None,
            rank: Rank::Capt,
            custom_rank: None,
            branch: Branch::USAF,
            credentials: None,
            duty_title: "Flight Commander".into(),
            org_symbol: office.into(),
            org_name: None,
            street_address: None,
            city_state_zip: None,
            dsn_phone: None,
            comm_phone: None,
            email: None,
            is_default_author: false,
            use_count: 0,
            last_used_at: None,
        }
    }

    fn doc(subject: &str, body: &str) -> MfrDocument {
        let mut d = MfrDocument::new_mfr(subject);
        d.paragraphs = vec![Paragraph::new(0, body)];
        d
    }


    #[test]
    fn migration_sets_version_and_is_idempotent() {
        let store = LocalStore::open_in_memory().unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        store.migrate().unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    }


    #[test]


    fn rejects_database_from_the_future() {
        let store = LocalStore::open_in_memory().unwrap();
        store.conn.execute_batch("PRAGMA user_version = 99;").unwrap();
        assert!(matches!(
            store.migrate(),
            Err(StoreError::UnsupportedSchema { found: 99, .. })
        ));
    }


    #[test]


    fn migrates_legacy_v0_database_and_backfills() {
        let path = std::env::temp_dir().join(format!("mfr_store_legacy_{}.db", Uuid::new_v4()));
        let legacy_doc = doc("Legacy Wing Policy", "Grounded aircraft are listed below.");
        let legacy_person = person("Old", "Timer", "99 ABW/CC");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                r#"
                CREATE TABLE documents (id TEXT PRIMARY KEY, subject TEXT NOT NULL, kind TEXT NOT NULL,
                    payload TEXT NOT NULL, updated_at TEXT NOT NULL);
                CREATE TABLE personnel (id TEXT PRIMARY KEY, search_text TEXT NOT NULL,
                    is_default_author INTEGER NOT NULL DEFAULT 0, use_count INTEGER NOT NULL DEFAULT 0,
                    payload TEXT NOT NULL, updated_at TEXT NOT NULL);
                "#,
            )
            .unwrap();
            conn.execute(
                "INSERT INTO documents VALUES (?1, ?2, 'MfrSeparatePage', ?3, '2020-01-01T00:00:00Z')",
                params![
                    legacy_doc.id.to_string(),
                    legacy_doc.subject,
                    serde_json::to_string(&legacy_doc).unwrap()
                ],
            )
            .unwrap();
            for p in [&legacy_person, &{
                let mut q = person("Two", "Defaults", "1 XX/CC");
                q.is_default_author = true;
                q
            }] {
                conn.execute(
                    "INSERT INTO personnel VALUES (?1, 'x', 1, 0, ?2, '2020-01-01T00:00:00Z')",
                    params![p.id.to_string(), serde_json::to_string(p).unwrap()],
                )
                .unwrap();
            }
        }
        let store = LocalStore::open_path(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        let hits = store.search_documents("grounded").unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, legacy_doc.id);
        // Legacy data had two defaults; migration normalizes to exactly one.
        let defaults = store
            .list_personnel()
            .unwrap()
            .into_iter()
            .filter(|p| p.is_default_author)
            .count();
        assert_eq!(defaults, 1);
        drop(store);
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", path.display()));
        }
    }


    #[test]


    fn fts_tracks_updates_and_deletes() {
        let store = LocalStore::open_in_memory().unwrap();
        let mut d = doc("Original Subject", "alpha");
        store.save_document(&d).unwrap();
        assert_eq!(store.search_documents("alpha").unwrap().len(), 1);

        d.paragraphs = vec![Paragraph::new(0, "bravo")];
        store.save_document(&d).unwrap();
        assert!(store.search_documents("alpha").unwrap().is_empty());
        assert_eq!(store.search_documents("bravo").unwrap().len(), 1);
        assert_eq!(store.list_documents().unwrap().len(), 1);

        store.delete_document(d.id).unwrap();
        assert!(store.search_documents("bravo").unwrap().is_empty());
        let fts_rows: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM documents_fts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fts_rows, 0);
    }


    #[test]


    fn autosave_recovery_roundtrip() {
        let store = LocalStore::open_in_memory().unwrap();
        assert!(store.load_latest_autosave().unwrap().is_none());

        let mut d = doc("Crash Test", "first draft");
        store.save_autosave(&d).unwrap();
        d.paragraphs = vec![Paragraph::new(0, "second draft")];
        store.save_autosave(&d).unwrap();

        let recovered = store.load_latest_autosave().unwrap().unwrap();
        assert_eq!(recovered, d);
        let rows: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM autosave_snapshots", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1); // one snapshot per document

        // Autosave never pollutes the library or the search index.
        assert!(store.list_documents().unwrap().is_empty());
        assert!(store.search_documents("draft").unwrap().is_empty());

        store.clear_autosave(d.id).unwrap();
        assert!(store.load_latest_autosave().unwrap().is_none());
    }


    #[test]


    fn data_version_detects_external_connection_writes() {
        let dir = std::env::temp_dir().join(format!("mfr-store-sync-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("test.db");

        let app_conn = LocalStore::open_path(&db_path).unwrap();
        let mcp_conn = LocalStore::open_path(&db_path).unwrap();

        let v0 = app_conn.data_version().unwrap();
        // Writing on app_conn itself does not advance app_conn's data_version.
        app_conn.save_document(&doc("Local", "body")).unwrap();
        let v1 = app_conn.data_version().unwrap();
        assert_eq!(v0, v1);

        // Writing on another connection (e.g. mfr-mcp) advances app_conn's data_version.
        mcp_conn
            .save_document(&doc("From MCP", "agent draft"))
            .unwrap();
        let v2 = app_conn.data_version().unwrap();
        assert_ne!(v1, v2);

        let _ = std::fs::remove_dir_all(&dir);
    }


    #[test]


    fn import_seal_copies_validates_and_never_clobbers() {
        let root = std::env::temp_dir().join(format!("mfr-seal-test-{}", Uuid::new_v4()));
        let src_dir = root.join("src");
        let dest_dir = root.join("data").join("seals");
        std::fs::create_dir_all(&src_dir).unwrap();

        let png = src_dir.join("My Unit!.png");
        std::fs::write(&png, mfr_core::DAF_SEAL_PNG).unwrap();
        let stored = import_seal_into(&dest_dir, &png).unwrap();
        assert_eq!(stored, dest_dir.join("My Unit.png"));
        // The copy survives the original moving away.
        std::fs::remove_file(&png).unwrap();
        assert_eq!(std::fs::read(&stored).unwrap(), mfr_core::DAF_SEAL_PNG);

        // Same name, different bytes: kept side by side.
        let other = src_dir.join("My Unit.png");
        let mut changed = mfr_core::DAF_SEAL_PNG.to_vec();
        changed.extend_from_slice(b"x");
        std::fs::write(&other, &changed).unwrap();
        let second = import_seal_into(&dest_dir, &other).unwrap();
        assert_eq!(second, dest_dir.join("My Unit-2.png"));
        assert_eq!(std::fs::read(&stored).unwrap(), mfr_core::DAF_SEAL_PNG);
        // Re-importing identical bytes is idempotent.
        assert_eq!(import_seal_into(&dest_dir, &other).unwrap(), second);

        // Non-images are rejected.
        let bad = src_dir.join("notes.png");
        std::fs::write(&bad, b"hello").unwrap();
        assert!(import_seal_into(&dest_dir, &bad).is_err());
        let _ = std::fs::remove_dir_all(root);
    }
}
