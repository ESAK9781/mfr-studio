//! Smart card / CAC / PIV certificate discovery and PDF CMS/PKCS#7 digital signing.
//!
//! Designed for DoD Common Access Cards (CAC) via:
//! - macOS native CryptoTokenKit / Security.framework ([`macos::MacOsProvider`])
//! - Windows native CryptoAPI / CNG ([`windows::WindowsProvider`])
//! - Cross-platform PKCS#11 (`opensc-pkcs11`, ActivClient, etc.) behind the `pkcs11` feature
//!   ([`pkcs11::Pkcs11Provider`])
//! - A deterministic in-memory token for tests behind the `mock` feature
//!   ([`mock::MockSmartCardProvider`])
//!
//! # PIN handling
//!
//! PINs cross the API only as [`Pin`] (`zeroize::Zeroizing<String>`), passed **by value** to
//! [`SmartCardProvider::sign_sha256_digest`] so the backing memory is wiped as soon as the
//! signing call returns. Backends never log, format, cache, or persist a PIN.

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use zeroize::Zeroizing;

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(any(test, feature = "mock"))]
pub mod mock;
pub mod pdf_sign;
#[cfg(feature = "pkcs11")]
pub mod pkcs11;
#[cfg(target_os = "windows")]
pub mod windows;

/// A smart card PIN. Wiped from memory when dropped.
pub type Pin = Zeroizing<String>;

#[derive(Debug, Error)]
pub enum SignError {
    #[error("no smart card reader or token detected")]
    NoTokenDetected,
    #[error("no valid digital signature certificate found on token")]
    NoSigningCertificate,
    #[error("smart card PIN required or incorrect")]
    InvalidPin,
    #[error("smart card PIN is locked; contact your Trusted Agent / RAPIDS site")]
    PinLocked,
    #[error("signing was cancelled by the user")]
    Cancelled,
    #[error("malformed X.509 certificate: {0}")]
    Certificate(String),
    #[error("signing backend error: {0}")]
    Backend(String),
    #[error("pdf signing error: {0}")]
    Pdf(String),
}

pub type Result<T> = std::result::Result<T, SignError>;

/// Public key algorithm of a signing certificate (determines the CMS signature algorithm).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyAlgorithm {
    /// `rsaEncryption`; signatures are PKCS#1 v1.5 over a SHA-256 `DigestInfo`.
    Rsa,
    /// `id-ecPublicKey`; signatures are DER-encoded ECDSA `Ecdsa-Sig-Value { r, s }`.
    Ec,
    Other,
}

/// Coarse purpose of a token certificate, used to pick the CAC *signature* certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CertificatePurpose {
    /// Digital signature / non-repudiation certificate (the one used to sign MFRs).
    Signing,
    /// PIV Authentication / smart card logon certificate.
    PivAuthentication,
    /// Email encryption / key management certificate.
    Encryption,
    /// CA certificate, missing Key Usage, or anything else.
    Other,
}

/// Metadata for a discovered X.509 signing certificate on a smart card or OS keystore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SigningCertificate {
    /// Backend-agnostic stable identifier (see [`certificate_id`]).
    pub id: String,
    /// Subject Common Name, e.g. `BLUE.BESTIN.D.1234567890`.
    pub subject_cn: String,
    /// Issuer Common Name, e.g. `DOD ID CA-65`.
    pub issuer_cn: String,
    /// Optional email from Subject Alternative Name (SAN).
    pub email: Option<String>,
    pub not_before: DateTime<Utc>,
    pub not_after: DateTime<Utc>,
    /// True if certificate Key Usage includes `digitalSignature` or `nonRepudiation`
    /// and it is not a PIV Authentication or encryption certificate.
    pub is_signing_cert: bool,
    /// DER-encoded leaf X.509 certificate.
    pub der_cert: Vec<u8>,
}

impl SigningCertificate {
    /// Builds certificate metadata by parsing a DER-encoded X.509 certificate.
    pub fn from_der(der_cert: Vec<u8>) -> Result<Self> {
        let parsed = x509::parse_certificate(&der_cert)?;
        Ok(Self {
            id: certificate_id(&der_cert),
            subject_cn: parsed.subject_cn.clone().unwrap_or_default(),
            issuer_cn: parsed.issuer_cn.clone().unwrap_or_default(),
            email: parsed.email().map(str::to_string),
            not_before: parsed.not_before,
            not_after: parsed.not_after,
            is_signing_cert: parsed.purpose() == CertificatePurpose::Signing,
            der_cert,
        })
    }

