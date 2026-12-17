//! Key-value backend: the same `LocalStore` API over JSON "tables" kept in a string
//! key-value store. The web build uses the browser's `localStorage` ([`BrowserKv`]); tests use
//! [`MemoryKv`]. Behavior matches the SQLite backend (see the shared contract tests).
//!
//! Layout (all keys prefixed `mfr.`): `schema`, `documents`, `personnel`, `templates`,
//! `autosave`, `settings`, `data_version`, and one `seal.<file>` entry per uploaded seal
//! (base64). Every table is read and written whole, so each call is atomic with respect to
//! other tabs of the same origin.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use chrono::{DateTime, Utc};
use mfr_core::{MfrDocument, PersonRecord};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::{
    AppSettings, CustomTemplate, Result, SCHEMA_VERSION, StoreError, document_body_text,
    person_search_text, seal_file_name, sort_personnel, ts,
};

/// Prefix of seal keys that live in the key-value store (see [`KvStore::import_seal_bytes`]).
pub const SEAL_KEY_PREFIX: &str = "browser:seals/";

const K_SCHEMA: &str = "mfr.schema";
const K_DOCUMENTS: &str = "mfr.documents";
const K_PERSONNEL: &str = "mfr.personnel";
const K_TEMPLATES: &str = "mfr.templates";
const K_AUTOSAVE: &str = "mfr.autosave";
const K_SETTINGS: &str = "mfr.settings";
const K_DATA_VERSION: &str = "mfr.data_version";
const K_SEAL: &str = "mfr.seal.";

/// A string key-value store (the shape of the Web Storage API).
pub trait KvBackend {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&self, key: &str, value: &str) -> Result<()>;
    fn remove(&self, key: &str);
}

/// In-memory backend. Clones share the same map (like two tabs sharing `localStorage`).
#[derive(Clone, Default)]
pub struct MemoryKv(Rc<RefCell<HashMap<String, String>>>);

impl KvBackend for MemoryKv {
    fn get(&self, key: &str) -> Option<String> {
        self.0.borrow().get(key).cloned()
    }
    fn set(&self, key: &str, value: &str) -> Result<()> {
        self.0.borrow_mut().insert(key.to_string(), value.to_string());
        Ok(())
    }
    fn remove(&self, key: &str) {
        self.0.borrow_mut().remove(key);
    }
}

/// The browser's `window.localStorage`.
#[cfg(target_family = "wasm")]
pub struct BrowserKv(web_sys::Storage);

#[cfg(target_family = "wasm")]
impl BrowserKv {
    pub fn open() -> Result<Self> {
        web_sys::window()
            .and_then(|w| w.local_storage().ok().flatten())
            .map(Self)
            .ok_or_else(|| StoreError::Storage("localStorage is unavailable".into()))
    }
}

#[cfg(target_family = "wasm")]
impl KvBackend for BrowserKv {
    fn get(&self, key: &str) -> Option<String> {
        self.0.get_item(key).ok().flatten()
    }
    fn set(&self, key: &str, value: &str) -> Result<()> {
        self.0.set_item(key, value).map_err(|_| {
            StoreError::Storage(
                "browser storage is full; delete old documents or export them as .mfr files".into(),
            )
        })
    }
    fn remove(&self, key: &str) {
        let _ = self.0.remove_item(key);
    }
}

/// Installs a [`mfr_core::SealLoader`] that resolves `browser:seals/...` keys from
/// `localStorage`. Call once at web startup.
#[cfg(target_family = "wasm")]
pub fn install_browser_seal_loader() {
    fn load(key: &str) -> Option<Vec<u8>> {
        let file = key.strip_prefix(SEAL_KEY_PREFIX)?;
        let kv = BrowserKv::open().ok()?;
        base64_decode(&kv.get(&format!("{K_SEAL}{file}"))?)
    }
    mfr_core::set_seal_loader(load);
}

#[derive(Serialize, Deserialize)]
struct DocRow {
    seq: u64,
    updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file_path: Option<String>,
    doc: MfrDocument,
}

