//! PDF CMS/PKCS#7 detached digital signing via incremental updates.
//!
//! [`sign_pdf_bytes_at`] never rewrites the original file: it copies the input bytes verbatim
//! and appends an incremental update (new objects, a cross-reference section with `/Prev`, and
//! a fresh `%%EOF`). Earlier signatures cover exactly the bytes they covered before, so a
//! dual-signed MFR keeps both signatures cryptographically valid.
//!
//! The update adds:
//! - a `/Type /Sig` value dictionary (`/Filter /Adobe.PPKLite`, `/SubFilter
//!   /adbe.pkcs7.detached`, `/ByteRange`, `/Contents`, `/M`, optional `/Reason` & `/Location`),
//! - a visible appearance Form XObject at [`PdfSignRequest::rect`],
//! - a merged signature field / widget annotation, and
//! - updated page `/Annots`, AcroForm `/Fields` and `/SigFlags 3`.
//!
//! The `/Contents` CMS `SignedData` is hand-encoded DER: SHA-256 digest algorithm, detached
//! `id-data` content, the signer's leaf certificate, and signed attributes `contentType`,
//! `signingTime`, `messageDigest` and ESS `signingCertificateV2`.
//!
//! Only classic cross-reference tables are read (what `pdf-writer` emits). Cross-reference
//! streams, object streams and encrypted documents are rejected with [`SignError::Pdf`].

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Datelike, Utc};
use sha2::{Digest, Sha256};

use crate::x509::{oid, Der};
use crate::{
    der_tlv, KeyAlgorithm, PdfSignRequest, Pin, Result, SignError, SigningCertificate,
    SmartCardProvider,
};

/// Bytes reserved for the DER CMS blob beyond the certificate itself (signed attributes,
/// SignerInfo framing and up to an RSA-4096 / ECDSA signature).
const CMS_OVERHEAD_RESERVE: usize = 4096;
/// Fixed-width `/ByteRange` placeholder, patched in place once offsets are known.
const BYTE_RANGE_PLACEHOLDER: &str = "[0 0000000000 0000000000 0000000000]";

