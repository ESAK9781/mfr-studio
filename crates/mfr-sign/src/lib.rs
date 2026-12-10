//! Smart card / CAC / PIV certificate discovery and PDF CMS/PKCS#7 digital signing.
//!
//! Designed for DoD Common Access Cards (CAC) via:
//! - macOS native CryptoTokenKit / Security.framework
//! - Windows native CryptoAPI / CNG
//! - Cross-platform PKCS#11 (`opensc-pkcs11`, ActivClient, etc.)

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SignError {
    #[error("no smart card reader or token detected")]
    NoTokenDetected,
    #[error("no valid digital signature certificate found on token")]
    NoSigningCertificate,
    #[error("smart card PIN required or incorrect")]
    InvalidPin,
    #[error("signing backend error: {0}")]
    Backend(String),
    #[error("pdf signing error: {0}")]
    Pdf(String),
}

pub type Result<T> = std::result::Result<T, SignError>;

/// Metadata for a discovered X.509 signing certificate on a smart card or OS keystore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SigningCertificate {
    /// Backend-specific identifier (PKCS#11 object handle, macOS persistent ref, or thumbprint).
    pub id: String,
    /// Subject Common Name, e.g. `BLUE.BESTIN.D.1234567890`.
    pub subject_cn: String,
    /// Issuer Common Name, e.g. `DOD ID CA-65`.
    pub issuer_cn: String,
    /// Optional email from Subject Alternative Name (SAN).
    pub email: Option<String>,
    pub not_before: DateTime<Utc>,
    pub not_after: DateTime<Utc>,
    /// True if certificate Key Usage includes `digitalSignature` or `nonRepudiation`.
    pub is_signing_cert: bool,
    /// DER-encoded leaf X.509 certificate.
    pub der_cert: Vec<u8>,
}

/// Parsed identity extracted from a DoD CAC Subject CN (`LAST.FIRST.MIDDLE.EDIPI`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacIdentity {
    pub last_name: String,
    pub first_name: String,
    pub middle_initial: Option<String>,
    pub edipi: Option<String>,
}

/// Parses a standard DoD CAC Common Name (e.g., `BLUE.BESTIN.D.1234567890`).
pub fn parse_dod_cn(cn: &str) -> Option<CacIdentity> {
    let parts: Vec<&str> = cn.split('.').filter(|s| !s.is_empty()).collect();
    if parts.len() < 2 {
        return None;
    }
    let last_name = title_word(parts[0]);
    let first_name = title_word(parts[1]);
    let (middle_initial, edipi) = match parts.len() {
        2 => (None, None),
        3 => {
            if parts[2].chars().all(|c| c.is_ascii_digit()) {
                (None, Some(parts[2].to_string()))
            } else {
                (parts[2].chars().next().map(|c| c.to_ascii_uppercase().to_string()), None)
            }
        }
        _ => (
            parts[2].chars().next().map(|c| c.to_ascii_uppercase().to_string()),
            Some(parts[3].to_string()),
        ),
    };
    Some(CacIdentity {
        last_name,
        first_name,
        middle_initial,
        edipi,
    })
}

fn title_word(s: &str) -> String {
    let lower = s.to_lowercase();
    let mut chars = lower.chars();
    match chars.next() {
        None => String::new(),
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

/// Rectangle on a PDF page (in points, origin bottom-left) where the visible signature sits.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SignatureRect {
    /// 0-based page index.
    pub page_index: usize,
    pub x_pt: f32,
    pub y_pt: f32,
    pub width_pt: f32,
    pub height_pt: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PdfSignRequest {
    pub cert_id: String,
    pub rect: SignatureRect,
    pub reason: Option<String>,
    pub location: Option<String>,
    /// Whether to append as an incremental PDF update (required for dual-signature MFRs).
    pub incremental: bool,
}

/// Abstraction over hardware smart card backends (PKCS#11, macOS CryptoTokenKit, Windows CNG).
pub trait SmartCardProvider: Send + Sync {
    /// Lists all available signing certificates on connected smart cards.
    fn list_signing_certificates(&self) -> Result<Vec<SigningCertificate>>;

    /// Signs a raw SHA-256 digest using the selected smart card certificate.
    /// Implementations must zeroize `pin` immediately after use.
    fn sign_sha256_digest(&self, cert_id: &str, pin: &str, digest: &[u8; 32]) -> Result<Vec<u8>>;
}

/// Embeds a CMS/PKCS#7 detached signature into a PDF byte stream using a [`SmartCardProvider`].
///
/// Full implementation is assigned to Task S2 in `TASKS.md`.
pub fn sign_pdf_bytes(
    _pdf_bytes: &[u8],
    _provider: &dyn SmartCardProvider,
    _request: &PdfSignRequest,
    _pin: &str,
) -> Result<Vec<u8>> {
    Err(SignError::Pdf(
        "PDF CMS/PKCS#7 incremental signing is assigned to Task S2".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dod_cac_common_name() {
        let id = parse_dod_cn("BLUE.BESTIN.DAVID.1234567890").unwrap();
        assert_eq!(id.last_name, "Blue");
        assert_eq!(id.first_name, "Bestin");
        assert_eq!(id.middle_initial.as_deref(), Some("D"));
        assert_eq!(id.edipi.as_deref(), Some("1234567890"));
    }
}
