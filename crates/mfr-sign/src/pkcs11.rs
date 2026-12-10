//! Cross-platform PKCS#11 backend (feature `pkcs11`) for OpenSC, ActivClient, CACKey, or any
//! custom `.so` / `.dylib` / `.dll` module, loaded at runtime via `cryptoki`.
//!
//! The module path is taken from the `MFR_PKCS11_MODULE` environment variable, else the first
//! existing entry of [`DEFAULT_MODULE_PATHS`]. Signing uses `CKM_RSA_PKCS` over a SHA-256
//! `DigestInfo` (RSA) or `CKM_ECDSA` over the raw digest (EC), so the key never leaves the
//! card. Keys flagged `CKA_ALWAYS_AUTHENTICATE` (the PIV *Digital Signature* key) get the
//! required context-specific login between `C_SignInit` and the signature.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use cryptoki::context::{CInitializeArgs, Pkcs11};
use cryptoki::error::{Error as CkError, RvError};
use cryptoki::mechanism::Mechanism;
use cryptoki::object::{Attribute, AttributeType, CertificateType, ObjectClass, ObjectHandle};
use cryptoki::session::{Session, UserType};
use cryptoki::types::AuthPin;

use crate::{
    KeyAlgorithm, Pin, Result, SHA256_DIGEST_INFO_PREFIX, SignError, SigningCertificate,
    SmartCardProvider, certificate_id, ecdsa_raw_to_der, signing_certificates_from_der,
};

/// Environment variable overriding the PKCS#11 module path.
pub const MODULE_ENV_VAR: &str = "MFR_PKCS11_MODULE";

/// Well-known install locations of CAC-capable PKCS#11 modules, in preference order.
#[cfg(target_os = "macos")]
pub const DEFAULT_MODULE_PATHS: &[&str] = &[
    "/Library/OpenSC/lib/opensc-pkcs11.so",
    "/opt/homebrew/lib/opensc-pkcs11.so",
    "/usr/local/lib/opensc-pkcs11.so",
    "/usr/local/lib/pkcs11/opensc-pkcs11.so",
    "/usr/local/lib/libcackey.dylib",
];
#[cfg(target_os = "windows")]
pub const DEFAULT_MODULE_PATHS: &[&str] = &[
    r"C:\Program Files\HID Global\ActivClient\acpkcs211.dll",
    r"C:\Program Files\ActivIdentity\ActivClient\acpkcs211.dll",
    r"C:\Program Files\OpenSC Project\OpenSC\pkcs11\opensc-pkcs11.dll",
    r"C:\Windows\System32\opensc-pkcs11.dll",
];
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const DEFAULT_MODULE_PATHS: &[&str] = &[
    "/usr/lib/x86_64-linux-gnu/opensc-pkcs11.so",
    "/usr/lib/aarch64-linux-gnu/opensc-pkcs11.so",
    "/usr/lib64/opensc-pkcs11.so",
    "/usr/lib/opensc-pkcs11.so",
    "/usr/lib64/pkcs11/opensc-pkcs11.so",
    "/usr/lib/pkcs11/opensc-pkcs11.so",
    "/usr/lib/libacpkcs211.so",
    "/usr/lib64/libcackey.so",
    "/usr/lib/libcackey.so",
];

/// Resolves the PKCS#11 module to load: `$MFR_PKCS11_MODULE`, else the first existing default.
pub fn find_default_module() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(MODULE_ENV_VAR).filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    DEFAULT_MODULE_PATHS.iter().map(PathBuf::from).find(|p| p.exists())
}

/// PKCS#11 smart card provider. The module is loaded and `C_Initialize`d lazily on first use.
pub struct Pkcs11Provider {
    module: Option<PathBuf>,
    ctx: Mutex<Option<Pkcs11>>,
}

impl Pkcs11Provider {
    /// Provider for an explicit module path.
    pub fn new(module: impl AsRef<Path>) -> Self {
        Self {
            module: Some(module.as_ref().to_path_buf()),
            ctx: Mutex::new(None),
        }
    }

