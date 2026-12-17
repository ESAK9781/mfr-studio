//! Browser implementations: embedded fonts, `localStorage`-backed seals, Blob downloads and
//! `<input type=file>` uploads.

use gpui::{App, Task};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

use super::PickedFile;

/// One-time browser setup before the app starts.
pub fn init_web() {
    mfr_store::kv::install_browser_seal_loader();
}

/// Registers the embedded fonts (the browser text system has no system fonts).
pub fn load_web_fonts(cx: &mut App) {
    super::fonts::use_embedded(cx);
}

/// Cmd shortcuts when the browser runs on a Mac (or iPad), Ctrl otherwise.
pub fn is_mac() -> bool {
    web_sys::window()
        .and_then(|w| w.navigator().platform().ok())
        .is_some_and(|p| p.starts_with("Mac") || p.starts_with("iP"))
}

/// MIME type for a download, from its file extension.
pub fn mime_for(file_name: &str) -> &'static str {
    match file_name.rsplit('.').next().unwrap_or_default() {
        "pdf" => "application/pdf",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "json" | "mfr" => "application/json",
        "md" => "text/markdown",
        _ => "text/plain",
    }
}

/// Hands `bytes` to the browser as a download named `file_name`.
pub fn download(file_name: &str, mime: &str, bytes: &[u8]) -> Result<(), String> {
    let fail = |what: &str| format!("Could not download {file_name}: {what}");
    let window = web_sys::window().ok_or_else(|| fail("no window"))?;
    let document = window.document().ok_or_else(|| fail("no document"))?;
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(mime);
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options)
        .map_err(|_| fail("could not create file"))?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(|_| fail("no object URL"))?;
    let anchor: web_sys::HtmlAnchorElement = document
        .create_element("a")
        .map_err(|_| fail("no link element"))?
        .unchecked_into();
    anchor.set_href(&url);
    anchor.set_download(file_name);
    anchor.click();
    // Revoke after the browser has started the download.
    let revoke = wasm_bindgen::closure::Closure::once_into_js(move || {
        let _ = web_sys::Url::revoke_object_url(&url);
    });
    let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(revoke.unchecked_ref(), 10_000);
    Ok(())
}

/// Browser counterpart of the native `save_file`: downloads `bytes` as `suggested`.
pub fn save_file(
    _cx: &mut App,
    _dir: &std::path::Path,
    suggested: &str,
    ext: &str,
    bytes: Vec<u8>,
) -> Task<Result<Option<String>, String>> {
    let _ = ext;
    Task::ready(download(suggested, mime_for(suggested), &bytes).map(|()| Some(format!("Downloads/{suggested}"))))
}

/// Shows the browser's file picker (`accept` like `".mfr,.json"`). Resolves to `Ok(None)`
/// when the user cancels.
pub fn pick_file(cx: &mut App, _prompt: &str, accept: &str) -> Task<Result<Option<PickedFile>, String>> {
    let input = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.create_element("input").ok())
        .map(|el| el.unchecked_into::<web_sys::HtmlInputElement>());
    let Some(input) = input else {
        return Task::ready(Err("This browser cannot open files.".into()));
    };
    input.set_type("file");
    input.set_accept(accept);
    // Resolve on either a selection (`change`) or a dismissal (`cancel`).
    let chosen = js_sys::Promise::new(&mut |resolve, _reject| {
        input.set_onchange(Some(&resolve));
        input.set_oncancel(Some(&resolve));
    });
    input.click();
    cx.spawn(async move |_| {
        let _ = JsFuture::from(chosen).await;
        let Some(file) = input.files().and_then(|files| files.get(0)) else {
            return Ok(None);
        };
        let buffer = JsFuture::from(file.array_buffer())
            .await
            .map_err(|_| format!("Could not read {}", file.name()))?;
        Ok(Some(PickedFile {
            name: file.name(),
            bytes: js_sys::Uint8Array::new(&buffer).to_vec(),
        }))
    })
}
