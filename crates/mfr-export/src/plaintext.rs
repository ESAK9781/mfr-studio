//! AFH 33-337 plain-text exporter (78-column fixed-width) and proportional-font
//! clipboard formatter for pasting cleanly into email or Word.

use mfr_core::{
    DateFormat, DocumentKind, IndorsementBlock, LetterheadMode, MfrDocument, Paragraph,
    SignatureBlock, compute_paragraph_labels, format_date,
};
use mfr_layout::LayoutMetrics;

use crate::{
    ExportFormat, Exporter, Result, explanatory_header, extract_last_name,
    format_attachment_description, format_attention_line, format_ordinal,
    format_reference_citation, format_subject_with_suspense, index_to_alpha,
};

/// Standard 78-column fixed-width line width (6.5" printable width at 12 pitch).
pub const LINE_WIDTH: usize = 78;

/// 4.5" from left edge (= 3.5" from 1.0" left margin = 42 columns at 12 pitch).
pub const SIGNATURE_COL: usize = 42;

/// Maximum width of the junior (left-margin) dual signature block, leaving a 4-space gutter.
const DUAL_LEFT_WIDTH: usize = SIGNATURE_COL - 4;

/// Maximum width of the primary (right-side) signature block.
const SIG_RIGHT_WIDTH: usize = LINE_WIDTH - SIGNATURE_COL;

/// Column stops for each of the 7 AFH 33-337 paragraph depths (`0..=6`) so each
/// subparagraph label aligns directly under the first character of its parent text.
const DEPTH_INDENTS: [usize; 7] = [0, 4, 8, 13, 18, 21, 24];

/// Plain-text exporter preserving AFH 33-337 spacing, 78-column flush-left wrapping,
/// 7-level paragraph alignment, single/dual signatures, attachments, `cc:`, `DISTRIBUTION:`,
/// AFD, and all 6 [`DocumentKind`] variants.
pub struct PlainTextExporter;

impl PlainTextExporter {
    /// Renders `doc` to a formatted AFH 33-337 plain-text string.
    pub fn render(&self, doc: &MfrDocument) -> String {
        match doc.kind {
            DocumentKind::MfrExplanatoryNote => render_explanatory_note(doc),
            DocumentKind::MfrCompactNote => render_compact_note(doc),
            DocumentKind::MfrSeparatePage
            | DocumentKind::OfficialMemo
            | DocumentKind::InTurnMemo
            | DocumentKind::IndorsementMemo => render_standard_memo(doc),
        }
    }
}

impl Exporter for PlainTextExporter {
    fn format(&self) -> ExportFormat {
        ExportFormat::PlainText
    }

    fn export_bytes(&self, doc: &MfrDocument, _metrics: &LayoutMetrics) -> Result<Vec<u8>> {
        Ok(self.render(doc).into_bytes())
    }
}

/// Formats `doc` into clean, proportional-font-friendly plain text optimized for
/// pasting directly into email clients (Outlook, Gmail) or Microsoft Word without
/// brittle 78-column hard wraps or ASCII column padding.
pub fn export_clipboard_text(doc: &MfrDocument) -> String {
    match doc.kind {
        DocumentKind::MfrExplanatoryNote => render_clipboard_explanatory(doc),
        DocumentKind::MfrCompactNote => render_clipboard_compact(doc),
        DocumentKind::MfrSeparatePage
        | DocumentKind::OfficialMemo
        | DocumentKind::InTurnMemo
        | DocumentKind::IndorsementMemo => render_clipboard_standard(doc),
    }
}

// ---------------------------------------------------------------------------
// 78-column PlainTextExporter implementations
// ---------------------------------------------------------------------------

