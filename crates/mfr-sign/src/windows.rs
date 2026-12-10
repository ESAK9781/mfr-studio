//! Windows backend: CryptoAPI certificate store + CNG (`NCrypt`) signing.
//!
//! The Certificate Propagation service copies CAC/PIV certificates into the current user's
//! `MY` store, each linked to the Smart Card Key Storage Provider (or ActivClient's KSP).
//! Certificates are enumerated with `CertOpenSystemStoreW("MY")`; signing acquires the
//! card-resident key with `CryptAcquireCertificatePrivateKey` (CNG only), supplies the PIN via
//! the `SmartCardPin` property, and calls `NCryptSignHash` so the key never leaves the card.
//!
//! An empty PIN lets Windows show its own secure PIN dialog instead.

use std::ffi::c_void;
use std::ptr;

use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_PAD_PKCS1, BCRYPT_PKCS1_PADDING_INFO, BCRYPT_SHA256_ALGORITHM, CERT_CONTEXT,
    CERT_KEY_PROV_INFO_PROP_ID, CERT_KEY_SPEC, CERT_NCRYPT_KEY_SPEC, CRYPT_ACQUIRE_ONLY_NCRYPT_KEY_FLAG,
    CRYPT_ACQUIRE_SILENT_FLAG, CertCloseStore, CertEnumCertificatesInStore, CertFreeCertificateContext,
    CertGetCertificateContextProperty, CertOpenSystemStoreW, CryptAcquireCertificatePrivateKey,
    HCERTSTORE, HCRYPTPROV_OR_NCRYPT_KEY_HANDLE, NCRYPT_PIN_PROPERTY, NCRYPT_SILENT_FLAG,
    NCryptFreeObject, NCryptSetProperty, NCryptSignHash,
};
use zeroize::Zeroizing;

use crate::{
    KeyAlgorithm, Pin, Result, SignError, SigningCertificate, SmartCardProvider, certificate_id,
    ecdsa_raw_to_der, signing_certificates_from_der,
};

// Smart card / CNG status codes (HRESULT values, compared as u32).
const SCARD_E_NO_SMARTCARD: u32 = 0x8010_000C;
const SCARD_E_NO_READERS_AVAILABLE: u32 = 0x8010_002E;
const SCARD_W_WRONG_CHV: u32 = 0x8010_006B;
const SCARD_W_CHV_BLOCKED: u32 = 0x8010_006C;
const SCARD_W_CANCELLED_BY_USER: u32 = 0x8010_006E;
const SCARD_W_CARD_NOT_AUTHENTICATED: u32 = 0x8010_006F;
const HRESULT_ERROR_CANCELLED: u32 = 0x8007_04C7;
const ERROR_CANCELLED: u32 = 1223;

/// Windows CryptoAPI / CNG smart card provider.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsProvider;

impl WindowsProvider {
    pub fn new() -> Self {
        Self
    }
}

fn map_status(code: u32, what: &str) -> SignError {
    match code {
        SCARD_W_WRONG_CHV | SCARD_W_CARD_NOT_AUTHENTICATED => SignError::InvalidPin,
        SCARD_W_CHV_BLOCKED => SignError::PinLocked,
        SCARD_W_CANCELLED_BY_USER | HRESULT_ERROR_CANCELLED | ERROR_CANCELLED => SignError::Cancelled,
        SCARD_E_NO_SMARTCARD | SCARD_E_NO_READERS_AVAILABLE => SignError::NoTokenDetected,
        c => SignError::Backend(format!("{what} failed (0x{c:08X})")),
    }
}

/// Owned handle to the current user's `MY` certificate store.
struct Store(HCERTSTORE);

impl Store {
    fn open_my() -> Result<Self> {
        let name: Vec<u16> = "MY".encode_utf16().chain(Some(0)).collect();
        // SAFETY: null-terminated UTF-16 store name; hprov 0 = default provider.
        let handle = unsafe { CertOpenSystemStoreW(0, name.as_ptr()) };
        if handle.is_null() {
            // SAFETY: trivially safe Win32 call.
            return Err(map_status(unsafe { GetLastError() }, "CertOpenSystemStoreW"));
        }
        Ok(Self(handle))
    }