/// Signs `pdf_bytes` with the certificate `request.cert_id` on `provider`, stamping the
/// signature time as `now`. See the [module docs](self) for the produced structure.
///
/// The PIN is consumed by value and handed to the provider exactly once; it is wiped when the
/// provider call returns (or when this function returns early on an error).
pub fn sign_pdf_bytes_at(
    pdf_bytes: &[u8],
    provider: &dyn SmartCardProvider,
    request: &PdfSignRequest,
    pin: Pin,
    now: DateTime<Utc>,
) -> Result<Vec<u8>> {
    let rect = request.rect;
    let coords = [rect.x_pt, rect.y_pt, rect.width_pt, rect.height_pt];
    if coords.iter().any(|v| !v.is_finite()) || rect.width_pt < 0.0 || rect.height_pt < 0.0 {
        return Err(pdf_err("signature rectangle must be finite with non-negative size"));
    }
    let visible = rect.width_pt > 0.0 && rect.height_pt > 0.0;

    let cert = provider
        .list_signing_certificates()?
        .into_iter()
        .find(|c| c.id == request.cert_id)
        .ok_or(SignError::NoSigningCertificate)?;
    let key_algorithm = cert.key_algorithm();
    if key_algorithm == KeyAlgorithm::Other {
        return Err(SignError::Certificate("unsupported certificate key algorithm".into()));
    }

    let doc = PdfDoc::load(pdf_bytes)?;
    if dict_get(&doc.trailer, b"Encrypt").is_some() {
        return Err(pdf_err("encrypted PDFs cannot be signed"));
    }
    let Some(&Obj::Ref(root_num, root_gen)) = dict_get(&doc.trailer, b"Root") else {
        return Err(pdf_err("trailer has no /Root reference"));
    };
    let Some(&Obj::Int(size)) = dict_get(&doc.trailer, b"Size") else {
        return Err(pdf_err("trailer has no /Size"));
    };
    let mut next_num = u32::try_from(size).map_err(|_| pdf_err("invalid trailer /Size"))?;
    let mut alloc = || {
        let n = next_num;
        next_num += 1;
        n
    };

    let mut catalog = doc.get_dict(root_num)?;
    let pages_root = dict_get(&catalog, b"Pages").ok_or_else(|| pdf_err("catalog has no /Pages"))?;
    let mut pages = Vec::new();
    doc.collect_pages(pages_root, 0, &mut pages)?;
    let &(page_num, page_gen) = pages.get(rect.page_index).ok_or_else(|| {
        pdf_err(&format!("page index {} out of range ({} pages)", rect.page_index, pages.len()))
    })?;

    // Objects whose updated versions go into the incremental section: num -> (gen, body).
    let mut updated: BTreeMap<u32, (u16, Vec<u8>)> = BTreeMap::new();

    // --- AcroForm / Fields --------------------------------------------------------------
    let (mut acroform, acroform_ref) = match dict_get(&catalog, b"AcroForm") {
        Some(&Obj::Ref(n, g)) => (doc.get_dict(n)?, Some((n, g))),
        Some(Obj::Dict(d)) => (d.clone(), None),
        Some(_) => return Err(pdf_err("malformed /AcroForm")),
        None => (Dict::new(), None),
    };
    let (mut fields, fields_ref) = match dict_get(&acroform, b"Fields") {
        Some(&Obj::Ref(n, g)) => match doc.get(n)? {
            Obj::Array(a) => (a, Some((n, g))),
            _ => return Err(pdf_err("AcroForm /Fields is not an array")),
        },
        Some(Obj::Array(a)) => (a.clone(), None),
        Some(_) => return Err(pdf_err("malformed AcroForm /Fields")),
        None => (Vec::new(), None),
    };
    let mut names = HashSet::new();
    let mut already_signed = false;
    for field in &fields {
        if let Ok(Obj::Dict(d)) = doc.resolve(field) {
            if let Some(Obj::Str(t)) = dict_get(&d, b"T") {
                names.insert(t.clone());
            }
            if matches!(dict_get(&d, b"FT"), Some(Obj::Name(n)) if n == b"Sig")
                && dict_get(&d, b"V").is_some()
            {
                already_signed = true;
            }
        }
    }
    if already_signed && !request.incremental {
        return Err(pdf_err(
            "document is already signed; an incremental update is required to preserve the existing signature",
        ));
    }
    let field_name = (1..)
        .map(|i| format!("Signature{i}").into_bytes())
        .find(|n| !names.contains(n))
        .expect("unbounded search finds a free name");

    let sig_num = alloc();
    let ap_num = visible.then(&mut alloc);
    let widget_num = alloc();

    fields.push(Obj::Ref(widget_num, 0));
    match fields_ref {
        Some((n, g)) => {
            updated.insert(n, (g, serialize(&Obj::Array(fields))));
        }
        None => dict_set(&mut acroform, b"Fields", Obj::Array(fields)),
    }
    dict_set(&mut acroform, b"SigFlags", Obj::Int(3));
    match acroform_ref {
        Some((n, g)) => {
            updated.insert(n, (g, serialize(&Obj::Dict(acroform))));
        }
        None => {
            dict_set(&mut catalog, b"AcroForm", Obj::Dict(acroform));
            updated.insert(root_num, (root_gen, serialize(&Obj::Dict(catalog))));
        }
    }

    // --- Page /Annots -------------------------------------------------------------------
    let mut page = doc.get_dict(page_num)?;
    let widget_ref = Obj::Ref(widget_num, 0);
    match dict_get(&page, b"Annots") {
        Some(&Obj::Ref(n, g)) => match doc.get(n)? {
            Obj::Array(mut a) => {
                a.push(widget_ref);
                updated.insert(n, (g, serialize(&Obj::Array(a))));
            }
            _ => return Err(pdf_err("page /Annots is not an array")),
        },
        Some(Obj::Array(a)) => {
            let mut a = a.clone();
            a.push(widget_ref);
            dict_set(&mut page, b"Annots", Obj::Array(a));
            updated.insert(page_num, (page_gen, serialize(&Obj::Dict(page))));
        }
        Some(_) => return Err(pdf_err("malformed page /Annots")),
        None => {
            dict_set(&mut page, b"Annots", Obj::Array(vec![widget_ref]));
            updated.insert(page_num, (page_gen, serialize(&Obj::Dict(page))));
        }
    }

    // --- New objects --------------------------------------------------------------------
    let reserve = cert.der_cert.len() + CMS_OVERHEAD_RESERVE;
    let sig = signature_dictionary(&cert, request, now, reserve);

    let mut widget = format!(
        "<< /Type /Annot /Subtype /Widget /FT /Sig /T {} /V {sig_num} 0 R /P {page_num} {page_gen} R",
        hex_string(&field_name)
    );
    if let Some(ap) = ap_num {
        let (x, y, w, h) = (rect.x_pt, rect.y_pt, rect.width_pt, rect.height_pt);
        widget += &format!(
            " /F 4 /Rect [{} {} {} {}] /AP << /N {ap} 0 R >> >>",
            num(x),
            num(y),
            num(x + w),
            num(y + h)
        );
    } else {
        widget += " /F 132 /Rect [0 0 0 0] >>";
    }

    // --- Assemble the incremental update ------------------------------------------------
    let mut out = Vec::with_capacity(pdf_bytes.len() + reserve * 2 + 4096);
    out.extend_from_slice(pdf_bytes);
    if !matches!(out.last(), Some(b'\n' | b'\r')) {
        out.push(b'\n');
    }
    let mut offsets: Vec<(u32, u16, usize)> = Vec::new();
    let mut write_obj = |out: &mut Vec<u8>, n: u32, g: u16, body: &[u8]| -> usize {
        offsets.push((n, g, out.len()));
        let header = format!("{n} {g} obj\n");
        out.extend_from_slice(header.as_bytes());
        let body_start = out.len();
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
        body_start
    };

    let sig_body_start = write_obj(&mut out, sig_num, 0, &sig.body);
    if let Some(ap) = ap_num {
        let lines = [
            format!("Digitally signed by {}", cert.subject_cn),
            format!("Date: {}", now.format("%Y.%m.%d %H:%M:%S UTC")),
        ];
        let body = appearance_stream(rect.width_pt, rect.height_pt, &lines);
        write_obj(&mut out, ap, 0, &body);
    }
    write_obj(&mut out, widget_num, 0, widget.as_bytes());
    for (&n, (g, body)) in &updated {
        write_obj(&mut out, n, *g, body);
    }

    let xref_offset = out.len();
    offsets.sort_unstable_by_key(|&(n, _, _)| n);
    out.extend_from_slice(b"xref\n");
    let mut i = 0;
    while i < offsets.len() {
        let mut j = i + 1;
        while j < offsets.len() && offsets[j].0 == offsets[j - 1].0 + 1 {
            j += 1;
        }
        out.extend_from_slice(format!("{} {}\n", offsets[i].0, j - i).as_bytes());
        for &(_, g, off) in &offsets[i..j] {
            out.extend_from_slice(format!("{off:010} {g:05} n\r\n").as_bytes());
        }
        i = j;
    }
    let mut trailer = Dict::new();
    dict_set(&mut trailer, b"Size", Obj::Int(i64::from(next_num)));
    dict_set(&mut trailer, b"Root", Obj::Ref(root_num, root_gen));
    for key in [&b"Info"[..], b"ID"] {
        if let Some(v) = dict_get(&doc.trailer, key) {
            dict_set(&mut trailer, key, v.clone());
        }
    }
    dict_set(&mut trailer, b"Prev", Obj::Int(doc.startxref as i64));
    out.extend_from_slice(b"trailer\n");
    out.extend_from_slice(&serialize(&Obj::Dict(trailer)));
    out.extend_from_slice(format!("\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes());

    // --- ByteRange, digest, CMS ---------------------------------------------------------
    let contents_start = sig_body_start + sig.contents_offset;
    let contents_end = contents_start + sig.contents_len;
    let byte_range = format!(
        "[0 {contents_start} {contents_end} {}]",
        out.len() - contents_end
    );
    let br_start = sig_body_start + sig.byte_range_offset;
    let br_slot = &mut out[br_start..br_start + BYTE_RANGE_PLACEHOLDER.len()];
    br_slot.fill(b' ');
    br_slot[..byte_range.len()].copy_from_slice(byte_range.as_bytes());

    let mut hasher = Sha256::new();
    hasher.update(&out[..contents_start]);
    hasher.update(&out[contents_end..]);
    let content_digest: [u8; 32] = hasher.finalize().into();

    let cms = build_cms(&cert, key_algorithm, &content_digest, now, |attrs_digest| {
        provider.sign_sha256_digest(&request.cert_id, pin, attrs_digest)
    })?;
    if cms.len() > reserve {
        return Err(pdf_err("CMS signature exceeds the reserved /Contents space"));
    }
    let hex = hex_upper(&cms);
    out[contents_start + 1..contents_start + 1 + hex.len()].copy_from_slice(hex.as_bytes());
    Ok(out)
}

fn pdf_err(msg: &str) -> SignError {
    SignError::Pdf(msg.to_string())
}

// =============================================================================================
// Signature dictionary & appearance
// =============================================================================================

struct SigDict {
    body: Vec<u8>,
    /// Offset of the `/ByteRange` placeholder within `body`.
    byte_range_offset: usize,
    /// Offset of the `<` opening the `/Contents` hex string within `body`.
    contents_offset: usize,
    /// Length of the `/Contents` hex string including both angle brackets.
    contents_len: usize,
}

fn signature_dictionary(
    cert: &SigningCertificate,
    request: &PdfSignRequest,
    now: DateTime<Utc>,
    reserve: usize,
) -> SigDict {
    let mut s = String::from(
        "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange ",
    );
    let byte_range_offset = s.len();
    s += BYTE_RANGE_PLACEHOLDER;
    s += " /Contents ";
    let contents_offset = s.len();
    s.push('<');
    s.extend(std::iter::repeat_n('0', reserve * 2));
    s.push('>');
    let contents_len = s.len() - contents_offset;
    s += &format!(" /M {}", text_string(&now.format("D:%Y%m%d%H%M%S+00'00'").to_string()));
    s += &format!(" /Name {}", text_string(&cert.subject_cn));
    if let Some(reason) = request.reason.as_deref().filter(|r| !r.is_empty()) {
        s += &format!(" /Reason {}", text_string(reason));
    }
    if let Some(location) = request.location.as_deref().filter(|l| !l.is_empty()) {
        s += &format!(" /Location {}", text_string(location));
    }
    s += " /Prop_Build << /App << /Name /MFR#20Studio >> /Filter << /Name /Adobe.PPKLite >> >> >>";
    SigDict {
        body: s.into_bytes(),
        byte_range_offset,
        contents_offset,
        contents_len,
    }
}

/// Builds the Form XObject (dictionary + stream) for the visible signature.
fn appearance_stream(width: f32, height: f32, lines: &[String]) -> Vec<u8> {
    const PAD: f32 = 2.0;
    const LEADING: f32 = 1.2;
    let widest = lines.iter().map(|l| helvetica_width(l)).max().unwrap_or(1).max(1) as f32;
    let by_width = (width - 2.0 * PAD).max(1.0) * 1000.0 / widest;
    let by_height = (height - 2.0 * PAD).max(1.0) / (lines.len() as f32 * LEADING);
    let size = by_width.min(by_height).min(10.0);
    let leading = size * LEADING;
    // Vertically center the text block; baseline sits ~0.8em below each line's top.
    let block = leading * lines.len() as f32;
    let top = height - ((height - block) / 2.0).max(PAD.min(height / 2.0));
    let mut content = format!(
        "q\n0 0 0 rg\nBT\n/F1 {} Tf\n{} TL\n{} {} Td\n",
        num(size),
        num(leading),
        num(PAD),
        num(top - size * 0.8)
    );
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            content += "T*\n";
        }
        content += &literal_string(&ascii_lossy(line));
        content += " Tj\n";
    }
    content += "ET\nQ";
    let mut out = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 {} {}] /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> >> /ProcSet [/PDF /Text] >> /Length {} >>\nstream\n",
        num(width),
        num(height),
        content.len()
    )
    .into_bytes();
    out.extend_from_slice(content.as_bytes());
    out.extend_from_slice(b"\nendstream");
    out
}

