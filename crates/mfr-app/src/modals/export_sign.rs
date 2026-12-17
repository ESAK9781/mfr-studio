//! Unified Export modal and Smart Card / CAC signing flow (Tasker 15).
//!
//! * Formats: PDF, PDF + CAC signature, DOCX, Markdown, Plain Text, Clipboard.
//! * A pre-export Tongue & Quill banner offers "Auto-Fix Errors" / "Export Anyway".
//! * CAC signing: background certificate discovery (Subject CN / Issuer / Expiry), a masked
//!   PIN field held in [`mfr_sign::Pin`] (`Zeroizing<String>`) that is moved into the background
//!   signing job and wiped as soon as the smart card call returns. The PIN is never logged,
//!   formatted into messages, or persisted.
//! * File selection uses GPUI's `prompt_for_new_path`; all heavy work runs on
//!   `cx.background_executor()`.

#[cfg(not(target_family = "wasm"))]
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, FontWeight, IntoElement,
    KeyDownEvent, Render, SharedString, Window, actions, div, prelude::*, px,
};
use mfr_core::MfrDocument;
use mfr_export::{
    DocxExporter, Exporter, MarkdownExporter, PdfExporter, PlainTextExporter,
    export_clipboard_text, signature_rect_to_pdf_coords,
};
use mfr_layout::{SignatureRole, compute_layout_metrics, layout_document};
use mfr_lint::{Diagnostic, Severity, apply_all_safe_fixes, lint_document};
use mfr_sign::{
    Pin, PdfSignRequest, SignatureRect, SigningCertificate, SmartCardProvider, Zeroizing,
    default_provider, sign_pdf_bytes,
};

use crate::theme::{Theme, render_footer_hint, render_keycap};

actions!(mfr, [OpenExport]);

/// Longest PIN accepted by the masked input (CAC PINs are 6–8 digits). The buffer is
/// pre-allocated at this capacity so typing never reallocates (and never leaves stray copies).
const MAX_PIN_LEN: usize = 64;

// ---------------------------------------------------------------------------
// Export targets
// ---------------------------------------------------------------------------

/// Everything the Export modal can produce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportTarget {
    Pdf,
    PdfSigned,
    Docx,
    Markdown,
    PlainText,
    Clipboard,
}

impl ExportTarget {
    pub const ALL: [ExportTarget; 6] = [
        ExportTarget::Pdf,
        ExportTarget::PdfSigned,
        ExportTarget::Docx,
        ExportTarget::Markdown,
        ExportTarget::PlainText,
        ExportTarget::Clipboard,
    ];

    /// Targets offered on this platform: browsers cannot reach smart cards, so the web build
    /// has no CAC-signed PDF.
    pub fn available() -> impl Iterator<Item = ExportTarget> {
        Self::ALL
            .into_iter()
            .filter(|t| !(crate::platform::IS_WEB && t.is_signed()))
    }

    pub fn label(self) -> &'static str {
        match self {
            ExportTarget::Pdf => "PDF",
            ExportTarget::PdfSigned => "PDF + Sign with CAC",
            ExportTarget::Docx => "Word (.docx)",
            ExportTarget::Markdown => "Markdown (.md)",
            ExportTarget::PlainText => "Plain Text (.txt)",
            ExportTarget::Clipboard => "Copy to Clipboard",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            ExportTarget::Pdf => "Print-ready AFH 33-337 PDF",
            ExportTarget::PdfSigned => "PDF digitally signed with your CAC / PIV smart card",
            ExportTarget::Docx => "Editable Microsoft Word document",
            ExportTarget::Markdown => "Lightweight text with headings and lists",
            ExportTarget::PlainText => "Monospaced text, ready for email",
            ExportTarget::Clipboard => "Plain text copied straight to the clipboard",
        }
    }

    /// File extension (without dot), or `None` for the clipboard.
    pub fn extension(self) -> Option<&'static str> {
        match self {
            ExportTarget::Pdf | ExportTarget::PdfSigned => Some("pdf"),
            ExportTarget::Docx => Some("docx"),
            ExportTarget::Markdown => Some("md"),
            ExportTarget::PlainText => Some("txt"),
            ExportTarget::Clipboard => None,
        }
    }

    pub fn is_signed(self) -> bool {
        self == ExportTarget::PdfSigned
    }

    fn action_label(self) -> &'static str {
        match self {
            ExportTarget::PdfSigned => "Sign & Export",
            ExportTarget::Clipboard => "Copy",
            _ => "Export",
        }
    }
}