fn render_standard_memo(doc: &MfrDocument) -> String {
    let mut out = String::new();

    // Letterhead (Page 1 only, ComputerGenerated mode)
    if doc.letterhead.mode == LetterheadMode::ComputerGenerated {
        let dept = doc.letterhead.department_line.trim();
        let org = doc.letterhead.organization_line.trim();
        let mut emitted_letterhead = false;
        if !dept.is_empty() {
            out.push_str(&center_line(dept, LINE_WIDTH));
            out.push('\n');
            emitted_letterhead = true;
        }
        if !org.is_empty() {
            out.push_str(&center_line(org, LINE_WIDTH));
            out.push('\n');
            emitted_letterhead = true;
        }
        if emitted_letterhead {
            out.push('\n');
        }
    }

    // Date flush right
    let date_str = doc.formatted_date();
    out.push_str(&right_align_line(&date_str, LINE_WIDTH));
    out.push_str("\n\n");

    // MEMORANDUM FOR (2 spaces after label; col 16 for continuation lines)
    if let Some((first, rest)) = doc.memorandum_for.split_first() {
        out.push_str("MEMORANDUM FOR  ");
        out.push_str(first.trim());
        out.push('\n');
        for addr in rest {
            let trimmed = addr.trim();
            if !trimmed.is_empty() {
                out.push_str("                ");
                out.push_str(trimmed);
                out.push('\n');
            }
        }
        if doc.kind == DocumentKind::InTurnMemo {
            let already_has_in_turn = doc
                .memorandum_for
                .last()
                .is_some_and(|last| last.trim().eq_ignore_ascii_case("IN TURN"));
            if !already_has_in_turn {
                out.push_str("                IN TURN\n");
            }
        }
    }

    // ATTENTION: / ATTN: / THROUGH:
    if let Some(attn) = &doc.attention {
        let trimmed = attn.trim();
        if !trimmed.is_empty() {
            out.push_str("                ");
            out.push_str(&format_attention_line(trimmed));
            out.push('\n');
        }
    }

    // FROM: (omitted on MFR variants per AFH 33-337 p. 188)
    if !doc.kind.omits_from_line()
        && let Some(from) = &doc.from
    {
        let org = from.org_symbol.trim();
        if !org.is_empty() {
            out.push_str("\nFROM:  ");
            out.push_str(org);
            out.push('\n');
            if let Some(street) = &from.street_address {
                let s = street.trim();
                if !s.is_empty() {
                    out.push_str("       ");
                    out.push_str(s);
                    out.push('\n');
                }
            }
            if let Some(csz) = &from.city_state_zip {
                let c = csz.trim();
                if !c.is_empty() {
                    out.push_str("       ");
                    out.push_str(c);
                    out.push('\n');
                }
            }
        }
    }

    // SUBJECT: (2 spaces after label; continuation lines align under 1st char of subject at col 10)
    let subject = format_subject_with_suspense(doc);
    if !subject.is_empty() {
        out.push('\n');
        for line in wrap_hanging("SUBJECT:  ", 10, &subject, LINE_WIDTH) {
            out.push_str(&line);
            out.push('\n');
        }
    }

    // Reference: / References:
    push_references(&mut out, doc);

    // Body paragraphs (flush-left wrap on all continuation lines)
    push_paragraphs(&mut out, &doc.paragraphs);

    // Authority line (2nd line below last line of text, at col 42)
    if let Some(auth) = &doc.authority_line {
        let trimmed = auth.trim();
        if !trimmed.is_empty() {
            out.push('\n');
            let upper = trimmed.to_uppercase();
            for line in wrap_hanging(
                &" ".repeat(SIGNATURE_COL),
                SIGNATURE_COL,
                &upper,
                LINE_WIDTH,
            ) {
                out.push_str(&line);
                out.push('\n');
            }
        }
    }

    // Signature block(s) (5th line below last line of text or authority line)
    push_signature_blocks(
        &mut out,
        doc.dual_signature_left.as_ref(),
        doc.signature.as_ref(),
    );

    // Closing elements: Attachments, cc:, DISTRIBUTION:
    push_closing_elements(&mut out, doc);

    // Indorsements (for IndorsementMemo or whenever populated)
    for ind in &doc.indorsements {
        push_indorsement(&mut out, ind, doc.date_format);
    }

    // Optional Automated File Designator (AFD)
    push_afd(&mut out, doc);

    out
}