/// Helvetica advance widths (1/1000 em) for ASCII 32..=126.
const HELVETICA_WIDTHS: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, // ' '../
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, // 0..9
    278, 278, 584, 584, 584, 556, 1015, // :..@
    667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, // A..M
    722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, // N..Z
    278, 278, 278, 469, 556, 333, // [..`
    556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, // a..m
    556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, // n..z
    334, 260, 334, 584, // {..~
];

fn helvetica_width(s: &str) -> u32 {
    ascii_lossy(s)
        .bytes()
        .map(|b| u32::from(HELVETICA_WIDTHS[usize::from(b - 32)]))
        .sum()
}

/// Maps a string to printable ASCII (the appearance font is a WinAnsi base-14 font).
fn ascii_lossy(s: &str) -> String {
    s.chars().map(|c| if (' '..='~').contains(&c) { c } else { '?' }).collect()
}

/// Formats a coordinate with at most 3 decimals and no trailing zeros.
fn num(v: f32) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// A PDF literal string with `\`, `(` and `)` escaped.
fn literal_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('(');
    for c in s.chars() {
        if matches!(c, '\\' | '(' | ')') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push(')');
    out
}

/// A PDF text string: literal for printable ASCII, else UTF-16BE with BOM as hex.
fn text_string(s: &str) -> String {
    if s.chars().all(|c| (' '..='~').contains(&c)) {
        literal_string(s)
    } else {
        let mut bytes = vec![0xfe, 0xff];
        bytes.extend(s.encode_utf16().flat_map(u16::to_be_bytes));
        hex_string(&bytes)
    }
}

fn hex_string(bytes: &[u8]) -> String {
    format!("<{}>", hex_upper(bytes))
}

fn hex_upper(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[usize::from(b >> 4)] as char);
        s.push(HEX[usize::from(b & 0xf)] as char);
    }
    s
}

// =============================================================================================
// CMS SignedData (RFC 5652) — hand-encoded DER
// =============================================================================================

mod cms_oid {
    pub const DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x01];
    pub const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
    pub const SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
    pub const CONTENT_TYPE: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x03];
    pub const MESSAGE_DIGEST: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x04];
    pub const SIGNING_TIME: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x05];
    pub const SIGNING_CERTIFICATE_V2: &[u8] =
        &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x10, 0x02, 0x2f];
}

fn seq(parts: &[&[u8]]) -> Vec<u8> {
    der_tlv(0x30, &parts.concat())
}

fn oid_tlv(o: &[u8]) -> Vec<u8> {
    der_tlv(0x06, o)
}

fn attribute(attr_oid: &[u8], value: &[u8]) -> Vec<u8> {
    seq(&[&oid_tlv(attr_oid), &der_tlv(0x31, value)])
}

/// Returns the full DER encodings of `(issuer Name, serialNumber INTEGER)` of a certificate.
fn issuer_and_serial(cert_der: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut outer = Der::new(cert_der);
    let mut cert = Der::new(outer.read(0x30)?);
    let mut tbs = Der::new(cert.read(0x30)?);
    tbs.read_optional(0xa0)?;
    let (tag, _, serial) = tbs.read_any()?;
    if tag != 0x02 {
        return Err(SignError::Certificate("missing serial number".into()));
    }
    tbs.read(0x30)?;
    let (tag, _, issuer) = tbs.read_any()?;
    if tag != 0x30 {
        return Err(SignError::Certificate("missing issuer name".into()));
    }
    Ok((issuer.to_vec(), serial.to_vec()))
}

