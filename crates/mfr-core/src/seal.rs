//! Letterhead seal assets: the packaged Department of the Air Force seal and optional
//! user-supplied unit seals (PNG / JPEG).
//!
//! The default seal (`assets/daf_seal.png`, the public-domain Seal of the United States
//! Department of the Air Force rendered as black ink with a transparent background) is
//! embedded with `include_bytes!`, so the app, the exporters, and the MCP server never depend on
//! an external file path. Custom seals are referenced by `LetterheadConfig::custom_seal_path`
//! and fall back to the packaged seal whenever the file is missing or unreadable.
//!
//! Only the PNG / JPEG headers are parsed here (to learn the pixel size for aspect-correct
//! placement); decoding is left to the consumers that actually need pixels.
//!
//! # Platform seam
//! Seal references (`custom_seal_path`, `unit_seal_path`) are opaque keys resolved through
//! [`SealImage::load`]. Native builds read them as filesystem paths by default; hosts without a
//! filesystem (the browser / wasm build) install their own byte source once at startup with
//! [`set_seal_loader`] (e.g. uploads kept in IndexedDB keyed by name).

use std::sync::OnceLock;

/// The packaged Department of the Air Force seal (512×512, grayscale + alpha PNG).
pub const DAF_SEAL_PNG: &[u8] = include_bytes!("../../../assets/daf_seal.png");

/// Largest custom seal file accepted (guards against pathological uploads).
pub const MAX_SEAL_BYTES: u64 = 8 * 1024 * 1024;

/// Host-provided seal byte source: maps a seal key to its encoded PNG/JPEG bytes.
pub type SealLoader = fn(&str) -> Option<Vec<u8>>;

static SEAL_LOADER: OnceLock<SealLoader> = OnceLock::new();

/// Installs the process-wide seal byte source, replacing the default (filesystem reads on
/// native targets, nothing on wasm). Returns `false` if a loader was already installed.
pub fn set_seal_loader(loader: SealLoader) -> bool {
    SEAL_LOADER.set(loader).is_ok()
}

/// Default seal byte source: the key is a filesystem path.
#[cfg(not(target_family = "wasm"))]
fn read_seal_bytes_default(key: &str) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(key).ok()?;
    if !meta.is_file() || meta.len() > MAX_SEAL_BYTES {
        return None;
    }
    std::fs::read(key).ok()
}

/// No filesystem on the web: custom seals only resolve once the host calls [`set_seal_loader`].
#[cfg(target_family = "wasm")]
fn read_seal_bytes_default(_key: &str) -> Option<Vec<u8>> {
    None
}

/// Supported seal image container formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SealFormat {
    Png,
    Jpeg,
}

impl SealFormat {
    /// Canonical lowercase file extension.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
        }
    }

    /// IANA media type.
    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }
}

/// A validated seal image: raw encoded bytes plus the pixel size read from its header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealImage {
    pub format: SealFormat,
    pub width: u32,
    pub height: u32,
    /// Number of color components (JPEG only; `0` for PNG where it is irrelevant).
    pub components: u8,
    pub bytes: Vec<u8>,
}

impl SealImage {
    /// The packaged DAF seal.
    pub fn default_daf() -> Self {
        Self::parse(DAF_SEAL_PNG.to_vec()).expect("packaged DAF seal must be a valid PNG")
    }

    /// Validates `bytes` as a PNG or (non-CMYK) JPEG and reads its dimensions.
    pub fn parse(bytes: Vec<u8>) -> Option<Self> {
        let (format, width, height, components) = if let Some((w, h)) = png_size(&bytes) {
            (SealFormat::Png, w, h, 0)
        } else {
            let (w, h, c) = jpeg_size(&bytes)?;
            (SealFormat::Jpeg, w, h, c)
        };
        if width == 0 || height == 0 {
            return None;
        }
        Some(Self { format, width, height, components, bytes })
    }

    /// Loads and validates the seal stored under `key`: a packaged built-in seal
    /// (`builtin:usafa/cs04`, see [`crate::usafa`]), else a file path on native targets or
    /// whatever the installed [`SealLoader`] understands. `None` if the key is blank, the
    /// seal is missing or oversized, or it is not a PNG/JPEG.
    pub fn load(key: &str) -> Option<Self> {
        let key = key.trim();
        if key.is_empty() {
            return None;
        }
        if let Some(bytes) = crate::usafa::builtin_seal_bytes(key) {
            return Self::parse(bytes.to_vec());
        }
        let bytes = match SEAL_LOADER.get() {
            Some(loader) => loader(key)?,
            None => read_seal_bytes_default(key)?,
        };
        if bytes.len() as u64 > MAX_SEAL_BYTES {
            return None;
        }
        Self::parse(bytes)
    }

