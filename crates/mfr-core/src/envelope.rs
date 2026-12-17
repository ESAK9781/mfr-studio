//! Versioned `.mfr.json` project file envelope for portable persistence and sharing.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::document::MfrDocument;

/// Current `.mfr.json` schema version supported by this build of MFR Studio.
pub const MFR_FILE_SCHEMA_VERSION: u32 = 1;

/// File extension for MFR Studio project documents.
pub const MFR_EXTENSION: &str = "mfr";

/// Generates a filesystem-safe `<slug>.mfr` default filename from the document's subject.
pub fn suggested_mfr_filename(doc: &MfrDocument) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in doc.subject.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if (ch.is_whitespace() || ch == '-' || ch == '_' || ch == '/')
            && !slug.is_empty()
            && !last_dash
        {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 64 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    let stem = if slug.is_empty() {
        "untitled-mfr"
    } else {
        slug
    };
    format!("{stem}.{MFR_EXTENSION}")
}

/// Returns `true` if `name` has a `.mfr` or legacy `.mfr.json` extension (case-insensitive).
pub fn is_mfr_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".mfr") || lower.ends_with(".mfr.json")
}

/// Errors returned when serializing or deserializing an [`MfrFileEnvelope`].
#[derive(Debug)]
pub enum MfrFileError {
    /// Underlying JSON serialization or deserialization error.
    Json(serde_json::Error),
    /// The file's `schema_version` is not supported by this version of MFR Studio.
    UnsupportedSchemaVersion { found: u32, supported: u32 },
}

impl fmt::Display for MfrFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(err) => write!(f, "JSON error: {err}"),
            Self::UnsupportedSchemaVersion { found, supported } => write!(
                f,
                "unsupported .mfr.json schema version {found} (supported: {supported})"
            ),
        }
    }
}

impl std::error::Error for MfrFileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Json(err) => Some(err),
            Self::UnsupportedSchemaVersion { .. } => None,
        }
    }
}

impl From<serde_json::Error> for MfrFileError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

/// Versioned `.mfr.json` wrapper around an [`MfrDocument`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MfrFileEnvelope {
    pub schema_version: u32,
    pub document: MfrDocument,
}

impl MfrFileEnvelope {
    /// Wraps an [`MfrDocument`] in an envelope tagged with [`MFR_FILE_SCHEMA_VERSION`].
    pub fn new(document: MfrDocument) -> Self {
        Self {
            schema_version: MFR_FILE_SCHEMA_VERSION,
            document,
        }
    }

    /// Serializes the envelope to human-readable, pretty-printed `.mfr.json`.
    pub fn to_json_pretty(&self) -> Result<String, MfrFileError> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Parses and validates a `.mfr.json` string, rejecting unsupported schema versions.
    pub fn from_json(input: &str) -> Result<Self, MfrFileError> {
        let envelope: Self = serde_json::from_str(input)?;
        if envelope.schema_version != MFR_FILE_SCHEMA_VERSION {
            return Err(MfrFileError::UnsupportedSchemaVersion {
                found: envelope.schema_version,
                supported: MFR_FILE_SCHEMA_VERSION,
            });
        }
        Ok(envelope)
    }
}

impl From<MfrDocument> for MfrFileEnvelope {
    fn from(document: MfrDocument) -> Self {
        Self::new(document)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Paragraph;

    #[test]
    fn roundtrip_mfr_file_envelope_pretty_json() {
        let mut doc = MfrDocument::new_mfr("Roundtrip Envelope Test");
        doc.paragraphs = vec![
            Paragraph::new(0, "First paragraph."),
            Paragraph::new(1, "Subparagraph a."),
        ];

        let envelope = MfrFileEnvelope::new(doc.clone());
        assert_eq!(envelope.schema_version, MFR_FILE_SCHEMA_VERSION);

        let json = envelope.to_json_pretty().expect("serialize envelope");
        assert!(json.contains("\"schema_version\": 1"));
        assert!(json.contains("Roundtrip Envelope Test"));

        let parsed = MfrFileEnvelope::from_json(&json).expect("deserialize envelope");
        assert_eq!(parsed.schema_version, MFR_FILE_SCHEMA_VERSION);
        assert_eq!(parsed.document, doc);
    }

    #[test]
    fn rejects_unsupported_future_and_zero_schema_versions() {
        let doc = MfrDocument::new_mfr("Schema Version Check");
        let valid_json = MfrFileEnvelope::new(doc).to_json_pretty().unwrap();

        let future_json = valid_json.replacen("\"schema_version\": 1", "\"schema_version\": 99", 1);
        let err = MfrFileEnvelope::from_json(&future_json).unwrap_err();
        assert!(matches!(
            err,
            MfrFileError::UnsupportedSchemaVersion {
                found: 99,
                supported: 1
            }
        ));

        let zero_json = valid_json.replacen("\"schema_version\": 1", "\"schema_version\": 0", 1);
        let err = MfrFileEnvelope::from_json(&zero_json).unwrap_err();
        assert!(matches!(
            err,
            MfrFileError::UnsupportedSchemaVersion {
                found: 0,
                supported: 1
            }
        ));
    }

    #[test]
    fn rejects_malformed_json() {
        let err = MfrFileEnvelope::from_json("{ not valid json").unwrap_err();
        assert!(matches!(err, MfrFileError::Json(_)));
        assert!(!err.to_string().is_empty());
    }
}
