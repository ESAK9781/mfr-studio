//! Structured, CommonMark-compliant Markdown exporter for AFH 33-337 memorandums.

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

/// Clean structured Markdown exporter supporting all 6 [`DocumentKind`] variants,
/// metadata headers, CommonMark-safe 7-level outlines, single/dual signature blocks,
/// attachments, `cc:`, `DISTRIBUTION:`, indorsements, and AFD.
pub struct MarkdownExporter;

impl MarkdownExporter {
    /// Renders `doc` to a structured CommonMark/GFM Markdown string.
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

impl Exporter for MarkdownExporter {
    fn format(&self) -> ExportFormat {
        ExportFormat::Markdown
    }

    fn export_bytes(&self, doc: &MfrDocument, _metrics: &LayoutMetrics) -> Result<Vec<u8>> {
        Ok(self.render(doc).into_bytes())
    }
}

fn render_standard_memo(doc: &MfrDocument) -> String {
    let mut out = String::new();

    // Letterhead headings (ComputerGenerated mode)
    let mut has_heading = false;
    if doc.letterhead.mode == LetterheadMode::ComputerGenerated {
        let dept = doc.letterhead.department_line.trim();
        let org = doc.letterhead.organization_line.trim();
        if !dept.is_empty() {
            out.push_str("# ");
            out.push_str(dept);
            out.push('\n');
            has_heading = true;
        }
        if !org.is_empty() {
            out.push_str("## ");
            out.push_str(org);
            out.push('\n');
            has_heading = true;
        }
    }

    let subject = format_subject_with_suspense(doc);
    if !has_heading && !subject.is_empty() {
        out.push_str("# ");
        out.push_str(&subject);
        out.push('\n');
        has_heading = true;
    }

    if has_heading {
        out.push('\n');
    }

    // Metadata block
    out.push_str(&format!("- **Date:** {}\n", doc.formatted_date()));

    // MEMORANDUM FOR (+ IN TURN)
    let recipients: Vec<&str> = doc
        .memorandum_for
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !recipients.is_empty() {
        let needs_in_turn = doc.kind == DocumentKind::InTurnMemo
            && !recipients
                .last()
                .is_some_and(|r| r.eq_ignore_ascii_case("IN TURN"));
        if recipients.len() == 1 && !needs_in_turn {
            out.push_str(&format!("- **MEMORANDUM FOR:** {}\n", recipients[0]));
        } else {
            out.push_str("- **MEMORANDUM FOR:**\n");
            for r in &recipients {
                out.push_str(&format!("  - {r}\n"));
            }
            if needs_in_turn {
                out.push_str("  - *IN TURN*\n");
            }
        }
    }

    // ATTENTION: / ATTN: / THROUGH:
    if let Some(attn) = &doc.attention {
        let trimmed = attn.trim();
        if !trimmed.is_empty() {
            let formatted = format_attention_line(trimmed);
            if let Some((label, value)) = formatted.split_once(':') {
                out.push_str(&format!("- **{label}:** {}\n", value.trim()));
            } else {
                out.push_str(&format!("- **ATTENTION:** {trimmed}\n"));
            }
        }
    }

    // FROM: (omitted on MFR variants)
    if !doc.kind.omits_from_line()
        && let Some(from) = &doc.from
    {
        let org = from.org_symbol.trim();
        if !org.is_empty() {
            let street = from
                .street_address
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let csz = from
                .city_state_zip
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if street.is_none() && csz.is_none() {
                out.push_str(&format!("- **FROM:** {org}\n"));
            } else {
                out.push_str("- **FROM:**\n");
                out.push_str(&format!("  - {org}\n"));
                if let Some(s) = street {
                    out.push_str(&format!("  - {s}\n"));
                }
                if let Some(c) = csz {
                    out.push_str(&format!("  - {c}\n"));
                }
            }
        }
    }

    // SUBJECT:
    if !subject.is_empty() {
        out.push_str(&format!("- **SUBJECT:** {subject}\n"));
    }

    // Reference: / References:
    push_references(&mut out, doc);

    // Body separator & paragraphs
    out.push_str("\n---\n");
    push_paragraphs(&mut out, &doc.paragraphs);

    // Closing separator if any closing section follows
    let has_closing = doc
        .authority_line
        .as_deref()
        .is_some_and(|a| !a.trim().is_empty())
        || doc.signature.is_some()
        || doc.dual_signature_left.is_some();
    if has_closing {
        out.push_str("\n---\n");
    }

    // Authority line
    if let Some(auth) = &doc.authority_line {
        let trimmed = auth.trim();
        if !trimmed.is_empty() {
            out.push_str(&format!("\n*{}*\n", trimmed.to_uppercase()));
        }
    }

    // Signature block(s)
    push_signature_blocks(
        &mut out,
        doc.dual_signature_left.as_ref(),
        doc.signature.as_ref(),
    );

    // Attachments, cc:, DISTRIBUTION:
    push_closing_lists(&mut out, doc);

    // Indorsements
    for ind in &doc.indorsements {
        push_indorsement(&mut out, ind, doc.date_format);
    }

    // Automated File Designator (AFD)
    push_afd(&mut out, doc);

    out
}

fn render_explanatory_note(doc: &MfrDocument) -> String {
    let mut out = String::new();
    let header = explanatory_header(doc);
    let short_date = format_date(doc.date, DateFormat::MilitaryShort);

    out.push_str(&format!("## {header}\n\n"));
    out.push_str(&format!("- **Date:** {short_date}\n"));
    push_references(&mut out, doc);
    out.push_str("\n---\n");

    push_paragraphs(&mut out, &doc.paragraphs);

    if let Some(sig) = &doc.signature {
        let compact_sig = SignatureBlock {
            name_line: sig.name_line.clone(),
            title_or_office_line: sig.title_or_office_line.clone(),
            organization_line: None,
            electronic_signed_stamp: sig.electronic_signed_stamp,
            person_id: sig.person_id,
        };
        push_signature_blocks(&mut out, None, Some(&compact_sig));
    }

    push_closing_lists(&mut out, doc);
    push_afd(&mut out, doc);

    out
}

fn render_compact_note(doc: &MfrDocument) -> String {
    let mut out = String::new();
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
        out.push_str(&format!("**MR:** *{signoff}*\n"));
    } else if non_empty.len() == 1 {
        out.push_str(&format!("**MR:** {} — *{signoff}*\n", non_empty[0]));
    } else {
        for (idx, text) in non_empty.iter().enumerate() {
            if idx == 0 {
                out.push_str(&format!("**MR:** {text}\n"));
            } else if idx + 1 == non_empty.len() {
                out.push_str(&format!("\n{text} — *{signoff}*\n"));
            } else {
                out.push_str(&format!("\n{text}\n"));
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

    if doc.references.len() == 1 {
        out.push_str(&format!(
            "- **Reference:** {}\n",
            format_reference_citation(&doc.references[0])
        ));
    } else {
        out.push_str("- **References:**\n");
        for (idx, item) in doc.references.iter().enumerate() {
            let letter = index_to_alpha(idx + 1);
            out.push_str(&format!(
                "  - ({letter}) {}\n",
                format_reference_citation(item)
            ));
        }
    }
}

/// Renders paragraphs as a CommonMark-safe hierarchical outline preserving exact
/// AFH 33-337 labels (`1.`, `a.`, `(1)`, `(a)`, `<u>1</u>`, `<u>a</u>`, `[1]`).
fn push_paragraphs(out: &mut String, paragraphs: &[Paragraph]) {
    let labels = compute_paragraph_labels(paragraphs);
    let mut prev_depth: Option<u8> = None;

    for (p, lbl) in paragraphs.iter().zip(labels.iter()) {
        let text = p.text.trim();
        let depth = p.depth.min(6);

        if lbl.text.is_empty() {
            // Single unnumbered paragraph
            out.push('\n');
            if !text.is_empty() {
                out.push_str(text);
                out.push('\n');
            }
            prev_depth = Some(0);
            continue;
        }

        if depth == 0 {
            out.push('\n');
            if text.is_empty() {
                out.push_str(&format!("{}\n", lbl.text));
            } else {
                out.push_str(&format!("{} {text}\n", lbl.text));
            }
        } else {
            // If a document starts with a subparagraph without a depth-0 parent,
            // add a blank line before the list.
            if prev_depth.is_none() {
                out.push('\n');
            }
            // Depth 0 uses `1. ` (content col 3); each nested unordered bullet adds 2 spaces.
            // Clamp visual nesting to at most prev_depth + 1 to stay CommonMark-valid.
            let visual_depth = match prev_depth {
                Some(pd) => depth.min(pd.saturating_add(1)),
                None => 1,
            };
            let indent = " ".repeat(3 + (visual_depth as usize - 1) * 2);
            let styled_label = if lbl.underlined {
                format!("**<u>{}</u>**", lbl.text)
            } else {
                format!("**{}**", lbl.text)
            };
            if text.is_empty() {
                out.push_str(&format!("{indent}- {styled_label}\n"));
            } else {
                out.push_str(&format!("{indent}- {styled_label} {text}\n"));
            }
        }

        prev_depth = Some(depth);
    }
}

fn push_signature_blocks(
    out: &mut String,
    left: Option<&SignatureBlock>,
    right: Option<&SignatureBlock>,
) {
    match (left, right) {
        (None, None) => {}
        (Some(l), Some(r)) => {
            // Dual signature: junior left, senior right in a clean GFM table
            let left_cell = format_signature_cell(l);
            let right_cell = format_signature_cell(r);
            out.push_str("\n| | |\n");
            out.push_str("|---|---|\n");
            out.push_str(&format!("| {left_cell} | {right_cell} |\n"));
        }
        (Some(sig), None) | (None, Some(sig)) => {
            let lines = signature_markdown_lines(sig);
            if lines.is_empty() {
                return;
            }
            out.push('\n');
            for (idx, line) in lines.iter().enumerate() {
                if idx + 1 < lines.len() {
                    out.push_str(&format!("> {line}\\\n"));
                } else {
                    out.push_str(&format!("> {line}\n"));
                }
            }
        }
    }
}

fn signature_markdown_lines(sig: &SignatureBlock) -> Vec<String> {
    let mut lines = Vec::new();
    if sig.electronic_signed_stamp {
        lines.push("//SIGNED//".to_string());
    }
    let name = sig.name_line.trim();
    if !name.is_empty() {
        lines.push(format!("**{name}**"));
    }
    let title = sig.title_or_office_line.trim();
    if !title.is_empty() {
        lines.push(title.to_string());
    }
    if let Some(org) = &sig.organization_line {
        let trimmed = org.trim();
        if !trimmed.is_empty() {
            lines.push(trimmed.to_string());
        }
    }
    lines
}

fn format_signature_cell(sig: &SignatureBlock) -> String {
    signature_markdown_lines(sig)
        .into_iter()
        .map(|line| line.replace('|', "\\|"))
        .collect::<Vec<_>>()
        .join("<br>")
}

fn push_closing_lists(out: &mut String, doc: &MfrDocument) {
    if !doc.attachments.is_empty() {
        if doc.attachments.len() == 1 {
            out.push_str("\n### Attachment\n\n");
            out.push_str(&format!(
                "- {}\n",
                format_attachment_description(&doc.attachments[0])
            ));
        } else {
            out.push_str(&format!("\n### {} Attachments\n\n", doc.attachments.len()));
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
        out.push_str("\n**cc:**\n\n");
        for cc in &doc.courtesy_copies {
            let recip = cc.recipient.trim();
            if recip.is_empty() {
                continue;
            }
            match &cc.note {
                Some(note) if !note.trim().is_empty() => {
                    out.push_str(&format!("- {recip} {}\n", note.trim()));
                }
                _ => {
                    out.push_str(&format!("- {recip}\n"));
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
        out.push_str("\n**DISTRIBUTION:**\n\n");
        for entry in dist_entries {
            out.push_str(&format!("- {entry}\n"));
        }
    }
}

fn push_indorsement(out: &mut String, ind: &IndorsementBlock, date_format: DateFormat) {
    out.push_str("\n---\n\n");

    let ord = format_ordinal(ind.number);
    if ind.office_symbol.trim().is_empty() {
        out.push_str(&format!("## {ord} Ind\n\n"));
    } else {
        out.push_str(&format!("## {ord} Ind, {}\n\n", ind.office_symbol.trim()));
    }

    out.push_str(&format!(
        "- **Date:** {}\n",
        format_date(ind.date, date_format)
    ));
    let memo_for = ind.memorandum_for.trim();
    if !memo_for.is_empty() {
        out.push_str(&format!("- **MEMORANDUM FOR:** {memo_for}\n"));
    }

    push_paragraphs(out, &ind.paragraphs);
    push_signature_blocks(out, None, ind.signature.as_ref());
}

fn push_afd(out: &mut String, doc: &MfrDocument) {
    if let Some(afd) = &doc.automated_file_designator {
        let trimmed = afd.trim();
        if !trimmed.is_empty() {
            out.push_str(&format!("\n`{trimmed}`\n"));
        }
    }
}