fn render_explanatory_note(doc: &MfrDocument) -> String {
    let mut out = String::new();

    // Header: `MEMO FOR RECORD` (or `MR ATTACHED` / `MR ON REVERSE`) flush left + short date flush right
    let header = explanatory_header(doc);
    let short_date = format_date(doc.date, DateFormat::MilitaryShort);
    out.push_str(&left_right_line(header, &short_date, LINE_WIDTH));
    out.push('\n');

    // Optional references
    push_references(&mut out, doc);

    // Body paragraphs
    push_paragraphs(&mut out, &doc.paragraphs);

    // Modified compact sign-off (omits full 3-line official block)
    if let Some(sig) = &doc.signature {
        let indent = " ".repeat(SIGNATURE_COL);
        if sig.electronic_signed_stamp {
            out.push_str("\n\n");
            out.push_str(&indent);
            out.push_str("//SIGNED//\n");
        } else {
            out.push_str("\n\n");
        }
        let name = sig.name_line.trim();
        if !name.is_empty() {
            for line in wrap_signature_line(name, SIG_RIGHT_WIDTH) {
                out.push_str(&indent);
                out.push_str(&line);
                out.push('\n');
            }
        }
        let office = sig.title_or_office_line.trim();
        if !office.is_empty() {
            for line in wrap_signature_line(office, SIG_RIGHT_WIDTH) {
                out.push_str(&indent);
                out.push_str(&line);
                out.push('\n');
            }
        }
    }

    push_closing_elements(&mut out, doc);
    push_afd(&mut out, doc);

    out
}

fn render_compact_note(doc: &MfrDocument) -> String {
    let mut out = String::new();

    // Short date without year per AFH 33-337 p. 188 (`19 Feb`)
    let short_day_mon = doc.date.format("%-d %b").to_string();
    let signoff = match &doc.signature {
        Some(sig) => {
            let last_name = extract_last_name(&sig.name_line);
            let stamp = if sig.electronic_signed_stamp {
                "//SIGNED// "
            } else {
                ""
            };
            if last_name.is_empty() {
                format!("{stamp}{short_day_mon}")
            } else {
                format!("{stamp}{last_name}, {short_day_mon}")
            }
        }
        None => short_day_mon,
    };

    let non_empty: Vec<&str> = doc
        .paragraphs
        .iter()
        .map(|p| p.text.trim())
        .filter(|t| !t.is_empty())
        .collect();

    if non_empty.is_empty() {
        out.push_str(&format!("MR:  ({signoff})\n"));
    } else if non_empty.len() == 1 {
        let combined = format!("{} ({signoff})", non_empty[0]);
        for line in wrap_flush_left("MR:  ", &combined, LINE_WIDTH) {
            out.push_str(&line);
            out.push('\n');
        }
    } else {
        for (idx, text) in non_empty.iter().enumerate() {
            if idx == 0 {
                for line in wrap_flush_left("MR:  ", text, LINE_WIDTH) {
                    out.push_str(&line);
                    out.push('\n');
                }
            } else if idx + 1 == non_empty.len() {
                out.push('\n');
                let combined = format!("{text} ({signoff})");
                for line in wrap_flush_left("", &combined, LINE_WIDTH) {
                    out.push_str(&line);
                    out.push('\n');
                }
            } else {
                out.push('\n');
                for line in wrap_flush_left("", text, LINE_WIDTH) {
                    out.push_str(&line);
                    out.push('\n');
                }
            }
        }
    }

    push_afd(&mut out, doc);
    out
}

fn push_references(out: &mut String, doc: &MfrDocument) {
    if doc.references.is_empty() {
        return;
    }

    out.push('\n');
    if doc.references.len() == 1 {
        let citation = format_reference_citation(&doc.references[0]);
        for line in wrap_hanging("Reference:  ", 12, &citation, LINE_WIDTH) {
            out.push_str(&line);
            out.push('\n');
        }
    } else {
        for (idx, item) in doc.references.iter().enumerate() {
            let letter = index_to_alpha(idx + 1);
            let citation = format_reference_citation(item);
            let prefix = if idx == 0 {
                format!("References:  ({letter}) ")
            } else {
                format!("             ({letter}) ")
            };
            let cont_indent = prefix.len();
            for line in wrap_hanging(&prefix, cont_indent, &citation, LINE_WIDTH) {
                out.push_str(&line);
                out.push('\n');
            }
        }
    }
}

fn push_paragraphs(out: &mut String, paragraphs: &[Paragraph]) {
    let labels = compute_paragraph_labels(paragraphs);
    for (p, lbl) in paragraphs.iter().zip(labels.iter()) {
        let text = p.text.trim();
        let depth_idx = (p.depth as usize).min(DEPTH_INDENTS.len() - 1);
        let indent = " ".repeat(DEPTH_INDENTS[depth_idx]);
        let prefix = if lbl.text.is_empty() {
            indent
        } else {
            format!("{indent}{}  ", lbl.text)
        };

        out.push('\n');
        if text.is_empty() {
            let trimmed_prefix = prefix.trim_end();
            if !trimmed_prefix.is_empty() {
                out.push_str(trimmed_prefix);
                out.push('\n');
            }
        } else {
            for line in wrap_flush_left(&prefix, text, LINE_WIDTH) {
                out.push_str(&line);
                out.push('\n');
            }
        }
    }
}