    /// True if `now` falls within the certificate's validity window.
    pub fn is_valid_at(&self, now: DateTime<Utc>) -> bool {
        self.not_before <= now && now <= self.not_after
    }

    /// Public key algorithm of the certificate.
    pub fn key_algorithm(&self) -> KeyAlgorithm {
        x509::parse_certificate(&self.der_cert)
            .map(|c| c.key_algorithm)
            .unwrap_or(KeyAlgorithm::Other)
    }

    /// Parsed DoD identity from the Subject CN, if it follows `LAST.FIRST.MIDDLE.EDIPI`.
    pub fn cac_identity(&self) -> Option<CacIdentity> {
        parse_dod_cn(&self.subject_cn)
    }
}

/// Stable, backend-agnostic certificate identifier: FNV-1a 64 of the DER certificate, as
/// 16 uppercase hex digits. Not a security boundary; used only to re-locate the certificate
/// on the token at signing time.
pub fn certificate_id(der_cert: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in der_cert {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016X}")
}

/// Keeps only certificates usable for signing an MFR at `now`: Digital Signature /
/// non-repudiation certs (excluding PIV Auth & Email Encryption) that are within their
/// validity period. Duplicates (same id) are removed; result is sorted newest-expiry first.
pub fn filter_signing_certificates(
    certs: impl IntoIterator<Item = SigningCertificate>,
    now: DateTime<Utc>,
) -> Vec<SigningCertificate> {
    let mut out: Vec<SigningCertificate> = Vec::new();
    for cert in certs {
        if cert.is_signing_cert && cert.is_valid_at(now) && !out.iter().any(|c| c.id == cert.id) {
            out.push(cert);
        }
    }
    out.sort_by_key(|c| std::cmp::Reverse(c.not_after));
    out
}

/// Parses each DER certificate (skipping malformed ones) and applies
/// [`filter_signing_certificates`] at the current time.
pub fn signing_certificates_from_der(ders: impl IntoIterator<Item = Vec<u8>>) -> Vec<SigningCertificate> {
    filter_signing_certificates(
        ders.into_iter().filter_map(|d| SigningCertificate::from_der(d).ok()),
        Utc::now(),
    )
}

/// DER prefix of a SHA-256 `DigestInfo` (RFC 8017 §9.2). Prepended to a digest for raw
/// PKCS#1 v1.5 signing mechanisms such as PKCS#11 `CKM_RSA_PKCS`.
pub const SHA256_DIGEST_INFO_PREFIX: [u8; 19] = [
    0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05,
    0x00, 0x04, 0x20,
];

/// Converts a raw fixed-width ECDSA signature (`r || s`, as returned by PKCS#11 and CNG) into
/// a DER `Ecdsa-Sig-Value` as required by CMS.
pub fn ecdsa_raw_to_der(raw: &[u8]) -> Result<Vec<u8>> {
    if raw.is_empty() || !raw.len().is_multiple_of(2) {
        return Err(SignError::Backend("invalid raw ECDSA signature length".into()));
    }
    let (r, s) = raw.split_at(raw.len() / 2);
    let mut body = der_unsigned_integer(r);
    body.extend(der_unsigned_integer(s));
    Ok(der_tlv(0x30, &body))
}

fn der_unsigned_integer(bytes: &[u8]) -> Vec<u8> {
    let first = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    let mut v = bytes[first..].to_vec();
    if v.is_empty() || v[0] & 0x80 != 0 {
        v.insert(0, 0);
    }
    der_tlv(0x02, &v)
}

