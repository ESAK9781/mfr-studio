//! AFH 33-337 plain-text exporter (78-column fixed-width) and proportional-font
//! clipboard formatter for pasting cleanly into email or Word.

use mfr_core::{
    DateFormat, DecisionBlock, DocumentKind, IndorsementBlock, LetterheadMode, MfrDocument,
    Paragraph, SignatureBlock, compute_paragraph_labels, format_date,
};
use mfr_layout::LayoutMetrics;

use crate::{
    ExportFormat, Exporter, Result, explanatory_header, extract_last_name,
    format_attachment_description, format_attention_line, format_ordinal,
    format_reference_citation, format_subject_with_suspense, index_to_alpha,
    memorandum_for_recipients, separate_page_indorsement_line, separate_page_indorsements,
};

/// Standard 78-column fixed-width line width (6.5" printable width at 12 pitch).
pub const LINE_WIDTH: usize = 78;

/// 4.5" from left edge (= 3.5" from 1.0" left margin = 42 columns at 12 pitch).
pub const SIGNATURE_COL: usize = 42;

/// Maximum width of the junior (left-margin) dual signature block, leaving a 4-space gutter.
const DUAL_LEFT_WIDTH: usize = SIGNATURE_COL - 4;

/// Nominal labels used to estimate indents when a depth is skipped (as in `mfr_layout`).
const NOMINAL_LABELS: [&str; 7] = ["1.", "a.", "(1)", "(a)", "1", "a", "[1]"];