/// Builds a detached CMS `ContentInfo { SignedData }` over `content_digest`. `sign` receives
/// the SHA-256 digest of the DER `SignedAttributes` and returns the raw signature value.
fn build_cms(
    cert: &SigningCertificate,
    key_algorithm: KeyAlgorithm,
    content_digest: &[u8; 32],
    now: DateTime<Utc>,
    sign: impl FnOnce(&[u8; 32]) -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    let (issuer, serial) = issuer_and_serial(&cert.der_cert)?;
    let sha256_alg = seq(&[&oid_tlv(cms_oid::SHA256)]);
    let cert_hash: [u8; 32] = Sha256::digest(&cert.der_cert).into();

    let mut attrs = [
        attribute(cms_oid::CONTENT_TYPE, &oid_tlv(cms_oid::DATA)),
        attribute(cms_oid::SIGNING_TIME, &der_time(now)),
        attribute(cms_oid::MESSAGE_DIGEST, &der_tlv(0x04, content_digest)),
        // SigningCertificateV2 { certs SEQUENCE OF ESSCertIDv2 { certHash } } (sha256 default).
        attribute(
            cms_oid::SIGNING_CERTIFICATE_V2,
            &seq(&[&seq(&[&seq(&[&der_tlv(0x04, &cert_hash)])])]),
        ),
    ];
    // DER SET OF: elements sorted by encoding.
    attrs.sort();
    let attrs = attrs.concat();
    let attrs_digest: [u8; 32] = Sha256::digest(der_tlv(0x31, &attrs)).into();
    let signature = sign(&attrs_digest)?;

    let sig_alg = match key_algorithm {
        KeyAlgorithm::Ec => seq(&[&oid_tlv(oid::ECDSA_WITH_SHA256)]),
        _ => seq(&[&oid_tlv(oid::RSA_ENCRYPTION), &[0x05, 0x00]]),
    };
    let signer_info = seq(&[
        &der_tlv(0x02, &[1]),
        &seq(&[&issuer, &serial]),
        &sha256_alg,
        &der_tlv(0xa0, &attrs),
        &sig_alg,
        &der_tlv(0x04, &signature),
    ]);
    let signed_data = seq(&[
        &der_tlv(0x02, &[1]),
        &der_tlv(0x31, &sha256_alg),
        &seq(&[&oid_tlv(cms_oid::DATA)]),
        &der_tlv(0xa0, &cert.der_cert),
        &der_tlv(0x31, &signer_info),
    ]);
    Ok(seq(&[&oid_tlv(cms_oid::SIGNED_DATA), &der_tlv(0xa0, &signed_data)]))
}

/// UTCTime before 2050, GeneralizedTime after (RFC 5280 §4.1.2.5).
fn der_time(t: DateTime<Utc>) -> Vec<u8> {
    if t.year() < 2050 {
        der_tlv(0x17, t.format("%y%m%d%H%M%SZ").to_string().as_bytes())
    } else {
        der_tlv(0x18, t.format("%Y%m%d%H%M%SZ").to_string().as_bytes())
    }
}

// =============================================================================================
// Minimal PDF object model, parser and serializer
// =============================================================================================

type Dict = Vec<(Vec<u8>, Obj)>;

#[derive(Debug, Clone, PartialEq)]
enum Obj {
    Null,
    Bool(bool),
    Int(i64),
    /// Real number, kept as its original token for lossless re-serialization.
    Real(String),
    /// Decoded string bytes (re-serialized as a hex string).
    Str(Vec<u8>),
    /// Raw name bytes after `/` (escape sequences preserved).
    Name(Vec<u8>),
    Array(Vec<Obj>),
    Dict(Dict),
    Ref(u32, u16),
}

fn dict_get<'a>(d: &'a Dict, key: &[u8]) -> Option<&'a Obj> {
    d.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn dict_set(d: &mut Dict, key: &[u8], value: Obj) {
    match d.iter_mut().find(|(k, _)| k == key) {
        Some((_, v)) => *v = value,
        None => d.push((key.to_vec(), value)),
    }
}

fn serialize(obj: &Obj) -> Vec<u8> {
    let mut out = Vec::new();
    write_value(obj, &mut out);
    out
}

fn write_value(obj: &Obj, out: &mut Vec<u8>) {
    match obj {
        Obj::Null => out.extend_from_slice(b"null"),
        Obj::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Obj::Int(i) => out.extend_from_slice(i.to_string().as_bytes()),
        Obj::Real(r) => out.extend_from_slice(r.as_bytes()),
        Obj::Str(s) => out.extend_from_slice(hex_string(s).as_bytes()),
        Obj::Name(n) => {
            out.push(b'/');
            out.extend_from_slice(n);
        }
        Obj::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b' ');
                }
                write_value(item, out);
            }
            out.push(b']');
        }
        Obj::Dict(d) => {
            out.extend_from_slice(b"<<");
            for (k, v) in d {
                out.extend_from_slice(b" /");
                out.extend_from_slice(k);
                out.push(b' ');
                write_value(v, out);
            }
            out.extend_from_slice(b" >>");
        }
        Obj::Ref(n, g) => out.extend_from_slice(format!("{n} {g} R").as_bytes()),
    }
}

fn is_ws(b: u8) -> bool {
    matches!(b, 0 | b'\t' | b'\n' | 0x0c | b'\r' | b' ')
}

