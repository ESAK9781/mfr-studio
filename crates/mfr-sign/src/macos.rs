//! macOS backend: Security.framework / CryptoTokenKit.
//!
//! Hardware-token identities (CAC/PIV via the built-in `com.apple.pivtoken` driver or a
//! third-party CryptoTokenKit extension) are discovered with `SecItemCopyMatching`, restricted
//! to the token access group `com.apple.token`, and signed with `SecKeyCreateSignature` using
//! the *digest* algorithms so the private key never leaves the card.
//!
//! PIN entry is performed by macOS itself in a trusted SecurityAgent dialog when the card
//! requires it; the PIN passed to [`SmartCardProvider::sign_sha256_digest`] is therefore not
//! forwarded and is wiped immediately (see [`SmartCardProvider::collects_pin_natively`]).

use std::ffi::c_void;
use std::ptr;

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, CFTypeRef, OSStatus, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::{CFData, CFDataRef};
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::error::{CFError, CFErrorRef};
use core_foundation::string::{CFString, CFStringRef};

use crate::{
    KeyAlgorithm, Pin, Result, SignError, SigningCertificate, SmartCardProvider, certificate_id,
    signing_certificates_from_der,
};

type SecIdentityRef = *mut c_void;
type SecCertificateRef = *mut c_void;
type SecKeyRef = *mut c_void;

const ERR_SEC_ITEM_NOT_FOUND: OSStatus = -25300;
const ERR_SEC_USER_CANCELED: isize = -128;
const ERR_SEC_AUTH_FAILED: isize = -25293;
const ERR_SEC_INTERACTION_NOT_ALLOWED: isize = -25308;
// CryptoTokenKit `TKErrorCode` values.
const TK_CANCELED_BY_USER: isize = -4;
const TK_AUTHENTICATION_FAILED: isize = -5;
const TK_TOKEN_NOT_FOUND: isize = -7;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecClass: CFStringRef;
    static kSecClassIdentity: CFStringRef;
    static kSecAttrAccessGroup: CFStringRef;
    static kSecAttrAccessGroupToken: CFStringRef;
    static kSecReturnRef: CFStringRef;
    static kSecMatchLimit: CFStringRef;
    static kSecMatchLimitAll: CFStringRef;
    static kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA256: CFStringRef;
    static kSecKeyAlgorithmECDSASignatureDigestX962SHA256: CFStringRef;

    fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecIdentityCopyCertificate(identity: SecIdentityRef, cert: *mut SecCertificateRef) -> OSStatus;
    fn SecIdentityCopyPrivateKey(identity: SecIdentityRef, key: *mut SecKeyRef) -> OSStatus;
    fn SecCertificateCopyData(cert: SecCertificateRef) -> CFDataRef;
    fn SecKeyCreateSignature(
        key: SecKeyRef,
        algorithm: CFStringRef,
        data: CFDataRef,
        error: *mut CFErrorRef,
    ) -> CFDataRef;
}

/// CryptoTokenKit-backed smart card provider.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacOsProvider;

impl MacOsProvider {
    pub fn new() -> Self {
        Self
    }
}

/// Wraps a Security.framework constant without taking ownership.
fn cf_const(s: CFStringRef) -> CFString {
    // SAFETY: Security.framework constants are valid, immortal CFStrings.
    unsafe { CFString::wrap_under_get_rule(s) }
}

/// Returns every identity (certificate + private key) that lives on a hardware token.
fn token_identities() -> Result<Vec<CFType>> {
    // SAFETY: reading immutable extern statics exported by Security.framework.
    let pairs = unsafe {
        [
            (cf_const(kSecClass), cf_const(kSecClassIdentity).as_CFType()),
            (cf_const(kSecAttrAccessGroup), cf_const(kSecAttrAccessGroupToken).as_CFType()),
            (cf_const(kSecReturnRef), CFBoolean::true_value().as_CFType()),
            (cf_const(kSecMatchLimit), cf_const(kSecMatchLimitAll).as_CFType()),
        ]
    };
    let query = CFDictionary::from_CFType_pairs(&pairs);
    let mut result: CFTypeRef = ptr::null();
    // SAFETY: valid query dictionary and out-pointer; result follows the Create rule.
    let status = unsafe { SecItemCopyMatching(query.as_concrete_TypeRef(), &mut result) };
    match status {
        0 if !result.is_null() => {}
        0 | ERR_SEC_ITEM_NOT_FOUND => return Ok(Vec::new()),
        s => return Err(SignError::Backend(format!("SecItemCopyMatching failed (OSStatus {s})"))),
    }
    // SAFETY: non-null owned reference returned by SecItemCopyMatching.
    let result = unsafe { CFType::wrap_under_create_rule(result) };
    if result.type_of() == CFArray::<CFType>::type_id() {
        // SAFETY: type checked above; get rule because `result` keeps its own reference.
        let array = unsafe { CFArray::<CFType>::wrap_under_get_rule(result.as_CFTypeRef() as CFArrayRef) };
        Ok(array.iter().map(|item| item.clone()).collect())
    } else {
        Ok(vec![result])
    }
}