/// Two-space separator between a paragraph label and its text.
const LABEL_SEPARATOR: &str = "  ";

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
            | DocumentKind::IndorsementMemo
            | DocumentKind::DecisionMemo => render_standard_memo(doc),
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
        | DocumentKind::IndorsementMemo
        | DocumentKind::DecisionMemo => render_clipboard_standard(doc),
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

    // MEMORANDUM FOR (2 spaces after label; col 16 for continuation lines; `RECORD` when
    // no recipient is given, as in the layout engine).
    let recipients = memorandum_for_recipients(doc);
    if let Some((first, rest)) = recipients.split_first() {
        out.push_str("MEMORANDUM FOR  ");
        out.push_str(first);
        out.push('\n');
        for addr in rest {
            out.push_str("                ");
            out.push_str(addr);
            out.push('\n');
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
        let org = from.org_symbol.trim().to_uppercase();
        if !org.is_empty() {
            out.push_str("\nFROM:  ");
            out.push_str(&org);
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

    // Authority line (2nd line below last line of text, at col 42 - or further left, with the
    // signature block, when a lone signer's long name line needs the room)
    if let Some(auth) = &doc.authority_line {
        let trimmed = auth.trim();
        if !trimmed.is_empty() {
            out.push('\n');
            let upper = trimmed.to_uppercase();
            let col = signature_col(doc.dual_signature_left.as_ref(), doc.signature.as_ref());
            for line in wrap_hanging(&" ".repeat(col), col, &upper, LINE_WIDTH) {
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
    let has_sig = doc.signature.is_some()
        || doc.dual_signature_left.is_some()
        || doc.authority_line.as_deref().is_some_and(|a| !a.trim().is_empty());

    // Closing elements: Attachments, cc:, DISTRIBUTION:, then the AFD, which closes the
    // basic memorandum ahead of any decision block or indorsement (as in the layout engine).
    push_closing_elements(&mut out, doc, has_sig);
    push_afd(&mut out, doc, has_sig);

    // Approver decision blocks (request / decision memorandums).
    let has_closing = has_closing_elements(doc);
    for (k, decision) in doc.decision_blocks.iter().enumerate() {
        push_decision_block(&mut out, doc, decision, k > 0 || has_closing);
    }

    // Indorsements (for IndorsementMemo or whenever populated); one that the layout engine
    // starts on a separate page gets a form feed and the p. 183 heading.
    let separate = separate_page_indorsements(doc);
    for (k, ind) in doc.indorsements.iter().enumerate() {
        push_indorsement(&mut out, doc, ind, separate.contains(&k));
    }

    out
}

/// `true` when the basic memorandum has attachments, `cc:`, `DISTRIBUTION:` or an AFD.
fn has_closing_elements(doc: &MfrDocument) -> bool {
    !doc.attachments.is_empty()
        || !doc.courtesy_copies.is_empty()
        || doc.distribution.iter().any(|d| !d.trim().is_empty())
        || doc
            .automated_file_designator
            .as_deref()
            .is_some_and(|a| !a.trim().is_empty())
}

/// One approver decision block: optional heading with the date flush right, the
/// `APPROVE / DISAPPROVE` line (a recorded decision is marked `[X]`), optional comments,
/// 4 blank signing lines, and the approver signature block at column 42. It starts on the
/// 3rd line below the closing elements (`after_closing`), else the 2nd line below the text.
fn push_decision_block(out: &mut String, doc: &MfrDocument, decision: &DecisionBlock, after_closing: bool) {
    out.push_str(if after_closing { "\n\n" } else { "\n" });
    let heading = decision.heading.as_deref().map(str::trim).unwrap_or("");
    let date = decision.date.map(|d| format_date(d, doc.date_format)).unwrap_or_default();
    if !heading.is_empty() || !date.is_empty() {
        out.push_str(&left_right_line(heading, &date, LINE_WIDTH));
        out.push_str("\n\n");
    }
    out.push_str(&decision_choice_line(decision));
    out.push('\n');
    if let Some(comments) = decision.comments_text() {
        out.push('\n');
        for line in wrap_hanging("Comments:  ", 11, comments, LINE_WIDTH) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    if let Some(sig) = &decision.signature {
        push_signature_blocks(out, None, Some(sig));
    }
}

/// `APPROVE / DISAPPROVE` with the recorded decision marked `[X]` (plain text has no underline).
pub(crate) fn decision_choice_line(decision: &DecisionBlock) -> String {
    let selected = decision.selected_choice();
    decision
        .style
        .choices()
        .iter()
        .enumerate()
        .map(|(i, c)| if selected == Some(i) { format!("[X] {c}") } else { (*c).to_string() })
        .collect::<Vec<_>>()
        .join(" / ")
}

fn render_explanatory_note(doc: &MfrDocument) -> String {
    let mut out = String::new();

    // Header: `MEMO FOR RECORD` (or `MR ATTACHED` / `MR ON REVERSE`) flush left + short date flush right
    // `MR ATTACHED` / `MR ON REVERSE` carry no date (p. 188).
    let header = explanatory_header(doc);
    if header == "MEMO FOR RECORD" {
        let short_date = format_date(doc.date, DateFormat::MilitaryShort);
        out.push_str(&left_right_line(header, &short_date, LINE_WIDTH));
    } else {
        out.push_str(header);
    }
    out.push('\n');

    // Optional references
    push_references(&mut out, doc);

    // Body paragraphs
    push_paragraphs(&mut out, &doc.paragraphs);

    // Last-name sign-off only (AFH 33-337 p. 188: "merely sign your last name after the last
    // word of the MR"), on the line immediately below the text at 4.5".
    push_note_signoff(&mut out, doc, None);

    let has_sig = doc.signature.is_some();
    push_closing_elements(&mut out, doc, has_sig);
    push_afd(&mut out, doc, has_sig);

    out
}

/// Note-MFR sign-off (AFH 33-337 p. 188): optional `//SIGNED//`, the last name immediately
/// below the text at column 42 (4.5"), then the optional compact-note `DD Mmm` date. A junior
/// (dual) signer signs on the same rows at the left margin.
fn push_note_signoff(out: &mut String, doc: &MfrDocument, date: Option<&str>) {
    let junior = doc.dual_signature_left.as_ref();
    let primary = doc.signature.as_ref();
    let stamp = |s: Option<&SignatureBlock>| {
        if s.is_some_and(|s| s.electronic_signed_stamp) { "//SIGNED//" } else { "" }.to_string()
    };
    let name = |s: Option<&SignatureBlock>| s.map(|s| extract_last_name(&s.name_line)).unwrap_or_default();
    let mut rows: Vec<(String, String)> = Vec::new();
    if junior.is_some_and(|s| s.electronic_signed_stamp) || primary.is_some_and(|s| s.electronic_signed_stamp) {
        rows.push((stamp(junior), stamp(primary)));
    }
    if junior.is_some() || primary.is_some() {
        rows.push((name(junior), name(primary)));
    }
    if let Some(date) = date {
        let for_junior = junior.is_some();
        let for_primary = primary.is_some() || junior.is_none();
        rows.push((
            if for_junior { date.to_string() } else { String::new() },
            if for_primary { date.to_string() } else { String::new() },
        ));
    }
    for (j, p) in rows {
        let mut line = j;
        if !p.is_empty() {
            let pad = SIGNATURE_COL.saturating_sub(line.chars().count()).max(usize::from(!line.is_empty()) * 2);
            line.push_str(&" ".repeat(pad));
            line.push_str(&p);
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
}

fn render_compact_note(doc: &MfrDocument) -> String {
    let mut out = String::new();

    let non_empty: Vec<&str> = doc
        .paragraphs
        .iter()
        .map(|p| p.text.trim())
        .filter(|t| !t.is_empty())
        .collect();

    // `MR:  text` wrapping flush left (AFH 33-337 p. 188).
    if non_empty.is_empty() {
        out.push_str("MR:\n");
    }
    for (idx, text) in non_empty.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let prefix = if idx == 0 { "MR:  " } else { "" };
        for line in wrap_flush_left(prefix, text, LINE_WIDTH) {
            out.push_str(&line);
            out.push('\n');
        }
    }

    // Last name and day/month date (`19 Feb`) below the text at 4.5", as in the layout.
    let short_day_mon = doc.date.format("%-d %b").to_string();
    push_note_signoff(&mut out, doc, Some(&short_day_mon));

    push_afd(&mut out, doc, true);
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
    // Each label aligns under the first character of its parent's text, computed from the
    // actual parent label so 2-digit labels (`10.`, `(10)`) still line up (as in the layout).
    let mut text_starts = [0usize; 7];
    let mut cursor = 0;
    for (d, nominal) in NOMINAL_LABELS.iter().enumerate() {
        cursor += nominal.len() + LABEL_SEPARATOR.len();
        text_starts[d] = cursor;
    }
    for (p, lbl) in paragraphs.iter().zip(labels.iter()) {
        let text = p.text.trim();
        let depth = usize::from(p.depth).min(6);
        let label_col = if depth == 0 { 0 } else { text_starts[depth - 1] };
        let indent = " ".repeat(label_col);
        let prefix = if lbl.text.is_empty() {
            indent
        } else {
            format!("{indent}{}{LABEL_SEPARATOR}", lbl.text)
        };
        text_starts[depth] = prefix.chars().count();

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
    let right_col = signature_col(left, right);
    let right_lines = right
        .map(|s| format_signature_lines(s, LINE_WIDTH - right_col, any_stamp))
        .unwrap_or_default();

    let total_rows = left_lines.len().max(right_lines.len());
    for i in 0..total_rows {
        let l = left_lines.get(i).map(String::as_str).unwrap_or("");
        let r = right_lines.get(i).map(String::as_str).unwrap_or("");
        if r.is_empty() {
            out.push_str(l);
        } else if l.is_empty() {
            out.push_str(&" ".repeat(right_col));
            out.push_str(r);
        } else {
            out.push_str(l);
            let pad = right_col.saturating_sub(l.chars().count()).max(2);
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
/// overflow continuation lines indent under the 3rd character (2-space indent),
/// keeping indivisible military tokens (`Lt Col`, `2d Lt`, `Brig Gen`, `, USAF`, `, DAF`) together.
fn wrap_signature_line(text: &str, max_width: usize) -> Vec<String> {
    // Words wider than the column (no break opportunity) are split so nothing ever spills
    // past the right margin or into the neighboring dual-signature column.
    let max_width = max_width.max(4);
    let cont_max = max_width.saturating_sub(2).max(2);
    let tokens = bind_plaintext_sig_tokens(text, cont_max);
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_len = 0usize;
    let push_line = |lines: &mut Vec<String>, cur: &mut String, cur_len: &mut usize| {
        lines.push(std::mem::take(cur));
        cur.push_str("  ");
        *cur_len = 2;
    };
    for word in tokens {
        let wlen = word.chars().count();
        let sep = usize::from(cur_len > 0 && !cur.trim().is_empty());
        if !cur.trim().is_empty() && cur_len + sep + wlen > max_width {
            push_line(&mut lines, &mut cur, &mut cur_len);
        }
        if !cur.trim().is_empty() {
            cur.push(' ');
            cur_len += 1;
        }
        for c in word.chars() {
            if cur_len >= max_width {
                push_line(&mut lines, &mut cur, &mut cur_len);
            }
            cur.push(c);
            cur_len += 1;
        }
    }
    if !cur.trim().is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

fn bind_plaintext_sig_tokens(text: &str, max_group_chars: usize) -> Vec<String> {
    const RANKS: &[&[&str]] = &[
        &["2d", "Lt"],
        &["1st", "Lt"],
        &["Lt", "Col"],
        &["Brig", "Gen"],
        &["Maj", "Gen"],
        &["Lt", "Gen"],
        &["Second", "Lieutenant"],
        &["First", "Lieutenant"],
        &["Lieutenant", "Colonel"],
        &["Brigadier", "General"],
        &["Major", "General"],
        &["Lieutenant", "General"],
    ];
    fn strip_p(s: &str) -> &str {
        s.trim_end_matches([',', '.', ';', ':'])
    }
    let raw: Vec<&str> = text.split_whitespace().collect();
    let mut groups: Vec<String> = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let mut matched = 0;
        for &phrase in RANKS {
            let n = phrase.len();
            if i + n <= raw.len()
                && (0..n).all(|k| {
                    let w = if k + 1 == n { strip_p(raw[i + k]) } else { raw[i + k] };
                    w.eq_ignore_ascii_case(phrase[k])
                })
            {
                let cand = raw[i..i + n].join(" ");
                if cand.chars().count() <= max_group_chars {
                    groups.push(cand);
                    matched = n;
                    break;
                }
            }
        }
        if matched > 0 {
            i += matched;
        } else {
            groups.push(raw[i].to_string());
            i += 1;
        }
    }
    let mut out: Vec<String> = Vec::with_capacity(groups.len());
    for g in groups {
        let is_branch = matches!(
            strip_p(&g).to_ascii_uppercase().as_str(),
            "USAF" | "USSF" | "USAFR" | "ANG" | "DAF" | "USA" | "USN" | "USMC" | "USCG"
                | "MC" | "DC" | "NC" | "BSC" | "MSC" | "CH"
        );
        let is_suffix = matches!(
            strip_p(&g).to_ascii_uppercase().as_str(),
            "JR" | "SR" | "II" | "III" | "IV" | "V"
        );
        if let Some(prev) = out.last_mut() {
            let bind = (prev.ends_with(',') && is_branch) || (!prev.ends_with(',') && is_suffix);
            if bind && prev.chars().count() + 1 + g.chars().count() <= max_group_chars {
                prev.push(' ');
                prev.push_str(&g);
                continue;
            }
        }
        out.push(g);
    }
    out
}

/// Column of a lone signature block and its authority line: 42 (4.5"), or further left when
/// the signer's name line would otherwise wrap before the right margin (AFH 33-337 p. 171).
fn signature_col(left: Option<&SignatureBlock>, right: Option<&SignatureBlock>) -> usize {
    match (left, right) {
        (None, Some(sig)) => {
            let name_len = sig.name_line.trim().chars().count();
            if SIGNATURE_COL + name_len > LINE_WIDTH {
                (LINE_WIDTH.saturating_sub(name_len)).min(SIGNATURE_COL)
            } else {
                SIGNATURE_COL
            }
        }
        _ => SIGNATURE_COL,
    }
}

/// Attachments, `cc:` and `DISTRIBUTION:`: the first one on the 3rd line below the
/// signature block (2nd line below the text when there is no signer), as in the layout.
fn push_closing_elements(out: &mut String, doc: &MfrDocument, has_sig: bool) {
    // With no signer the first closing element follows the text after one blank line.
    let mut emitted_after_sig = !has_sig;

    // Attachments: 3rd line below signature block (2 blank lines)
    if !doc.attachments.is_empty() {
        out.push_str(if emitted_after_sig { "\n" } else { "\n\n" });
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

fn push_indorsement(out: &mut String, doc: &MfrDocument, ind: &IndorsementBlock, separate_page: bool) {
    let right = format_date(ind.date, doc.date_format);
    if separate_page {
        // AFH 33-337 p. 183: a new page (form feed) and the separate-page heading.
        out.push_str("\u{c}\n");
        for line in wrap_flush_left("", &separate_page_indorsement_line(doc, ind), LINE_WIDTH) {
            out.push_str(&line);
            out.push('\n');
        }
        out.push('\n');
        out.push_str(&left_right_line(&ind.office_symbol.trim().to_uppercase(), &right, LINE_WIDTH));
        out.push('\n');
    } else {
        // 2nd line below the previous element (1 blank line, AFH 33-337 p. 182).
        out.push('\n');
        let ord = format_ordinal(ind.number);
        let left = if ind.office_symbol.trim().is_empty() {
            format!("{ord} Ind")
        } else {
            format!("{ord} Ind, {}", ind.office_symbol.trim().to_uppercase())
        };
        out.push_str(&left_right_line(&left, &right, LINE_WIDTH));
        out.push('\n');
    }

    let memo_for = ind.memorandum_for.trim();
    if !memo_for.is_empty() {
        out.push_str("\nMEMORANDUM FOR  ");
        out.push_str(memo_for);
        out.push('\n');
    }

    push_paragraphs(out, &ind.paragraphs);
    push_signature_blocks(out, None, ind.signature.as_ref());
}

/// AFD: 2nd line below the last closing element (1 blank line), or 3rd line
/// below the signature block when it directly follows the signature (as in the layout).
fn push_afd(out: &mut String, doc: &MfrDocument, has_sig: bool) {
    if let Some(afd) = &doc.automated_file_designator {
        let trimmed = afd.trim();
        if !trimmed.is_empty() {
            let prior = !doc.attachments.is_empty()
                || !doc.courtesy_copies.is_empty()
                || doc.distribution.iter().any(|d| !d.trim().is_empty());
            out.push_str(if prior || !has_sig { "\n" } else { "\n\n" });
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

    let recipients = memorandum_for_recipients(doc);
    if let Some((first, rest)) = recipients.split_first() {
        out.push_str("MEMORANDUM FOR  ");
        out.push_str(first);
        out.push('\n');
        for addr in rest {
            out.push_str("                ");
            out.push_str(addr);
            out.push('\n');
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

    // Aligned under the first addressee, as in the 78-column export.
    if let Some(attn) = &doc.attention {
        let trimmed = attn.trim();
        if !trimmed.is_empty() {
            out.push_str("                ");
            out.push_str(&format_attention_line(trimmed));
            out.push('\n');
        }
    }

    if !doc.kind.omits_from_line()
        && let Some(from) = &doc.from
    {
        let org = from.org_symbol.trim().to_uppercase();
        if !org.is_empty() {
            out.push_str("\nFROM:  ");
            out.push_str(&org);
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

    // The AFD closes the basic memorandum, ahead of decisions and indorsements.
    if let Some(afd) = &doc.automated_file_designator {
        let trimmed = afd.trim();
        if !trimmed.is_empty() {
            out.push('\n');
            out.push_str(trimmed);
            out.push('\n');
        }
    }

    for decision in &doc.decision_blocks {
        out.push('\n');
        let heading = decision.heading.as_deref().map(str::trim).unwrap_or("");
        let date = decision.date.map(|d| format_date(d, doc.date_format));
        match (heading.is_empty(), date) {
            (false, Some(d)) => out.push_str(&format!("{heading}  ({d})\n")),
            (false, None) => out.push_str(&format!("{heading}\n")),
            (true, Some(d)) => out.push_str(&format!("{d}\n")),
            (true, None) => {}
        }
        out.push_str(&decision_choice_line(decision));
        out.push('\n');
        if let Some(comments) = decision.comments_text() {
            out.push_str(&format!("Comments:  {comments}\n"));
        }
        push_clipboard_signature(&mut out, decision.signature.as_ref());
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
                ind.office_symbol.trim().to_uppercase()
            ));
        }
        if !ind.memorandum_for.trim().is_empty() {
            out.push_str(&format!("MEMORANDUM FOR  {}\n", ind.memorandum_for.trim()));
        }
        push_clipboard_paragraphs(&mut out, &ind.paragraphs);
        push_clipboard_signature(&mut out, ind.signature.as_ref());
    }

    out
}

fn render_clipboard_explanatory(doc: &MfrDocument) -> String {
    let mut out = String::new();
    let header = explanatory_header(doc);
    if header == "MEMO FOR RECORD" {
        let short_date = format_date(doc.date, DateFormat::MilitaryShort);
        out.push_str(&format!("{header} — {short_date}\n"));
    } else {
        // `MR ATTACHED` / `MR ON REVERSE` carry no date (p. 188).
        out.push_str(header);
        out.push('\n');
    }

    push_clipboard_paragraphs(&mut out, &doc.paragraphs);
    push_clipboard_note_signoff(&mut out, doc, None);
    out
}

/// Note-MFR last-name sign-off directly below the text (AFH 33-337 p. 188).
fn push_clipboard_note_signoff(out: &mut String, doc: &MfrDocument, date: Option<&str>) {
    if let Some(sig) = &doc.signature {
        if sig.electronic_signed_stamp {
            out.push_str("//SIGNED//\n");
        }
        let last_name = extract_last_name(&sig.name_line);
        if !last_name.is_empty() {
            out.push_str(&last_name);
            out.push('\n');
        }
    }
    if let Some(date) = date {
        out.push_str(date);
        out.push('\n');
    }
}

fn render_clipboard_compact(doc: &MfrDocument) -> String {
    let body: Vec<&str> = doc
        .paragraphs
        .iter()
        .map(|p| p.text.trim())
        .filter(|t| !t.is_empty())
        .collect();

    let mut out = if body.is_empty() {
        "MR:\n".to_string()
    } else {
        format!("MR:  {}\n", body.join("\n\n"))
    };
    let short_day_mon = doc.date.format("%-d %b").to_string();
    push_clipboard_note_signoff(&mut out, doc, Some(&short_day_mon));
    out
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

#[cfg(test)]
mod tests {
    use super::*;
    use mfr_core::Paragraph;

    const GENERAL: &str = "MARTEL R. WESTHALLER III, Brigadier General, USAF, MC";
    const LONG_TITLE: &str =
        "Deputy Chief of Staff for Strategic Plans, Programs, and Requirements Integration";

    fn long_sig(name: &str) -> SignatureBlock {
        SignatureBlock {
            name_line: name.into(),
            title_or_office_line: LONG_TITLE.into(),
            organization_line: Some(
                "Headquarters Air Combat Command, Joint Base Langley-Eustis, Virginia (Det 2)".into(),
            ),
            electronic_signed_stamp: false,
            person_id: None,
        }
    }

    fn memo(name: &str) -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("Long Signature");
        doc.kind = DocumentKind::OfficialMemo;
        doc.paragraphs = vec![Paragraph::new(0, "Body text.")];
        doc.signature = Some(long_sig(name));
        doc
    }

    fn render(doc: &MfrDocument) -> Vec<String> {
        PlainTextExporter.render(doc).lines().map(str::to_string).collect()
    }

    fn lead(line: &str) -> usize {
        line.chars().take_while(|c| *c == ' ').count()
    }

    #[test]
    fn long_name_shifts_block_left_and_never_exceeds_78_columns() {
        let mut doc = memo(GENERAL);
        doc.authority_line = Some("for the commander".into());
        let lines = render(&doc);
        let name = lines.iter().find(|l| l.trim() == GENERAL).expect("name on one line");
        assert_eq!(lead(name), LINE_WIDTH - GENERAL.chars().count());
        assert!(lead(name) < SIGNATURE_COL);
        let auth = lines.iter().find(|l| l.trim() == "FOR THE COMMANDER").unwrap();
        assert_eq!(lead(auth), lead(name), "authority line moves with the block");
        let title = lines.iter().position(|l| l.trim().starts_with("Deputy Chief")).unwrap();
        assert_eq!(lead(&lines[title]), lead(name), "title aligned with the name");
        assert!(lines.iter().all(|l| l.chars().count() <= LINE_WIDTH), "{lines:#?}");
        // Continuation lines hang 2 columns (under the 3rd character).
        assert_eq!(lead(&lines[title + 1]), lead(name) + 2);
    }

    #[test]
    fn short_name_stays_at_column_42_and_huge_name_wraps_at_column_0() {
        let doc = memo("JOHN A. DOE");
        let lines = render(&doc);
        assert_eq!(lead(lines.iter().find(|l| l.trim() == "JOHN A. DOE").unwrap()), SIGNATURE_COL);
        let huge = format!("{} III, Lieutenant General, USAF, MC", "WESTHALLER-MONTGOMERY".repeat(3));
        let lines = render(&memo(&huge));
        assert!(lines.iter().all(|l| l.chars().count() <= LINE_WIDTH), "{lines:#?}");
        let at = lines.iter().position(|l| l.starts_with("WESTHALLER-MONTGOMERY")).unwrap();
        assert_eq!(lead(&lines[at]), 0);
        assert_eq!(lead(&lines[at + 1]), 2, "hanging indent under 3rd character");
    }

    #[test]
    fn dual_signatures_keep_four_column_gutter_with_long_blocks() {
        for jname in [GENERAL, "JANE B. ROE", &"X".repeat(90)] {
            for pname in [GENERAL, "JOHN A. DOE", &"Y".repeat(90)] {
                let mut doc = memo(pname);
                doc.dual_signature_left = Some(long_sig(jname));
                doc.signature.as_mut().unwrap().electronic_signed_stamp = true;
                let lines = render(&doc);
                assert!(
                    lines.iter().all(|l| l.chars().count() <= LINE_WIDTH),
                    "overflow for {jname:?} / {pname:?}: {lines:#?}"
                );
                // Every row's right-hand text starts at column 42 and the left text ends at
                // least 4 columns earlier.
                for l in lines.iter().filter(|l| lead(l) == 0 && l.chars().count() > DUAL_LEFT_WIDTH) {
                    let chars: Vec<char> = l.chars().collect();
                    assert!(
                        chars[DUAL_LEFT_WIDTH..SIGNATURE_COL].iter().all(|c| *c == ' '),
                        "left column reaches the gutter: {l:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn note_signoffs_use_last_name_for_primary_and_junior() {
        for kind in [DocumentKind::MfrExplanatoryNote, DocumentKind::MfrCompactNote] {
            let mut doc = memo(GENERAL);
            doc.kind = kind;
            doc.dual_signature_left = Some(long_sig("JANE B. ROE"));
            let text = PlainTextExporter.render(&doc);
            let row = text.lines().find(|l| l.contains("WESTHALLER")).expect("sign-off row");
            assert!(row.starts_with("ROE"), "{row:?}");
            assert_eq!(row.find("WESTHALLER"), Some(SIGNATURE_COL));
            assert!(!text.contains("Brigadier") && !text.contains("Deputy Chief"));
        }
    }
}
