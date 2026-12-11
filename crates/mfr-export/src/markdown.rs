//! Structured, CommonMark-compliant Markdown exporter for AFH 33-337 memorandums.

use mfr_core::{
    DateFormat, DecisionBlock, DocumentKind, IndorsementBlock, LetterheadMode, MfrDocument,
    Paragraph, SignatureBlock, compute_paragraph_labels, format_date,
};
use mfr_layout::LayoutMetrics;

use crate::{
    ExportFormat, Exporter, Result, explanatory_header, extract_last_name,
    format_attachment_description, format_attention_line, format_ordinal,
    format_reference_citation, format_subject_with_suspense, index_to_alpha,
    memorandum_for_recipients,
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
            | DocumentKind::IndorsementMemo
            | DocumentKind::DecisionMemo => render_standard_memo(doc),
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

/// Escapes CommonMark / GFM inline specials in user-authored text so `*`, `_`, backticks,
/// `<`, `|` and backslashes render literally instead of being interpreted as markup.
fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 4);
    for ch in text.chars() {
        if matches!(ch, '\\' | '*' | '_' | '`' | '<' | '|') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// [`esc`] plus protection for text that starts a line (`#`, `>`, `-`, `+`, `1.` / `1)`),
/// which CommonMark would otherwise promote to a heading, quote, or list.
fn esc_block(text: &str) -> String {
    let escaped = esc(text);
    let digits = escaped.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && matches!(escaped[digits..].chars().next(), Some('.' | ')')) {
        let mut out = escaped[..digits].to_string();
        out.push('\\');
        out.push_str(&escaped[digits..]);
        return out;
    }
    match escaped.chars().next() {
        Some('#' | '>' | '-' | '+') => format!("\\{escaped}"),
        _ => escaped,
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
            out.push_str(&esc(dept));
            out.push('\n');
            has_heading = true;
        }
        if !org.is_empty() {
            out.push_str("## ");
            out.push_str(&esc(org));
            out.push('\n');
            has_heading = true;
        }
    }

    let subject = esc(&format_subject_with_suspense(doc));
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

    // MEMORANDUM FOR (+ IN TURN); `RECORD` when no recipient is given, as in the layout.
    let recipients = memorandum_for_recipients(doc);
    {
        let needs_in_turn = doc.kind == DocumentKind::InTurnMemo
            && !recipients
                .last()
                .is_some_and(|r| r.eq_ignore_ascii_case("IN TURN"));
        if recipients.len() == 1 && !needs_in_turn {
            out.push_str(&format!("- **MEMORANDUM FOR:** {}\n", esc(recipients[0])));
        } else {
            out.push_str("- **MEMORANDUM FOR:**\n");
            for r in &recipients {
                out.push_str(&format!("  - {}\n", esc(r)));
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
                out.push_str(&format!("- **{label}:** {}\n", esc(value.trim())));
            } else {
                out.push_str(&format!("- **ATTENTION:** {}\n", esc(trimmed)));
            }
        }
    }

    // FROM: (omitted on MFR variants)
    if !doc.kind.omits_from_line()
        && let Some(from) = &doc.from
    {
        let org_upper = from.org_symbol.trim().to_uppercase();
        let org = org_upper.as_str();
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
                out.push_str(&format!("- **FROM:** {}\n", esc(org)));
            } else {
                out.push_str("- **FROM:**\n");
                out.push_str(&format!("  - {}\n", esc(org)));
                if let Some(s) = street {
                    out.push_str(&format!("  - {}\n", esc(s)));
                }
                if let Some(c) = csz {
                    out.push_str(&format!("  - {}\n", esc(c)));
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
            out.push_str(&format!("\n*{}*\n", esc(&trimmed.to_uppercase())));
        }
    }

    // Signature block(s)
    push_signature_blocks(
        &mut out,
        doc.dual_signature_left.as_ref(),
        doc.signature.as_ref(),
    );

    // Attachments, cc:, DISTRIBUTION:, then the AFD, which closes the basic memorandum
    // ahead of decision blocks and indorsements (as in the layout engine).
    push_closing_lists(&mut out, doc);
    push_afd(&mut out, doc);

    // Approver decision blocks
    for decision in &doc.decision_blocks {
        push_decision_block(&mut out, decision, doc.date_format);
    }

    // Indorsements
    for ind in &doc.indorsements {
        push_indorsement(&mut out, ind, doc.date_format);
    }

    out
}