    /// Provider for [`find_default_module`]; reports `NoTokenDetected` if none is installed.
    pub fn with_default_module() -> Self {
        Self {
            module: find_default_module(),
            ctx: Mutex::new(None),
        }
    }

    /// The module this provider loads, if any.
    pub fn module_path(&self) -> Option<&Path> {
        self.module.as_deref()
    }

    fn context(&self) -> Result<MutexGuard<'_, Option<Pkcs11>>> {
        let module = self.module.as_ref().ok_or(SignError::NoTokenDetected)?;
        let mut guard = self.ctx.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            let ctx = Pkcs11::new(module)
                .map_err(|e| SignError::Backend(format!("loading {}: {e}", module.display())))?;
            match ctx.initialize(CInitializeArgs::OsThreads) {
                Ok(()) | Err(CkError::AlreadyInitialized) => {}
                Err(CkError::Pkcs11(RvError::CryptokiAlreadyInitialized, _)) => {}
                Err(e) => return Err(map_error(e)),
            }
            *guard = Some(ctx);
        }
        Ok(guard)
    }

    /// Opens a read-only session on every slot with a token present.
    fn sessions(ctx: &Pkcs11) -> Result<Vec<Session>> {
        let slots = ctx.get_slots_with_token().map_err(map_error)?;
        if slots.is_empty() {
            return Err(SignError::NoTokenDetected);
        }
        Ok(slots.into_iter().filter_map(|s| ctx.open_ro_session(s).ok()).collect())
    }
}

fn map_error(e: CkError) -> SignError {
    match e {
        CkError::Pkcs11(rv, _) => match rv {
            RvError::PinIncorrect | RvError::PinInvalid | RvError::PinLenRange => SignError::InvalidPin,
            RvError::PinLocked => SignError::PinLocked,
            RvError::FunctionCanceled => SignError::Cancelled,
            RvError::TokenNotPresent | RvError::DeviceRemoved | RvError::SlotIdInvalid => {
                SignError::NoTokenDetected
            }
            other => SignError::Backend(format!("PKCS#11: {other}")),
        },
        other => SignError::Backend(format!("PKCS#11: {other}")),
    }
}

/// `(CKA_ID, DER)` of every X.509 certificate visible in the session.
fn session_certificates(session: &Session) -> Vec<(Vec<u8>, Vec<u8>)> {
    let template = [
        Attribute::Class(ObjectClass::CERTIFICATE),
        Attribute::CertificateType(CertificateType::X_509),
    ];
    let Ok(handles) = session.find_objects(&template) else {
        return Vec::new();
    };
    handles
        .into_iter()
        .filter_map(|h| {
            let attrs = session.get_attributes(h, &[AttributeType::Id, AttributeType::Value]).ok()?;
            let mut id = Vec::new();
            let mut der = None;
            for a in attrs {
                match a {
                    Attribute::Id(v) => id = v,
                    Attribute::Value(v) => der = Some(v),
                    _ => {}
                }
            }
            der.map(|d| (id, d))
        })
        .collect()
}

fn always_authenticate(session: &Session, key: ObjectHandle) -> bool {
    session
        .get_attributes(key, &[AttributeType::AlwaysAuthenticate])
        .ok()
        .and_then(|a| {
            a.into_iter().find_map(|a| match a {
                Attribute::AlwaysAuthenticate(b) => Some(b),
                _ => None,
            })
        })
        .unwrap_or(false)
}

fn login(session: &Session, user: UserType, pin: Option<&AuthPin>) -> Result<()> {
    match session.login(user, pin) {
        Ok(()) | Err(CkError::Pkcs11(RvError::UserAlreadyLoggedIn, _)) => Ok(()),
        Err(e) => Err(map_error(e)),
    }
}