#[derive(Serialize, Deserialize)]
struct AutosaveRow {
    seq: u64,
    saved_at: String,
    doc: MfrDocument,
}

pub struct KvStore {
    kv: Box<dyn KvBackend>,
    /// Writes made through this handle, so [`Self::data_version`] only reflects other writers.
    own_writes: Cell<i64>,
}

impl KvStore {
    /// Opens the store on `kv`, initializing or validating its schema version.
    pub fn open(kv: Box<dyn KvBackend>) -> Result<Self> {
        let store = Self { kv, own_writes: Cell::new(0) };
        match store.kv.get(K_SCHEMA).and_then(|v| v.parse::<i64>().ok()) {
            Some(found) if found > SCHEMA_VERSION => {
                return Err(StoreError::UnsupportedSchema { found, supported: SCHEMA_VERSION });
            }
            Some(found) if found == SCHEMA_VERSION => {}
            _ => store.kv.set(K_SCHEMA, &SCHEMA_VERSION.to_string())?,
        }
        Ok(store)
    }

    /// The browser's `localStorage` on wasm; a fresh in-memory store elsewhere.
    pub fn open_default() -> Result<Self> {
        #[cfg(target_family = "wasm")]
        {
            Self::open(Box::new(BrowserKv::open()?))
        }
        #[cfg(not(target_family = "wasm"))]
        {
            Self::open(Box::new(MemoryKv::default()))
        }
    }

    /// Opens an empty in-memory store (tests, screenshot harness).
    pub fn open_in_memory() -> Result<Self> {
        Self::open(Box::new(MemoryKv::default()))
    }

    pub fn schema_version(&self) -> Result<i64> {
        Ok(self.kv.get(K_SCHEMA).and_then(|v| v.parse().ok()).unwrap_or(0))
    }

    /// Counter of writes made by *other* handles on the same storage (other browser tabs).
    /// Like SQLite's `PRAGMA data_version`, writes through this handle do not change it.
    pub fn data_version(&self) -> Result<i64> {
        Ok(self.global_version() - self.own_writes.get())
    }

    fn global_version(&self) -> i64 {
        self.kv.get(K_DATA_VERSION).and_then(|v| v.parse().ok()).unwrap_or(0)
    }

    fn load<T: DeserializeOwned + Default>(&self, key: &str) -> Result<T> {
        match self.kv.get(key) {
            Some(raw) => Ok(serde_json::from_str(&raw)?),
            None => Ok(T::default()),
        }
    }

    fn store<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        self.kv.set(key, &serde_json::to_string(value)?)?;
        self.kv.set(K_DATA_VERSION, &(self.global_version() + 1).to_string())?;
        self.own_writes.set(self.own_writes.get() + 1);
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // Documents
    // -----------------------------------------------------------------------------------------

    pub fn save_document(&self, doc: &MfrDocument) -> Result<()> {
        let mut rows: Vec<DocRow> = self.load(K_DOCUMENTS)?;
        let now = ts(Utc::now());
        match rows.iter_mut().find(|r| r.doc.id == doc.id) {
            Some(row) => {
                row.doc = doc.clone();
                row.updated_at = now;
            }
            None => {
                let seq = rows.iter().map(|r| r.seq).max().unwrap_or(0) + 1;
                rows.push(DocRow { seq, updated_at: now, file_path: None, doc: doc.clone() });
            }
        }
        self.store(K_DOCUMENTS, &rows)
    }

    pub fn get_document(&self, id: Uuid) -> Result<Option<MfrDocument>> {
        let rows: Vec<DocRow> = self.load(K_DOCUMENTS)?;
        Ok(rows.into_iter().find(|r| r.doc.id == id).map(|r| r.doc))
    }