pub(crate) fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let skip = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len() - 1);
        out.push(0x80 | (bytes.len() - skip) as u8);
        out.extend_from_slice(&bytes[skip..]);
    }
    out.extend_from_slice(content);
    out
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
    /// Short human-readable backend name (e.g. `"macOS CryptoTokenKit"`).
    fn name(&self) -> &'static str;

    /// Lists valid, non-expired Digital Signature certificates on connected smart cards
    /// (see [`filter_signing_certificates`]).
    fn list_signing_certificates(&self) -> Result<Vec<SigningCertificate>>;

    /// Signs a raw SHA-256 digest using the selected smart card certificate.
    ///
    /// The PIN is taken by value and wiped when this call returns. RSA keys produce a
    /// PKCS#1 v1.5 signature; EC keys produce a DER-encoded ECDSA signature.
    fn sign_sha256_digest(&self, cert_id: &str, pin: Pin, digest: &[u8; 32]) -> Result<Vec<u8>>;

    /// True when the OS collects the PIN itself in a trusted system dialog (macOS
    /// CryptoTokenKit), so the app should not show its own PIN modal.
    fn collects_pin_natively(&self) -> bool {
        false
    }
}

/// Returns the best smart card backend for the current platform:
/// macOS → CryptoTokenKit, Windows → CNG, otherwise PKCS#11 (when the `pkcs11` feature is
/// enabled) using the first installed well-known module (OpenSC, ActivClient, …).
pub fn default_provider() -> Box<dyn SmartCardProvider> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::MacOsProvider::new())
    }
    #[cfg(target_os = "windows")]
    {
        Box::new(windows::WindowsProvider::new())
    }
    #[cfg(all(not(any(target_os = "macos", target_os = "windows")), feature = "pkcs11"))]
    {
        Box::new(pkcs11::Pkcs11Provider::with_default_module())
    }
    #[cfg(all(not(any(target_os = "macos", target_os = "windows")), not(feature = "pkcs11")))]
    {
        Box::new(UnavailableProvider)
    }
}

/// Fallback provider for platforms with no native backend compiled in.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnavailableProvider;

impl SmartCardProvider for UnavailableProvider {
    fn name(&self) -> &'static str {
        "unavailable"
    }
    fn list_signing_certificates(&self) -> Result<Vec<SigningCertificate>> {
        Err(SignError::NoTokenDetected)
    }
    fn sign_sha256_digest(&self, _cert_id: &str, _pin: Pin, _digest: &[u8; 32]) -> Result<Vec<u8>> {
        Err(SignError::NoTokenDetected)
    }
}

/// Digitally signs a PDF with a smart card certificate, returning the signed PDF bytes.
///
/// Appends a PDF incremental update (the input bytes are preserved verbatim, so signing an
/// already-signed MFR keeps the first signature valid) containing a `/Type /Sig` dictionary
/// (`/Filter /Adobe.PPKLite`, `/SubFilter /adbe.pkcs7.detached`, `/ByteRange`), a DER CMS
/// `SignedData` with the signer's leaf certificate, and a visible appearance at
/// [`PdfSignRequest::rect`]. See [`pdf_sign`] for details.
///
/// The PIN is consumed and wiped as soon as the provider's signing call returns.
pub fn sign_pdf_bytes(
    pdf_bytes: &[u8],
    provider: &dyn SmartCardProvider,
    request: &PdfSignRequest,
    pin: Pin,
) -> Result<Vec<u8>> {
    pdf_sign::sign_pdf_bytes_at(pdf_bytes, provider, request, pin, Utc::now())
}

/// Minimal hand-written DER / X.509 reader — only what certificate filtering needs.
pub mod x509 {
    use super::{CertificatePurpose, KeyAlgorithm, NaiveDate, Result, SignError, Utc};
    use chrono::DateTime;