    /// Calls `f` for each certificate that has an associated private key. Returns the
    /// duplicated context of the first certificate for which `f` returns `true`.
    fn find(&self, mut f: impl FnMut(&[u8]) -> bool) -> Option<CertContext> {
        let mut ctx: *const CERT_CONTEXT = ptr::null();
        loop {
            // SAFETY: passing the previous context hands its ownership back to the store.
            ctx = unsafe { CertEnumCertificatesInStore(self.0, ctx) };
            if ctx.is_null() {
                return None;
            }
            if !has_private_key(ctx) {
                continue;
            }
            // SAFETY: non-null context from the store; encoded bytes live as long as `ctx`.
            let der = unsafe { std::slice::from_raw_parts((*ctx).pbCertEncoded, (*ctx).cbCertEncoded as usize) };
            if f(der) {
                // Breaking out of enumeration: we now own `ctx` and must free it.
                return Some(CertContext(ctx));
            }
        }
    }

    fn certificates_with_keys(&self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        self.find(|der| {
            out.push(der.to_vec());
            false
        });
        out
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        // SAFETY: handle came from CertOpenSystemStoreW.
        unsafe { CertCloseStore(self.0, 0) };
    }
}

struct CertContext(*const CERT_CONTEXT);

impl CertContext {
    fn der(&self) -> Vec<u8> {
        // SAFETY: valid owned context.
        unsafe { std::slice::from_raw_parts((*self.0).pbCertEncoded, (*self.0).cbCertEncoded as usize).to_vec() }
    }
}

impl Drop for CertContext {
    fn drop(&mut self) {
        // SAFETY: owned context obtained from enumeration.
        unsafe { CertFreeCertificateContext(self.0) };
    }
}

/// NCrypt key handle, freed on drop when the caller owns it.
struct KeyHandle {
    handle: HCRYPTPROV_OR_NCRYPT_KEY_HANDLE,
    owned: bool,
}

impl Drop for KeyHandle {
    fn drop(&mut self) {
        if self.owned {
            // SAFETY: NCrypt handle that CryptAcquireCertificatePrivateKey told us to free.
            unsafe { NCryptFreeObject(self.handle) };
        }
    }
}

fn has_private_key(ctx: *const CERT_CONTEXT) -> bool {
    let mut size = 0u32;
    // SAFETY: querying property size only (null buffer).
    unsafe { CertGetCertificateContextProperty(ctx, CERT_KEY_PROV_INFO_PROP_ID, ptr::null_mut(), &mut size) != 0 }
}