    fn sorted_rows(&self) -> Result<Vec<DocRow>> {
        let mut rows: Vec<DocRow> = self.load(K_DOCUMENTS)?;
        rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(b.seq.cmp(&a.seq)));
        Ok(rows)
    }

    /// All documents, most recently saved first.
    pub fn list_documents(&self) -> Result<Vec<MfrDocument>> {
        Ok(self.sorted_rows()?.into_iter().map(|r| r.doc).collect())
    }

    /// Deletes a document along with any autosave snapshot.
    pub fn delete_document(&self, id: Uuid) -> Result<()> {
        let mut rows: Vec<DocRow> = self.load(K_DOCUMENTS)?;
        rows.retain(|r| r.doc.id != id);
        self.store(K_DOCUMENTS, &rows)?;
        self.clear_autosave(id)
    }

    pub fn set_document_file_path(&self, id: Uuid, path: Option<&Path>) -> Result<()> {
        let mut rows: Vec<DocRow> = self.load(K_DOCUMENTS)?;
        if let Some(row) = rows.iter_mut().find(|r| r.doc.id == id) {
            row.file_path = path.map(|p| p.to_string_lossy().into_owned());
            self.store(K_DOCUMENTS, &rows)?;
        }
        Ok(())
    }

    pub fn get_document_file_path(&self, id: Uuid) -> Result<Option<PathBuf>> {
        let rows: Vec<DocRow> = self.load(K_DOCUMENTS)?;
        Ok(rows
            .into_iter()
            .find(|r| r.doc.id == id)
            .and_then(|r| r.file_path)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from))
    }

    pub fn list_document_file_paths(&self) -> Result<HashMap<Uuid, PathBuf>> {
        let rows: Vec<DocRow> = self.load(K_DOCUMENTS)?;
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let path = r.file_path.filter(|s| !s.is_empty())?;
                Some((r.doc.id, PathBuf::from(path)))
            })
            .collect())
    }

    pub fn find_document_by_file_path(&self, path: &Path) -> Result<Option<MfrDocument>> {
        let wanted = path.to_string_lossy();
        let rows: Vec<DocRow> = self.load(K_DOCUMENTS)?;
        Ok(rows
            .into_iter()
            .find(|r| r.file_path.as_deref() == Some(wanted.as_ref()))
            .map(|r| r.doc))
    }

    /// Full-text search over subject, body text, `MEMORANDUM FOR` recipients and tags with the
    /// same semantics as the SQLite FTS5 backend: every whitespace-separated word is a prefix
    /// match, all words must match, and subject hits rank above recipient/tag and body hits.
    pub fn search_documents(&self, query: &str) -> Result<Vec<MfrDocument>> {
        if query.trim().is_empty() {
            return self.list_documents();
        }
        let terms: Vec<Vec<String>> = query
            .split_whitespace()
            .map(words)
            .filter(|w| !w.is_empty())
            .collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        // Column weights match the SQLite backend's `bm25(documents_fts, 0, 10, 1, 3, 3)`.
        const WEIGHTS: [f64; 4] = [10.0, 1.0, 3.0, 3.0];
        let mut hits: Vec<(f64, DocRow)> = Vec::new();
        'docs: for row in self.sorted_rows()? {
            let d = &row.doc;
            let columns = [
                words(&d.subject),
                words(&document_body_text(d)),
                words(&d.memorandum_for.join(" ")),
                words(&d.tags.join(" ")),
            ];
            let mut score = 0.0;
            for term in &terms {
                let mut matched = false;
                for (col, weight) in columns.iter().zip(WEIGHTS) {
                    let n = phrase_prefix_hits(col, term);
                    if n > 0 {
                        matched = true;
                        score += weight * n as f64 / (1.0 + col.len() as f64 / 50.0);
                    }
                }
                if !matched {
                    continue 'docs;
                }
            }
            hits.push((score, row));
        }
        // Stable sort keeps the updated_at DESC order among equal scores.
        hits.sort_by(|a, b| b.0.total_cmp(&a.0));
        Ok(hits.into_iter().map(|(_, r)| r.doc).collect())
    }

    // -----------------------------------------------------------------------------------------
    // Application settings
    // -----------------------------------------------------------------------------------------

    pub fn get_app_settings(&self) -> Result<AppSettings> {
        match self.kv.get(K_SETTINGS) {
            Some(raw) => Ok(serde_json::from_str(&raw)?),
            None => Ok(AppSettings::default()),
        }
    }

    pub fn save_app_settings(&self, settings: &AppSettings) -> Result<()> {
        self.store(K_SETTINGS, settings)
    }

    // -----------------------------------------------------------------------------------------
    // Personnel cache
    // -----------------------------------------------------------------------------------------

    fn write_person(people: &mut Vec<PersonRecord>, person: &PersonRecord) {
        if person.is_default_author {
            for p in people.iter_mut().filter(|p| p.id != person.id) {
                p.is_default_author = false;
            }
        }
        match people.iter_mut().find(|p| p.id == person.id) {
            Some(existing) => *existing = person.clone(),
            None => people.push(person.clone()),
        }
    }

    pub fn upsert_person(&self, person: &PersonRecord) -> Result<()> {
        let mut people: Vec<PersonRecord> = self.load(K_PERSONNEL)?;
        Self::write_person(&mut people, person);
        self.store(K_PERSONNEL, &people)
    }

    pub fn get_person(&self, id: Uuid) -> Result<Option<PersonRecord>> {
        let people: Vec<PersonRecord> = self.load(K_PERSONNEL)?;
        Ok(people.into_iter().find(|p| p.id == id))
    }

    pub fn delete_person(&self, id: Uuid) -> Result<bool> {
        let mut people: Vec<PersonRecord> = self.load(K_PERSONNEL)?;
        let before = people.len();
        people.retain(|p| p.id != id);
        if people.len() == before {
            return Ok(false);
        }
        self.store(K_PERSONNEL, &people)?;
        Ok(true)
    }

    pub fn get_default_author(&self) -> Result<Option<PersonRecord>> {
        let people: Vec<PersonRecord> = self.load(K_PERSONNEL)?;
        Ok(people.into_iter().find(|p| p.is_default_author))
    }

    pub fn set_default_author(&self, id: Uuid) -> Result<()> {
        let mut people: Vec<PersonRecord> = self.load(K_PERSONNEL)?;
        if !people.iter().any(|p| p.id == id) {
            return Err(StoreError::NotFound(format!("person {id}")));
        }
        for p in &mut people {
            p.is_default_author = p.id == id;
        }
        self.store(K_PERSONNEL, &people)
    }

    pub fn record_person_use(&self, id: Uuid) -> Result<()> {
        self.record_person_use_at(id, Utc::now())
    }

    pub fn record_person_use_at(&self, id: Uuid, now: DateTime<Utc>) -> Result<()> {
        let mut people: Vec<PersonRecord> = self.load(K_PERSONNEL)?;
        let Some(p) = people.iter_mut().find(|p| p.id == id) else {
            return Err(StoreError::NotFound(format!("person {id}")));
        };
        p.use_count = p.use_count.saturating_add(1);
        // Same microsecond precision the SQLite backend stores.
        p.last_used_at = crate::parse_ts(&ts(now));
        self.store(K_PERSONNEL, &people)
    }

    pub fn list_personnel(&self) -> Result<Vec<PersonRecord>> {
        self.search_personnel("")
    }

    pub fn search_personnel(&self, query: &str) -> Result<Vec<PersonRecord>> {
        self.search_personnel_at(query, Utc::now())
    }

    pub fn search_personnel_at(&self, query: &str, now: DateTime<Utc>) -> Result<Vec<PersonRecord>> {
        let tokens: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let people: Vec<PersonRecord> = self.load(K_PERSONNEL)?;
        let mut people: Vec<PersonRecord> = people
            .into_iter()
            .filter(|p| {
                let text = person_search_text(p);
                tokens.iter().all(|t| text.contains(t.as_str()))
            })
            .collect();
        sort_personnel(&mut people, now);
        Ok(people)
    }

    pub fn export_personnel_json(&self) -> Result<String> {
        let mut people = self.list_personnel()?;
        people.sort_by_key(|p| (p.last_name.to_lowercase(), p.first_name.to_lowercase(), p.id));
        Ok(serde_json::to_string_pretty(&people)?)
    }

    /// Idempotent, all-or-nothing import that never changes the local default author (an
    /// imported default flag is honored only when no default exists yet).
    pub fn import_personnel_json(&self, json: &str) -> Result<usize> {
        let incoming: Vec<PersonRecord> = serde_json::from_str(json)?;
        let mut people: Vec<PersonRecord> = self.load(K_PERSONNEL)?;
        for mut person in incoming.iter().cloned() {
            let current = people.iter().find(|p| p.is_default_author).map(|p| p.id);
            person.is_default_author = match current {
                Some(current) => current == person.id,
                None => person.is_default_author,
            };
            Self::write_person(&mut people, &person);
        }
        self.store(K_PERSONNEL, &people)?;
        Ok(incoming.len())
    }

    // -----------------------------------------------------------------------------------------
    // Custom templates
    // -----------------------------------------------------------------------------------------

    pub fn save_custom_template(
        &self,
        name: &str,
        description: &str,
        doc: &MfrDocument,
    ) -> Result<CustomTemplate> {
        let name = name.trim();
        let now = crate::parse_ts(&ts(Utc::now())).unwrap_or_else(Utc::now);
        let mut templates: Vec<CustomTemplate> = self.load(K_TEMPLATES)?;
        let saved = match templates.iter_mut().find(|t| t.name.eq_ignore_ascii_case(name)) {
            Some(t) => {
                t.description = description.to_string();
                t.document = doc.clone();
                t.updated_at = now;
                t.clone()
            }
            None => {
                let t = CustomTemplate {
                    id: Uuid::new_v4(),
                    name: name.to_string(),
                    description: description.to_string(),
                    document: doc.clone(),
                    created_at: now,
                    updated_at: now,
                };
                templates.push(t.clone());
                t
            }
        };
        self.store(K_TEMPLATES, &templates)?;
        Ok(saved)
    }

    /// All custom templates ordered by name (case-insensitive).
    pub fn list_custom_templates(&self) -> Result<Vec<CustomTemplate>> {
        let mut templates: Vec<CustomTemplate> = self.load(K_TEMPLATES)?;
        templates.sort_by_key(|t| t.name.to_ascii_lowercase());
        Ok(templates)
    }

    pub fn delete_custom_template(&self, id: Uuid) -> Result<bool> {
        let mut templates: Vec<CustomTemplate> = self.load(K_TEMPLATES)?;
        let before = templates.len();
        templates.retain(|t| t.id != id);
        if templates.len() == before {
            return Ok(false);
        }
        self.store(K_TEMPLATES, &templates)?;
        Ok(true)
    }

    // -----------------------------------------------------------------------------------------
    // Autosave / crash recovery
    // -----------------------------------------------------------------------------------------

    pub fn save_autosave(&self, doc: &MfrDocument) -> Result<()> {
        let mut rows: Vec<AutosaveRow> = self.load(K_AUTOSAVE)?;
        let seq = rows.iter().map(|r| r.seq).max().unwrap_or(0) + 1;
        rows.retain(|r| r.doc.id != doc.id);
        rows.push(AutosaveRow { seq, saved_at: ts(Utc::now()), doc: doc.clone() });
        self.store(K_AUTOSAVE, &rows)
    }

    pub fn load_latest_autosave(&self) -> Result<Option<MfrDocument>> {
        let rows: Vec<AutosaveRow> = self.load(K_AUTOSAVE)?;
        Ok(rows.into_iter().max_by_key(|r| r.seq).map(|r| r.doc))
    }

    pub fn clear_autosave(&self, document_id: Uuid) -> Result<()> {
        let mut rows: Vec<AutosaveRow> = self.load(K_AUTOSAVE)?;
        let before = rows.len();
        rows.retain(|r| r.doc.id != document_id);
        if rows.len() != before {
            self.store(K_AUTOSAVE, &rows)?;
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // Seals
    // -----------------------------------------------------------------------------------------

    /// Stores an uploaded seal image (validated PNG/JPEG) and returns its seal key
    /// (`browser:seals/<file>`). Same-named seals with different bytes are kept side by side
    /// (`name-2.png`); re-importing identical bytes returns the existing key.
    pub fn import_seal_bytes(&self, original_name: &str, bytes: &[u8]) -> Result<String> {
        let (stem, ext) = seal_file_name(original_name, bytes)?;
        let encoded = base64_encode(bytes);
        let mut file = format!("{stem}.{ext}");
        let mut n = 2;
        while let Some(existing) = self.kv.get(&format!("{K_SEAL}{file}")) {
            if existing == encoded {
                return Ok(format!("{SEAL_KEY_PREFIX}{file}"));
            }
            file = format!("{stem}-{n}.{ext}");
            n += 1;
        }
        self.kv.set(&format!("{K_SEAL}{file}"), &encoded)?;
        Ok(format!("{SEAL_KEY_PREFIX}{file}"))
    }

    /// Bytes of a seal stored by [`Self::import_seal_bytes`].
    pub fn seal_bytes(&self, key: &str) -> Option<Vec<u8>> {
        let file = key.strip_prefix(SEAL_KEY_PREFIX)?;
        base64_decode(&self.kv.get(&format!("{K_SEAL}{file}"))?)
    }
}

/// Lowercased alphanumeric words (FTS5 `unicode61`-style tokenization).
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Occurrences of `phrase` in `col`: consecutive words, all equal except the last which is a
/// prefix match (FTS5 `"a b"*` semantics).
fn phrase_prefix_hits(col: &[String], phrase: &[String]) -> usize {
    let Some((last, head)) = phrase.split_last() else {
        return 0;
    };
    if col.len() < phrase.len() {
        return 0;
    }
    (0..=col.len() - phrase.len())
        .filter(|&i| {
            head.iter().zip(&col[i..]).all(|(q, w)| q == w) && col[i + head.len()].starts_with(last.as_str())
        })
        .count()
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut acc = 0u32;
    let mut bits = 0;
    for c in text.bytes().filter(|&c| c != b'=') {
        let v = B64.iter().position(|&b| b == c)? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrips_every_length() {
        for len in 0..10 {
            let data: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            assert_eq!(base64_decode(&base64_encode(&data)).unwrap(), data);
        }
        assert_eq!(base64_encode(b"Man"), "TWFu");
        assert_eq!(base64_encode(b"Ma"), "TWE=");
    }

    #[test]
    fn data_version_tracks_other_handles_only() {
        let shared = MemoryKv::default();
        let tab_a = KvStore::open(Box::new(shared.clone())).unwrap();
        let tab_b = KvStore::open(Box::new(shared)).unwrap();
        let v0 = tab_a.data_version().unwrap();
        tab_a.save_document(&MfrDocument::new_mfr("Local")).unwrap();
        assert_eq!(tab_a.data_version().unwrap(), v0);
        tab_b.save_document(&MfrDocument::new_mfr("Other tab")).unwrap();
        assert_ne!(tab_a.data_version().unwrap(), v0);
        assert_eq!(tab_a.list_documents().unwrap().len(), 2);
    }

    #[test]
    fn rejects_storage_from_the_future() {
        let kv = MemoryKv::default();
        kv.set(K_SCHEMA, "99").unwrap();
        assert!(matches!(
            KvStore::open(Box::new(kv)),
            Err(StoreError::UnsupportedSchema { found: 99, .. })
        ));
    }

    #[test]
    fn seals_import_dedupes_and_validates() {
        let store = KvStore::open_in_memory().unwrap();
        let key = store.import_seal_bytes("My Unit!.png", mfr_core::DAF_SEAL_PNG).unwrap();
        assert_eq!(key, "browser:seals/My Unit.png");
        assert_eq!(store.seal_bytes(&key).unwrap(), mfr_core::DAF_SEAL_PNG);
        assert_eq!(store.import_seal_bytes("My Unit.png", mfr_core::DAF_SEAL_PNG).unwrap(), key);
        let mut changed = mfr_core::DAF_SEAL_PNG.to_vec();
        changed.extend_from_slice(b"x");
        assert_eq!(
            store.import_seal_bytes("C:\\pics\\My Unit.png", &changed).unwrap(),
            "browser:seals/My Unit-2.png"
        );
        assert!(store.import_seal_bytes("notes.png", b"hello").is_err());
    }
}