fn push_signature_blocks(
    out: &mut String,
    left: Option<&SignatureBlock>,
    right: Option<&SignatureBlock>,
) {
    if left.is_none() && right.is_none() {
        return;
    }

    let any_stamp = left.is_some_and(|s| s.electronic_signed_stamp)
        || right.is_some_and(|s| s.electronic_signed_stamp);

    // AFH 33-337 p. 170: Signature block starts on 5th line below last line of text
    // or authority line (4 blank lines; 3 blank lines + `//SIGNED//` line when stamped).
    if any_stamp {
        out.push_str("\n\n\n");
    } else {
        out.push_str("\n\n\n\n");
    }

    let left_lines = left
        .map(|s| format_signature_lines(s, DUAL_LEFT_WIDTH, any_stamp))
        .unwrap_or_default();
    let right_lines = right
        .map(|s| format_signature_lines(s, SIG_RIGHT_WIDTH, any_stamp))
        .unwrap_or_default();

    let total_rows = left_lines.len().max(right_lines.len());
    for i in 0..total_rows {
        let l = left_lines.get(i).map(String::as_str).unwrap_or("");
        let r = right_lines.get(i).map(String::as_str).unwrap_or("");
        if r.is_empty() {
            out.push_str(l);
        } else if l.is_empty() {
            out.push_str(&" ".repeat(SIGNATURE_COL));
            out.push_str(r);
        } else {
            out.push_str(l);
            let pad = SIGNATURE_COL.saturating_sub(l.chars().count()).max(2);
            out.push_str(&" ".repeat(pad));
            out.push_str(r);
        }
        out.push('\n');
    }
}

fn format_signature_lines(
    sig: &SignatureBlock,
    max_width: usize,
    reserve_stamp_row: bool,
) -> Vec<String> {
    let mut lines = Vec::new();
    if reserve_stamp_row {
        if sig.electronic_signed_stamp {
            lines.push("//SIGNED//".to_string());
        } else {
            lines.push(String::new());
        }
    }

    let name = sig.name_line.trim();
    if !name.is_empty() {
        lines.extend(wrap_signature_line(name, max_width));
    }

    let title = sig.title_or_office_line.trim();
    if !title.is_empty() {
        lines.extend(wrap_signature_line(title, max_width));
    }

    if let Some(org) = &sig.organization_line {
        let trimmed = org.trim();
        if !trimmed.is_empty() {
            lines.extend(wrap_signature_line(trimmed, max_width));
        }
    }

    lines
}

/// Wraps a single signature block line per AFH 33-337 p. 170:
/// overflow continuation lines indent under the 3rd character (2-space indent).
fn wrap_signature_line(text: &str, max_width: usize) -> Vec<String> {
    wrap_hanging("", 2, text, max_width)
}

fn push_closing_elements(out: &mut String, doc: &MfrDocument) {
    let mut emitted_after_sig = false;

    // Attachments: 3rd line below signature block (2 blank lines)
    if !doc.attachments.is_empty() {
        out.push_str("\n\n");
        if doc.attachments.len() == 1 {
            out.push_str("Attachment:\n");
            let desc = format_attachment_description(&doc.attachments[0]);
            for line in wrap_hanging("", 0, &desc, LINE_WIDTH) {
                out.push_str(&line);
                out.push('\n');
            }
        } else {
            out.push_str(&format!("{} Attachments:\n", doc.attachments.len()));
            for (idx, item) in doc.attachments.iter().enumerate() {
                let prefix = format!("{}. ", idx + 1);
                let desc = format_attachment_description(item);
                let cont = prefix.len();
                for line in wrap_hanging(&prefix, cont, &desc, LINE_WIDTH) {
                    out.push_str(&line);
                    out.push('\n');
                }
            }
        }
        emitted_after_sig = true;
    }

    // Courtesy copy (`cc:`): 2nd line below Attachments (1 blank line),
    // or 3rd line below signature block (2 blank lines) if no attachments.
    if !doc.courtesy_copies.is_empty() {
        if emitted_after_sig {
            out.push('\n');
        } else {
            out.push_str("\n\n");
        }
        out.push_str("cc:\n");
        for cc in &doc.courtesy_copies {
            let recip = cc.recipient.trim();
            if recip.is_empty() {
                continue;
            }
            let entry = match &cc.note {
                Some(note) if !note.trim().is_empty() => format!("{recip} {}", note.trim()),
                _ => recip.to_string(),
            };
            for line in wrap_hanging("", 2, &entry, LINE_WIDTH) {
                out.push_str(&line);
                out.push('\n');
            }
        }
        emitted_after_sig = true;
    }

    // DISTRIBUTION: 2nd line below Attachments/cc: (1 blank line),
    // or 3rd line below signature block (2 blank lines) if neither is present.
    let dist_entries: Vec<&str> = doc
        .distribution
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !dist_entries.is_empty() {
        if emitted_after_sig {
            out.push('\n');
        } else {
            out.push_str("\n\n");
        }
        out.push_str("DISTRIBUTION:\n");
        for entry in dist_entries {
            for line in wrap_hanging("", 2, entry, LINE_WIDTH) {
                out.push_str(&line);
                out.push('\n');
            }
        }
    }
}