fn is_delim(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

const MAX_DEPTH: usize = 64;

struct Lexer<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self { data, pos }
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if is_ws(b) {
                self.pos += 1;
            } else if b == b'%' {
                while let Some(c) = self.peek() {
                    if c == b'\n' || c == b'\r' {
                        break;
                    }
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    /// Reads a run of regular characters (keyword or number token).
    fn token(&mut self) -> &'a [u8] {
        self.skip_ws();
        let start = self.pos;
        while let Some(b) = self.peek() {
            if is_ws(b) || is_delim(b) {
                break;
            }
            self.pos += 1;
        }
        &self.data[start..self.pos]
    }

    fn expect_keyword(&mut self, kw: &[u8]) -> Result<()> {
        if self.token() == kw {
            Ok(())
        } else {
            Err(pdf_err(&format!("expected `{}`", String::from_utf8_lossy(kw))))
        }
    }

    fn unsigned(&mut self) -> Result<u64> {
        let tok = self.token();
        std::str::from_utf8(tok)
            .ok()
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| pdf_err("expected an unsigned integer"))
    }

    fn value(&mut self, depth: usize) -> Result<Obj> {
        if depth > MAX_DEPTH {
            return Err(pdf_err("PDF object nesting too deep"));
        }
        self.skip_ws();
        let b = self.peek().ok_or_else(|| pdf_err("unexpected end of PDF data"))?;
        match b {
            b'/' => {
                self.pos += 1;
                let start = self.pos;
                while let Some(c) = self.peek() {
                    if is_ws(c) || is_delim(c) {
                        break;
                    }
                    self.pos += 1;
                }
                Ok(Obj::Name(self.data[start..self.pos].to_vec()))
            }
            b'(' => self.literal(),
            b'<' if self.data.get(self.pos + 1) == Some(&b'<') => {
                self.pos += 2;
                let mut dict = Dict::new();
                loop {
                    self.skip_ws();
                    match self.peek() {
                        Some(b'>') if self.data.get(self.pos + 1) == Some(&b'>') => {
                            self.pos += 2;
                            return Ok(Obj::Dict(dict));
                        }
                        Some(b'/') => {
                            let Obj::Name(key) = self.value(depth + 1)? else { unreachable!() };
                            let value = self.value(depth + 1)?;
                            dict_set(&mut dict, &key, value);
                        }
                        _ => return Err(pdf_err("malformed dictionary")),
                    }
                }
            }
            b'<' => {
                self.pos += 1;
                let mut digits = Vec::new();
                loop {
                    let c = self.peek().ok_or_else(|| pdf_err("unterminated hex string"))?;
                    self.pos += 1;
                    match c {
                        b'>' => break,
                        c if is_ws(c) => {}
                        c => digits.push(
                            (c as char).to_digit(16).ok_or_else(|| pdf_err("bad hex string"))? as u8,
                        ),
                    }
                }
                if digits.len() % 2 == 1 {
                    digits.push(0);
                }
                Ok(Obj::Str(digits.chunks(2).map(|p| (p[0] << 4) | p[1]).collect()))
            }
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_ws();
                    if self.peek() == Some(b']') {
                        self.pos += 1;
                        return Ok(Obj::Array(items));
                    }
                    items.push(self.value(depth + 1)?);
                }
            }
            b'0'..=b'9' | b'+' | b'-' | b'.' => {
                let tok = self.token();
                let text = std::str::from_utf8(tok).map_err(|_| pdf_err("bad number"))?;
                if text.contains('.') {
                    return Ok(Obj::Real(text.to_string()));
                }
                let n: i64 = text.parse().map_err(|_| pdf_err("bad number"))?;
                // `num gen R` indirect reference?
                if let (Ok(num), true) = (u32::try_from(n), b.is_ascii_digit()) {
                    let save = self.pos;
                    if let Ok(generation) = self.unsigned()
                        && self.token() == b"R"
                    {
                        let generation =
                            u16::try_from(generation).map_err(|_| pdf_err("bad generation"))?;
                        return Ok(Obj::Ref(num, generation));
                    }
                    self.pos = save;
                }
                Ok(Obj::Int(n))
            }
            _ => match self.token() {
                b"true" => Ok(Obj::Bool(true)),
                b"false" => Ok(Obj::Bool(false)),
                b"null" => Ok(Obj::Null),
                t => Err(pdf_err(&format!("unexpected token `{}`", String::from_utf8_lossy(t)))),
            },
        }
    }

    fn literal(&mut self) -> Result<Obj> {
        self.pos += 1; // '('
        let mut out = Vec::new();
        let mut depth = 1usize;
        loop {
            let c = self.peek().ok_or_else(|| pdf_err("unterminated string"))?;
            self.pos += 1;
            match c {
                b'(' => {
                    depth += 1;
                    out.push(c);
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(Obj::Str(out));
                    }
                    out.push(c);
                }
                b'\\' => {
                    let e = self.peek().ok_or_else(|| pdf_err("unterminated string"))?;
                    self.pos += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0c),
                        b'0'..=b'7' => {
                            let mut v = u32::from(e - b'0');
                            for _ in 0..2 {
                                match self.peek() {
                                    Some(d @ b'0'..=b'7') => {
                                        v = v * 8 + u32::from(d - b'0');
                                        self.pos += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(v as u8);
                        }
                        b'\r' => {
                            if self.peek() == Some(b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        other => out.push(other),
                    }
                }
                _ => out.push(c),
            }
        }
    }
}

/// A parsed PDF: merged classic cross-reference table and the newest trailer.
struct PdfDoc<'a> {
    data: &'a [u8],
    /// Object number -> (byte offset, generation) for in-use objects.
    xref: HashMap<u32, (usize, u16)>,
    trailer: Dict,
    /// Offset of the newest cross-reference section (the update's `/Prev`).
    startxref: usize,
}

impl<'a> PdfDoc<'a> {
    fn load(data: &'a [u8]) -> Result<Self> {
        if !data.starts_with(b"%PDF-") {
            return Err(pdf_err("not a PDF file (missing %PDF- header)"));
        }
        let pos = rfind(data, b"startxref").ok_or_else(|| pdf_err("missing startxref"))?;
        let mut lx = Lexer::new(data, pos + b"startxref".len());
        let startxref = usize::try_from(lx.unsigned()?).map_err(|_| pdf_err("bad startxref"))?;

        let mut doc = PdfDoc { data, xref: HashMap::new(), trailer: Dict::new(), startxref };
        let mut visited = HashSet::new();
        let mut next = Some(startxref);
        while let Some(offset) = next {
            if !visited.insert(offset) || offset >= data.len() {
                return Err(pdf_err("invalid or cyclic cross-reference offset"));
            }
            let trailer = doc.read_xref_section(offset)?;
            next = match dict_get(&trailer, b"Prev") {
                Some(&Obj::Int(p)) => Some(usize::try_from(p).map_err(|_| pdf_err("bad /Prev"))?),
                _ => None,
            };
            if doc.trailer.is_empty() {
                doc.trailer = trailer;
            }
        }
        Ok(doc)
    }

    /// Reads one `xref ... trailer << >>` section, adding entries not already known.
    fn read_xref_section(&mut self, offset: usize) -> Result<Dict> {
        let mut lx = Lexer::new(self.data, offset);
        let first = lx.token();
        if first != b"xref" {
            return Err(if first.iter().all(u8::is_ascii_digit) && !first.is_empty() {
                pdf_err("cross-reference streams are not supported; export with a classic xref table")
            } else {
                pdf_err("startxref does not point to a cross-reference table")
            });
        }
        loop {
            lx.skip_ws();
            if self.data[lx.pos..].starts_with(b"trailer") {
                lx.expect_keyword(b"trailer")?;
                return match lx.value(0)? {
                    Obj::Dict(d) => Ok(d),
                    _ => Err(pdf_err("malformed trailer")),
                };
            }
            let start = lx.unsigned()?;
            let count = lx.unsigned()?;
            for i in 0..count {
                let off = lx.unsigned()?;
                let generation = lx.unsigned()?;
                let kind = lx.token();
                let num = u32::try_from(start + i).map_err(|_| pdf_err("bad object number"))?;
                if kind == b"n" {
                    let entry = (
                        usize::try_from(off).map_err(|_| pdf_err("bad xref offset"))?,
                        u16::try_from(generation).map_err(|_| pdf_err("bad generation"))?,
                    );
                    self.xref.entry(num).or_insert(entry);
                } else if kind != b"f" {
                    return Err(pdf_err("malformed cross-reference entry"));
                }
            }
        }
    }

    /// Parses indirect object `num` (the object value only; stream data is ignored).
    fn get(&self, num: u32) -> Result<Obj> {
        let &(offset, _) = self
            .xref
            .get(&num)
            .ok_or_else(|| pdf_err(&format!("object {num} not found in cross-reference table")))?;
        if offset >= self.data.len() {
            return Err(pdf_err(&format!("object {num} offset out of range")));
        }
        let mut lx = Lexer::new(self.data, offset);
        if lx.unsigned()? != u64::from(num) {
            return Err(pdf_err(&format!("cross-reference offset for object {num} is wrong")));
        }
        lx.unsigned()?;
        lx.expect_keyword(b"obj")?;
        lx.value(0)
    }

    fn get_dict(&self, num: u32) -> Result<Dict> {
        match self.get(num)? {
            Obj::Dict(d) => Ok(d),
            _ => Err(pdf_err(&format!("object {num} is not a dictionary"))),
        }
    }

    fn resolve(&self, obj: &Obj) -> Result<Obj> {
        match obj {
            Obj::Ref(n, _) => self.get(*n),
            other => Ok(other.clone()),
        }
    }

