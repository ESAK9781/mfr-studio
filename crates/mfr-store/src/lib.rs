//! Local persistence for MFR documents, cached personnel (quick signature blocks),
//! user-defined templates, app settings, and crash-recovery autosave snapshots.
//!
//! Two interchangeable backends expose the same `LocalStore` API:
//!
//! * **native** ([`sqlite`]): a SQLite WAL database with FTS5 search, shared with `mfr-mcp`.
//!   The schema is versioned through `PRAGMA user_version`.
//! * **wasm** ([`kv`]): JSON tables in a string key-value store (browser `localStorage`).
//!
//! Both are exercised by the same contract test suite (`contract.rs`) so the desktop and web
//! apps behave identically.

use chrono::{DateTime, SecondsFormat, Utc};
use mfr_core::{DateFormat, LetterheadConfig, LetterheadMode, MfrDocument, PersonRecord};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

pub mod kv;
#[cfg(not(target_family = "wasm"))]
mod sqlite;

#[cfg(not(target_family = "wasm"))]
pub use sqlite::{LocalStore, import_seal, import_seal_bytes_into, import_seal_into, seals_dir};

/// The browser build persists to `localStorage` through the key-value backend.
#[cfg(target_family = "wasm")]
pub type LocalStore = kv::KvStore;

#[derive(Debug, Error)]
pub enum StoreError {
    #[cfg(not(target_family = "wasm"))]
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("could not resolve application data directory")]
    NoDataDir,
    #[error("{0} not found")]
    NotFound(String),
    #[error("database schema version {found} is newer than supported version {supported}")]
    UnsupportedSchema { found: i64, supported: i64 },
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// Latest schema version understood by this build (both backends).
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

/// Persistent application-level defaults & appearance preferences.
///
/// Applied automatically when creating new documents and restored on app launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub letterhead_mode: LetterheadMode,
    pub department_line: String,
    pub organization_line: String,
    pub show_seal: bool,
    /// Seal key of an uploaded image (see [`LocalStore::import_seal_bytes`]) that replaces the
    /// packaged DAF seal on the left. `None` means the packaged DAF seal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_custom_seal_path: Option<String>,
    /// Seal key of the right-hand unit seal (in addition to the DAF seal). `None` = none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_unit_seal_path: Option<String>,
    pub date_format: DateFormat,
    pub auto_margins: bool,
    pub auto_fit_font: bool,
    pub show_page_numbers_on_two_page: bool,
    pub dark_mode: bool,
    /// First-run setup wizard progress (absent in older databases -> `NotStarted`).
    pub setup_status: SetupStatus,
    /// Desktop release builds check GitHub for updates and install them (Settings -> Updates).
    pub auto_update: bool,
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
            auto_update: true,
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

/// Validates seal image bytes and derives a sanitized `<stem>.<ext>` file name for them.
/// Errors if the bytes are not a PNG/JPEG within [`mfr_core::MAX_SEAL_BYTES`].
fn seal_file_name(original_name: &str, bytes: &[u8]) -> Result<(String, &'static str)> {
    let image = (bytes.len() as u64 <= mfr_core::MAX_SEAL_BYTES)
        .then(|| mfr_core::SealImage::parse(bytes.to_vec()))
        .flatten()
        .ok_or_else(|| {
            StoreError::NotFound(format!(
                "a PNG or JPEG image (max {} MB) in {original_name}",
                mfr_core::MAX_SEAL_BYTES / (1024 * 1024),
            ))
        })?;
    let file = original_name.rsplit(['/', '\\']).next().unwrap_or(original_name);
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    let stem: String = stem
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
        .collect::<String>()
        .trim()
        .to_string();
    let stem = if stem.is_empty() { "seal".to_string() } else { stem };
    Ok((stem, image.format.extension()))
}

/// Ordering used by both backends' personnel search: default author first, then frecency,
/// then alphabetical by last/first name.
fn sort_personnel(people: &mut [PersonRecord], now: DateTime<Utc>) {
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

#[cfg(test)]
#[macro_use]
mod contract;

#[cfg(all(test, not(target_family = "wasm")))]
mod sqlite_contract {
    store_contract_tests!(crate::sqlite::LocalStore, crate::sqlite::LocalStore::open_in_memory().unwrap());
}

#[cfg(test)]
mod kv_contract {
    store_contract_tests!(crate::kv::KvStore, crate::kv::KvStore::open_in_memory().unwrap());
}

#[cfg(test)]
mod settings_compat {
    use super::*;

    #[test]
    fn settings_saved_before_auto_update_default_to_on() {
        let mut json = serde_json::to_value(AppSettings::default()).unwrap();
        json.as_object_mut().unwrap().remove("auto_update");
        let loaded: AppSettings = serde_json::from_value(json).unwrap();
        assert!(loaded.auto_update);
    }
}