fn push_indorsement(out: &mut String, ind: &IndorsementBlock, date_format: DateFormat) {
    // 3rd line below previous element (2 blank lines)
    out.push_str("\n\n");

    let ord = format_ordinal(ind.number);
    let left = if ind.office_symbol.trim().is_empty() {
        format!("{ord} Ind")
    } else {
        format!("{ord} Ind, {}", ind.office_symbol.trim())
    };
    let right = format_date(ind.date, date_format);
    out.push_str(&left_right_line(&left, &right, LINE_WIDTH));
    out.push('\n');

    let memo_for = ind.memorandum_for.trim();
    if !memo_for.is_empty() {
        out.push_str("\nMEMORANDUM FOR  ");
        out.push_str(memo_for);
        out.push('\n');
    }

    push_paragraphs(out, &ind.paragraphs);
    push_signature_blocks(out, None, ind.signature.as_ref());
}

fn push_afd(out: &mut String, doc: &MfrDocument) {
    if let Some(afd) = &doc.automated_file_designator {
        let trimmed = afd.trim();
        if !trimmed.is_empty() {
            out.push_str("\n\n");
            out.push_str(trimmed);
            out.push('\n');
        }
    }
}

// ---------------------------------------------------------------------------
// Clipboard formatter (proportional-font friendly for email / Word)
// ---------------------------------------------------------------------------

