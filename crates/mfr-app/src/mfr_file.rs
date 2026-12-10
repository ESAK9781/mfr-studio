//! Native `.mfr` project file I/O wrapping [`mfr_core::MfrFileEnvelope`].
//!
//! Supports:
//! - Saving and opening `.mfr` (and legacy `.mfr.json`) files using versioned JSON envelopes.
//! - Generating clean `<slug>.mfr` filenames for first-time Save / Save As prompts.
//! - Parsing macOS `on_open_urls` (`file://...`) and CLI file path arguments.

use std::path::{Path, PathBuf};

use mfr_core::{MfrDocument, MfrFileEnvelope};

/// Primary file extension for native MFR Studio documents.
pub const MFR_EXTENSION: &str = "mfr";

/// Uniform Type Identifier registered in `Info.plist` for macOS Finder integration.
pub const MFR_UTI: &str = "mil.mfrstudio.mfr";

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

/// Ensures `path` ends with `.mfr` unless it already has `.mfr` or `.mfr.json`.
pub fn ensure_mfr_extension(path: PathBuf) -> PathBuf {
    if is_supported_mfr_path(&path) {
        return path;
    }
    match path.extension() {
        None => path.with_extension(MFR_EXTENSION),
        Some(_) => {
            let mut os = path.into_os_string();
            os.push(".");
            os.push(MFR_EXTENSION);
            PathBuf::from(os)
        }
    }
}

/// Returns `true` if `path` has a `.mfr` or `.mfr.json` extension (case-insensitive).
pub fn is_supported_mfr_path(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".mfr") || lower.ends_with(".mfr.json")
}

/// Serializes `doc` inside a versioned [`MfrFileEnvelope`] and writes it to `path`.
pub fn save_mfr_file(doc: &MfrDocument, path: &Path) -> Result<(), String> {
    let envelope = MfrFileEnvelope::new(doc.clone());
    let json = envelope
        .to_json_pretty()
        .map_err(|e| format!("Could not serialize .mfr document: {e}"))?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Could not create directory {}: {e}", parent.display()))?;
    }
    std::fs::write(path, json)
        .map_err(|e| format!("Could not write {}: {e}", path.display()))
}

/// Reads and validates a `.mfr` or `.mfr.json` file into an [`MfrDocument`].
pub fn load_mfr_file(path: &Path) -> Result<MfrDocument, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let envelope = MfrFileEnvelope::from_json(&raw)
        .map_err(|e| format!("Invalid .mfr file {}: {e}", path.display()))?;
    Ok(envelope.document)
}

/// Default initial directory for Save / Open dialogs.
pub fn default_mfr_directory(current_path: Option<&Path>) -> PathBuf {
    if let Some(dir) = current_path.and_then(Path::parent)
        && !dir.as_os_str().is_empty()
        && dir.exists()
    {
        return dir.to_path_buf();
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home_path = PathBuf::from(home);
        let docs = home_path.join("Documents");
        if docs.is_dir() {
            return docs;
        }
        return home_path;
    }
    PathBuf::from(".")
}

/// Shortens a path for UI display by replacing the user's `$HOME` prefix with `~`.
pub fn display_short_path(path: &Path) -> String {
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
        && let Ok(stripped) = path.strip_prefix(&home)
    {
        return format!("~/{}", stripped.display());
    }
    path.display().to_string()
}

/// Parses a URL or filesystem path delivered by macOS `on_open_urls` (e.g. Finder double-click)
/// into a local [`PathBuf`].
pub fn parse_open_url(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let decoded = if let Some(rest) = trimmed.strip_prefix("file://") {
        // Strip optional `localhost` host prefix (`file://localhost/Users/...`).
        let path_part = rest.strip_prefix("localhost").unwrap_or(rest);
        percent_decode(path_part)
    } else if trimmed.contains("://") {
        // Non-file URL scheme.
        return None;
    } else {
        trimmed.to_string()
    };
    if decoded.is_empty() {
        return None;
    }
    let path = PathBuf::from(decoded);
    if is_supported_mfr_path(&path) || path.is_file() {
        Some(path)
    } else {
        None
    }
}