impl SmartCardProvider for Pkcs11Provider {
    fn name(&self) -> &'static str {
        "PKCS#11"
    }

    fn list_signing_certificates(&self) -> Result<Vec<SigningCertificate>> {
        let guard = self.context()?;
        let ctx = guard.as_ref().ok_or(SignError::NoTokenDetected)?;
        let ders: Vec<Vec<u8>> = Self::sessions(ctx)?
            .iter()
            .flat_map(session_certificates)
            .map(|(_, der)| der)
            .collect();
        Ok(signing_certificates_from_der(ders))
    }

    fn sign_sha256_digest(&self, cert_id: &str, pin: Pin, digest: &[u8; 32]) -> Result<Vec<u8>> {
        let guard = self.context()?;
        let ctx = guard.as_ref().ok_or(SignError::NoTokenDetected)?;
        let (session, ck_id, der) = Self::sessions(ctx)?
            .into_iter()
            .find_map(|s| {
                let found = session_certificates(&s)
                    .into_iter()
                    .find(|(_, der)| certificate_id(der) == cert_id)?;
                Some((s, found.0, found.1))
            })
            .ok_or(SignError::NoSigningCertificate)?;
        let cert = SigningCertificate::from_der(der)?;
        if !cert.is_signing_cert {
            return Err(SignError::NoSigningCertificate);
        }

        // secrecy's SecretString zeroizes its buffer on drop; the caller's Pin is wiped now.
        let auth: Option<AuthPin> = (!pin.is_empty()).then(|| AuthPin::new(pin.as_str().into()));
        drop(pin);
        login(&session, UserType::User, auth.as_ref())?;

        let key = session
            .find_objects(&[Attribute::Class(ObjectClass::PRIVATE_KEY), Attribute::Id(ck_id)])
            .map_err(map_error)?
            .into_iter()
            .next()
            .ok_or(SignError::NoSigningCertificate)?;

        let (mechanism, data) = match cert.key_algorithm() {
            KeyAlgorithm::Rsa => {
                let mut info = SHA256_DIGEST_INFO_PREFIX.to_vec();
                info.extend_from_slice(digest);
                (Mechanism::RsaPkcs, info)
            }
            KeyAlgorithm::Ec => (Mechanism::Ecdsa, digest.to_vec()),
            KeyAlgorithm::Other => {
                return Err(SignError::Backend("unsupported certificate key algorithm".into()));
            }
        };

        let signature = if always_authenticate(&session, key) {
            session.sign_init(&mechanism, key).map_err(map_error)?;
            login(&session, UserType::ContextSpecific, auth.as_ref())?;
            session.sign_update(&data).map_err(map_error)?;
            session.sign_final().map_err(map_error)?
        } else {
            session.sign(&mechanism, key, &data).map_err(map_error)?
        };
        drop(auth);
        let _ = session.logout();

        match mechanism {
            Mechanism::Ecdsa => ecdsa_raw_to_der(&signature),
            _ => Ok(signature),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_module_reports_backend_error() {
        let p = Pkcs11Provider::new("/nonexistent/opensc-pkcs11.so");
        assert!(matches!(p.list_signing_certificates(), Err(SignError::Backend(_))));
        assert!(matches!(
            p.sign_sha256_digest("00", Pin::new("123456".into()), &[0; 32]),
            Err(SignError::Backend(_))
        ));
    }

    #[test]
    fn no_module_means_no_token() {
        let p = Pkcs11Provider {
            module: None,
            ctx: Mutex::new(None),
        };
        assert!(matches!(p.list_signing_certificates(), Err(SignError::NoTokenDetected)));
    }

    #[test]
    fn maps_pin_errors() {
        use cryptoki::context::Function;
        assert!(matches!(map_error(CkError::Pkcs11(RvError::PinIncorrect, Function::Login)), SignError::InvalidPin));
        assert!(matches!(map_error(CkError::Pkcs11(RvError::PinLocked, Function::Login)), SignError::PinLocked));
        assert!(matches!(
            map_error(CkError::Pkcs11(RvError::TokenNotPresent, Function::OpenSession)),
            SignError::NoTokenDetected
        ));
    }
}