    pub mod oid {
        //! DER-encoded OID contents (without tag/length).
        pub const COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
        pub const EMAIL_ADDRESS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x01];
        pub const KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x0f];
        pub const SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11];
        pub const EXT_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x25];
        pub const RSA_ENCRYPTION: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
        pub const EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
        pub const PRIME256V1: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
        pub const ECDSA_WITH_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
        pub const SHA256_WITH_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
        // Extended Key Usages.
        pub const KP_CLIENT_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x02];
        pub const KP_EMAIL_PROTECTION: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x04];
        pub const KP_DOCUMENT_SIGNING: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x24];
        pub const MS_SMARTCARD_LOGON: &[u8] =
            &[0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x14, 0x02, 0x02];
        pub const MS_DOCUMENT_SIGNING: &[u8] =
            &[0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x0a, 0x03, 0x0c];
        pub const PKINIT_KP_CLIENT_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x02, 0x03, 0x04];
        pub const ADOBE_AUTHENTIC_DOCUMENTS: &[u8] =
            &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x2f, 0x01, 0x01, 0x05];
    }

    /// X.509 Key Usage bits (RFC 5280 §4.2.1.3).
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct KeyUsage(pub u16);

    impl KeyUsage {
        pub const DIGITAL_SIGNATURE: u16 = 1 << 0;
        pub const NON_REPUDIATION: u16 = 1 << 1;
        pub const KEY_ENCIPHERMENT: u16 = 1 << 2;
        pub const DATA_ENCIPHERMENT: u16 = 1 << 3;
        pub const KEY_AGREEMENT: u16 = 1 << 4;
        pub const KEY_CERT_SIGN: u16 = 1 << 5;
        pub const CRL_SIGN: u16 = 1 << 6;

        pub fn has(self, bit: u16) -> bool {
            self.0 & bit != 0
        }

        /// Decodes the contents of a DER BIT STRING.
        fn from_bit_string(content: &[u8]) -> Self {
            let mut bits = 0u16;
            for (i, byte) in content.iter().skip(1).take(2).enumerate() {
                for j in 0..8 {
                    if byte & (0x80 >> j) != 0 {
                        bits |= 1 << (i * 8 + j);
                    }
                }
            }
            KeyUsage(bits)
        }
    }

    /// Fields of an X.509 certificate relevant to CAC signing.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ParsedCertificate {
        pub serial: Vec<u8>,
        pub subject_cn: Option<String>,
        pub issuer_cn: Option<String>,
        pub subject_email: Option<String>,
        pub san_emails: Vec<String>,
        pub not_before: DateTime<Utc>,
        pub not_after: DateTime<Utc>,
        pub key_usage: Option<KeyUsage>,
        /// DER OID contents of each Extended Key Usage.
        pub ext_key_usages: Vec<Vec<u8>>,
        pub key_algorithm: KeyAlgorithm,
        /// SubjectPublicKeyInfo BIT STRING payload (RSA `RSAPublicKey` DER or EC point).
        pub public_key: Vec<u8>,
        /// Raw DER of the TBSCertificate (what the issuer signed).
        pub tbs_der: Vec<u8>,
    }

    impl ParsedCertificate {
        /// Preferred email: first SAN rfc822Name, else the Subject `emailAddress`.
        pub fn email(&self) -> Option<&str> {
            self.san_emails.first().or(self.subject_email.as_ref()).map(String::as_str)
        }

        fn has_eku(&self, oid: &[u8]) -> bool {
            self.ext_key_usages.iter().any(|e| e == oid)
        }

        /// Classifies the certificate per DoD CAC conventions.
        ///
        /// - Signature certs assert `nonRepudiation` (or `digitalSignature` with a
        ///   document/email-signing EKU).
        /// - PIV Authentication certs assert only `digitalSignature` with client-auth /
        ///   smart card logon EKUs.
        /// - Encryption certs assert `keyEncipherment` / `keyAgreement` without `nonRepudiation`.
        pub fn purpose(&self) -> CertificatePurpose {
            let Some(ku) = self.key_usage else {
                return CertificatePurpose::Other;
            };
            if ku.has(KeyUsage::KEY_CERT_SIGN) || ku.has(KeyUsage::CRL_SIGN) {
                return CertificatePurpose::Other;
            }
            let ds = ku.has(KeyUsage::DIGITAL_SIGNATURE);
            let nr = ku.has(KeyUsage::NON_REPUDIATION);
            let enc = ku.has(KeyUsage::KEY_ENCIPHERMENT)
                || ku.has(KeyUsage::KEY_AGREEMENT)
                || ku.has(KeyUsage::DATA_ENCIPHERMENT);
            if nr {
                return CertificatePurpose::Signing;
            }
            if enc {
                return CertificatePurpose::Encryption;
            }
            if !ds {
                return CertificatePurpose::Other;
            }
            let signing_eku = [
                oid::KP_EMAIL_PROTECTION,
                oid::KP_DOCUMENT_SIGNING,
                oid::MS_DOCUMENT_SIGNING,
                oid::ADOBE_AUTHENTIC_DOCUMENTS,
            ]
            .iter()
            .any(|o| self.has_eku(o));
            let auth_eku = [oid::KP_CLIENT_AUTH, oid::MS_SMARTCARD_LOGON, oid::PKINIT_KP_CLIENT_AUTH]
                .iter()
                .any(|o| self.has_eku(o));
            if auth_eku && !signing_eku {
                CertificatePurpose::PivAuthentication
            } else {
                CertificatePurpose::Signing
            }
        }
    }

    fn err(msg: &str) -> SignError {
        SignError::Certificate(msg.to_string())
    }

    /// Sequential DER TLV reader.
    #[derive(Clone, Copy)]
    pub struct Der<'a> {
        data: &'a [u8],
    }

    impl<'a> Der<'a> {
        pub fn new(data: &'a [u8]) -> Self {
            Self { data }
        }

        pub fn is_empty(&self) -> bool {
            self.data.is_empty()
        }

        pub fn peek_tag(&self) -> Option<u8> {
            self.data.first().copied()
        }

        /// Reads one TLV, returning `(tag, contents, full_encoding)`.
        pub fn read_any(&mut self) -> Result<(u8, &'a [u8], &'a [u8])> {
            let d = self.data;
            if d.len() < 2 {
                return Err(err("truncated DER"));
            }
            let tag = d[0];
            if tag & 0x1f == 0x1f {
                return Err(err("high-tag-number form unsupported"));
            }
            let (len, hdr) = if d[1] & 0x80 == 0 {
                (d[1] as usize, 2)
            } else {
                let n = (d[1] & 0x7f) as usize;
                if n == 0 || n > 4 || d.len() < 2 + n {
                    return Err(err("bad DER length"));
                }
                let len = d[2..2 + n].iter().fold(0usize, |acc, &b| (acc << 8) | b as usize);
                (len, 2 + n)
            };
            let end = hdr.checked_add(len).filter(|&e| e <= d.len()).ok_or_else(|| err("DER overrun"))?;
            self.data = &d[end..];
            Ok((tag, &d[hdr..end], &d[..end]))
        }

        /// Reads a TLV that must carry `tag`, returning its contents.
        pub fn read(&mut self, tag: u8) -> Result<&'a [u8]> {
            let (t, content, _) = self.read_any()?;
            if t != tag {
                return Err(err(&format!("expected DER tag {tag:#04x}, found {t:#04x}")));
            }
            Ok(content)
        }

        /// Reads a TLV with `tag` only if it is next.
        pub fn read_optional(&mut self, tag: u8) -> Result<Option<&'a [u8]>> {
            if self.peek_tag() == Some(tag) { self.read(tag).map(Some) } else { Ok(None) }
        }
    }

    /// Parses a DER-encoded X.509 v1/v3 certificate.
    pub fn parse_certificate(der: &[u8]) -> Result<ParsedCertificate> {
        let mut outer = Der::new(der);
        let cert = outer.read(0x30)?;
        let mut cert = Der::new(cert);
        let (tag, tbs, tbs_der) = cert.read_any()?;
        if tag != 0x30 {
            return Err(err("missing TBSCertificate"));
        }
        let mut tbs = Der::new(tbs);
        tbs.read_optional(0xa0)?; // version
        let serial = tbs.read(0x02)?.to_vec();
        tbs.read(0x30)?; // signature algorithm
        let issuer = tbs.read(0x30)?;
        let mut validity = Der::new(tbs.read(0x30)?);
        let not_before = read_time(&mut validity)?;
        let not_after = read_time(&mut validity)?;
        let subject = tbs.read(0x30)?;
        let mut spki = Der::new(tbs.read(0x30)?);
        let mut alg = Der::new(spki.read(0x30)?);
        let alg_oid = alg.read(0x06)?;
        let key_algorithm = match alg_oid {
            o if o == oid::RSA_ENCRYPTION => KeyAlgorithm::Rsa,
            o if o == oid::EC_PUBLIC_KEY => KeyAlgorithm::Ec,
            _ => KeyAlgorithm::Other,
        };
        let public_key = spki.read(0x03)?.get(1..).unwrap_or_default().to_vec();
        tbs.read_optional(0x81)?; // issuerUniqueID
        tbs.read_optional(0x82)?; // subjectUniqueID

        let (subject_cn, subject_email) = read_name(subject)?;
        let (issuer_cn, _) = read_name(issuer)?;
        let mut parsed = ParsedCertificate {
            serial,
            subject_cn,
            issuer_cn,
            subject_email,
            san_emails: Vec::new(),
            not_before,
            not_after,
            key_usage: None,
            ext_key_usages: Vec::new(),
            key_algorithm,
            public_key,
            tbs_der: tbs_der.to_vec(),
        };

        if let Some(exts) = tbs.read_optional(0xa3)? {
            let mut list = Der::new(Der::new(exts).read(0x30)?);
            while !list.is_empty() {
                let mut ext = Der::new(list.read(0x30)?);
                let ext_oid = ext.read(0x06)?;
                ext.read_optional(0x01)?; // critical
                let value = ext.read(0x04)?;
                match ext_oid {
                    o if o == oid::KEY_USAGE => {
                        parsed.key_usage = Some(KeyUsage::from_bit_string(Der::new(value).read(0x03)?));
                    }
                    o if o == oid::EXT_KEY_USAGE => {
                        let mut ekus = Der::new(Der::new(value).read(0x30)?);
                        while !ekus.is_empty() {
                            parsed.ext_key_usages.push(ekus.read(0x06)?.to_vec());
                        }
                    }
                    o if o == oid::SUBJECT_ALT_NAME => {
                        let mut names = Der::new(Der::new(value).read(0x30)?);
                        while !names.is_empty() {
                            let (t, content, _) = names.read_any()?;
                            if t == 0x81 {
                                parsed.san_emails.push(String::from_utf8_lossy(content).into_owned());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(parsed)
    }

    /// Returns `(last CN, emailAddress)` from an X.501 Name's contents.
    fn read_name(name: &[u8]) -> Result<(Option<String>, Option<String>)> {
        let mut cn = None;
        let mut email = None;
        let mut rdns = Der::new(name);
        while !rdns.is_empty() {
            let mut set = Der::new(rdns.read(0x31)?);
            while !set.is_empty() {
                let mut atv = Der::new(set.read(0x30)?);
                let attr = atv.read(0x06)?;
                let (tag, value, _) = atv.read_any()?;
                if attr == oid::COMMON_NAME {
                    cn = Some(decode_string(tag, value));
                } else if attr == oid::EMAIL_ADDRESS {
                    email = Some(decode_string(tag, value));
                }
            }
        }
        Ok((cn, email))
    }

    fn decode_string(tag: u8, value: &[u8]) -> String {
        match tag {
            // BMPString (UTF-16BE)
            0x1e => {
                let units: Vec<u16> =
                    value.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
                String::from_utf16_lossy(&units)
            }
            // TeletexString: treat as Latin-1
            0x14 => value.iter().map(|&b| b as char).collect(),
            _ => String::from_utf8_lossy(value).into_owned(),
        }
    }

    fn read_time(der: &mut Der<'_>) -> Result<DateTime<Utc>> {
        let (tag, content, _) = der.read_any()?;
        let s = std::str::from_utf8(content).map_err(|_| err("non-ASCII time"))?;
        let s = s.strip_suffix('Z').ok_or_else(|| err("time must be UTC (Z)"))?;
        let (year, rest) = match tag {
            0x17 if s.len() >= 10 => {
                let yy: i32 = s[..2].parse().map_err(|_| err("bad UTCTime"))?;
                (if yy >= 50 { 1900 + yy } else { 2000 + yy }, &s[2..])
            }
            0x18 if s.len() >= 12 => (s[..4].parse().map_err(|_| err("bad GeneralizedTime"))?, &s[4..]),
            _ => return Err(err("unsupported time encoding")),
        };
        let field = |i: usize| -> Result<u32> {
            rest.get(i..i + 2)
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| err("bad time field"))
        };
        let secs = if rest.len() >= 10 { field(8)? } else { 0 };
        NaiveDate::from_ymd_opt(year, field(0)?, field(2)?)
            .and_then(|d| d.and_hms_opt(field(4).ok()?, field(6).ok()?, secs))
            .map(|dt| dt.and_utc())
            .ok_or_else(|| err("invalid date"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn parses_dod_cac_common_name() {
        let id = parse_dod_cn("BLUE.BESTIN.DAVID.1234567890").unwrap();
        assert_eq!(id.last_name, "Blue");
        assert_eq!(id.first_name, "Bestin");
        assert_eq!(id.middle_initial.as_deref(), Some("D"));
        assert_eq!(id.edipi.as_deref(), Some("1234567890"));
    }

    #[test]
    fn parses_dod_cn_variants() {
        let no_middle = parse_dod_cn("DOE.JANE.1234567890").unwrap();
        assert_eq!(no_middle.middle_initial, None);
        assert_eq!(no_middle.edipi.as_deref(), Some("1234567890"));

        let no_edipi = parse_dod_cn("DOE.JANE.Q").unwrap();
        assert_eq!(no_edipi.middle_initial.as_deref(), Some("Q"));
        assert_eq!(no_edipi.edipi, None);

        let two = parse_dod_cn("MCDONALD.RONALD").unwrap();
        assert_eq!((two.last_name.as_str(), two.first_name.as_str()), ("Mcdonald", "Ronald"));

        assert!(parse_dod_cn("SINGLE").is_none());
        assert!(parse_dod_cn("").is_none());
    }

    #[test]
    fn ecdsa_raw_signature_converts_to_der() {
        let mut raw = vec![0u8; 64];
        raw[0] = 0x80; // r has high bit set -> needs leading zero
        raw[63] = 0x01; // s is tiny -> leading zeros stripped
        let der = ecdsa_raw_to_der(&raw).unwrap();
        assert_eq!(der[0], 0x30);
        assert_eq!(&der[2..5], &[0x02, 33, 0x00]);
        assert_eq!(&der[der.len() - 3..], &[0x02, 0x01, 0x01]);
        assert!(ecdsa_raw_to_der(&[1, 2, 3]).is_err());
    }

    #[test]
    fn der_tlv_long_lengths() {
        let content = vec![0u8; 300];
        let enc = der_tlv(0x04, &content);
        assert_eq!(&enc[..4], &[0x04, 0x82, 0x01, 0x2c]);
        let mut r = x509::Der::new(&enc);
        assert_eq!(r.read(0x04).unwrap().len(), 300);
    }

    #[test]
    fn rejects_malformed_certificates() {
        assert!(SigningCertificate::from_der(vec![]).is_err());
        assert!(SigningCertificate::from_der(vec![0x30, 0x05, 0x01]).is_err());
        assert!(SigningCertificate::from_der(vec![0x30, 0x00]).is_err());
    }

    #[test]
    fn certificate_id_is_stable_and_distinct() {
        assert_eq!(certificate_id(b"abc"), certificate_id(b"abc"));
        assert_ne!(certificate_id(b"abc"), certificate_id(b"abd"));
        assert_eq!(certificate_id(b"").len(), 16);
    }

    fn cert(id: &str, signing: bool, nb: i32, na: i32) -> SigningCertificate {
        SigningCertificate {
            id: id.into(),
            subject_cn: "BLUE.BESTIN.D.1234567890".into(),
            issuer_cn: "DOD ID CA-70".into(),
            email: None,
            not_before: Utc.with_ymd_and_hms(nb, 1, 1, 0, 0, 0).unwrap(),
            not_after: Utc.with_ymd_and_hms(na, 1, 1, 0, 0, 0).unwrap(),
            is_signing_cert: signing,
            der_cert: vec![],
        }
    }

    #[test]
    fn filter_drops_expired_not_yet_valid_non_signing_and_duplicates() {
        let now = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();
        let out = filter_signing_certificates(
            vec![
                cert("a", true, 2025, 2028),
                cert("auth", false, 2025, 2028),
                cert("expired", true, 2020, 2023),
                cert("future", true, 2027, 2030),
                cert("b", true, 2026, 2029),
                cert("a", true, 2025, 2028),
            ],
            now,
        );
        let ids: Vec<&str> = out.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["b", "a"]);
    }

    #[test]
    fn unavailable_provider_reports_no_token() {
        let p = UnavailableProvider;
        assert!(matches!(p.list_signing_certificates(), Err(SignError::NoTokenDetected)));
        assert!(matches!(
            p.sign_sha256_digest("x", Zeroizing::new("1234".into()), &[0; 32]),
            Err(SignError::NoTokenDetected)
        ));
    }

    #[test]
    fn default_provider_is_constructible() {
        assert!(!default_provider().name().is_empty());
    }
}
