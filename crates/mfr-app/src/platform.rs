//! The few things that differ between the native desktop app and the browser build:
//! shortcut modifier detection, fonts, and file transfer (native save/open dialogs vs. browser
//! downloads and `<input type=file>` uploads). Everything else is shared UI code.

#[cfg(target_family = "wasm")]
mod web;
#[cfg(target_family = "wasm")]
pub use web::*;

/// `true` when running in a browser (no filesystem, no smart cards, no MCP).
pub const IS_WEB: bool = cfg!(target_family = "wasm");

/// Font families. The macOS/Windows app uses the installed system fonts; the browser and Linux
/// builds embed open, metric-compatible substitutes (`assets/fonts/`) so line breaks and
/// pagination match.
/// Parity runs can make the desktop build use the embedded set too ([`fonts::use_embedded`]).
pub mod fonts {
    use std::sync::atomic::{AtomicBool, Ordering};

    static EMBEDDED: AtomicBool = AtomicBool::new(super::IS_WEB);

    /// Font files shipped with the browser and Linux builds.
    #[cfg(any(target_family = "wasm", target_os = "linux", feature = "parity"))]
    pub const EMBEDDED_FONTS: &[&[u8]] = &[
        // UI: GPUI's web text system resolves `.SystemUIFont` to IBM Plex Sans.
        include_bytes!("../../../assets/fonts/IBMPlexSans-Regular.ttf"),
        include_bytes!("../../../assets/fonts/IBMPlexSans-Medium.ttf"),
        include_bytes!("../../../assets/fonts/IBMPlexSans-SemiBold.ttf"),
        include_bytes!("../../../assets/fonts/IBMPlexSans-Bold.ttf"),
        include_bytes!("../../../assets/fonts/IBMPlexSans-Italic.ttf"),
        // Memo body: Times New Roman metrics.
        include_bytes!("../../../assets/fonts/LiberationSerif-Regular.ttf"),
        include_bytes!("../../../assets/fonts/LiberationSerif-Bold.ttf"),
        include_bytes!("../../../assets/fonts/LiberationSerif-Italic.ttf"),
        include_bytes!("../../../assets/fonts/LiberationSerif-BoldItalic.ttf"),
        // Letterhead / previews: Helvetica (Arial) metrics.
        include_bytes!("../../../assets/fonts/LiberationSans-Regular.ttf"),
        include_bytes!("../../../assets/fonts/LiberationSans-Bold.ttf"),
        // Symbol fallback (arrows, ⌘ ⌥ ⇧ ⌫, ★, ✓, ▶ ...) missing from the faces above.
        include_bytes!("../../../assets/fonts/DejaVuSans.ttf"),
    ];

    /// Registers the embedded fonts and switches every family below to them.
    #[cfg(any(target_family = "wasm", target_os = "linux", feature = "parity"))]
    pub fn use_embedded(cx: &mut gpui::App) {
        let fonts = EMBEDDED_FONTS.iter().map(|f| std::borrow::Cow::Borrowed(*f)).collect();
        if let Err(err) = cx.text_system().add_fonts(fonts) {
            eprintln!("MFR Studio: could not load fonts: {err}");
        }
        EMBEDDED.store(true, Ordering::Relaxed);
    }

    fn embedded() -> bool {
        EMBEDDED.load(Ordering::Relaxed)
    }

    /// UI face.
    pub fn ui() -> &'static str {
        if embedded() { "IBM Plex Sans" } else { ".SystemUIFont" }
    }

    /// 12 pt memo body face (AFH 33-337).
    pub fn serif() -> &'static str {
        if embedded() { "Liberation Serif" } else { "Times New Roman" }
    }

    /// Letterhead face (Copperplate Gothic Bold). The embedded set uses Liberation Sans Bold,
    /// metric-compatible with the Helvetica-Bold the PDF exporter prints the letterhead in.
    pub fn letterhead() -> &'static str {
        if embedded() {
            "Liberation Sans"
        } else if cfg!(target_os = "macos") {
            "Copperplate"
        } else {
            "Copperplate Gothic Bold"
        }
    }

    /// Sans face for small previews (export thumbnails).
    pub fn preview_sans() -> &'static str {
        if embedded() { "Liberation Sans" } else { "Helvetica Neue" }
    }

    /// Search-field icon: the embedded fonts have no U+2315, so they use U+26B2.
    pub fn search_glyph() -> &'static str {
        if embedded() { "\u{26B2}" } else { "\u{2315}" }
    }
}

/// Whether shortcuts use Cmd (macOS, including browsers on a Mac) instead of Ctrl.
#[cfg(not(target_family = "wasm"))]
pub fn is_mac() -> bool {
    cfg!(target_os = "macos")
}

/// A file the user picked to open or import.
pub struct PickedFile {
    /// File name (no directories) for messages and seal naming.
    pub name: String,
    pub bytes: Vec<u8>,
}

/// Asks the user for one file: the system open dialog on native, the browser's file picker
/// on the web (`accept` like `".json"`). `Ok(None)` when the user cancels.
#[cfg(not(target_family = "wasm"))]
pub fn pick_file(
    cx: &mut gpui::App,
    prompt: &str,
    _accept: &str,
) -> gpui::Task<Result<Option<PickedFile>, String>> {
    let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(prompt.to_string().into()),
    });
    cx.spawn(async move |_| {
        let path = match picker.await {
            Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                Some(path) => path,
                None => return Ok(None),
            },
            Ok(Ok(None)) | Err(_) => return Ok(None),
            Ok(Err(e)) => return Err(format!("Could not open file picker: {e}")),
        };
        let bytes = std::fs::read(&path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        let name = path
            .file_name()
            .map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        Ok(Some(PickedFile { name, bytes }))
    })
}

/// Saves `bytes`: a Save dialog (starting in `dir`, adding `.ext` when the chosen name has no
/// extension) on native, a download named `suggested` in the browser. Resolves to a short
/// description of where the file went, or `Ok(None)` when the user cancels.
#[cfg(not(target_family = "wasm"))]
pub fn save_file(
    cx: &mut gpui::App,
    dir: &std::path::Path,
    suggested: &str,
    ext: &str,
    bytes: Vec<u8>,
) -> gpui::Task<Result<Option<String>, String>> {
    let picker = cx.prompt_for_new_path(dir, Some(suggested));
    let ext = ext.to_string();
    cx.spawn(async move |_| {
        let mut path = match picker.await {
            Ok(Ok(Some(path))) => path,
            Ok(Ok(None)) | Err(_) => return Ok(None),
            Ok(Err(e)) => return Err(format!("Could not open the save dialog: {e}")),
        };
        if path.extension().is_none() {
            path.set_extension(&ext);
        }
        std::fs::write(&path, bytes).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
        Ok(Some(crate::mfr_file::display_short_path(&path)))
    })
}

/// Stores an uploaded seal image and returns its seal key (see `mfr_store`).
pub fn import_seal(file: &PickedFile) -> Result<String, String> {
    #[cfg(not(target_family = "wasm"))]
    let stored = mfr_store::seals_dir()
        .and_then(|dir| mfr_store::import_seal_bytes_into(&dir, &file.name, &file.bytes))
        .map(|p| p.to_string_lossy().into_owned());
    #[cfg(target_family = "wasm")]
    let stored = mfr_store::LocalStore::open_default()
        .and_then(|store| store.import_seal_bytes(&file.name, &file.bytes));
    stored.map_err(|e| e.to_string())
}