/// A file name derived from the subject (`Summary_of_Staff_Meeting.pdf`).
pub fn suggested_file_name(doc: &MfrDocument, target: ExportTarget) -> String {
    let mut stem = String::new();
    for ch in doc.subject.chars() {
        if ch.is_ascii_alphanumeric() {
            stem.push(ch);
        } else if !stem.ends_with('_') && !stem.is_empty() {
            stem.push('_');
        }
        if stem.len() >= 60 {
            break;
        }
    }
    let stem = stem.trim_end_matches('_');
    let stem = if stem.is_empty() { "MFR" } else { stem };
    match target.extension() {
        Some(ext) => format!("{stem}.{ext}"),
        None => stem.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Export / signing pipeline (pure, no GPUI — runs on the background executor)
// ---------------------------------------------------------------------------

/// Everything the background thread needs to CAC-sign an exported PDF.
pub struct SignJob {
    pub provider: Arc<dyn SmartCardProvider>,
    pub cert_id: String,
    pub role: SignatureRole,
    /// Consumed (and wiped) by the signing call.
    pub pin: Pin,
}

/// Builds the [`PdfSignRequest`] that places the visible signature over the computed
/// signature block of `role`, converting `mfr-layout`'s top-left coordinates to PDF space.
pub fn signature_request(
    doc: &MfrDocument,
    cert_id: &str,
    role: SignatureRole,
) -> Result<PdfSignRequest, String> {
    let rendered = layout_document(doc);
    let rect = rendered
        .signatures
        .iter()
        .find(|s| s.role == role)
        .ok_or_else(|| "Add a signature block before signing this document.".to_string())?;
    let page_height = rendered
        .pages
        .get(rect.page_index)
        .map_or(mfr_layout::LETTER_HEIGHT_PT, |p| p.height_pt);
    let [llx, lly, urx, ury] = signature_rect_to_pdf_coords(rect, page_height);
    Ok(PdfSignRequest {
        cert_id: cert_id.to_string(),
        rect: SignatureRect {
            page_index: rect.page_index,
            x_pt: llx,
            y_pt: lly,
            width_pt: urx - llx,
            height_pt: ury - lly,
        },
        reason: None,
        location: None,
        incremental: true,
    })
}

/// Renders `doc` as the file bytes for `target` (signing the PDF when `sign` is provided).
pub fn build_export_bytes(
    doc: &MfrDocument,
    target: ExportTarget,
    sign: Option<SignJob>,
) -> Result<Vec<u8>, String> {
    let metrics = compute_layout_metrics(doc);
    let bytes = match target {
        ExportTarget::Pdf | ExportTarget::PdfSigned => PdfExporter::new().export_bytes(doc, &metrics),
        ExportTarget::Docx => DocxExporter.export_bytes(doc, &metrics),
        ExportTarget::Markdown => MarkdownExporter.export_bytes(doc, &metrics),
        ExportTarget::PlainText => PlainTextExporter.export_bytes(doc, &metrics),
        ExportTarget::Clipboard => Ok(export_clipboard_text(doc).into_bytes()),
    }
    .map_err(|e| e.to_string())?;

    match (target, sign) {
        (ExportTarget::PdfSigned, Some(job)) => {
            let request = signature_request(doc, &job.cert_id, job.role)?;
            sign_pdf_bytes(&bytes, job.provider.as_ref(), &request, job.pin).map_err(|e| e.to_string())
        }
        (ExportTarget::PdfSigned, None) => Err("No signing certificate selected.".to_string()),
        _ => Ok(bytes),
    }
}

#[cfg(not(target_family = "wasm"))]
/// Exports and writes the file on whichever thread calls it.
fn export_to_path(
    doc: &MfrDocument,
    target: ExportTarget,
    sign: Option<SignJob>,
    path: &Path,
) -> Result<(), String> {
    let bytes = build_export_bytes(doc, target, sign)?;
    std::fs::write(path, bytes).map_err(|e| format!("Could not write {}: {e}", path.display()))
}

#[cfg(not(target_family = "wasm"))]
fn with_extension(mut path: PathBuf, target: ExportTarget) -> PathBuf {
    if let Some(ext) = target.extension()
        && path.extension().is_none()
    {
        path.set_extension(ext);
    }
    path
}

#[cfg(not(target_family = "wasm"))]
fn default_directory() -> PathBuf {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    home.map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

// ---------------------------------------------------------------------------
// Modal view
// ---------------------------------------------------------------------------

/// Events the modal sends to the owning workspace.
pub enum ExportModalEvent {
    Close,
    /// One-click Tongue & Quill fixes were applied; the workspace should adopt this document.
    DocumentChanged(Box<MfrDocument>),
}

enum CertState {
    Idle,
    Discovering,
    Found(Vec<SigningCertificate>),
    Failed(String),
}

enum Status {
    Working(String),
    Success(String),
    Error(String),
}

pub struct ExportSignModal {
    theme: Theme,
    document: MfrDocument,
    diagnostics: Vec<Diagnostic>,
    target: ExportTarget,
    /// The user chose "Export Anyway" despite Tongue & Quill errors.
    acknowledged: bool,
    provider: Arc<dyn SmartCardProvider>,
    certs: CertState,
    selected_cert: usize,
    signer_role: SignatureRole,
    pin: Pin,
    busy: bool,
    status: Option<Status>,
    focus_handle: FocusHandle,
}

impl EventEmitter<ExportModalEvent> for ExportSignModal {}

impl Focusable for ExportSignModal {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ExportSignModal {
    pub fn new(document: MfrDocument, theme: Theme, cx: &mut Context<Self>) -> Self {
        Self::with_provider(document, theme, Arc::from(default_provider()), cx)
    }

    pub fn with_provider(
        document: MfrDocument,
        theme: Theme,
        provider: Arc<dyn SmartCardProvider>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            theme,
            document,
            diagnostics: Vec::new(),
            target: ExportTarget::Pdf,
            acknowledged: false,
            provider,
            certs: CertState::Idle,
            selected_cert: 0,
            signer_role: SignatureRole::Primary,
            pin: new_pin(),
            busy: false,
            status: None,
            focus_handle: cx.focus_handle(),
        };
        this.relint();
        this
    }

    fn relint(&mut self) {
        let metrics = compute_layout_metrics(&self.document);
        self.diagnostics = lint_document(&self.document, &metrics);
    }

    fn errors(&self) -> Vec<&Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect()
    }

    fn has_dual_signature(&self) -> bool {
        self.document.dual_signature_left.is_some()
    }

    fn needs_pin(&self) -> bool {
        self.target.is_signed() && !self.provider.collects_pin_natively()
    }

    fn selected_certificate(&self) -> Option<&SigningCertificate> {
        match &self.certs {
            CertState::Found(certs) => certs.get(self.selected_cert),
            _ => None,
        }
    }

    fn can_export(&self) -> bool {
        if self.busy || (!self.errors().is_empty() && !self.acknowledged) {
            return false;
        }
        if self.target.is_signed() {
            return self.selected_certificate().is_some()
                && (!self.needs_pin() || !self.pin.is_empty());
        }
        true
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.pin = new_pin();
        cx.emit(ExportModalEvent::Close);
    }

    fn select_target(&mut self, target: ExportTarget, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.target = target;
        self.status = None;
        if target.is_signed() && matches!(self.certs, CertState::Idle) {
            self.discover_certificates(cx);
        }
        cx.notify();
    }

    /// Lists signing certificates on the smart card without blocking the UI.
    fn discover_certificates(&mut self, cx: &mut Context<Self>) {
        if matches!(self.certs, CertState::Discovering) {
            return;
        }
        self.certs = CertState::Discovering;
        let provider = self.provider.clone();
        let task = cx
            .background_executor()
            .spawn(async move { provider.list_signing_certificates() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.certs = match result {
                    Ok(certs) if certs.is_empty() => CertState::Failed(
                        "No valid digital signature certificate found on the card.".into(),
                    ),
                    Ok(certs) => CertState::Found(certs),
                    Err(e) => CertState::Failed(e.to_string()),
                };
                this.selected_cert = 0;
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn auto_fix(&mut self, cx: &mut Context<Self>) {
        let metrics = compute_layout_metrics(&self.document);
        let applied = apply_all_safe_fixes(&mut self.document, &metrics);
        self.relint();
        let remaining = self.errors().len();
        self.status = Some(if applied == 0 {
            Status::Error("No automatic fixes are available for the remaining errors.".into())
        } else if remaining == 0 {
            Status::Success(format!("Applied {applied} fix(es). The document is compliant."))
        } else {
            Status::Working(format!(
                "Applied {applied} fix(es); {remaining} error(s) need manual attention."
            ))
        });
        cx.emit(ExportModalEvent::DocumentChanged(Box::new(self.document.clone())));
        cx.notify();
    }

    fn export_anyway(&mut self, cx: &mut Context<Self>) {
        self.acknowledged = true;
        cx.notify();
        if self.can_export() {
            self.start_export(cx);
        }
    }

    fn start_export(&mut self, cx: &mut Context<Self>) {
        if !self.can_export() {
            return;
        }
        let target = self.target;

        if target == ExportTarget::Clipboard {
            cx.write_to_clipboard(ClipboardItem::new_string(export_clipboard_text(&self.document)));
            self.status = Some(Status::Success("Copied to clipboard.".into()));
            cx.notify();
            return;
        }

        let name = suggested_file_name(&self.document, target);
        #[cfg(target_family = "wasm")]
        {
            // Browser: build the bytes and hand them to the download manager.
            let result = build_export_bytes(&self.document, target, None).and_then(|bytes| {
                crate::platform::download(&name, crate::platform::mime_for(&name), &bytes)
            });
            self.status = Some(match result {
                Ok(_) => Status::Success(format!("Downloaded {name}.")),
                Err(e) => Status::Error(e),
            });
            cx.notify();
        }
        #[cfg(not(target_family = "wasm"))]
        {
            let picker = cx.prompt_for_new_path(&default_directory(), Some(&name));
            cx.spawn(async move |this, cx| {
                let chosen = match picker.await {
                    Ok(Ok(Some(path))) => Ok(with_extension(path, target)),
                    Ok(Ok(None)) | Err(_) => Err(None),
                    Ok(Err(e)) => Err(Some(format!("Could not open the save dialog: {e}"))),
                };
                this.update(cx, |this, cx| match chosen {
                    Ok(path) => this.run_export(path, cx),
                    Err(message) => {
                        this.status = message.map(Status::Error);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    #[cfg(not(target_family = "wasm"))]
    /// Exports (and signs) on the background executor and reports back.
    fn run_export(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let target = self.target;
        let document = self.document.clone();
        let signing = target.is_signed();
        let sign = if signing {
            let Some(cert) = self.selected_certificate() else {
                return;
            };
            Some(SignJob {
                provider: self.provider.clone(),
                cert_id: cert.id.clone(),
                role: self.signer_role,
                // Moved out of the UI state: the modal no longer holds the PIN while signing.
                pin: std::mem::replace(&mut self.pin, new_pin()),
            })
        } else {
            None
        };

        self.busy = true;
        self.status = Some(Status::Working(if signing {
            "Signing — approve any prompt from your smart card reader…".into()
        } else {
            "Exporting…".into()
        }));
        cx.notify();

        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let task = cx
            .background_executor()
            .spawn(async move { export_to_path(&document, target, sign, &path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                this.status = Some(match result {
                    Ok(()) if signing => Status::Success(format!("Signed and saved {file_name}.")),
                    Ok(()) => Status::Success(format!("Saved {file_name}.")),
                    Err(e) => Status::Error(e),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        match key {
            "escape" => return self.close(cx),
            "enter" => return self.start_export(cx),
            _ => {}
        }
        if !self.needs_pin() || self.busy {
            return;
        }
        let m = &event.keystroke.modifiers;
        if key == "backspace" {
            self.pin.pop();
        } else if !(m.control || m.platform || m.alt)
            && let Some(ch) = event.keystroke.key_char.as_deref()
            && ch.chars().all(|c| !c.is_control())
            && self.pin.len() + ch.len() <= MAX_PIN_LEN
        {
            self.pin.push_str(ch);
        } else {
            return;
        }
        cx.notify();
    }

    // ----- rendering helpers -----

    fn button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        primary: bool,
        enabled: bool,
    ) -> gpui::Stateful<gpui::Div> {
        let t = self.theme;
        let base = div()
            .id(id)
            .px_3()
            .py(px(5.0))
            .rounded_md()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .child(label.into());
        if !enabled {
            return base
                .text_color(t.text_muted)
                .bg(t.bg_panel)
                .border_1()
                .border_color(t.border_subtle())
                .opacity(0.5);
        }
        if primary {
            base.bg(t.accent)
                .text_color(t.on_accent)
                .cursor_pointer()
                .hover(|s| s.opacity(0.9))
        } else {
            base.bg(t.bg_elevated)
                .text_color(t.text_primary)
                .border_1()
                .border_color(t.border)
                .cursor_pointer()
                .hover(move |s| s.bg(t.bg_hover))
        }
    }

    fn render_formats(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        div()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .children(ExportTarget::available().map(|target| {
                let selected = self.target == target;
                div()
                    .id(SharedString::from(format!("export-{}", target.label())))
                    .px_3()
                    .py(px(9.0))
                    .rounded_md()
                    .border_1()
                    .border_color(if selected {
                        t.accent_border()
                    } else {
                        t.border_subtle()
                    })
                    .bg(if selected { t.accent_soft() } else { t.bg_panel })
                    .cursor_pointer()
                    .hover(move |s| {
                        if selected {
                            s
                        } else {
                            s.bg(t.bg_hover)
                        }
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if selected { t.accent } else { t.text_primary })
                                    .child(target.label()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(t.text_muted)
                                    .child(target.description()),
                            ),
                    )
                    .child(
                        div()
                            .w(px(14.0))
                            .h(px(14.0))
                            .rounded_full()
                            .border_1()
                            .border_color(if selected { t.accent } else { t.border })
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(selected, |dot| {
                                dot.child(div().w(px(7.0)).h(px(7.0)).rounded_full().bg(t.accent))
                            }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.select_target(target, cx)))
            }))
    }

    fn render_lint_banner(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let errors = self.errors();
        if errors.is_empty() {
            return None;
        }
        let t = self.theme;
        let count = errors.len();
        let headline = format!(
            "{count} Tongue & Quill error{} found (AFH 33-337)",
            if count == 1 { "" } else { "s" }
        );
        let details: Vec<String> = errors.iter().take(3).map(|d| d.message.clone()).collect();
        let more = count.saturating_sub(details.len());
        Some(
            div()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(t.error_border())
                .bg(t.error_soft())
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.error)
                        .child(headline),
                )
                .children(
                    details
                        .into_iter()
                        .map(|m| div().text_xs().text_color(t.text_primary).child(format!("• {m}"))),
                )
                .when(more > 0, |el| {
                    el.child(div().text_xs().text_color(t.text_muted).child(format!("…and {more} more")))
                })
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .pt(px(2.0))
                        .child(
                            self.button("auto-fix", "Auto-Fix Errors", true, !self.busy)
                                .on_click(cx.listener(|this, _, _, cx| this.auto_fix(cx))),
                        )
                        .child(
                            self.button(
                                "export-anyway",
                                if self.acknowledged { "Exporting with errors" } else { "Export Anyway" },
                                false,
                                !self.busy && !self.acknowledged,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.export_anyway(cx))),
                        ),
                ),
        )
    }

    fn render_cac_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let mut panel = div()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(t.border_subtle())
            .bg(t.bg_panel)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.text_muted)
                    .child(format!("SMART CARD · {}", self.provider.name())),
            );

        panel = match &self.certs {
            CertState::Idle | CertState::Discovering => panel.child(
                div().text_xs().text_color(t.text_muted).child("Searching for smart card certificates…"),
            ),
            CertState::Failed(message) => panel
                .child(div().text_xs().text_color(t.error).child(message.clone()))
                .child(
                    div().flex().child(
                        self.button("retry-discovery", "Retry", false, true).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.certs = CertState::Idle;
                                this.discover_certificates(cx);
                            },
                        )),
                    ),
                ),
            CertState::Found(certs) => panel.children(certs.iter().enumerate().map(|(i, cert)| {
                let selected = i == self.selected_cert;
                div()
                    .id(SharedString::from(format!("cert-{i}")))
                    .px_3()
                    .py(px(6.0))
                    .rounded_md()
                    .border_1()
                    .border_color(if selected {
                        t.accent_border()
                    } else {
                        t.border_subtle()
                    })
                    .bg(if selected { t.accent_soft() } else { t.bg_elevated })
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text_primary)
                            .child(cert.subject_cn.clone()),
                    )
                    .child(div().text_xs().text_color(t.text_muted).child(format!(
                        "Issuer: {} · Expires {}",
                        cert.issuer_cn,
                        cert.not_after.format("%d %b %Y")
                    )))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_cert = i;
                        cx.notify();
                    }))
            })),
        };

        if self.has_dual_signature() {
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .text_color(t.text_muted)
                    .child("Sign as")
                    .child(self.role_button("role-senior", "Senior (right)", SignatureRole::Primary, cx))
                    .child(self.role_button("role-junior", "Junior (left margin)", SignatureRole::Junior, cx)),
            );
        }

        if self.needs_pin() && self.selected_certificate().is_some() {
            let masked = "•".repeat(self.pin.chars().count());
            panel = panel.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_muted)
                            .child("SMART CARD PIN"),
                    )
                    .child(
                        div()
                            .h(px(30.0))
                            .px(px(10.0))
                            .flex()
                            .items_center()
                            .rounded_md()
                            .border_1()
                            .border_color(t.accent)
                            .bg(t.bg_input)
                            .text_sm()
                            .text_color(if masked.is_empty() {
                                t.text_muted
                            } else {
                                t.text_primary
                            })
                            .child(if masked.is_empty() {
                                "Type your PIN, then press Enter".to_string()
                            } else {
                                masked
                            }),
                    ),
            );
        } else if self.provider.collects_pin_natively() && self.selected_certificate().is_some() {
            panel = panel.child(
                div()
                    .text_xs()
                    .text_color(t.text_muted)
                    .child("macOS will ask for your PIN in a secure system dialog."),
            );
        }
        panel
    }

    fn role_button(
        &self,
        id: &'static str,
        label: &'static str,
        role: SignatureRole,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        self.button(id, label, self.signer_role == role, true)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.signer_role = role;
                cx.notify();
            }))
    }
}