fn render_clipboard_standard(doc: &MfrDocument) -> String {
    let mut out = String::new();

    out.push_str(&doc.formatted_date());
    out.push_str("\n\n");

    if let Some((first, rest)) = doc.memorandum_for.split_first() {
        out.push_str("MEMORANDUM FOR  ");
        out.push_str(first.trim());
        out.push('\n');
        for addr in rest {
            let trimmed = addr.trim();
            if !trimmed.is_empty() {
                out.push_str("                ");
                out.push_str(trimmed);
                out.push('\n');
            }
        }
        if doc.kind == DocumentKind::InTurnMemo {
            let already_has_in_turn = doc
                .memorandum_for
                .last()
                .is_some_and(|last| last.trim().eq_ignore_ascii_case("IN TURN"));
            if !already_has_in_turn {
                out.push_str("                IN TURN\n");
            }
        }
    }

    if let Some(attn) = &doc.attention {
        let trimmed = attn.trim();
        if !trimmed.is_empty() {
            out.push_str(&format_attention_line(trimmed));
            out.push('\n');
        }
    }

    if !doc.kind.omits_from_line()
        && let Some(from) = &doc.from
    {
        let org = from.org_symbol.trim();
        if !org.is_empty() {
            out.push_str("\nFROM:  ");
            out.push_str(org);
            out.push('\n');
            if let Some(street) = &from.street_address {
                let s = street.trim();
                if !s.is_empty() {
                    out.push_str(s);
                    out.push('\n');
                }
            }
            if let Some(csz) = &from.city_state_zip {
                let c = csz.trim();
                if !c.is_empty() {
                    out.push_str(c);
                    out.push('\n');
                }
            }
        }
    }

    let subject = format_subject_with_suspense(doc);
    if !subject.is_empty() {
        out.push_str("\nSUBJECT:  ");
        out.push_str(&subject);
        out.push('\n');
    }

    if !doc.references.is_empty() {
        out.push('\n');
        if doc.references.len() == 1 {
            out.push_str("Reference:  ");
            out.push_str(&format_reference_citation(&doc.references[0]));
            out.push('\n');
        } else {
            out.push_str("References:\n");
            for (idx, item) in doc.references.iter().enumerate() {
                let letter = index_to_alpha(idx + 1);
                out.push_str(&format!(
                    "({letter}) {}\n",
                    format_reference_citation(item)
                ));
            }
        }
    }

    push_clipboard_paragraphs(&mut out, &doc.paragraphs);

    if let Some(auth) = &doc.authority_line {
        let trimmed = auth.trim();
        if !trimmed.is_empty() {
            out.push('\n');
            out.push_str(&trimmed.to_uppercase());
            out.push('\n');
        }
    }

    push_clipboard_signature(&mut out, doc.dual_signature_left.as_ref());
    push_clipboard_signature(&mut out, doc.signature.as_ref());

    if !doc.attachments.is_empty() {
        out.push('\n');
        if doc.attachments.len() == 1 {
            out.push_str("Attachment:\n");
            out.push_str(&format_attachment_description(&doc.attachments[0]));
            out.push('\n');
        } else {
            out.push_str(&format!("{} Attachments:\n", doc.attachments.len()));
            for (idx, item) in doc.attachments.iter().enumerate() {
                out.push_str(&format!(
                    "{}. {}\n",
                    idx + 1,
                    format_attachment_description(item)
                ));
            }
        }
    }

    if !doc.courtesy_copies.is_empty() {
        out.push_str("\ncc:\n");
        for cc in &doc.courtesy_copies {
            let recip = cc.recipient.trim();
            if recip.is_empty() {
                continue;
            }
            match &cc.note {
                Some(note) if !note.trim().is_empty() => {
                    out.push_str(&format!("{recip} {}\n", note.trim()));
                }
                _ => {
                    out.push_str(recip);
                    out.push('\n');
                }
            }
        }
    }

    let dist_entries: Vec<&str> = doc
        .distribution
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !dist_entries.is_empty() {
        out.push_str("\nDISTRIBUTION:\n");
        for entry in dist_entries {
            out.push_str(entry);
            out.push('\n');
        }
    }

    for ind in &doc.indorsements {
        out.push_str("\n---\n\n");
        let ord = format_ordinal(ind.number);
        let date_str = format_date(ind.date, doc.date_format);
        if ind.office_symbol.trim().is_empty() {
            out.push_str(&format!("{ord} Ind  ({date_str})\n"));
        } else {
            out.push_str(&format!(
                "{ord} Ind, {}  ({date_str})\n",
                ind.office_symbol.trim()
            ));
        }
        if !ind.memorandum_for.trim().is_empty() {
            out.push_str(&format!("MEMORANDUM FOR  {}\n", ind.memorandum_for.trim()));
        }
        push_clipboard_paragraphs(&mut out, &ind.paragraphs);
        push_clipboard_signature(&mut out, ind.signature.as_ref());
    }

    if let Some(afd) = &doc.automated_file_designator {
        let trimmed = afd.trim();
        if !trimmed.is_empty() {
            out.push('\n');
            out.push_str(trimmed);
            out.push('\n');
        }
    }

    out
}

fn render_clipboard_explanatory(doc: &MfrDocument) -> String {
    let mut out = String::new();
    let header = explanatory_header(doc);
    let short_date = format_date(doc.date, DateFormat::MilitaryShort);
    out.push_str(&format!("{header} — {short_date}\n"));

    push_clipboard_paragraphs(&mut out, &doc.paragraphs);

    if let Some(sig) = &doc.signature {
        out.push('\n');
        if sig.electronic_signed_stamp {
            out.push_str("//SIGNED//\n");
        }
        if !sig.name_line.trim().is_empty() {
            out.push_str(sig.name_line.trim());
            out.push('\n');
        }
        if !sig.title_or_office_line.trim().is_empty() {
            out.push_str(sig.title_or_office_line.trim());
            out.push('\n');
        }
    }

    out
}

