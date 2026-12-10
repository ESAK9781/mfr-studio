//! Shared helpers for the workspace integration tests: golden fixtures, byte-level validators
//! for every export format, and CAC signing helpers driven by `MockSmartCardProvider`.
//!
//! Pure `std` only — no extra crates.

#![allow(dead_code)]

pub mod fixtures;

use mfr_core::MfrDocument;
use mfr_export::{ExportFormat, export_document, signature_rect_to_pdf_coords};
use mfr_layout::{
    ElementKind, LETTER_HEIGHT_PT, LETTER_WIDTH_PT, RenderedDocument, SignatureRole,
    layout_document,
};
use mfr_lint::{Diagnostic, Severity, lint_document};
use mfr_sign::mock::{MOCK_PIN, MockCertKind, MockSmartCardProvider};
use mfr_sign::{PdfSignRequest, Pin, SignatureRect, sign_pdf_bytes};

/// `true` when built with optimizations; timing budgets are strict only then.
pub const RELEASE: bool = !cfg!(debug_assertions);

// ---------------------------------------------------------------------------------------
// Lint + layout
// ---------------------------------------------------------------------------------------

/// Lints `doc` against its own layout metrics.
pub fn lint(doc: &MfrDocument) -> Vec<Diagnostic> {
    lint_document(doc, &mfr_layout::compute_layout_metrics(doc))
}

pub fn errors(diags: &[Diagnostic]) -> Vec<&Diagnostic> {
    diags.iter().filter(|d| d.severity == Severity::Error).collect()
}

pub fn assert_no_lint_errors(label: &str, doc: &MfrDocument) {
    let diags = lint(doc);
    let errs = errors(&diags);
    assert!(
        errs.is_empty(),
        "{label}: expected 0 AFH 33-337 lint errors, got {:?}",
        errs.iter().map(|d| (d.rule_id, &d.message)).collect::<Vec<_>>()
    );
}

/// Asserts the pagination invariants from SPEC §2.6: everything on the page, a numbered
/// continuation page 2+, and a signature block that is never alone on a continuation page.
pub fn assert_valid_pagination(label: &str, doc: &MfrDocument) -> RenderedDocument {
    let r = layout_document(doc);
    assert!(!r.pages.is_empty(), "{label}: layout produced no pages");
    assert_eq!(r.pages.len(), r.metrics.page_count, "{label}: page_count mismatch");
    assert!(
        !r.metrics.signature_orphaned,
        "{label}: signature block is orphaned on a continuation page"
    );
    assert!(
        (10.0..=12.0).contains(&r.metrics.font_size_pt),
        "{label}: font size {} outside the 10-12 pt auto-fit range",
        r.metrics.font_size_pt
    );

    let bottom_limit = LETTER_HEIGHT_PT - r.metrics.margins.bottom_pt + 0.5;
    for page in &r.pages {
        assert_eq!(page.width_pt, LETTER_WIDTH_PT);
        assert_eq!(page.height_pt, LETTER_HEIGHT_PT);
        assert_eq!(page.is_continuation, page.index > 0);
        assert!(!page.elements.is_empty(), "{label}: page {} is empty", page.index + 1);
        for e in &page.elements {
            assert!(e.x_pt >= 0.0 && e.x_pt + e.width_pt <= LETTER_WIDTH_PT + 0.5,
                "{label}: {:?} {:?} leaves the page horizontally", e.kind, e.text);
            assert!(e.baseline_y_pt <= bottom_limit && e.baseline_y_pt >= 0.0,
                "{label}: {:?} {:?} baseline {} breaks the bottom margin", e.kind, e.text, e.baseline_y_pt);
        }
        let has_number = page.elements.iter().any(|e| e.kind == ElementKind::PageNumber);
        let expect_number = page.index > 0 && (r.pages.len() >= 3 || doc.show_page_numbers_on_two_page);
        assert_eq!(has_number, expect_number, "{label}: page {} number presence", page.index + 1);

        let body_lines = page
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::ParagraphText | ElementKind::ParagraphLabel))
            .count();
        let has_sig = page.elements.iter().any(|e| {
            matches!(e.kind, ElementKind::SignatureBlock | ElementKind::JuniorSignatureBlock)
        });
        if page.index > 0 && has_sig {
            assert!(
                body_lines >= 2,
                "{label}: signature on page {} has only {body_lines} body lines (orphan)",
                page.index + 1
            );
        }
    }
    if doc.signature.is_some() || doc.dual_signature_left.is_some() {
        assert!(!r.signatures.is_empty(), "{label}: signature block has no signing rect");
        for s in &r.signatures {
            assert!(s.page_index < r.pages.len());
            assert!(s.width_pt > 0.0 && s.height_pt > 0.0);
        }
    }
    r
}

