//! Local SQLite persistence for MFR documents, cached personnel (quick signature blocks),
//! user-defined templates, and crash-recovery autosave snapshots.
//!
//! The schema is versioned through `PRAGMA user_version`; see [`LocalStore::migrate`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, Utc};
use directories::ProjectDirs;
use mfr_core::{DateFormat, LetterheadConfig, LetterheadMode, MfrDocument, PersonRecord};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not resolve application data directory")]
    NoDataDir,
    #[error("{0} not found")]
    NotFound(String),
    #[error("database schema version {found} is newer than supported version {supported}")]
    UnsupportedSchema { found: i64, supported: i64 },
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// Latest schema version understood by this build.
const SCHEMA_VERSION: i64 = 3;

/// Progress of the first-run setup wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SetupStatus {
    /// Never run: the wizard opens on launch.
    #[default]
    NotStarted,
    /// The user chose "Set up later": no automatic prompt, but the app offers to finish setup.
    Deferred,
    /// Setup finished.
    Completed,
}

/// Persistent application-level defaults & appearance preferences stored in SQLite.
///
/// Applied automatically when creating new documents and restored on app launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub letterhead_mode: LetterheadMode,
    pub department_line: String,
    pub organization_line: String,
    pub show_seal: bool,
    /// Path of an uploaded image (copied into the app data `seals/` directory) that replaces the
    /// packaged DAF seal on the left. `None` means the packaged DAF seal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_custom_seal_path: Option<String>,
    /// Path of the uploaded right-hand unit seal (in addition to the DAF seal). `None` = none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_unit_seal_path: Option<String>,
    pub date_format: DateFormat,
    pub auto_margins: bool,
    pub auto_fit_font: bool,
    pub show_page_numbers_on_two_page: bool,
    pub dark_mode: bool,
    /// First-run setup wizard progress (absent in older databases -> `NotStarted`).
    pub setup_status: SetupStatus,
}

impl Default for AppSettings {
    fn default() -> Self {
        let lh = LetterheadConfig::default();
        Self {
            letterhead_mode: lh.mode,
            department_line: lh.department_line,
            organization_line: lh.organization_line,
            show_seal: lh.show_seal,
            default_custom_seal_path: lh.custom_seal_path,
            default_unit_seal_path: lh.unit_seal_path,
            date_format: DateFormat::MilitaryLong,
            auto_margins: true,
            auto_fit_font: true,
            show_page_numbers_on_two_page: false,
            dark_mode: true,
            setup_status: SetupStatus::NotStarted,
        }
    }
}

impl AppSettings {
    /// Builds a [`LetterheadConfig`] from the stored default letterhead settings.
    pub fn letterhead_config(&self) -> LetterheadConfig {
        LetterheadConfig {
            mode: self.letterhead_mode.clone(),
            department_line: self.department_line.clone(),
            organization_line: self.organization_line.clone(),
            show_seal: self.show_seal,
            custom_seal_path: self.default_custom_seal_path.clone(),
            unit_seal_path: self.default_unit_seal_path.clone(),
        }
    }

    /// Applies the user's persistent default letterhead and formatting preferences to `doc`.
    pub fn apply_to_document(&self, doc: &mut MfrDocument) {
        doc.letterhead = self.letterhead_config();
        doc.date_format = self.date_format;
        doc.auto_margins = self.auto_margins;
        doc.auto_fit_font = self.auto_fit_font;
        doc.show_page_numbers_on_two_page = self.show_page_numbers_on_two_page;
    }
}

/// Directory (inside the app data directory) holding uploaded unit seals.
pub fn seals_dir() -> Result<PathBuf> {
    let dirs = ProjectDirs::from("mil", "mfrstudio", "MFRStudio").ok_or(StoreError::NoDataDir)?;
    Ok(dirs.data_local_dir().join("seals"))
}