    /// Depth-first walk of the page tree, collecting leaf page references in order.
    fn collect_pages(&self, node: &Obj, depth: usize, out: &mut Vec<(u32, u16)>) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(pdf_err("page tree too deep or cyclic"));
        }
        let &Obj::Ref(num, generation) = node else {
            return Err(pdf_err("page tree node is not an indirect reference"));
        };
        let dict = self.get_dict(num)?;
        let is_page = matches!(dict_get(&dict, b"Type"), Some(Obj::Name(t)) if t == b"Page");
        match dict_get(&dict, b"Kids") {
            Some(kids) if !is_page => {
                let Obj::Array(kids) = self.resolve(kids)? else {
                    return Err(pdf_err("page tree /Kids is not an array"));
                };
                for kid in &kids {
                    self.collect_pages(kid, depth + 1, out)?;
                }
            }
            _ => out.push((num, generation)),
        }
        Ok(())
    }
}

fn rfind(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).rposition(|w| w == needle)
}

// =============================================================================================
// Tests
// =============================================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{verify_p256_digest_signature, MockCertKind, MockSmartCardProvider, MOCK_PIN, MOCK_SUBJECT_CN};
    use crate::SignatureRect;
    use chrono::TimeZone;

    /// Builds a valid PDF 1.7 with a classic xref table, a nested page tree (3 pages) and an
    /// `/Info` dictionary — the same structure `pdf-writer` produces.
    fn fixture_pdf() -> Vec<u8> {
        let content = |text: &str| {
            let s = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
            format!("<< /Length {} >>\nstream\n{s}\nendstream", s.len())
        };
        let objects: Vec<String> = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R 9 0 R] /Count 3 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 7 0 R >> >> /Contents 4 0 R >>".into(),
            content("MEMORANDUM FOR RECORD"),
            "<< /Type /Page /Parent 9 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 7 0 R >> >> /Contents 6 0 R >>".into(),
            content("Page 2"),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>".into(),
            "<< /Producer (MFR Studio) /Title (Test \\(MFR\\) memo) >>".into(),
            "<< /Type /Pages /Parent 2 0 R /Kids [5 0 R 10 0 R] /Count 2 >>".into(),
            "<< /Type /Page /Parent 9 0 R /MediaBox [0 0 612 792] /Annots [] /Contents 6 0 R >>".into(),
        ];
        let mut out = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
        let mut offsets = Vec::new();
        for (i, body) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f\r\n", objects.len() + 1).as_bytes());
        for off in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n\r\n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R /Info 8 0 R /ID [<0123456789ABCDEF> <0123456789ABCDEF>] >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        out
    }

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 9, 14, 3, 22).unwrap()
    }

    fn request(card: &MockSmartCardProvider, page_index: usize, x: f32) -> PdfSignRequest {
        PdfSignRequest {
            cert_id: card.certificate(MockCertKind::Signature).id,
            rect: SignatureRect { page_index, x_pt: x, y_pt: 200.0, width_pt: 216.0, height_pt: 36.0 },
            reason: Some("I am the author of this memorandum".into()),
            location: Some("JBSA-Lackland, TX".into()),
            incremental: true,
        }
    }

    fn pin(s: &str) -> Pin {
        Pin::new(s.to_string())
    }

    fn sign(pdf: &[u8], card: &MockSmartCardProvider, req: &PdfSignRequest) -> Result<Vec<u8>> {
        sign_pdf_bytes_at(pdf, card, req, pin(MOCK_PIN), now())
    }

    /// All `(byte_range, contents_der)` pairs in document order.
    fn signatures(pdf: &[u8]) -> Vec<([usize; 4], Vec<u8>)> {
        let mut out = Vec::new();
        let mut from = 0;
        while let Some(rel) = pdf[from..].windows(11).position(|w| w == b"/ByteRange ") {
            let mut lx = Lexer::new(pdf, from + rel + 11);
            let Obj::Array(items) = lx.value(0).unwrap() else { panic!("ByteRange not array") };
            let br: Vec<usize> = items
                .iter()
                .map(|o| match o {
                    Obj::Int(i) => *i as usize,
                    _ => panic!("non-integer ByteRange"),
                })
                .collect();
            let br = [br[0], br[1], br[2], br[3]];
            let mut lx = Lexer::new(pdf, br[1]);
            let Obj::Str(contents) = lx.value(0).unwrap() else { panic!("Contents not string") };
            assert_eq!(lx.pos, br[2], "/Contents must span exactly the ByteRange gap");
            out.push((br, contents));
            from = from + rel + 11;
        }
        out
    }

    /// Fully verifies one embedded signature and returns the signed document prefix length.
    fn verify_signature(pdf: &[u8], br: [usize; 4], contents: &[u8], expected_cert: &[u8]) -> usize {
        assert_eq!(br[0], 0);
        assert_eq!(pdf[br[1]], b'<');
        assert_eq!(pdf[br[2] - 1], b'>');
        let covered_len = br[2] + br[3];
        assert!(covered_len <= pdf.len());
        let mut h = Sha256::new();
        h.update(&pdf[..br[1]]);
        h.update(&pdf[br[2]..covered_len]);
        let digest: [u8; 32] = h.finalize().into();

        // ContentInfo
        let (_, ci, full) = Der::new(contents).read_any().unwrap();
        assert!(contents[full.len()..].iter().all(|&b| b == 0), "only zero padding after CMS");
        let mut ci = Der::new(ci);
        assert_eq!(ci.read(0x06).unwrap(), cms_oid::SIGNED_DATA);
        let mut sd = Der::new(Der::new(ci.read(0xa0).unwrap()).read(0x30).unwrap());
        assert_eq!(sd.read(0x02).unwrap(), &[1]);
        let digest_algs = sd.read(0x31).unwrap();
        assert_eq!(Der::new(Der::new(digest_algs).read(0x30).unwrap()).read(0x06).unwrap(), cms_oid::SHA256);
        let mut encap = Der::new(sd.read(0x30).unwrap());
        assert_eq!(encap.read(0x06).unwrap(), cms_oid::DATA);
        assert!(encap.is_empty(), "detached signature must not carry eContent");
        let certs = sd.read(0xa0).unwrap();
        assert_eq!(certs, expected_cert, "leaf certificate embedded");
        let mut signers = Der::new(sd.read(0x31).unwrap());
        let mut si = Der::new(signers.read(0x30).unwrap());
        assert!(signers.is_empty());
        assert_eq!(si.read(0x02).unwrap(), &[1]);
        let (issuer, serial) = issuer_and_serial(expected_cert).unwrap();
        assert_eq!(si.read(0x30).unwrap(), [issuer, serial].concat());
        si.read(0x30).unwrap();
        let attrs = si.read(0xa0).unwrap();
        let mut found_digest = None;
        let mut attr_list = Der::new(attrs);
        let mut oids = Vec::new();
        while !attr_list.is_empty() {
            let mut a = Der::new(attr_list.read(0x30).unwrap());
            let o = a.read(0x06).unwrap();
            oids.push(o.to_vec());
            if o == cms_oid::MESSAGE_DIGEST {
                found_digest = Some(Der::new(a.read(0x31).unwrap()).read(0x04).unwrap().to_vec());
            }
        }
        assert_eq!(found_digest.as_deref(), Some(&digest[..]), "messageDigest matches ByteRange");
        for o in [cms_oid::CONTENT_TYPE, cms_oid::SIGNING_TIME, cms_oid::SIGNING_CERTIFICATE_V2] {
            assert!(oids.iter().any(|x| x == o));
        }
        assert_eq!(Der::new(si.read(0x30).unwrap()).read(0x06).unwrap(), oid::ECDSA_WITH_SHA256);
        let sig = si.read(0x04).unwrap();
        let attrs_digest: [u8; 32] = Sha256::digest(der_tlv(0x31, attrs)).into();
        assert!(verify_p256_digest_signature(expected_cert, &attrs_digest, sig), "CMS signature verifies");
        covered_len
    }

    fn field_names(pdf: &[u8]) -> Vec<Vec<u8>> {
        let doc = PdfDoc::load(pdf).unwrap();
        let Some(&Obj::Ref(root, _)) = dict_get(&doc.trailer, b"Root") else { panic!() };
        let catalog = doc.get_dict(root).unwrap();
        let Some(Obj::Dict(af)) = dict_get(&catalog, b"AcroForm") else { panic!("no AcroForm") };
        assert_eq!(dict_get(af, b"SigFlags"), Some(&Obj::Int(3)));
        let Some(Obj::Array(fields)) = dict_get(af, b"Fields") else { panic!() };
        fields
            .iter()
            .map(|f| {
                let Obj::Dict(d) = doc.resolve(f).unwrap() else { panic!() };
                assert_eq!(dict_get(&d, b"FT"), Some(&Obj::Name(b"Sig".to_vec())));
                let Some(Obj::Str(t)) = dict_get(&d, b"T") else { panic!() };
                t.clone()
            })
            .collect()
    }

    fn page_annots(pdf: &[u8], index: usize) -> Vec<Obj> {
        let doc = PdfDoc::load(pdf).unwrap();
        let Some(&Obj::Ref(root, _)) = dict_get(&doc.trailer, b"Root") else { panic!() };
        let catalog = doc.get_dict(root).unwrap();
        let mut pages = Vec::new();
        doc.collect_pages(dict_get(&catalog, b"Pages").unwrap(), 0, &mut pages).unwrap();
        let page = doc.get_dict(pages[index].0).unwrap();
        match dict_get(&page, b"Annots") {
            Some(Obj::Array(a)) => a.clone(),
            None => Vec::new(),
            other => panic!("unexpected annots {other:?}"),
        }
    }

    #[test]
    fn fixture_parses() {
        let pdf = fixture_pdf();
        let doc = PdfDoc::load(&pdf).unwrap();
        let catalog = doc.get_dict(1).unwrap();
        let mut pages = Vec::new();
        doc.collect_pages(dict_get(&catalog, b"Pages").unwrap(), 0, &mut pages).unwrap();
        assert_eq!(pages, vec![(3, 0), (5, 0), (10, 0)]);
        let info = doc.get_dict(8).unwrap();
        assert_eq!(dict_get(&info, b"Title"), Some(&Obj::Str(b"Test (MFR) memo".to_vec())));
    }

    #[test]
    fn single_signature() {
        let pdf = fixture_pdf();
        let card = MockSmartCardProvider::new();
        let cert = card.certificate(MockCertKind::Signature);
        let signed = sign(&pdf, &card, &request(&card, 0, 324.0)).unwrap();

        // Incremental: original bytes are untouched.
        assert!(signed.starts_with(&pdf));
        let update = String::from_utf8_lossy(&signed[pdf.len()..]).into_owned();
        assert!(update.ends_with("%%EOF\n"));
        assert!(update.contains(&format!("/Prev {}", PdfDoc::load(&pdf).unwrap().startxref)));
        for needle in [
            "/Type /Sig",
            "/Filter /Adobe.PPKLite",
            "/SubFilter /adbe.pkcs7.detached",
            "/M (D:20261209140322+00'00')",
            "/Reason (I am the author of this memorandum)",
            "/Location (JBSA-Lackland, TX)",
            "/FT /Sig",
            "/Rect [324 200 540 236]",
            "/BBox [0 0 216 36]",
            "/BaseFont /Helvetica",
            &format!("(Digitally signed by {MOCK_SUBJECT_CN}) Tj"),
            "(Date: 2026.12.09 14:03:22 UTC) Tj",
            "/Info 8 0 R",
            "/ID [<0123456789ABCDEF> <0123456789ABCDEF>]",
        ] {
            assert!(update.contains(needle), "missing `{needle}` in update:\n{update}");
        }

        let sigs = signatures(&signed);
        assert_eq!(sigs.len(), 1);
        let (br, contents) = &sigs[0];
        assert_eq!(verify_signature(&signed, *br, contents, &cert.der_cert), signed.len());

        assert_eq!(field_names(&signed), vec![b"Signature1".to_vec()]);
        assert_eq!(page_annots(&signed, 0).len(), 1);
        // Original Info and page content still reachable through the merged xref.
        let doc = PdfDoc::load(&signed).unwrap();
        assert!(matches!(doc.get(4), Ok(Obj::Dict(_))));
        assert_eq!(dict_get(&doc.trailer, b"Size"), Some(&Obj::Int(14)));
    }

    #[test]
    fn dual_signature_preserves_first_signature() {
        let pdf = fixture_pdf();
        let card = MockSmartCardProvider::new();
        let cert = card.certificate(MockCertKind::Signature);
        let once = sign(&pdf, &card, &request(&card, 0, 324.0)).unwrap();
        let mut second_req = request(&card, 0, 72.0);
        second_req.reason = None;
        second_req.location = None;
        let twice = sign(&once, &card, &second_req).unwrap();

        assert!(twice.starts_with(&once), "second signature appends, never rewrites");
        let sigs = signatures(&twice);
        assert_eq!(sigs.len(), 2);
        // First signature covers exactly the first-signed revision, second the whole file.
        assert_eq!(verify_signature(&twice, sigs[0].0, &sigs[0].1, &cert.der_cert), once.len());
        assert_eq!(verify_signature(&twice, sigs[1].0, &sigs[1].1, &cert.der_cert), twice.len());
        assert_eq!(sigs[0].0, signatures(&once)[0].0);

        assert_eq!(field_names(&twice), vec![b"Signature1".to_vec(), b"Signature2".to_vec()]);
        assert_eq!(page_annots(&twice, 0).len(), 2);
        let second_update = String::from_utf8_lossy(&twice[once.len()..]).into_owned();
        assert!(second_update.contains("/Rect [72 200 288 236]"));
        assert!(!second_update.contains("/Reason"));
        assert_eq!(rfind(&twice, b"%%EOF").unwrap() + 6, twice.len());
        assert_eq!(twice.windows(5).filter(|w| w == b"%%EOF").count(), 3);
    }

    #[test]
    fn signs_nested_page_with_existing_annots_array() {
        let pdf = fixture_pdf();
        let card = MockSmartCardProvider::new();
        let signed = sign(&pdf, &card, &request(&card, 2, 72.0)).unwrap();
        assert_eq!(page_annots(&signed, 2).len(), 1);
        assert!(page_annots(&signed, 0).is_empty());
        let sigs = signatures(&signed);
        verify_signature(&signed, sigs[0].0, &sigs[0].1, &card.certificate(MockCertKind::Signature).der_cert);
    }

    #[test]
    fn indirect_acroform_fields_and_annots_are_updated_in_place() {
        // Catalog references an indirect AcroForm whose /Fields and the page /Annots are
        // themselves indirect arrays.
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R /AcroForm 5 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots 4 0 R >>",
            "[]",
            "<< /Fields 6 0 R /DA (/Helv 0 Tf 0 g) >>",
            "[]",
        ];
        let mut pdf = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            offs.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj {o} endobj\n", i + 1).as_bytes());
        }
        let x = pdf.len();
        pdf.extend_from_slice(b"xref\n0 7\n0000000000 65535 f \n");
        for o in offs {
            pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(format!("trailer << /Size 7 /Root 1 0 R >>\nstartxref\n{x}\n%%EOF").as_bytes());

        let card = MockSmartCardProvider::new();
        let signed = sign(&pdf, &card, &request(&card, 0, 72.0)).unwrap();
        let doc = PdfDoc::load(&signed).unwrap();
        let Obj::Array(annots) = doc.get(4).unwrap() else { panic!() };
        let Obj::Array(fields) = doc.get(6).unwrap() else { panic!() };
        assert_eq!(annots.len(), 1);
        assert_eq!(annots, fields);
        let af = doc.get_dict(5).unwrap();
        assert_eq!(dict_get(&af, b"SigFlags"), Some(&Obj::Int(3)));
        assert_eq!(dict_get(&af, b"DA"), Some(&Obj::Str(b"/Helv 0 Tf 0 g".to_vec())));
        // Catalog itself did not need rewriting.
        assert!(!String::from_utf8_lossy(&signed[pdf.len()..]).contains("/Type /Catalog"));
        let sigs = signatures(&signed);
        verify_signature(&signed, sigs[0].0, &sigs[0].1, &card.certificate(MockCertKind::Signature).der_cert);
    }

    #[test]
    fn invisible_signature_when_rect_is_empty() {
        let pdf = fixture_pdf();
        let card = MockSmartCardProvider::new();
        let mut req = request(&card, 0, 0.0);
        req.rect.width_pt = 0.0;
        req.rect.height_pt = 0.0;
        let signed = sign(&pdf, &card, &req).unwrap();
        let update = String::from_utf8_lossy(&signed[pdf.len()..]).into_owned();
        assert!(update.contains("/Rect [0 0 0 0]"));
        assert!(!update.contains("/XObject"));
        let sigs = signatures(&signed);
        verify_signature(&signed, sigs[0].0, &sigs[0].1, &card.certificate(MockCertKind::Signature).der_cert);
    }

    #[test]
    fn non_incremental_request_refuses_to_resign() {
        let pdf = fixture_pdf();
        let card = MockSmartCardProvider::new();
        let mut req = request(&card, 0, 72.0);
        req.incremental = false;
        let once = sign(&pdf, &card, &req).unwrap();
        assert!(matches!(sign(&once, &card, &req), Err(SignError::Pdf(_))));
    }

    #[test]
    fn wrong_pin_fails_without_output() {
        let pdf = fixture_pdf();
        let card = MockSmartCardProvider::new();
        let req = request(&card, 0, 72.0);
        let r = sign_pdf_bytes_at(&pdf, &card, &req, pin("0000"), now());
        assert!(matches!(r, Err(SignError::InvalidPin)));
    }

    #[test]
    fn rejects_bad_inputs() {
        let pdf = fixture_pdf();
        let card = MockSmartCardProvider::new();
        assert!(matches!(sign(b"not a pdf", &card, &request(&card, 0, 72.0)), Err(SignError::Pdf(_))));
        assert!(matches!(sign(&pdf, &card, &request(&card, 3, 72.0)), Err(SignError::Pdf(_))));
        let mut req = request(&card, 0, 72.0);
        req.cert_id = card.certificate(MockCertKind::PivAuthentication).id;
        assert!(matches!(sign(&pdf, &card, &req), Err(SignError::NoSigningCertificate)));
        let mut req = request(&card, 0, 72.0);
        req.rect.width_pt = f32::NAN;
        assert!(matches!(sign(&pdf, &card, &req), Err(SignError::Pdf(_))));
        assert!(matches!(
            sign(&pdf, &MockSmartCardProvider::without_card(), &request(&card, 0, 72.0)),
            Err(SignError::NoTokenDetected)
        ));
        let truncated = &pdf[..pdf.len() - 30];
        assert!(sign(truncated, &card, &request(&card, 0, 72.0)).is_err());
    }

    #[test]
    fn signing_is_deterministic() {
        let pdf = fixture_pdf();
        let card = MockSmartCardProvider::new();
        let req = request(&card, 0, 72.0);
        assert_eq!(sign(&pdf, &card, &req).unwrap(), sign(&pdf, &card, &req).unwrap());
    }

    #[test]
    fn lexer_handles_pdf_syntax() {
        let src = b"<< /A [1 -2 3.5 .5 (a\\(b\\)\\n\\101) <48 65 6C6c6F> true null 12 0 R /N#20x] % c\n /B << >> >>";
        let Obj::Dict(d) = Lexer::new(src, 0).value(0).unwrap() else { panic!() };
        let Some(Obj::Array(a)) = dict_get(&d, b"A") else { panic!() };
        assert_eq!(
            a,
            &vec![
                Obj::Int(1),
                Obj::Int(-2),
                Obj::Real("3.5".into()),
                Obj::Real(".5".into()),
                Obj::Str(b"a(b)\nA".to_vec()),
                Obj::Str(b"Hello".to_vec()),
                Obj::Bool(true),
                Obj::Null,
                Obj::Ref(12, 0),
                Obj::Name(b"N#20x".to_vec()),
            ]
        );
        assert_eq!(dict_get(&d, b"B"), Some(&Obj::Dict(Vec::new())));
        let round = serialize(&Obj::Dict(d.clone()));
        assert_eq!(Lexer::new(&round, 0).value(0).unwrap(), Obj::Dict(d));
    }

    #[test]
    fn appearance_text_fits_and_escapes() {
        let ap = appearance_stream(100.0, 20.0, &["Digitally signed by O'NEIL (JR)".into(), "Date: é".into()]);
        let s = String::from_utf8_lossy(&ap);
        assert!(s.contains("(Digitally signed by O'NEIL \\(JR\\)) Tj"));
        assert!(s.contains("(Date: ?) Tj"));
        assert_eq!(text_string("Ramstein AB, Germany"), "(Ramstein AB, Germany)");
        assert_eq!(text_string("é"), "<FEFF00E9>");
    }
}
