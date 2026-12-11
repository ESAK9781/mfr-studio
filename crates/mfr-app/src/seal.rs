//! Letterhead seal images for GPUI: the packaged DAF seal or a user-uploaded unit seal.
//!
//! Decoded `Arc<gpui::Image>` handles are cached per path so a frame never re-reads the file or
//! re-hashes the bytes (GPUI keys its GPU texture cache on the image id).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use gpui::{Image, ImageFormat};
use mfr_core::{SealFormat, SealImage};

thread_local! {
    static CACHE: RefCell<HashMap<Option<String>, Arc<Image>>> = RefCell::new(HashMap::new());
}

fn to_gpui(seal: SealImage) -> Arc<Image> {
    let format = match seal.format {
        SealFormat::Png => ImageFormat::Png,
        SealFormat::Jpeg => ImageFormat::Jpeg,
    };
    Arc::new(Image::from_bytes(format, seal.bytes))
}

/// Loads (and caches) the image file at `path`; `None` if unset, missing, or not a PNG/JPEG.
/// Only successful loads are cached, so a file restored later is picked up.
pub fn load_cached(path: Option<&str>) -> Option<Arc<Image>> {
    let path = path.map(str::trim).filter(|p| !p.is_empty())?;
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(hit) = cache.get(&Some(path.to_owned())) {
            return Some(hit.clone());
        }
        let image = to_gpui(SealImage::load_file(Path::new(path))?);
        cache.insert(Some(path.to_owned()), image.clone());
        Some(image)
    })
}

/// The left (DAF) seal to draw: the replacement image at `custom_seal_path` when it loads,
/// otherwise the packaged DAF seal.
pub fn seal_image(custom_seal_path: Option<&str>) -> Arc<Image> {
    load_cached(custom_seal_path).unwrap_or_else(|| {
        CACHE.with(|cache| {
            cache
                .borrow_mut()
                .entry(None)
                .or_insert_with(|| to_gpui(SealImage::default_daf()))
                .clone()
        })
    })
}

/// `true` when `custom_seal_path` names a seal file that loads (i.e. it is actually in use).
pub fn custom_seal_loads(custom_seal_path: Option<&str>) -> bool {
    custom_seal_path
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .is_some_and(|p| SealImage::load_file(Path::new(p)).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_missing_custom_share_the_cached_daf_image() {
        let a = seal_image(None);
        let b = seal_image(Some("/definitely/not/a/seal.png"));
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(a.format, ImageFormat::Png);
        assert_eq!(a.bytes, mfr_core::DAF_SEAL_PNG);
        assert!(!custom_seal_loads(Some("/definitely/not/a/seal.png")));
        assert!(!custom_seal_loads(None));
        // The right-hand unit seal has no fallback image.
        assert!(load_cached(None).is_none());
        assert!(load_cached(Some("/definitely/not/a/seal.png")).is_none());
    }
}