/// Validates the PNG/JPEG at `src` and copies it into `dest_dir` as `<filename>` so the
/// seal keeps working if the original file moves. An existing, different file with the same
/// name is never overwritten (`name-2.png`, `name-3.png`, ...). Returns the stored path.
pub fn import_seal_into(dest_dir: &Path, src: &Path) -> Result<PathBuf> {
    let image = src.to_str().and_then(mfr_core::SealImage::load).ok_or_else(|| {
        StoreError::NotFound(format!(
            "a PNG or JPEG image (max {} MB) at {}",
            mfr_core::MAX_SEAL_BYTES / (1024 * 1024),
            src.display()
        ))
    })?;
    std::fs::create_dir_all(dest_dir)?;
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.chars().filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' ')).collect::<String>())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "seal".to_string());
    let ext = image.format.extension();
    let mut dest = dest_dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while dest.exists() {
        if std::fs::read(&dest).is_ok_and(|existing| existing == image.bytes) {
            return Ok(dest);
        }
        dest = dest_dir.join(format!("{stem}-{n}.{ext}"));
        n += 1;
    }
    std::fs::write(&dest, &image.bytes)?;
    Ok(dest)
}

/// [`import_seal_into`] targeting the platform `seals/` directory.
pub fn import_seal(src: &Path) -> Result<PathBuf> {
    import_seal_into(&seals_dir()?, src)
}

/// A user-saved reusable template: a full document plus a display name and description.
///
/// `{{TODAY}}`-style placeholders inside the document are expanded by the caller
/// (see `mfr-core`) when a new document is created from the template.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomTemplate {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub document: MfrDocument,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl CustomTemplate {
    /// Returns a fresh, independent copy of the template document (new document id and
    /// timestamps) ready to be edited as a new MFR.
    pub fn instantiate(&self) -> MfrDocument {
        let now = Utc::now();
        let mut doc = self.document.clone();
        doc.id = Uuid::new_v4();
        doc.created_at = now;
        doc.updated_at = now;
        doc
    }
}