fn identity_certificate_der(identity: &CFType) -> Option<Vec<u8>> {
    let mut cert: SecCertificateRef = ptr::null_mut();
    // SAFETY: `identity` is a SecIdentityRef returned by SecItemCopyMatching(kSecClassIdentity).
    let status = unsafe { SecIdentityCopyCertificate(identity.as_CFTypeRef() as SecIdentityRef, &mut cert) };
    if status != 0 || cert.is_null() {
        return None;
    }
    // SAFETY: owned reference from a Copy function.
    let cert = unsafe { CFType::wrap_under_create_rule(cert as CFTypeRef) };
    // SAFETY: `cert` is a valid SecCertificateRef.
    let data = unsafe { SecCertificateCopyData(cert.as_CFTypeRef() as SecCertificateRef) };
    if data.is_null() {
        return None;
    }
    // SAFETY: owned CFData from a Copy function.
    let data = unsafe { CFData::wrap_under_create_rule(data) };
    Some(data.bytes().to_vec())
}

fn map_cf_error(error: CFErrorRef) -> SignError {
    if error.is_null() {
        return SignError::Backend("SecKeyCreateSignature failed".into());
    }
    // SAFETY: SecKeyCreateSignature hands back an owned CFError.
    let error = unsafe { CFError::wrap_under_create_rule(error) };
    match error.code() {
        ERR_SEC_USER_CANCELED | TK_CANCELED_BY_USER => SignError::Cancelled,
        ERR_SEC_AUTH_FAILED | TK_AUTHENTICATION_FAILED | ERR_SEC_INTERACTION_NOT_ALLOWED => {
            SignError::InvalidPin
        }
        TK_TOKEN_NOT_FOUND => SignError::NoTokenDetected,
        code => SignError::Backend(format!("{} (code {code})", error.description())),
    }
}

impl SmartCardProvider for MacOsProvider {
    fn name(&self) -> &'static str {
        "macOS CryptoTokenKit"
    }

    fn list_signing_certificates(&self) -> Result<Vec<SigningCertificate>> {
        let identities = token_identities()?;
        if identities.is_empty() {
            return Err(SignError::NoTokenDetected);
        }
        Ok(signing_certificates_from_der(identities.iter().filter_map(identity_certificate_der)))
    }

    fn sign_sha256_digest(&self, cert_id: &str, pin: Pin, digest: &[u8; 32]) -> Result<Vec<u8>> {
        // macOS prompts for the PIN in its own trusted dialog; wipe ours right away.
        drop(pin);

        let identities = token_identities()?;
        if identities.is_empty() {
            return Err(SignError::NoTokenDetected);
        }
        let (identity, der) = identities
            .iter()
            .find_map(|id| {
                identity_certificate_der(id)
                    .filter(|der| certificate_id(der) == cert_id)
                    .map(|der| (id, der))
            })
            .ok_or(SignError::NoSigningCertificate)?;
        let cert = SigningCertificate::from_der(der)?;
        if !cert.is_signing_cert {
            return Err(SignError::NoSigningCertificate);
        }
        // SAFETY: reading immutable extern statics exported by Security.framework.
        let algorithm = unsafe {
            match cert.key_algorithm() {
                KeyAlgorithm::Rsa => kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA256,
                KeyAlgorithm::Ec => kSecKeyAlgorithmECDSASignatureDigestX962SHA256,
                KeyAlgorithm::Other => {
                    return Err(SignError::Backend("unsupported certificate key algorithm".into()));
                }
            }
        };

        let mut key: SecKeyRef = ptr::null_mut();
        // SAFETY: `identity` is a SecIdentityRef; out-pointer is valid.
        let status = unsafe { SecIdentityCopyPrivateKey(identity.as_CFTypeRef() as SecIdentityRef, &mut key) };
        if status != 0 || key.is_null() {
            return Err(SignError::Backend(format!("SecIdentityCopyPrivateKey failed (OSStatus {status})")));
        }
        // SAFETY: owned SecKeyRef from a Copy function.
        let key = unsafe { CFType::wrap_under_create_rule(key as CFTypeRef) };
        let data = CFData::from_buffer(digest);
        let mut error: CFErrorRef = ptr::null_mut();
        // SAFETY: valid key, algorithm constant, data, and error out-pointer.
        let signature = unsafe {
            SecKeyCreateSignature(
                key.as_CFTypeRef() as SecKeyRef,
                algorithm,
                data.as_concrete_TypeRef(),
                &mut error,
            )
        };
        if signature.is_null() {
            return Err(map_cf_error(error));
        }
        // SAFETY: owned CFData returned by SecKeyCreateSignature.
        let signature = unsafe { CFData::wrap_under_create_rule(signature) };
        Ok(signature.bytes().to_vec())
    }

    fn collects_pin_natively(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_metadata() {
        let p = MacOsProvider::new();
        assert_eq!(p.name(), "macOS CryptoTokenKit");
        assert!(p.collects_pin_natively());
    }

    /// Exercises the real Security.framework query path. With no card inserted this must
    /// cleanly report `NoTokenDetected` (or list certs if a CAC is present) — never panic.
    #[test]
    fn token_query_does_not_panic() {
        match MacOsProvider::new().list_signing_certificates() {
            Ok(certs) => assert!(certs.iter().all(|c| c.is_signing_cert)),
            Err(SignError::NoTokenDetected) | Err(SignError::Backend(_)) => {}
            Err(e) => panic!("unexpected error: {e}"),
        }
    }

    #[test]
    fn unknown_certificate_is_rejected_without_signing() {
        let r = MacOsProvider::new().sign_sha256_digest("0000000000000000", Pin::new("1".into()), &[0; 32]);
        assert!(matches!(
            r,
            Err(SignError::NoTokenDetected | SignError::NoSigningCertificate | SignError::Backend(_))
        ));
    }
}
