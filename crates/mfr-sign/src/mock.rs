//! Deterministic in-memory smart card for tests and UI development without a CAC reader.
//!
//! The mock token mirrors a real DoD CAC: it holds a Digital Signature certificate, a PIV
//! Authentication certificate, an Email Encryption certificate, and an expired signature
//! certificate. Every certificate is a genuine self-signed X.509 v3 certificate over a fixed
//! (deterministic) P-256 key, and signatures are real ECDSA-SHA256 so PDF-signing tests can
//! verify the CMS output.

use std::sync::Mutex;

use chrono::{DateTime, Datelike, TimeZone, Timelike, Utc};
use p256::ecdsa::signature::hazmat::{PrehashSigner, PrehashVerifier};
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey, VerifyingKey};

use crate::x509::oid;
use crate::{
    der_tlv, filter_signing_certificates, Pin, Result, SignError, SigningCertificate,
    SmartCardProvider,
};

/// PIN accepted by [`MockSmartCardProvider::new`].
pub const MOCK_PIN: &str = "77777777";
/// Subject CN used for every certificate on the mock card.
pub const MOCK_SUBJECT_CN: &str = "BLUE.BESTIN.D.1234567890";
/// SAN email on the mock signature certificate.
pub const MOCK_EMAIL: &str = "bestin.d.blue.mil@us.af.mil";
/// Wrong PIN attempts before the mock card locks (DoD CACs lock after 3).
pub const MOCK_MAX_PIN_ATTEMPTS: u8 = 3;

/// Which certificate slot of the mock CAC a key belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MockCertKind {
    Signature,
    PivAuthentication,
    EmailEncryption,
    ExpiredSignature,
}

struct MockEntry {
    kind: MockCertKind,
    cert: SigningCertificate,
    key: SigningKey,
}

/// In-memory [`SmartCardProvider`] with deterministic keys and PIN-retry tracking.
pub struct MockSmartCardProvider {
    entries: Vec<MockEntry>,
    pin: Pin,
    remaining_attempts: Mutex<u8>,
    inserted: bool,
}

impl Default for MockSmartCardProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl MockSmartCardProvider {
    /// A mock CAC with the PIN [`MOCK_PIN`].
    pub fn new() -> Self {
        Self::with_pin(MOCK_PIN)
    }

    /// A mock CAC with a custom PIN.
    pub fn with_pin(pin: &str) -> Self {
        let specs = [
            (MockCertKind::Signature, 1u8),
            (MockCertKind::PivAuthentication, 2),
            (MockCertKind::EmailEncryption, 3),
            (MockCertKind::ExpiredSignature, 4),
        ];
        let entries = specs
            .into_iter()
            .map(|(kind, seed)| {
                // Fixed, valid P-256 scalar (well below the group order).
                let key = SigningKey::from_bytes(&[seed; 32].into()).expect("valid mock scalar");
                let der = build_certificate(kind, &key);
                let cert = SigningCertificate::from_der(der).expect("mock certificate parses");
                MockEntry { kind, cert, key }
            })
            .collect();
        Self {
            entries,
            pin: Pin::new(pin.to_string()),
            remaining_attempts: Mutex::new(MOCK_MAX_PIN_ATTEMPTS),
            inserted: true,
        }
    }

    /// A reader with no card inserted.
    pub fn without_card() -> Self {
        Self {
            inserted: false,
            ..Self::new()
        }
    }

    /// Every certificate on the card, including non-signing and expired ones.
    pub fn all_certificates(&self) -> Vec<SigningCertificate> {
        self.entries.iter().map(|e| e.cert.clone()).collect()
    }

    /// The certificate for a given mock slot.
    pub fn certificate(&self, kind: MockCertKind) -> SigningCertificate {
        self.entries
            .iter()
            .find(|e| e.kind == kind)
            .map(|e| e.cert.clone())
            .expect("every mock slot is populated")
    }

    /// Remaining PIN attempts before lockout.
    pub fn remaining_pin_attempts(&self) -> u8 {
        *self.remaining_attempts.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn check_pin(&self, pin: &str) -> Result<()> {
        let mut remaining = self.remaining_attempts.lock().unwrap_or_else(|e| e.into_inner());
        if *remaining == 0 {
            return Err(SignError::PinLocked);
        }
        if constant_time_eq(pin.as_bytes(), self.pin.as_bytes()) {
            *remaining = MOCK_MAX_PIN_ATTEMPTS;
            Ok(())
        } else {
            *remaining -= 1;
            Err(if *remaining == 0 {
                SignError::PinLocked
            } else {
                SignError::InvalidPin
            })
        }
    }
}

impl SmartCardProvider for MockSmartCardProvider {
    fn name(&self) -> &'static str {
        "Mock CAC"
    }