fn new_pin() -> Pin {
    Zeroizing::new(String::with_capacity(MAX_PIN_LEN))
}

impl Render for ExportSignModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let status = self.status.as_ref().map(|s| match s {
            Status::Working(m) => (t.text_muted, m.clone()),
            Status::Success(m) => (t.success, m.clone()),
            Status::Error(m) => (t.error, m.clone()),
        });
        let can_export = self.can_export();
        let action_label = if self.busy { "Working…" } else { self.target.action_label() };

        div()
            .id("export-modal-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(t.backdrop())
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.on_key_down(event, cx)))
            .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
            .child(
                div()
                    .id("export-modal-dialog")
                    .w(px(540.0))
                    .max_h(px(720.0))
                    .rounded_lg()
                    .border_1()
                    .border_color(t.border_strong())
                    .bg(t.bg_elevated)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    // Header bar
                    .child(
                        div()
                            .px_4()
                            .py(px(10.0))
                            .bg(t.bg_panel)
                            .border_b_1()
                            .border_color(t.border_subtle())
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.text_primary)
                                            .child("Export & Sign"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(t.text_faint())
                                            .child("AFH 33-337"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("export-close")
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.8))
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                                    .child(render_keycap("Esc", t)),
                            ),
                    )
                    // Body
                    .child(
                        div()
                            .p_4()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .children(self.render_lint_banner(cx))
                            .child(self.render_formats(cx))
                            .when(self.target.is_signed(), |el| el.child(self.render_cac_panel(cx))),
                    )
                    // Footer bar
                    .child(
                        div()
                            .px_4()
                            .py(px(10.0))
                            .bg(t.bg_panel)
                            .border_t_1()
                            .border_color(t.border_subtle())
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .when_some(status, |el, (color, message)| {
                                        el.text_xs().text_color(color).child(message)
                                    })
                                    .when(self.status.is_none(), |el| {
                                        el.child(render_footer_hint("↵", action_label, t))
                                            .child(render_footer_hint("Esc", "Close", t))
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        self.button("export-cancel", "Close", false, !self.busy)
                                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                                    )
                                    .child(
                                        self.button("export-go", action_label, true, can_export)
                                            .on_click(cx.listener(|this, _, _, cx| this.start_export(cx))),
                                    ),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mfr_core::instantiate_template;
    use mfr_sign::mock::{MOCK_PIN, MockSmartCardProvider};

    fn signed_doc() -> MfrDocument {
        let mut doc = instantiate_template("mfr-meeting");
        doc.signature = Some(mfr_core::SignatureBlock {
            name_line: "BESTIN D. BLUE, Capt, USAF".into(),
            title_or_office_line: "ACSC/CCS".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });
        doc
    }

    #[test]
    fn file_names_come_from_the_subject() {
        let mut doc = MfrDocument::new_mfr("Summary of Staff Meeting (3/4)");
        assert_eq!(suggested_file_name(&doc, ExportTarget::Pdf), "Summary_of_Staff_Meeting_3_4.pdf");
        assert_eq!(suggested_file_name(&doc, ExportTarget::Docx), "Summary_of_Staff_Meeting_3_4.docx");
        doc.subject.clear();
        assert_eq!(suggested_file_name(&doc, ExportTarget::Markdown), "MFR.md");
    }

    #[test]
    fn every_file_target_produces_bytes() {
        let doc = signed_doc();
        for target in [ExportTarget::Pdf, ExportTarget::Docx, ExportTarget::Markdown, ExportTarget::PlainText] {
            let bytes = build_export_bytes(&doc, target, None).expect("export");
            assert!(!bytes.is_empty(), "{target:?}");
        }
        let pdf = build_export_bytes(&doc, ExportTarget::Pdf, None).unwrap();
        assert!(pdf.starts_with(b"%PDF"));
    }

    #[test]
    fn signature_request_targets_the_pdf_coordinate_space() {
        let doc = signed_doc();
        let req = signature_request(&doc, "abc", SignatureRole::Primary).unwrap();
        assert!(req.incremental);
        assert!(req.rect.width_pt > 0.0 && req.rect.height_pt > 0.0);
        assert!(req.rect.y_pt >= 0.0 && req.rect.y_pt + req.rect.height_pt <= 792.0);
        assert!(signature_request(&doc, "abc", SignatureRole::Junior).is_err());
    }

    #[test]
    fn unsigned_documents_cannot_be_signed() {
        let mut doc = signed_doc();
        doc.signature = None;
        assert!(signature_request(&doc, "abc", SignatureRole::Primary).is_err());
    }

    #[test]
    fn cac_signing_end_to_end_with_mock_card() {
        let doc = signed_doc();
        let provider: Arc<dyn SmartCardProvider> = Arc::new(MockSmartCardProvider::new());
        let cert = provider.list_signing_certificates().unwrap().remove(0);
        let job = |pin: &str| SignJob {
            provider: provider.clone(),
            cert_id: cert.id.clone(),
            role: SignatureRole::Primary,
            pin: Zeroizing::new(pin.to_string()),
        };

        let signed = build_export_bytes(&doc, ExportTarget::PdfSigned, Some(job(MOCK_PIN))).unwrap();
        let text = String::from_utf8_lossy(&signed);
        assert!(signed.starts_with(b"%PDF"));
        assert!(text.contains("/adbe.pkcs7.detached"));

        let err = build_export_bytes(&doc, ExportTarget::PdfSigned, Some(job("0000"))).unwrap_err();
        assert!(err.to_lowercase().contains("pin"), "{err}");

        let err = build_export_bytes(&doc, ExportTarget::PdfSigned, None).unwrap_err();
        assert!(err.contains("certificate"));
    }

    #[test]
    fn pin_buffer_is_preallocated_so_typing_never_reallocates() {
        let mut pin = new_pin();
        let ptr = pin.as_ptr();
        for _ in 0..MAX_PIN_LEN {
            pin.push('1');
        }
        assert_eq!(pin.as_ptr(), ptr);
    }

    #[test]
    fn extension_is_appended_only_when_missing() {
        assert_eq!(with_extension(PathBuf::from("a"), ExportTarget::Pdf), PathBuf::from("a.pdf"));
        assert_eq!(with_extension(PathBuf::from("a.pdf"), ExportTarget::Pdf), PathBuf::from("a.pdf"));
    }
}