fn render_clipboard_compact(doc: &MfrDocument) -> String {
    let short_day_mon = doc.date.format("%-d %b").to_string();
    let signoff = match &doc.signature {
        Some(sig) => {
            let last_name = extract_last_name(&sig.name_line);
            let stamp = if sig.electronic_signed_stamp {
                "//SIGNED// "
            } else {
                ""
            };
            if last_name.is_empty() {
                format!("{stamp}{short_day_mon}")
            } else {
                format!("{stamp}{last_name}, {short_day_mon}")
            }
        }
        None => short_day_mon,
    };

    let body: Vec<&str> = doc
        .paragraphs
        .iter()
        .map(|p| p.text.trim())
        .filter(|t| !t.is_empty())
        .collect();

    if body.is_empty() {
        format!("MR:  {signoff}\n")
    } else {
        format!("MR:  {}  ({signoff})\n", body.join("\n\n"))
    }
}

fn push_clipboard_paragraphs(out: &mut String, paragraphs: &[Paragraph]) {
    let labels = compute_paragraph_labels(paragraphs);
    for (p, lbl) in paragraphs.iter().zip(labels.iter()) {
        let text = p.text.trim();
        let tabs = "\t".repeat((p.depth as usize).min(6));
        out.push('\n');
        if lbl.text.is_empty() {
            out.push_str(&format!("{tabs}{text}\n"));
        } else {
            out.push_str(&format!("{tabs}{}  {text}\n", lbl.text));
        }
    }
}

fn push_clipboard_signature(out: &mut String, sig: Option<&SignatureBlock>) {
    let Some(sig) = sig else {
        return;
    };
    out.push_str("\n\n");
    if sig.electronic_signed_stamp {
        out.push_str("//SIGNED//\n");
    }
    if !sig.name_line.trim().is_empty() {
        out.push_str(sig.name_line.trim());
        out.push('\n');
    }
    if !sig.title_or_office_line.trim().is_empty() {
        out.push_str(sig.title_or_office_line.trim());
        out.push('\n');
    }
    if let Some(org) = &sig.organization_line {
        let trimmed = org.trim();
        if !trimmed.is_empty() {
            out.push_str(trimmed);
            out.push('\n');
        }
    }
}

// ---------------------------------------------------------------------------
// Low-level 78-column alignment and wrapping utilities
// ---------------------------------------------------------------------------

fn center_line(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        return text.to_string();
    }
    let left_pad = (width - len) / 2;
    format!("{}{}", " ".repeat(left_pad), text)
}

fn right_align_line(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        return text.to_string();
    }
    let left_pad = width - len;
    format!("{}{}", " ".repeat(left_pad), text)
}

fn left_right_line(left: &str, right: &str, width: usize) -> String {
    let left_len = left.chars().count();
    let right_len = right.chars().count();
    if left_len + right_len + 2 >= width {
        format!("{left}  {right}")
    } else {
        let gap = width - left_len - right_len;
        format!("{left}{}{right}", " ".repeat(gap))
    }
}

/// Wraps `text` starting with `first_prefix` on line 1, with ALL continuation lines
/// wrapping flush to the left margin (column 0) per AFH 33-337 p. 169.
pub(crate) fn wrap_flush_left(first_prefix: &str, text: &str, width: usize) -> Vec<String> {
    wrap_hanging(first_prefix, 0, text, width)
}

/// Wraps `text` starting with `first_prefix` on line 1, and indenting continuation lines
/// by `cont_indent` spaces. Preserves explicit `\n` line breaks inside `text`.
pub(crate) fn wrap_hanging(
    first_prefix: &str,
    cont_indent: usize,
    text: &str,
    width: usize,
) -> Vec<String> {
    let cont_prefix = " ".repeat(cont_indent);
    let mut result = Vec::new();
    let mut is_first_segment = true;

    for raw_line in text.split('\n') {
        let mut current = if is_first_segment {
            is_first_segment = false;
            first_prefix.to_string()
        } else {
            cont_prefix.clone()
        };
        let mut has_word = false;

        for word in raw_line.split_whitespace() {
            let word_len = word.chars().count();
            let current_len = current.chars().count();

            if !has_word {
                current.push_str(word);
                has_word = true;
            } else if current_len + 1 + word_len <= width {
                current.push(' ');
                current.push_str(word);
            } else {
                result.push(current.trim_end().to_string());
                current = cont_prefix.clone();
                current.push_str(word);
                has_word = true;
            }
        }

        if has_word || !current.trim().is_empty() {
            result.push(current.trim_end().to_string());
        } else if result.is_empty() {
            result.push(String::new());
        }
    }

    if result.is_empty() {
        result.push(first_prefix.trim_end().to_string());
    }

    result
}