/// Extracts `.mfr` / `.mfr.json` file paths from CLI arguments (skipping argv[0] and flags).
pub fn extract_cli_mfr_paths<I, S>(args: I) -> Vec<PathBuf>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter()
        .skip(1)
        .filter_map(|arg| {
            let s = arg.as_ref().trim();
            if s.is_empty() || s.starts_with('-') {
                return None;
            }
            let path = parse_open_url(s).unwrap_or_else(|| PathBuf::from(s));
            is_supported_mfr_path(&path).then_some(path)
        })
        .collect()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mfr_core::{MfrDocument, Paragraph};
    use uuid::Uuid;

    #[test]
    fn suggested_filename_slugifies_subject() {
        let doc = MfrDocument::new_mfr("Quarterly Fuel Policy / Waiver (FY26)");
        assert_eq!(
            suggested_mfr_filename(&doc),
            "quarterly-fuel-policy-waiver-fy26.mfr"
        );

        let empty = MfrDocument::new_mfr("   ");
        assert_eq!(suggested_mfr_filename(&empty), "untitled-mfr.mfr");
    }

    #[test]
    fn ensure_extension_handles_mfr_and_mfr_json() {
        assert_eq!(
            ensure_mfr_extension(PathBuf::from("/tmp/memo")),
            PathBuf::from("/tmp/memo.mfr")
        );
        assert_eq!(
            ensure_mfr_extension(PathBuf::from("/tmp/memo.mfr")),
            PathBuf::from("/tmp/memo.mfr")
        );
        assert_eq!(
            ensure_mfr_extension(PathBuf::from("/tmp/memo.mfr.json")),
            PathBuf::from("/tmp/memo.mfr.json")
        );
        assert_eq!(
            ensure_mfr_extension(PathBuf::from("/tmp/memo.v2")),
            PathBuf::from("/tmp/memo.v2.mfr")
        );
    }

    #[test]
    fn save_and_load_mfr_file_roundtrip() {
        let dir = std::env::temp_dir().join(format!("mfr-file-test-{}", Uuid::new_v4()));
        let path = dir.join("roundtrip-policy.mfr");

        let mut doc = MfrDocument::new_mfr("Roundtrip Native MFR Test");
        doc.paragraphs = vec![
            Paragraph::new(0, "First paragraph saved in native .mfr envelope."),
            Paragraph::new(1, "Subparagraph preserved identically."),
        ];

        save_mfr_file(&doc, &path).expect("save .mfr");
        assert!(path.is_file());

        let loaded = load_mfr_file(&path).expect("load .mfr");
        assert_eq!(loaded, doc);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_mfr_file_rejects_corrupt_or_missing_file() {
        let missing = std::env::temp_dir().join(format!("does-not-exist-{}.mfr", Uuid::new_v4()));
        assert!(load_mfr_file(&missing).is_err());

        let dir = std::env::temp_dir().join(format!("mfr-corrupt-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let corrupt = dir.join("bad.mfr");
        std::fs::write(&corrupt, "{ not valid json").unwrap();
        assert!(load_mfr_file(&corrupt).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_open_url_decodes_file_urls_and_rejects_http() {
        assert_eq!(
            parse_open_url("file:///Users/airman/My%20Policy%20Memo.mfr"),
            Some(PathBuf::from("/Users/airman/My Policy Memo.mfr"))
        );
        assert_eq!(
            parse_open_url("file://localhost/tmp/briefing.mfr.json"),
            Some(PathBuf::from("/tmp/briefing.mfr.json"))
        );
        assert_eq!(
            parse_open_url("/tmp/direct.mfr"),
            Some(PathBuf::from("/tmp/direct.mfr"))
        );
        assert_eq!(parse_open_url("https://example.com/doc.mfr"), None);
    }

    #[test]
    fn extract_cli_mfr_paths_filters_flags_and_non_mfr_args() {
        let paths = extract_cli_mfr_paths([
            "mfr-app",
            "--verbose",
            "/tmp/alpha.mfr",
            "/tmp/readme.txt",
            "file:///tmp/beta%20doc.mfr.json",
        ]);
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/tmp/alpha.mfr"),
                PathBuf::from("/tmp/beta doc.mfr.json"),
            ]
        );
    }
}