    fn list_signing_certificates(&self) -> Result<Vec<SigningCertificate>> {
        if !self.inserted {
            return Err(SignError::NoTokenDetected);
        }
        Ok(filter_signing_certificates(self.all_certificates(), Utc::now()))
    }

    fn sign_sha256_digest(&self, cert_id: &str, pin: Pin, digest: &[u8; 32]) -> Result<Vec<u8>> {
        if !self.inserted {
            return Err(SignError::NoTokenDetected);
        }
        self.check_pin(&pin)?;
        drop(pin);
        let entry = self
            .entries
            .iter()
            .find(|e| e.cert.id == cert_id && e.cert.is_signing_cert)
            .ok_or(SignError::NoSigningCertificate)?;
        let sig: Signature = entry
            .key
            .sign_prehash(digest)
            .map_err(|e| SignError::Backend(e.to_string()))?;
        Ok(sig.to_der().as_bytes().to_vec())
    }
}

/// Verifies a DER ECDSA-SHA256 signature over `digest` against a P-256 certificate.
pub fn verify_p256_digest_signature(cert_der: &[u8], digest: &[u8; 32], signature_der: &[u8]) -> bool {
    let Ok(parsed) = crate::x509::parse_certificate(cert_der) else {
        return false;
    };
    let (Ok(key), Ok(sig)) = (
        VerifyingKey::from_sec1_bytes(&parsed.public_key),
        Signature::from_der(signature_der),
    ) else {
        return false;
    };
    key.verify_prehash(digest, &sig).is_ok()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ---------------------------------------------------------------------------------------------
// Minimal DER certificate builder
// ---------------------------------------------------------------------------------------------

fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
    der_tlv(0x30, &parts.concat())
}

fn oid_tlv(oid: &[u8]) -> Vec<u8> {
    der_tlv(0x06, oid)
}

fn name(cn: &str) -> Vec<u8> {
    let attr = |o: &[u8], v: &str| der_tlv(0x31, &seq(&[oid_tlv(o), der_tlv(0x13, v.as_bytes())]));
    seq(&[
        attr(&[0x55, 0x04, 0x06], "US"),
        attr(&[0x55, 0x04, 0x0a], "U.S. Government"),
        attr(&[0x55, 0x04, 0x0b], "DoD"),
        attr(&[0x55, 0x04, 0x0b], "PKI"),
        attr(&[0x55, 0x04, 0x0b], "USAF"),
        attr(oid::COMMON_NAME, cn),
    ])
}

fn time(t: DateTime<Utc>) -> Vec<u8> {
    let (tag, year) = if t.year() < 2050 {
        (0x17, format!("{:02}", t.year() % 100))
    } else {
        (0x18, format!("{:04}", t.year()))
    };
    let s = format!(
        "{year}{:02}{:02}{:02}{:02}{:02}Z",
        t.month(),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    );
    der_tlv(tag, s.as_bytes())
}

fn extension(ext_oid: &[u8], critical: bool, value: Vec<u8>) -> Vec<u8> {
    let mut parts = vec![oid_tlv(ext_oid)];
    if critical {
        parts.push(der_tlv(0x01, &[0xff]));
    }
    parts.push(der_tlv(0x04, &value));
    seq(&parts)
}

fn key_usage(bits: u16) -> Vec<u8> {
    let mut first = 0u8;
    for i in 0..8 {
        if bits & (1 << i) != 0 {
            first |= 0x80 >> i;
        }
    }
    let unused = if first == 0 { 0 } else { first.trailing_zeros() as u8 };
    der_tlv(0x03, &[unused, first])
}