impl SmartCardProvider for WindowsProvider {
    fn name(&self) -> &'static str {
        "Windows CNG"
    }

    fn list_signing_certificates(&self) -> Result<Vec<SigningCertificate>> {
        let ders = Store::open_my()?.certificates_with_keys();
        if ders.is_empty() {
            return Err(SignError::NoTokenDetected);
        }
        Ok(signing_certificates_from_der(ders))
    }

    fn sign_sha256_digest(&self, cert_id: &str, pin: Pin, digest: &[u8; 32]) -> Result<Vec<u8>> {
        let store = Store::open_my()?;
        let ctx = store
            .find(|der| certificate_id(der) == cert_id)
            .ok_or(SignError::NoSigningCertificate)?;
        let cert = SigningCertificate::from_der(ctx.der())?;
        if !cert.is_signing_cert {
            return Err(SignError::NoSigningCertificate);
        }
        let algorithm = cert.key_algorithm();
        if algorithm == KeyAlgorithm::Other {
            return Err(SignError::Backend("unsupported certificate key algorithm".into()));
        }

        let silent = !pin.is_empty();
        let mut acquire_flags = CRYPT_ACQUIRE_ONLY_NCRYPT_KEY_FLAG;
        if silent {
            acquire_flags |= CRYPT_ACQUIRE_SILENT_FLAG;
        }
        let mut handle: HCRYPTPROV_OR_NCRYPT_KEY_HANDLE = 0;
        let mut key_spec: CERT_KEY_SPEC = 0;
        let mut caller_free = 0;
        // SAFETY: valid certificate context and out-pointers.
        let ok = unsafe {
            CryptAcquireCertificatePrivateKey(
                ctx.0,
                acquire_flags,
                ptr::null(),
                &mut handle,
                &mut key_spec,
                &mut caller_free,
            )
        };
        if ok == 0 {
            drop(pin);
            // SAFETY: trivially safe Win32 call.
            return Err(map_status(unsafe { GetLastError() }, "CryptAcquireCertificatePrivateKey"));
        }
        let key = KeyHandle {
            handle,
            owned: caller_free != 0,
        };
        if key_spec != CERT_NCRYPT_KEY_SPEC {
            drop(pin);
            return Err(SignError::Backend("smart card key is not available through CNG".into()));
        }

        if silent {
            // UTF-16 copy of the PIN, wiped on drop; consumed by the KSP immediately.
            let wide: Zeroizing<Vec<u16>> = Zeroizing::new(pin.encode_utf16().chain(Some(0)).collect());
            drop(pin);
            // SAFETY: valid NCrypt key handle; buffer is a null-terminated UTF-16 string.
            let hr = unsafe {
                NCryptSetProperty(key.handle, NCRYPT_PIN_PROPERTY, wide.as_ptr().cast(), (wide.len() * 2) as u32, 0)
            };
            if hr != 0 {
                return Err(map_status(hr as u32, "NCryptSetProperty(SmartCardPin)"));
            }
        } else {
            drop(pin);
        }

        let padding = BCRYPT_PKCS1_PADDING_INFO {
            pszAlgId: BCRYPT_SHA256_ALGORITHM,
        };
        let (padding_ptr, mut flags): (*const c_void, u32) = match algorithm {
            KeyAlgorithm::Rsa => ((&padding as *const BCRYPT_PKCS1_PADDING_INFO).cast(), BCRYPT_PAD_PKCS1),
            _ => (ptr::null(), 0),
        };
        if silent {
            flags |= NCRYPT_SILENT_FLAG;
        }

        let mut len = 0u32;
        // SAFETY: size query with a null output buffer.
        let hr = unsafe {
            NCryptSignHash(key.handle, padding_ptr, digest.as_ptr(), 32, ptr::null_mut(), 0, &mut len, flags)
        };
        if hr != 0 {
            return Err(map_status(hr as u32, "NCryptSignHash"));
        }
        let mut signature = vec![0u8; len as usize];
        // SAFETY: output buffer of `len` bytes.
        let hr = unsafe {
            NCryptSignHash(
                key.handle,
                padding_ptr,
                digest.as_ptr(),
                32,
                signature.as_mut_ptr(),
                len,
                &mut len,
                flags,
            )
        };
        if hr != 0 {
            return Err(map_status(hr as u32, "NCryptSignHash"));
        }
        signature.truncate(len as usize);

        match algorithm {
            // CNG returns ECDSA signatures as raw r || s.
            KeyAlgorithm::Ec => ecdsa_raw_to_der(&signature),
            _ => Ok(signature),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_smart_card_status_codes() {
        assert!(matches!(map_status(SCARD_W_WRONG_CHV, "x"), SignError::InvalidPin));
        assert!(matches!(map_status(SCARD_W_CHV_BLOCKED, "x"), SignError::PinLocked));
        assert!(matches!(map_status(SCARD_W_CANCELLED_BY_USER, "x"), SignError::Cancelled));
        assert!(matches!(map_status(SCARD_E_NO_SMARTCARD, "x"), SignError::NoTokenDetected));
        assert!(matches!(map_status(0x8009_0016, "x"), SignError::Backend(_)));
    }

    #[test]
    fn store_query_does_not_panic() {
        match WindowsProvider::new().list_signing_certificates() {
            Ok(certs) => assert!(certs.iter().all(|c| c.is_signing_cert)),
            Err(SignError::NoTokenDetected | SignError::Backend(_)) => {}
            Err(e) => panic!("unexpected error: {e}"),
        }
    }
}