/// One approver decision block: heading, date, the choice line with the recorded decision
/// marked `[x]` and underlined, comments, and the approver signature block.
fn push_decision_block(out: &mut String, decision: &DecisionBlock, date_format: DateFormat) {
    out.push_str("\n---\n\n");
    let heading = decision.heading.as_deref().map(str::trim).filter(|h| !h.is_empty());
    out.push_str(&format!("### {}\n\n", esc(heading.unwrap_or("Decision"))));
    if let Some(date) = decision.date {
        out.push_str(&format!("- **Date:** {}\n", format_date(date, date_format)));
    }
    let selected = decision.selected_choice();
    let choices: Vec<String> = decision
        .style
        .choices()
        .iter()
        .enumerate()
        .map(|(i, c)| {
            if selected == Some(i) {
                format!("[x] <u>{c}</u>")
            } else {
                format!("[ ] {c}")
            }
        })
        .collect();
    out.push_str(&format!("- **Decision:** {}\n", choices.join(" / ")));
    if let Some(comments) = decision.comments_text() {
        out.push_str(&format!("- **Comments:** {}\n", esc(comments)));
    }
    push_signature_blocks(out, None, decision.signature.as_ref());
}

fn render_explanatory_note(doc: &MfrDocument) -> String {
    let mut out = String::new();
    let header = explanatory_header(doc);
    let short_date = format_date(doc.date, DateFormat::MilitaryShort);

    out.push_str(&format!("## {}\n\n", esc(header)));
    // `MR ATTACHED` / `MR ON REVERSE` carry no date (p. 188).
    if header == "MEMO FOR RECORD" {
        out.push_str(&format!("- **Date:** {short_date}\n"));
    }
    push_references(&mut out, doc);
    out.push_str("\n---\n");

    push_paragraphs(&mut out, &doc.paragraphs);

    // Last-name sign-off only (AFH 33-337 p. 188), for the junior signer too.
    let last_name_only = |sig: &SignatureBlock| SignatureBlock {
        name_line: extract_last_name(&sig.name_line),
        title_or_office_line: String::new(),
        organization_line: None,
        electronic_signed_stamp: sig.electronic_signed_stamp,
        person_id: sig.person_id,
    };
    push_signature_blocks(
        &mut out,
        doc.dual_signature_left.as_ref().map(last_name_only).as_ref(),
        doc.signature.as_ref().map(last_name_only).as_ref(),
    );

    push_closing_lists(&mut out, doc);
    push_afd(&mut out, doc);

    out
}