fn build_certificate(kind: MockCertKind, key: &SigningKey) -> Vec<u8> {
    use crate::x509::KeyUsage as Ku;
    let utc = |y, m, d| Utc.with_ymd_and_hms(y, m, d, 0, 0, 0).unwrap();
    let (serial, issuer, nb, na, ku, ekus, email): (u8, &str, _, _, u16, &[&[u8]], bool) = match kind {
        MockCertKind::Signature => (
            0x11,
            "DOD ID CA-70",
            utc(2024, 1, 1),
            utc(2049, 12, 31),
            Ku::DIGITAL_SIGNATURE | Ku::NON_REPUDIATION,
            &[oid::KP_EMAIL_PROTECTION, oid::KP_CLIENT_AUTH, oid::MS_DOCUMENT_SIGNING],
            true,
        ),
        MockCertKind::PivAuthentication => (
            0x22,
            "DOD ID CA-70",
            utc(2024, 1, 1),
            utc(2049, 12, 31),
            Ku::DIGITAL_SIGNATURE,
            &[oid::KP_CLIENT_AUTH, oid::MS_SMARTCARD_LOGON, oid::PKINIT_KP_CLIENT_AUTH],
            false,
        ),
        MockCertKind::EmailEncryption => (
            0x33,
            "DOD EMAIL CA-70",
            utc(2024, 1, 1),
            utc(2049, 12, 31),
            Ku::KEY_ENCIPHERMENT,
            &[oid::KP_EMAIL_PROTECTION],
            true,
        ),
        MockCertKind::ExpiredSignature => (
            0x44,
            "DOD ID CA-59",
            utc(2018, 1, 1),
            utc(2021, 1, 1),
            Ku::DIGITAL_SIGNATURE | Ku::NON_REPUDIATION,
            &[oid::KP_EMAIL_PROTECTION],
            true,
        ),
    };

    let point = VerifyingKey::from(key).to_encoded_point(false);
    let mut bit_string = vec![0u8];
    bit_string.extend_from_slice(point.as_bytes());
    let spki = seq(&[
        seq(&[oid_tlv(oid::EC_PUBLIC_KEY), oid_tlv(oid::PRIME256V1)]),
        der_tlv(0x03, &bit_string),
    ]);

    let mut exts = vec![
        extension(oid::KEY_USAGE, true, key_usage(ku)),
        extension(
            oid::EXT_KEY_USAGE,
            false,
            seq(&ekus.iter().map(|o| oid_tlv(o)).collect::<Vec<_>>()),
        ),
    ];
    if email {
        exts.push(extension(
            oid::SUBJECT_ALT_NAME,
            false,
            seq(&[der_tlv(0x81, MOCK_EMAIL.as_bytes())]),
        ));
    }

    let sig_alg = seq(&[oid_tlv(oid::ECDSA_WITH_SHA256)]);
    let tbs = seq(&[
        der_tlv(0xa0, &der_tlv(0x02, &[2])),
        der_tlv(0x02, &[serial]),
        sig_alg.clone(),
        name(issuer),
        seq(&[time(nb), time(na)]),
        name(MOCK_SUBJECT_CN),
        spki,
        der_tlv(0xa3, &seq(&exts)),
    ]);
    let sig: Signature = key.sign(&tbs);
    let mut sig_bits = vec![0u8];
    sig_bits.extend_from_slice(sig.to_der().as_bytes());
    seq(&[tbs, sig_alg, der_tlv(0x03, &sig_bits)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{x509, CertificatePurpose, KeyAlgorithm};

    fn pin(s: &str) -> Pin {
        Pin::new(s.to_string())
    }

    const DIGEST: [u8; 32] = [0xab; 32];

    #[test]
    fn mock_certificates_parse_with_expected_purposes() {
        let card = MockSmartCardProvider::new();
        let purpose = |k| x509::parse_certificate(&card.certificate(k).der_cert).unwrap().purpose();
        assert_eq!(purpose(MockCertKind::Signature), CertificatePurpose::Signing);
        assert_eq!(purpose(MockCertKind::PivAuthentication), CertificatePurpose::PivAuthentication);
        assert_eq!(purpose(MockCertKind::EmailEncryption), CertificatePurpose::Encryption);
        assert_eq!(purpose(MockCertKind::ExpiredSignature), CertificatePurpose::Signing);

        let sig = card.certificate(MockCertKind::Signature);
        assert_eq!(sig.subject_cn, MOCK_SUBJECT_CN);
        assert_eq!(sig.issuer_cn, "DOD ID CA-70");
        assert_eq!(sig.email.as_deref(), Some(MOCK_EMAIL));
        assert_eq!(sig.key_algorithm(), KeyAlgorithm::Ec);
        assert_eq!(sig.not_before, Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap());
        assert_eq!(sig.not_after, Utc.with_ymd_and_hms(2049, 12, 31, 0, 0, 0).unwrap());
        let id = sig.cac_identity().unwrap();
        assert_eq!((id.last_name.as_str(), id.edipi.as_deref()), ("Blue", Some("1234567890")));
    }

    #[test]
    fn mock_certificates_are_deterministic() {
        let a = MockSmartCardProvider::new().all_certificates();
        let b = MockSmartCardProvider::new().all_certificates();
        assert_eq!(a, b);
    }

    #[test]
    fn mock_cert_self_signature_verifies() {
        let card = MockSmartCardProvider::new();
        let der = card.certificate(MockCertKind::Signature).der_cert;
        let parsed = x509::parse_certificate(&der).unwrap();
        let key = VerifyingKey::from_sec1_bytes(&parsed.public_key).unwrap();
        // Outer signature is the final BIT STRING of the certificate.
        let mut outer = x509::Der::new(&der);
        let mut cert = x509::Der::new(outer.read(0x30).unwrap());
        cert.read(0x30).unwrap();
        cert.read(0x30).unwrap();
        let bits = cert.read(0x03).unwrap();
        let sig = Signature::from_der(&bits[1..]).unwrap();
        use p256::ecdsa::signature::Verifier;
        assert!(key.verify(&parsed.tbs_der, &sig).is_ok());
    }

    #[test]
    fn lists_only_valid_signature_certificate() {
        let card = MockSmartCardProvider::new();
        let certs = card.list_signing_certificates().unwrap();
        assert_eq!(certs.len(), 1);
        assert_eq!(certs[0], card.certificate(MockCertKind::Signature));
        assert_eq!(card.all_certificates().len(), 4);
    }

    #[test]
    fn signs_digest_with_correct_pin_and_verifies() {
        let card = MockSmartCardProvider::new();
        let cert = card.certificate(MockCertKind::Signature);
        let sig = card.sign_sha256_digest(&cert.id, pin(MOCK_PIN), &DIGEST).unwrap();
        assert!(verify_p256_digest_signature(&cert.der_cert, &DIGEST, &sig));
        assert!(!verify_p256_digest_signature(&cert.der_cert, &[0; 32], &sig));
        // RFC 6979 deterministic ECDSA: same digest -> same signature.
        let again = card.sign_sha256_digest(&cert.id, pin(MOCK_PIN), &DIGEST).unwrap();
        assert_eq!(sig, again);
    }

    #[test]
    fn wrong_pin_is_rejected_then_locks() {
        let card = MockSmartCardProvider::new();
        let id = card.certificate(MockCertKind::Signature).id;
        assert!(matches!(card.sign_sha256_digest(&id, pin("000000"), &DIGEST), Err(SignError::InvalidPin)));
        assert_eq!(card.remaining_pin_attempts(), 2);
        // A correct PIN resets the retry counter.
        card.sign_sha256_digest(&id, pin(MOCK_PIN), &DIGEST).unwrap();
        assert_eq!(card.remaining_pin_attempts(), 3);
        assert!(matches!(card.sign_sha256_digest(&id, pin(""), &DIGEST), Err(SignError::InvalidPin)));
        assert!(matches!(card.sign_sha256_digest(&id, pin("1"), &DIGEST), Err(SignError::InvalidPin)));
        assert!(matches!(card.sign_sha256_digest(&id, pin("2"), &DIGEST), Err(SignError::PinLocked)));
        assert!(matches!(card.sign_sha256_digest(&id, pin(MOCK_PIN), &DIGEST), Err(SignError::PinLocked)));
    }

    #[test]
    fn refuses_non_signing_and_unknown_certificates() {
        let card = MockSmartCardProvider::new();
        for kind in [MockCertKind::PivAuthentication, MockCertKind::EmailEncryption] {
            let id = card.certificate(kind).id;
            assert!(matches!(
                card.sign_sha256_digest(&id, pin(MOCK_PIN), &DIGEST),
                Err(SignError::NoSigningCertificate)
            ));
        }
        assert!(matches!(
            card.sign_sha256_digest("DEADBEEF", pin(MOCK_PIN), &DIGEST),
            Err(SignError::NoSigningCertificate)
        ));
    }

    #[test]
    fn no_card_inserted() {
        let card = MockSmartCardProvider::without_card();
        assert!(matches!(card.list_signing_certificates(), Err(SignError::NoTokenDetected)));
        assert!(matches!(
            card.sign_sha256_digest("x", pin(MOCK_PIN), &DIGEST),
            Err(SignError::NoTokenDetected)
        ));
    }

    #[test]
    fn works_as_trait_object() {
        let p: Box<dyn SmartCardProvider> = Box::new(MockSmartCardProvider::with_pin("123456"));
        let id = p.list_signing_certificates().unwrap()[0].id.clone();
        assert!(p.sign_sha256_digest(&id, pin("123456"), &DIGEST).is_ok());
        assert!(!p.collects_pin_natively());
    }
}
