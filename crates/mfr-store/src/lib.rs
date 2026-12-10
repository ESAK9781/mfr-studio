//! Local SQLite persistence for MFR documents, cached personnel (quick signature blocks),
//! and user-defined templates.

use std::path::{Path, PathBuf};

use chrono::Utc;
use directories::ProjectDirs;
use mfr_core::{MfrDocument, PersonRecord};
use rusqlite::{Connection, params};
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
}

pub type Result<T> = std::result::Result<T, StoreError>;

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
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        self.conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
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
        Ok(())
    }

    pub fn save_document(&self, doc: &MfrDocument) -> Result<()> {
        let payload = serde_json::to_string(doc)?;
        let kind = format!("{:?}", doc.kind);
        self.conn.execute(
            r#"
            INSERT INTO documents (id, subject, kind, payload, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(id) DO UPDATE SET
                subject = excluded.subject,
                kind = excluded.kind,
                payload = excluded.payload,
                updated_at = excluded.updated_at
            "#,
            params![
                doc.id.to_string(),
                doc.subject,
                kind,
                payload,
                Utc::now().to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn list_documents(&self) -> Result<Vec<MfrDocument>> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM documents ORDER BY updated_at DESC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut docs = Vec::new();
        for row in rows {
            docs.push(serde_json::from_str(&row?)?);
        }
        Ok(docs)
    }

    pub fn delete_document(&self, id: Uuid) -> Result<()> {
        self.conn
            .execute("DELETE FROM documents WHERE id = ?1", params![id.to_string()])?;
        Ok(())
    }

    pub fn upsert_person(&self, person: &PersonRecord) -> Result<()> {
        let payload = serde_json::to_string(person)?;
        let search_text = format!(
            "{} {} {} {} {}",
            person.first_name,
            person.last_name,
            person.rank.abbreviation(),
            person.org_symbol,
            person.duty_title
        )
        .to_lowercase();
        self.conn.execute(
            r#"
            INSERT INTO personnel (id, search_text, is_default_author, use_count, payload, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(id) DO UPDATE SET
                search_text = excluded.search_text,
                is_default_author = excluded.is_default_author,
                use_count = excluded.use_count,
                payload = excluded.payload,
                updated_at = excluded.updated_at
            "#,
            params![
                person.id.to_string(),
                search_text,
                person.is_default_author as i32,
                person.use_count,
                payload,
                Utc::now().to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn search_personnel(&self, query: &str) -> Result<Vec<PersonRecord>> {
        let pattern = format!("%{}%", query.trim().to_lowercase());
        let mut stmt = self.conn.prepare(
            r#"
            SELECT payload FROM personnel
            WHERE search_text LIKE ?1
            ORDER BY is_default_author DESC, use_count DESC, updated_at DESC
            "#,
        )?;
        let rows = stmt.query_map(params![pattern], |row| row.get::<_, String>(0))?;
        let mut people = Vec::new();
        for row in rows {
            people.push(serde_json::from_str(&row?)?);
        }
        Ok(people)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mfr_core::{Branch, Rank};

    #[test]
    fn roundtrip_document_and_personnel() {
        let store = LocalStore::open_in_memory().unwrap();
        let doc = MfrDocument::new_mfr("Personnel Cache Test");
        store.save_document(&doc).unwrap();
        let docs = store.list_documents().unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].subject, "Personnel Cache Test");

        let person = PersonRecord {
            id: Uuid::new_v4(),
            first_name: "Bestin".into(),
            middle_initial: Some("D".into()),
            last_name: "Blue".into(),
            suffix: None,
            rank: Rank::Capt,
            branch: Branch::USAF,
            credentials: None,
            duty_title: "Flight Commander".into(),
            org_symbol: "ACSC/CCS".into(),
            org_name: None,
            street_address: None,
            city_state_zip: None,
            dsn_phone: None,
            comm_phone: None,
            email: None,
            is_default_author: true,
            use_count: 5,
            last_used_at: None,
        };
        store.upsert_person(&person).unwrap();
        let found = store.search_personnel("blue").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].org_symbol, "ACSC/CCS");
    }
}