/// Frecency score: use count weighted by how recently the person was last used
/// (Firefox-style recency buckets). Never-used people score `0`.
pub fn frecency_score(use_count: u32, last_used_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> f64 {
    let Some(last) = last_used_at else {
        return 0.0;
    };
    let days = (now - last).num_days();
    let weight = match days {
        i64::MIN..=3 => 100.0,
        4..=14 => 70.0,
        15..=31 => 50.0,
        32..=90 => 30.0,
        _ => 10.0,
    };
    f64::from(use_count) * weight
}

fn ts(dt: DateTime<Utc>) -> String {
    // Fixed-width so lexicographic order equals chronological order.
    dt.to_rfc3339_opts(SecondsFormat::Micros, true)
}

fn parse_ts(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn person_search_text(p: &PersonRecord) -> String {
    let mut parts: Vec<&str> = vec![&p.first_name, &p.last_name];
    if let Some(mi) = &p.middle_initial {
        parts.push(mi);
    }
    if let Some(suffix) = &p.suffix {
        parts.push(suffix);
    }
    let rank = p.rank.abbreviation();
    parts.push(&rank);
    parts.push(&p.org_symbol);
    parts.push(&p.duty_title);
    if let Some(org) = &p.org_name {
        parts.push(org);
    }
    if let Some(email) = &p.email {
        parts.push(email);
    }
    parts.join(" ").to_lowercase()
}

/// Flattened body text used for full-text indexing.
fn document_body_text(doc: &MfrDocument) -> String {
    doc.paragraphs
        .iter()
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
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
        people.sort_by(|a, b| {
            let score = |p: &PersonRecord| frecency_score(p.use_count, p.last_used_at, now);
            b.is_default_author
                .cmp(&a.is_default_author)
                .then_with(|| score(b).total_cmp(&score(a)))
                .then_with(|| {
                    (a.last_name.to_lowercase(), a.first_name.to_lowercase())
                        .cmp(&(b.last_name.to_lowercase(), b.first_name.to_lowercase()))
                })
        });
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
    use super::*;
    use chrono::Duration;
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
    fn roundtrip_document_and_personnel() {
        let store = LocalStore::open_in_memory().unwrap();
        let d = MfrDocument::new_mfr("Personnel Cache Test");
        store.save_document(&d).unwrap();
        let docs = store.list_documents().unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].subject, "Personnel Cache Test");
        assert_eq!(store.get_document(d.id).unwrap().unwrap().id, d.id);

        let mut p = person("Bestin", "Blue", "ACSC/CCS");
        p.middle_initial = Some("D".into());
        p.is_default_author = true;
        p.use_count = 5;
        store.upsert_person(&p).unwrap();
        let found = store.search_personnel("blue").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0], p);
        assert_eq!(store.get_person(p.id).unwrap().unwrap(), p);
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

    // ------------------------------- FTS5 -------------------------------

    #[test]
    fn fts_searches_subject_body_recipients_and_tags() {
        let store = LocalStore::open_in_memory().unwrap();
        let mut a = doc("Fuel Policy Waiver", "Refueling operations are suspended.");
        a.memorandum_for = vec!["37 TRW/CC".into()];
        a.tags = vec!["logistics".into()];
        let b = doc("Meeting Notes", "Attendees discussed squadron readiness.");
        store.save_document(&a).unwrap();
        store.save_document(&b).unwrap();

        let ids = |q: &str| -> Vec<Uuid> {
            store.search_documents(q).unwrap().into_iter().map(|d| d.id).collect()
        };
        assert_eq!(ids("waiver"), vec![a.id]); // subject
        assert_eq!(ids("refueling"), vec![a.id]); // body
        assert_eq!(ids("trw"), vec![a.id]); // memorandum_for
        assert_eq!(ids("logistics"), vec![a.id]); // tags
        assert_eq!(ids("readiness"), vec![b.id]);
        assert_eq!(ids("refuel"), vec![a.id]); // prefix
        assert_eq!(ids("fuel waiver"), vec![a.id]); // AND semantics
        assert!(ids("fuel readiness").is_empty());
        assert!(ids("nonexistent").is_empty());
    }

    #[test]
    fn fts_input_is_never_parsed_as_query_syntax() {
        let store = LocalStore::open_in_memory().unwrap();
        store.save_document(&doc("AND OR NOT Test", "body")).unwrap();
        for q in ["\"", "*", "NEAR(", "a OR", "subject:", "-", "\"unterminated", "((", "!!!"] {
            store.search_documents(q).unwrap();
        }
        assert_eq!(store.search_documents("and or not").unwrap().len(), 1);
    }

    #[test]
    fn fts_blank_query_lists_everything() {
        let store = LocalStore::open_in_memory().unwrap();
        store.save_document(&doc("One", "x")).unwrap();
        store.save_document(&doc("Two", "y")).unwrap();
        assert_eq!(store.search_documents("   ").unwrap().len(), 2);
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
    fn fts_ranks_subject_hits_above_body_hits() {
        let store = LocalStore::open_in_memory().unwrap();
        let body_hit = doc("Unrelated Title", "This mentions deployment once.");
        let subject_hit = doc("Deployment Checklist", "Nothing else here.");
        store.save_document(&body_hit).unwrap();
        store.save_document(&subject_hit).unwrap();
        let found = store.search_documents("deployment").unwrap();
        assert_eq!(found[0].id, subject_hit.id);
        assert_eq!(found[1].id, body_hit.id);
    }

    // ----------------------------- Personnel -----------------------------

    #[test]
    fn personnel_crud_and_multi_token_search() {
        let store = LocalStore::open_in_memory().unwrap();
        let mut p = person("Margarette", "Lewis", "20 FW/CC");
        store.upsert_person(&p).unwrap();
        store.upsert_person(&person("Jane", "Smith", "20 FW/DO")).unwrap();

        assert_eq!(store.list_personnel().unwrap().len(), 2);
        assert_eq!(store.search_personnel("20 fw").unwrap().len(), 2);
        assert_eq!(store.search_personnel("lewis cc").unwrap().len(), 1);
        assert_eq!(store.search_personnel("capt smith").unwrap().len(), 1);
        assert!(store.search_personnel("lewis do").unwrap().is_empty());
        // LIKE wildcards are literals.
        assert!(store.search_personnel("%").unwrap().is_empty());
        assert!(store.search_personnel("_").unwrap().is_empty());

        p.duty_title = "Commander".into();
        store.upsert_person(&p).unwrap();
        assert_eq!(store.get_person(p.id).unwrap().unwrap().duty_title, "Commander");
        assert_eq!(store.list_personnel().unwrap().len(), 2);

        assert!(store.delete_person(p.id).unwrap());
        assert!(!store.delete_person(p.id).unwrap());
        assert!(store.get_person(p.id).unwrap().is_none());
    }

    #[test]
    fn frecency_orders_by_use_count_and_recency() {
        let store = LocalStore::open_in_memory().unwrap();
        let now = Utc::now();
        let never = person("Never", "Used", "1 AA/CC");
        let heavy_old = person("Heavy", "Old", "2 BB/CC");
        let light_recent = person("Light", "Recent", "3 CC/CC");
        let heavy_recent = person("Heavy", "Recent", "4 DD/CC");
        for p in [&never, &heavy_old, &light_recent, &heavy_recent] {
            store.upsert_person(p).unwrap();
        }
        // 10 uses a year ago = 10*10 = 100; 2 uses today = 2*100 = 200; 10 uses today = 1000.
        for _ in 0..10 {
            store.record_person_use_at(heavy_old.id, now - Duration::days(365)).unwrap();
            store.record_person_use_at(heavy_recent.id, now).unwrap();
        }
        for _ in 0..2 {
            store.record_person_use_at(light_recent.id, now).unwrap();
        }

        let order: Vec<Uuid> = store
            .search_personnel_at("", now)
            .unwrap()
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(order, vec![heavy_recent.id, light_recent.id, heavy_old.id, never.id]);

        let stored = store.get_person(heavy_recent.id).unwrap().unwrap();
        assert_eq!(stored.use_count, 10);
        assert!(stored.last_used_at.is_some());

        // Ranking is recomputed against "now": 400 days later every score has decayed to
        // the oldest bucket, so use count dominates (10 uses > 2 uses > never used).
        let later = now + Duration::days(400);
        let aged = store.search_personnel_at("", later).unwrap();
        assert_eq!(aged[2].id, light_recent.id);
        assert_eq!(aged[3].id, never.id);
    }

    #[test]
    fn frecency_score_buckets() {
        let now = Utc::now();
        assert_eq!(frecency_score(5, None, now), 0.0);
        assert_eq!(frecency_score(2, Some(now), now), 200.0);
        assert_eq!(frecency_score(2, Some(now - Duration::days(10)), now), 140.0);
        assert_eq!(frecency_score(2, Some(now - Duration::days(20)), now), 100.0);
        assert_eq!(frecency_score(2, Some(now - Duration::days(60)), now), 60.0);
        assert_eq!(frecency_score(2, Some(now - Duration::days(400)), now), 20.0);
    }

    #[test]
    fn record_use_unknown_person_is_not_found() {
        let store = LocalStore::open_in_memory().unwrap();
        assert!(matches!(
            store.record_person_use(Uuid::new_v4()),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn record_use_increments_count_and_sets_timestamp() {
        let store = LocalStore::open_in_memory().unwrap();
        let p = person("A", "B", "1 XX/CC");
        store.upsert_person(&p).unwrap();
        store.record_person_use(p.id).unwrap();
        store.record_person_use(p.id).unwrap();
        let got = store.get_person(p.id).unwrap().unwrap();
        assert_eq!(got.use_count, 2);
        assert!(got.last_used_at.is_some());
    }

    #[test]
    fn set_default_author_is_exclusive_and_atomic() {
        let store = LocalStore::open_in_memory().unwrap();
        let a = person("Alpha", "One", "1 AA/CC");
        let b = person("Bravo", "Two", "2 BB/CC");
        store.upsert_person(&a).unwrap();
        store.upsert_person(&b).unwrap();
        assert!(store.get_default_author().unwrap().is_none());

        store.set_default_author(a.id).unwrap();
        assert_eq!(store.get_default_author().unwrap().unwrap().id, a.id);
        store.set_default_author(b.id).unwrap();
        assert_eq!(store.get_default_author().unwrap().unwrap().id, b.id);
        assert!(!store.get_person(a.id).unwrap().unwrap().is_default_author);

        // Unknown id: error, and the existing default is NOT cleared (rolled back).
        assert!(matches!(
            store.set_default_author(Uuid::new_v4()),
            Err(StoreError::NotFound(_))
        ));
        assert_eq!(store.get_default_author().unwrap().unwrap().id, b.id);

        // Re-setting the current default is a no-op success.
        store.set_default_author(b.id).unwrap();
        let count = store
            .list_personnel()
            .unwrap()
            .into_iter()
            .filter(|p| p.is_default_author)
            .count();
        assert_eq!(count, 1);
    }

    #[test]
    fn upserting_a_default_person_demotes_the_previous_default() {
        let store = LocalStore::open_in_memory().unwrap();
        let mut a = person("Alpha", "One", "1 AA/CC");
        a.is_default_author = true;
        let mut b = person("Bravo", "Two", "2 BB/CC");
        b.is_default_author = true;
        store.upsert_person(&a).unwrap();
        store.upsert_person(&b).unwrap();
        assert_eq!(store.get_default_author().unwrap().unwrap().id, b.id);
        assert!(!store.get_person(a.id).unwrap().unwrap().is_default_author);
    }

    #[test]
    fn default_author_listed_first() {
        let store = LocalStore::open_in_memory().unwrap();
        let a = person("Alpha", "One", "1 AA/CC");
        let b = person("Bravo", "Two", "2 BB/CC");
        store.upsert_person(&a).unwrap();
        store.upsert_person(&b).unwrap();
        for _ in 0..5 {
            store.record_person_use(a.id).unwrap();
        }
        store.set_default_author(b.id).unwrap();
        assert_eq!(store.list_personnel().unwrap()[0].id, b.id);
    }

    #[test]
    fn personnel_json_export_import_roundtrip_is_idempotent() {
        let src = LocalStore::open_in_memory().unwrap();
        let mut a = person("Alpha", "Zulu", "1 AA/CC");
        a.is_default_author = true;
        a.email = Some("alpha.zulu@us.af.mil".into());
        let b = person("Bravo", "Alpha", "2 BB/CC");
        src.upsert_person(&a).unwrap();
        src.upsert_person(&b).unwrap();
        src.record_person_use(b.id).unwrap();

        let json = src.export_personnel_json().unwrap();
        let parsed: Vec<PersonRecord> = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].last_name, "Alpha"); // sorted by last name

        let dst = LocalStore::open_in_memory().unwrap();
        assert_eq!(dst.import_personnel_json(&json).unwrap(), 2);
        assert_eq!(dst.import_personnel_json(&json).unwrap(), 2); // idempotent
        assert_eq!(dst.list_personnel().unwrap().len(), 2);
        assert_eq!(dst.get_person(a.id).unwrap().unwrap(), a);
        assert_eq!(dst.get_default_author().unwrap().unwrap().id, a.id);
        assert_eq!(dst.get_person(b.id).unwrap().unwrap().use_count, 1);
        assert_eq!(dst.export_personnel_json().unwrap(), json);
    }

    #[test]
    fn import_keeps_local_default_author() {
        let store = LocalStore::open_in_memory().unwrap();
        let mine = person("Me", "Local", "1 AA/CC");
        store.upsert_person(&mine).unwrap();
        store.set_default_author(mine.id).unwrap();

        let mut theirs = person("Their", "Remote", "9 ZZ/CC");
        theirs.is_default_author = true;
        let json = serde_json::to_string(&vec![theirs.clone()]).unwrap();
        store.import_personnel_json(&json).unwrap();

        assert_eq!(store.get_default_author().unwrap().unwrap().id, mine.id);
        assert!(!store.get_person(theirs.id).unwrap().unwrap().is_default_author);
    }

    #[test]
    fn import_adopts_default_when_none_exists_and_collapses_duplicates() {
        let store = LocalStore::open_in_memory().unwrap();
        let mut a = person("Alpha", "One", "1 AA/CC");
        a.is_default_author = true;
        let mut b = person("Bravo", "Two", "2 BB/CC");
        b.is_default_author = true;
        let json = serde_json::to_string(&vec![a.clone(), b]).unwrap();
        store.import_personnel_json(&json).unwrap();
        assert_eq!(store.get_default_author().unwrap().unwrap().id, a.id);
    }

    #[test]
    fn invalid_import_changes_nothing() {
        let store = LocalStore::open_in_memory().unwrap();
        store.upsert_person(&person("Keep", "Me", "1 AA/CC")).unwrap();
        assert!(matches!(
            store.import_personnel_json("{not json"),
            Err(StoreError::Serde(_))
        ));
        assert!(matches!(
            store.import_personnel_json(r#"[{"id": "nope"}]"#),
            Err(StoreError::Serde(_))
        ));
        assert_eq!(store.list_personnel().unwrap().len(), 1);
    }

    // ------------------------- Custom templates -------------------------

    #[test]
    fn custom_template_roundtrip() {
        let store = LocalStore::open_in_memory().unwrap();
        let mut d = doc("{{AUTHOR_ORG}} Weekly Sync", "Held on {{TODAY}}.");
        d.tags = vec!["weekly".into()];
        let saved = store
            .save_custom_template("Weekly Sync", "Recurring meeting MFR", &d)
            .unwrap();
        assert_eq!(saved.name, "Weekly Sync");
        assert_eq!(saved.document, d);

        let listed = store.list_custom_templates().unwrap();
        assert_eq!(listed, vec![saved.clone()]);

        let fresh = listed[0].instantiate();
        assert_ne!(fresh.id, d.id);
        assert_eq!(fresh.subject, d.subject);
        assert_eq!(fresh.paragraphs, d.paragraphs);

        assert!(store.delete_custom_template(saved.id).unwrap());
        assert!(!store.delete_custom_template(saved.id).unwrap());
        assert!(store.list_custom_templates().unwrap().is_empty());
    }

    #[test]
    fn saving_template_with_same_name_replaces_in_place() {
        let store = LocalStore::open_in_memory().unwrap();
        let first = store
            .save_custom_template("Policy", "v1", &doc("Policy v1", "a"))
            .unwrap();
        let second = store
            .save_custom_template("  policy ", "v2", &doc("Policy v2", "b"))
            .unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(second.description, "v2");
        assert_eq!(second.document.subject, "Policy v2");
        assert_eq!(second.created_at, first.created_at);
        assert_eq!(store.list_custom_templates().unwrap().len(), 1);
    }

    #[test]
    fn custom_templates_listed_by_name_and_not_in_library() {
        let store = LocalStore::open_in_memory().unwrap();
        store.save_custom_template("Zeta", "", &doc("z", "z")).unwrap();
        store.save_custom_template("Alpha", "", &doc("a", "a")).unwrap();
        let names: Vec<String> = store
            .list_custom_templates()
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(names, vec!["Alpha", "Zeta"]);
        assert!(store.list_documents().unwrap().is_empty());
        assert!(store.search_documents("zeta").unwrap().is_empty());
    }

    // ----------------------------- Autosave -----------------------------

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
    fn latest_autosave_is_most_recently_saved_document() {
        let store = LocalStore::open_in_memory().unwrap();
        let a = doc("A", "a");
        let b = doc("B", "b");
        store.save_autosave(&a).unwrap();
        store.save_autosave(&b).unwrap();
        assert_eq!(store.load_latest_autosave().unwrap().unwrap().id, b.id);
        store.save_autosave(&a).unwrap(); // re-saving A makes it the latest again
        assert_eq!(store.load_latest_autosave().unwrap().unwrap().id, a.id);
        store.clear_autosave(a.id).unwrap();
        assert_eq!(store.load_latest_autosave().unwrap().unwrap().id, b.id);
    }

    #[test]
    fn deleting_a_document_discards_its_autosave() {
        let store = LocalStore::open_in_memory().unwrap();
        let d = doc("Gone", "x");
        store.save_document(&d).unwrap();
        store.save_autosave(&d).unwrap();
        store.delete_document(d.id).unwrap();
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

    // ------------------------- AppSettings & file_path -------------------------

    #[test]
    fn app_settings_defaults_and_persistence_roundtrip() {
        let store = LocalStore::open_in_memory().unwrap();
        let initial = store.get_app_settings().unwrap();
        assert_eq!(initial, AppSettings::default());
        assert!(initial.dark_mode);
        assert_eq!(initial.letterhead_mode, LetterheadMode::ComputerGenerated);
        assert_eq!(initial.date_format, DateFormat::MilitaryLong);

        let custom = AppSettings {
            letterhead_mode: LetterheadMode::PrePrintedReserve,
            department_line: "DEPARTMENT OF THE SPACE FORCE".into(),
            organization_line: "SPACE DELTA 4".into(),
            show_seal: false,
            default_custom_seal_path: Some("/data/seals/daf.png".into()),
            default_unit_seal_path: Some("/data/seals/unit.png".into()),
            date_format: DateFormat::MilitaryShort,
            auto_margins: false,
            auto_fit_font: false,
            show_page_numbers_on_two_page: true,
            dark_mode: false,
            setup_status: SetupStatus::Completed,
        };
        assert_eq!(initial.setup_status, SetupStatus::NotStarted);
        store.save_app_settings(&custom).unwrap();
        let loaded = store.get_app_settings().unwrap();
        assert_eq!(loaded, custom);

        // Apply settings to a fresh document.
        let mut d = MfrDocument::new_mfr("Settings Applied");
        loaded.apply_to_document(&mut d);
        assert_eq!(d.letterhead.mode, LetterheadMode::PrePrintedReserve);
        assert_eq!(d.letterhead.department_line, "DEPARTMENT OF THE SPACE FORCE");
        assert_eq!(d.letterhead.organization_line, "SPACE DELTA 4");
        assert!(!d.letterhead.show_seal);
        assert_eq!(d.letterhead.custom_seal_path.as_deref(), Some("/data/seals/daf.png"));
        assert_eq!(d.letterhead.unit_seal_path.as_deref(), Some("/data/seals/unit.png"));
        assert_eq!(d.date_format, DateFormat::MilitaryShort);
        assert!(!d.auto_margins);
        assert!(!d.auto_fit_font);
        assert!(d.show_page_numbers_on_two_page);
    }

    #[test]
    fn app_settings_without_custom_seal_key_still_load() {
        // Settings JSON persisted before custom seals existed.
        let old = r#"{"show_seal":true,"dark_mode":false}"#;
        let s: AppSettings = serde_json::from_str(old).unwrap();
        assert_eq!(s.default_custom_seal_path, None);
        assert_eq!(s.default_unit_seal_path, None);
        assert!(!serde_json::to_string(&s).unwrap().contains("seal_path"));
        let mut d = MfrDocument::new_mfr("No custom seal");
        s.apply_to_document(&mut d);
        assert_eq!(d.letterhead.custom_seal_path, None);
        assert_eq!(d.letterhead.unit_seal_path, None);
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

    #[test]
    fn document_file_path_tracking_and_preservation_on_resave() {
        let store = LocalStore::open_in_memory().unwrap();
        let mut d = doc("File Path Test", "Body text");
        store.save_document(&d).unwrap();
        assert_eq!(store.get_document_file_path(d.id).unwrap(), None);
        assert!(store.list_document_file_paths().unwrap().is_empty());

        let path = PathBuf::from("/tmp/example-policy.mfr");
        store.set_document_file_path(d.id, Some(&path)).unwrap();
        assert_eq!(store.get_document_file_path(d.id).unwrap(), Some(path.clone()));
        assert_eq!(
            store.list_document_file_paths().unwrap().get(&d.id),
            Some(&path)
        );
        assert_eq!(
            store.find_document_by_file_path(&path).unwrap().map(|x| x.id),
            Some(d.id)
        );

        // Re-saving the document via save_document must preserve its bound file_path.
        d.subject = "Updated Subject".into();
        store.save_document(&d).unwrap();
        assert_eq!(store.get_document_file_path(d.id).unwrap(), Some(path.clone()));

        // Clearing file_path works cleanly.
        store.set_document_file_path(d.id, None).unwrap();
        assert_eq!(store.get_document_file_path(d.id).unwrap(), None);
        assert!(store.list_document_file_paths().unwrap().is_empty());
    }
}