fn render_compact_note(doc: &MfrDocument) -> String {
    let mut out = String::new();
    let short_day_mon = doc.date.format("%-d %b").to_string();
    // Junior signer first (left margin), then the primary signer, then the date.
    let signers: Vec<&SignatureBlock> = doc
        .dual_signature_left
        .iter()
        .chain(doc.signature.iter())
        .collect();
    let stamp = if signers.iter().any(|s| s.electronic_signed_stamp) {
        "//SIGNED// "
    } else {
        ""
    };
    let names: Vec<String> = signers
        .iter()
        .map(|s| extract_last_name(&s.name_line))
        .filter(|n| !n.is_empty())
        .map(|n| esc(&n))
        .collect();
    let signoff = if names.is_empty() {
        format!("{stamp}{short_day_mon}")
    } else {
        format!("{stamp}{}, {short_day_mon}", names.join(" / "))
    };

    let non_empty: Vec<String> = doc
        .paragraphs
        .iter()
        .map(|p| p.text.trim())
        .filter(|t| !t.is_empty())
        .map(esc)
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
                out.push_str(&format!("\n{} — *{signoff}*\n", esc_block(text)));
            } else {
                out.push_str(&format!("\n{}\n", esc_block(text)));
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
            esc(&format_reference_citation(&doc.references[0]))
        ));
    } else {
        out.push_str("- **References:**\n");
        for (idx, item) in doc.references.iter().enumerate() {
            let letter = index_to_alpha(idx + 1);
            out.push_str(&format!(
                "  - ({letter}) {}\n",
                esc(&format_reference_citation(item))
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
        let text_raw = p.text.trim();
        let text = esc(text_raw);
        let text = text.as_str();
        let depth = p.depth.min(6);

        if lbl.text.is_empty() {
            // Single unnumbered paragraph
            out.push('\n');
            if !text.is_empty() {
                out.push_str(&esc_block(text));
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
        lines.push(format!("**{}**", esc(name)));
    }
    let title = sig.title_or_office_line.trim();
    if !title.is_empty() {
        lines.push(esc(title));
    }
    if let Some(org) = &sig.organization_line {
        let trimmed = org.trim();
        if !trimmed.is_empty() {
            lines.push(esc(trimmed));
        }
    }
    lines
}

fn format_signature_cell(sig: &SignatureBlock) -> String {
    signature_markdown_lines(sig)
        .into_iter()
        .collect::<Vec<_>>()
        .join("<br>")
}

fn push_closing_lists(out: &mut String, doc: &MfrDocument) {
    if !doc.attachments.is_empty() {
        if doc.attachments.len() == 1 {
            out.push_str("\n### Attachment\n\n");
            out.push_str(&format!(
                "- {}\n",
                esc(&format_attachment_description(&doc.attachments[0]))
            ));
        } else {
            out.push_str(&format!("\n### {} Attachments\n\n", doc.attachments.len()));
            for (idx, item) in doc.attachments.iter().enumerate() {
                out.push_str(&format!(
                    "{}. {}\n",
                    idx + 1,
                    esc(&format_attachment_description(item))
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
                    out.push_str(&format!("- {} {}\n", esc(recip), esc(note.trim())));
                }
                _ => {
                    out.push_str(&format!("- {}\n", esc(recip)));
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
            out.push_str(&format!("- {}\n", esc(entry)));
        }
    }
}

fn push_indorsement(out: &mut String, ind: &IndorsementBlock, date_format: DateFormat) {
    out.push_str("\n---\n\n");

    let ord = format_ordinal(ind.number);
    if ind.office_symbol.trim().is_empty() {
        out.push_str(&format!("## {ord} Ind\n\n"));
    } else {
        out.push_str(&format!(
            "## {ord} Ind, {}\n\n",
            esc(&ind.office_symbol.trim().to_uppercase())
        ));
    }

    out.push_str(&format!(
        "- **Date:** {}\n",
        format_date(ind.date, date_format)
    ));
    let memo_for = ind.memorandum_for.trim();
    if !memo_for.is_empty() {
        out.push_str(&format!("- **MEMORANDUM FOR:** {}\n", esc(memo_for)));
    }

    push_paragraphs(out, &ind.paragraphs);
    push_signature_blocks(out, None, ind.signature.as_ref());
}

fn push_afd(out: &mut String, doc: &MfrDocument) {
    if let Some(afd) = &doc.automated_file_designator {
        let trimmed = afd.trim();
        if !trimmed.is_empty() {
            // A code span containing backticks needs a longer fence.
            if trimmed.contains('`') {
                out.push_str(&format!("\n`` {trimmed} ``\n"));
            } else {
                out.push_str(&format!("\n`{trimmed}`\n"));
            }
        }
    }
}

#[cfg(test)]
mod signature_tests {
    use super::*;
    use mfr_core::Paragraph;

    fn sig(name: &str) -> SignatureBlock {
        SignatureBlock {
            name_line: name.into(),
            title_or_office_line: "Deputy Chief of Staff for Strategic Plans, Programs, and Requirements".into(),
            organization_line: Some("Headquarters Air Combat Command".into()),
            electronic_signed_stamp: false,
            person_id: None,
        }
    }

    #[test]
    fn long_dual_signatures_share_one_table_row_and_notes_sign_last_names() {
        let mut doc = MfrDocument::new_mfr("Sig");
        doc.kind = DocumentKind::OfficialMemo;
        doc.paragraphs = vec![Paragraph::new(0, "Body.")];
        doc.signature = Some(sig("MARTEL R. WESTHALLER III, Brigadier General, USAF, MC"));
        doc.dual_signature_left = Some(sig("JANE B. ROE, Colonel, USAF"));
        let md = MarkdownExporter.render(&doc);
        let row = md.lines().find(|l| l.contains("ROE")).expect("table row");
        assert!(row.find("ROE").unwrap() < row.find("WESTHALLER").unwrap(), "junior left, senior right");
        assert_eq!(md.matches("Deputy Chief of Staff").count(), 2);

        for kind in [DocumentKind::MfrExplanatoryNote, DocumentKind::MfrCompactNote] {
            doc.kind = kind;
            let md = MarkdownExporter.render(&doc);
            assert!(md.contains("ROE") && md.contains("WESTHALLER"), "{md}");
            assert!(!md.contains("Brigadier") && !md.contains("Deputy Chief"), "{md}");
        }
    }
}