// ---------------------------------------------------------------------------------------
// Export validators
// ---------------------------------------------------------------------------------------

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).rposition(|w| w == needle)
}

fn count(hay: &[u8], needle: &[u8]) -> usize {
    hay.windows(needle.len()).filter(|w| *w == needle).count()
}

fn parse_usize(bytes: &[u8]) -> Option<usize> {
    std::str::from_utf8(bytes).ok()?.trim().parse().ok()
}

/// Structural PDF check: header, EOF marker, a classic xref table whose every offset lands on
/// the matching `N 0 obj`, and exactly `expected_pages` page objects (`0` skips the page count,
/// used for incrementally-updated signed PDFs that repeat the page objects they annotate).
pub fn assert_valid_pdf(label: &str, pdf: &[u8], expected_pages: usize) {
    assert!(pdf.starts_with(b"%PDF-1."), "{label}: missing PDF header");
    let tail = &pdf[pdf.len().saturating_sub(32)..];
    assert!(find(tail, b"%%EOF").is_some(), "{label}: missing %%EOF");

    let sx = rfind(pdf, b"startxref").unwrap_or_else(|| panic!("{label}: no startxref"));
    let after = &pdf[sx + 9..];
    let end = after.iter().position(|&b| b == b'%').unwrap_or(after.len());
    let xref_off = parse_usize(&after[..end]).unwrap_or_else(|| panic!("{label}: bad startxref"));
    assert!(pdf[xref_off..].starts_with(b"xref"), "{label}: startxref does not point at xref");

    // Classic xref table: one or more `start count` subsections (incremental updates add more).
    // Check every in-use entry of the section `startxref` points at.
    let table = std::str::from_utf8(&pdf[xref_off..]).unwrap_or_else(|_| panic!("{label}: xref not text"));
    let mut lines = table.lines();
    assert_eq!(lines.next(), Some("xref"));
    let mut checked = 0;
    while let Some(line) = lines.next() {
        if line.starts_with("trailer") {
            break;
        }
        let f: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(f.len(), 2, "{label}: bad xref subsection header {line:?}");
        let start: usize = f[0].parse().unwrap();
        let n: usize = f[1].parse().unwrap();
        for i in 0..n {
            let entry = lines.next().unwrap_or_else(|| panic!("{label}: truncated xref"));
            let e: Vec<&str> = entry.split_whitespace().collect();
            if e.len() == 3 && e[2] == "n" {
                let off: usize = e[0].parse().unwrap();
                let marker = format!("{} {} obj", start + i, e[1].parse::<u32>().unwrap());
                assert!(
                    pdf[off..].starts_with(marker.as_bytes()),
                    "{label}: xref entry {} -> {off} does not start with {marker:?}",
                    start + i
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 0, "{label}: empty xref section");
    if expected_pages == 0 {
        return;
    }

    // `/Type /Page` (not `/Pages`): count page objects.
    let mut pages = 0;
    for pat in [&b"/Type /Page"[..], &b"/Type/Page"[..]] {
        let mut from = 0;
        while let Some(rel) = find(&pdf[from..], pat) {
            let at = from + rel + pat.len();
            if pdf.get(at) != Some(&b's') {
                pages += 1;
            }
            from = at;
        }
    }
    assert_eq!(pages, expected_pages, "{label}: PDF page object count");
    assert!(find(pdf, b"/Times-Roman").is_some() || find(pdf, b"Times").is_some(), "{label}: Times font missing");
}

/// IEEE CRC-32 (needed to validate stored ZIP entries).
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn le16(b: &[u8], at: usize) -> usize {
    usize::from(u16::from_le_bytes([b[at], b[at + 1]]))
}

fn le32(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize
}

/// Parses a stored (uncompressed) ZIP via its central directory, verifying every CRC-32, and
/// returns `(name, bytes)` per entry.
pub fn read_zip(label: &str, zip: &[u8]) -> Vec<(String, Vec<u8>)> {
    assert!(zip.starts_with(b"PK\x03\x04"), "{label}: not a ZIP");
    let eocd = rfind(zip, b"PK\x05\x06").unwrap_or_else(|| panic!("{label}: no ZIP end record"));
    let entries = le16(zip, eocd + 10);
    let mut at = le32(zip, eocd + 16);
    let mut out = Vec::new();
    for _ in 0..entries {
        assert_eq!(&zip[at..at + 4], b"PK\x01\x02", "{label}: bad central directory entry");
        let method = le16(zip, at + 10);
        let crc = le32(zip, at + 16);
        let csize = le32(zip, at + 20);
        let usize_ = le32(zip, at + 24);
        let name_len = le16(zip, at + 28);
        let extra_len = le16(zip, at + 30);
        let comment_len = le16(zip, at + 32);
        let local = le32(zip, at + 42);
        let name = String::from_utf8(zip[at + 46..at + 46 + name_len].to_vec()).unwrap();
        assert_eq!(method, 0, "{label}: entry {name} is not stored");
        assert_eq!(csize, usize_);
        assert_eq!(&zip[local..local + 4], b"PK\x03\x04", "{label}: bad local header for {name}");
        let data_at = local + 30 + le16(zip, local + 26) + le16(zip, local + 28);
        let data = zip[data_at..data_at + csize].to_vec();
        assert_eq!(crc32(&data) as usize, crc, "{label}: CRC mismatch in {name}");
        out.push((name, data));
        at += 46 + name_len + extra_len + comment_len;
    }
    out
}

/// Minimal XML well-formedness check: balanced, properly nested tags.
pub fn assert_well_formed_xml(label: &str, xml: &str) {
    let mut stack: Vec<String> = Vec::new();
    let mut rest = xml;
    if rest.starts_with("<?xml") {
        rest = &rest[rest.find("?>").expect("xml declaration end") + 2..];
    }
    while let Some(lt) = rest.find('<') {
        rest = &rest[lt + 1..];
        let gt = rest.find('>').unwrap_or_else(|| panic!("{label}: unterminated tag"));
        let tag = &rest[..gt];
        rest = &rest[gt + 1..];
        if tag.starts_with('!') || tag.starts_with('?') || tag.ends_with('/') {
            continue;
        }
        if let Some(name) = tag.strip_prefix('/') {
            let open = stack.pop().unwrap_or_else(|| panic!("{label}: stray </{name}>"));
            assert_eq!(open, name.trim(), "{label}: mismatched </{name}>");
        } else {
            let name = tag.split_whitespace().next().unwrap();
            stack.push(name.to_string());
        }
    }
    assert!(stack.is_empty(), "{label}: unclosed tags {stack:?}");
}

pub fn assert_valid_docx(label: &str, docx: &[u8]) -> String {
    let entries = read_zip(label, docx);
    let get = |name: &str| -> &[u8] {
        &entries
            .iter()
            .find(|(n, _)| n == name)
            .unwrap_or_else(|| panic!("{label}: docx missing {name}"))
            .1
    };
    for part in ["[Content_Types].xml", "_rels/.rels", "word/document.xml"] {
        let xml = std::str::from_utf8(get(part)).unwrap_or_else(|_| panic!("{label}: {part} not UTF-8"));
        assert_well_formed_xml(&format!("{label}:{part}"), xml);
    }
    assert!(
        std::str::from_utf8(get("[Content_Types].xml")).unwrap().contains("wordprocessingml.document.main+xml"),
        "{label}: content types does not declare the main document part"
    );
    std::str::from_utf8(get("word/document.xml")).unwrap().to_string()
}

/// Exports `doc` to every format and validates the bytes. Returns the `.docx` text for callers
/// that want content assertions.
pub struct Exports {
    pub pdf: Vec<u8>,
    pub docx_xml: String,
    pub markdown: String,
    pub plaintext: String,
}

pub fn export_and_validate(label: &str, doc: &MfrDocument, pages: usize) -> Exports {
    let pdf = export_document(doc, ExportFormat::Pdf).unwrap_or_else(|e| panic!("{label}: pdf: {e}"));
    assert_valid_pdf(label, &pdf, pages);

    let docx = export_document(doc, ExportFormat::Docx).unwrap_or_else(|e| panic!("{label}: docx: {e}"));
    let docx_xml = assert_valid_docx(label, &docx);

    let md = export_document(doc, ExportFormat::Markdown).unwrap_or_else(|e| panic!("{label}: md: {e}"));
    let markdown = String::from_utf8(md).unwrap_or_else(|_| panic!("{label}: markdown not UTF-8"));
    assert!(!markdown.trim().is_empty(), "{label}: empty markdown");

    let txt = export_document(doc, ExportFormat::PlainText).unwrap_or_else(|e| panic!("{label}: txt: {e}"));
    let plaintext = String::from_utf8(txt).unwrap_or_else(|_| panic!("{label}: plaintext not UTF-8"));
    assert!(!plaintext.trim().is_empty(), "{label}: empty plaintext");
    assert!(plaintext.is_ascii() || plaintext.chars().all(|c| c != '\u{0}'), "{label}: control chars in text");

    Exports { pdf, docx_xml, markdown, plaintext }
}

// ---------------------------------------------------------------------------------------
// CAC signing
// ---------------------------------------------------------------------------------------

pub fn pin() -> Pin {
    Pin::new(MOCK_PIN.to_string())
}

/// Builds the visible-signature request over the computed block of `role`
/// (top-left layout coordinates converted to PDF space), like the desktop app does.
pub fn sign_request(doc: &MfrDocument, cert_id: &str, role: SignatureRole) -> PdfSignRequest {
    let rendered = layout_document(doc);
    let rect = rendered
        .signatures
        .iter()
        .find(|s| s.role == role)
        .unwrap_or_else(|| panic!("no {role:?} signature rect"));
    let page_height = rendered.pages[rect.page_index].height_pt;
    let [llx, lly, urx, ury] = signature_rect_to_pdf_coords(rect, page_height);
    PdfSignRequest {
        cert_id: cert_id.to_string(),
        rect: SignatureRect {
            page_index: rect.page_index,
            x_pt: llx,
            y_pt: lly,
            width_pt: urx - llx,
            height_pt: ury - lly,
        },
        reason: Some("I am the author of this memorandum".into()),
        location: None,
        incremental: true,
    }
}

pub fn signing_cert_id(card: &MockSmartCardProvider) -> String {
    card.certificate(MockCertKind::Signature).id
}

/// `(byte_range, hex-decoded /Contents)` for every embedded signature, in file order.
pub fn embedded_signatures(pdf: &[u8]) -> Vec<([usize; 4], Vec<u8>)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(rel) = find(&pdf[from..], b"/ByteRange") {
        let open = from + rel + find(&pdf[from + rel..], b"[").unwrap();
        let close = open + find(&pdf[open..], b"]").unwrap();
        let nums: Vec<usize> = std::str::from_utf8(&pdf[open + 1..close])
            .unwrap()
            .split_whitespace()
            .map(|n| n.parse().unwrap())
            .collect();
        assert_eq!(nums.len(), 4, "ByteRange must have four numbers");
        let br = [nums[0], nums[1], nums[2], nums[3]];
        assert_eq!(pdf[br[1]], b'<', "ByteRange gap must start at the /Contents hex string");
        assert_eq!(pdf[br[2] - 1], b'>', "ByteRange gap must end at the /Contents hex string");
        let hex = &pdf[br[1] + 1..br[2] - 1];
        assert!(hex.len().is_multiple_of(2) && hex.iter().all(u8::is_ascii_hexdigit));
        let der: Vec<u8> = hex
            .chunks(2)
            .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap())
            .collect();
        out.push((br, der));
        from = close;
    }
    out
}

/// Validates one signed PDF: `expected` signatures, each with a DER CMS `ContentInfo` that embeds
/// the signer's certificate, a ByteRange covering everything except `/Contents`, and the last
/// signature covering the whole file.
pub fn assert_valid_signed_pdf(label: &str, pdf: &[u8], expected: usize, signer_der: &[u8]) {
    let sigs = embedded_signatures(pdf);
    assert_eq!(sigs.len(), expected, "{label}: signature count");
    assert_eq!(count(pdf, b"/adbe.pkcs7.detached"), expected, "{label}: SubFilter count");
    for (i, (br, der)) in sigs.iter().enumerate() {
        assert_eq!(br[0], 0);
        assert!(br[2] + br[3] <= pdf.len());
        assert_eq!(der[0], 0x30, "{label}: signature {i} CMS is not a DER SEQUENCE");
        assert!(find(der, signer_der).is_some(), "{label}: signature {i} omits the signer certificate");
    }
    let last = sigs.last().unwrap().0;
    assert_eq!(last[2] + last[3], pdf.len(), "{label}: last signature must cover the whole file");
    assert!(count(pdf, b"%%EOF") > expected, "{label}: each signature appends its own %%EOF");
}

/// Single CAC signature over the primary signature block.
pub fn sign_single(label: &str, doc: &MfrDocument, pdf: &[u8], card: &MockSmartCardProvider) -> Vec<u8> {
    let req = sign_request(doc, &signing_cert_id(card), SignatureRole::Primary);
    let signed = sign_pdf_bytes(pdf, card, &req, pin()).unwrap_or_else(|e| panic!("{label}: sign: {e}"));
    assert!(signed.starts_with(pdf), "{label}: signing must append, never rewrite");
    signed
}

/// Dual CAC signatures: junior (left margin) first, then the senior (4.5") block.
pub fn sign_dual(label: &str, doc: &MfrDocument, pdf: &[u8], card: &MockSmartCardProvider) -> Vec<u8> {
    let cert = signing_cert_id(card);
    let junior = sign_request(doc, &cert, SignatureRole::Junior);
    let once = sign_pdf_bytes(pdf, card, &junior, pin()).unwrap_or_else(|e| panic!("{label}: junior sign: {e}"));
    let senior = sign_request(doc, &cert, SignatureRole::Primary);
    let twice = sign_pdf_bytes(&once, card, &senior, pin()).unwrap_or_else(|e| panic!("{label}: senior sign: {e}"));
    assert!(twice.starts_with(&once), "{label}: second signature must append");
    assert!(once.starts_with(pdf));
    twice
}