    /// The seal to draw for `custom_seal_path`: the custom seal when it loads, otherwise the
    /// packaged DAF seal.
    pub fn resolve(custom_seal_path: Option<&str>) -> Self {
        custom_seal_path
            .and_then(Self::load)
            .unwrap_or_else(Self::default_daf)
    }

    /// Aspect-preserving "contain" placement inside a `w × h` box: returns
    /// `(x_offset, y_offset, width, height)` relative to the box's top-left corner.
    pub fn fit_within(&self, w: f32, h: f32) -> (f32, f32, f32, f32) {
        let (iw, ih) = (self.width as f32, self.height as f32);
        let scale = (w / iw).min(h / ih);
        let (fw, fh) = (iw * scale, ih * scale);
        ((w - fw) * 0.5, (h - fh) * 0.5, fw, fh)
    }
}

fn png_size(b: &[u8]) -> Option<(u32, u32)> {
    const SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
    if b.len() < 24 || &b[..8] != SIG || &b[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(b[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(b[20..24].try_into().ok()?);
    Some((w, h))
}

/// Returns `(width, height, components)` from the first SOFn marker. CMYK (4 components)
/// is rejected because PDF/Word handle its inverted Adobe encoding inconsistently.
fn jpeg_size(b: &[u8]) -> Option<(u32, u32, u8)> {
    if b.len() < 4 || b[0] != 0xFF || b[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    while i + 4 <= b.len() {
        if b[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = b[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
        // Standalone markers carry no length.
        if marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            i += 2;
            continue;
        }
        let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
        let is_sof = (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if is_sof {
            let seg = b.get(i + 4..i + 4 + 6)?;
            let h = u16::from_be_bytes([seg[1], seg[2]]) as u32;
            let w = u16::from_be_bytes([seg[3], seg[4]]) as u32;
            let c = seg[5];
            return matches!(c, 1 | 3).then_some((w, h, c));
        }
        if marker == 0xDA {
            return None; // start of scan without a frame header
        }
        i += 2 + len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaged_daf_seal_is_a_square_png() {
        let seal = SealImage::default_daf();
        assert_eq!(seal.format, SealFormat::Png);
        assert_eq!((seal.width, seal.height), (512, 512));
        assert!(seal.bytes.len() > 10_000, "seal asset looks empty");
    }

    #[test]
    fn resolve_falls_back_to_daf_for_missing_or_invalid_paths() {
        let daf = SealImage::default_daf();
        assert_eq!(SealImage::resolve(None), daf);
        assert_eq!(SealImage::resolve(Some("")), daf);
        assert_eq!(SealImage::resolve(Some("/definitely/not/here.png")), daf);
        let junk = std::env::temp_dir().join("mfr-core-not-an-image.png");
        std::fs::write(&junk, b"not an image").unwrap();
        assert_eq!(SealImage::resolve(junk.to_str()), daf);
        let _ = std::fs::remove_file(junk);
    }

    #[test]
    fn resolve_loads_valid_custom_png() {
        let mut png = DAF_SEAL_PNG.to_vec();
        // Same bytes, different location: proves the file (not the constant) is read.
        png.extend_from_slice(b"trailing");
        let path = std::env::temp_dir().join("mfr-core-custom-seal.png");
        std::fs::write(&path, &png).unwrap();
        let loaded = SealImage::resolve(path.to_str());
        assert_eq!(loaded.bytes.len(), png.len());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn jpeg_header_is_parsed() {
        // SOI, APP0 stub, SOF0 (8-bit, 40 high, 80 wide, 3 comps), SOS.
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
        jpg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 40, 0x00, 80, 0x03]);
        jpg.extend_from_slice(&[0; 9]);
        jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02]);
        let img = SealImage::parse(jpg).unwrap();
        assert_eq!(img.format, SealFormat::Jpeg);
        assert_eq!((img.width, img.height, img.components), (80, 40, 3));
        let (x, y, w, h) = img.fit_within(72.0, 72.0);
        assert_eq!((x, y, w, h), (0.0, 18.0, 72.0, 36.0));
    }

    #[test]
    fn rejects_non_images() {
        assert!(SealImage::parse(b"GIF89a....".to_vec()).is_none());
        assert!(SealImage::parse(Vec::new()).is_none());
    }
}
