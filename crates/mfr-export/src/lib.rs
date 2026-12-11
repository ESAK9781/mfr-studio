//! Multi-format exporters (PDF, DOCX, Markdown, Plain Text) for AFH 33-337 memorandums.

pub mod docx;
pub mod markdown;
pub mod pdf;
mod pdf_image;
pub mod plaintext;

pub use docx::DocxExporter;
pub use markdown::MarkdownExporter;
pub use pdf::{PdfExportOptions, PdfExporter, signature_rect_to_pdf_coords};
pub use plaintext::{PlainTextExporter, export_clipboard_text};

use mfr_core::{AttachmentItem, IndorsementBlock, MfrDocument, ReferenceItem, format_date};
pub(crate) use mfr_core::format_attention_line;
use mfr_layout::{LayoutMetrics, compute_layout_metrics};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ExportError {
    #[error("export failed: {0}")]
    Failed(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, ExportError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Pdf,
    Docx,
    Markdown,
    PlainText,
}

pub trait Exporter {
    fn format(&self) -> ExportFormat;
    fn export_bytes(&self, doc: &MfrDocument, metrics: &LayoutMetrics) -> Result<Vec<u8>>;
}

/// Convenience helper for exporting a document in any supported [`ExportFormat`].
pub fn export_document(doc: &MfrDocument, format: ExportFormat) -> Result<Vec<u8>> {
    let metrics = compute_layout_metrics(doc);
    match format {
        ExportFormat::PlainText => PlainTextExporter.export_bytes(doc, &metrics),
        ExportFormat::Markdown => MarkdownExporter.export_bytes(doc, &metrics),
        ExportFormat::Pdf => PdfExporter::new().export_bytes(doc, &metrics),
        ExportFormat::Docx => DocxExporter.export_bytes(doc, &metrics),
    }
}

// ---------------------------------------------------------------------------
// Shared AFH 33-337 formatting helpers used by plain-text and Markdown exporters
// ---------------------------------------------------------------------------

pub(crate) fn format_subject_with_suspense(doc: &MfrDocument) -> String {
    let mut subject = doc.subject.trim().to_string();
    if let Some(suspense) = doc.suspense_date {
        let upper = subject.to_ascii_uppercase();
        if !upper.contains("SUSPENSE") && !upper.contains("SUSP:") {
            let formatted = format_date(suspense, doc.date_format);
            if subject.is_empty() {
                subject = format!("(SUSPENSE: {formatted})");
            } else {
                subject.push_str(&format!(" (SUSPENSE: {formatted})"));
            }
        }
    }
    subject
}

/// `MEMORANDUM FOR` recipients, defaulting to `RECORD` when none are given (matches the
/// layout engine and the DOCX exporter).
pub(crate) fn memorandum_for_recipients(doc: &MfrDocument) -> Vec<&str> {
    let recipients: Vec<&str> = doc
        .memorandum_for
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if recipients.is_empty() {
        vec!["RECORD"]
    } else {
        recipients
    }
}

/// First line of the AFH 33-337 p. 183 separate-page indorsement heading:
/// `1st Ind to ORIG/SYMBOL, <date>, <Subject>`.
pub(crate) fn separate_page_indorsement_line(doc: &MfrDocument, ind: &IndorsementBlock) -> String {
    let mut parts = Vec::new();
    if let Some(from) = doc.from.as_ref().map(|f| f.org_symbol.trim()).filter(|s| !s.is_empty()) {
        parts.push(from.to_uppercase());
    }
    parts.push(doc.formatted_date());
    let subject = doc.subject.trim();
    if !subject.is_empty() {
        parts.push(subject.to_string());
    }
    format!("{} Ind to {}", format_ordinal(ind.number), parts.join(", "))
}

/// Indices of indorsements the layout engine starts on a separate page (p. 183 heading).
pub(crate) fn separate_page_indorsements(doc: &MfrDocument) -> Vec<usize> {
    if doc.indorsements.is_empty() {
        return Vec::new();
    }
    mfr_layout::layout_document(doc).separate_page_indorsements
}

pub(crate) fn format_reference_citation(item: &ReferenceItem) -> String {
    let mut out = item.citation.trim().to_string();
    if item.notal && !out.to_ascii_uppercase().contains("(NOTAL)") {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str("(NOTAL)");
    }
    out
}

pub(crate) fn format_attachment_description(item: &AttachmentItem) -> String {
    // Single source of truth shared with `mfr-layout` (PDF / live preview):
    // `desc (U)(2) (sep cover) (NOTAL)` per AFH 33-337 p. 172.
    item.formatted_description()
}

/// Military indorsement ordinals (AFH 33-337 p. 182): `1st`, `2d`, `3d`, `4th` (never `2nd` / `3rd`).
/// Matches `IndorsementBlock::ordinal_label` in `mfr-core`.
pub(crate) fn format_ordinal(n: u8) -> String {
    let rem100 = n % 100;
    let suffix = if (11..=13).contains(&rem100) {
        "th"
    } else {
        match n % 10 {
            1 => "st",
            2 | 3 => "d",
            _ => "th",
        }
    };
    format!("{n}{suffix}")
}

pub(crate) fn index_to_alpha(n: usize) -> String {
    if n == 0 {
        return "a".to_string();
    }
    let mut num = n;
    let mut out = String::new();
    while num > 0 {
        let rem = (num - 1) % 26;
        out.insert(0, (b'a' + rem as u8) as char);
        num = (num - 1) / 26;
    }
    out
}

pub(crate) fn extract_last_name(name_line: &str) -> String {
    let base = name_line.split(',').next().unwrap_or("").trim();
    let mut tokens: Vec<&str> = base.split_whitespace().collect();
    if tokens.len() >= 2 {
        let last_upper = tokens
            .last()
            .copied()
            .unwrap_or("")
            .trim_end_matches('.')
            .to_ascii_uppercase();
        if matches!(last_upper.as_str(), "JR" | "SR" | "II" | "III" | "IV" | "V") {
            tokens.pop();
        }
    }
    tokens.last().copied().unwrap_or("").to_string()
}

pub(crate) fn explanatory_header(doc: &MfrDocument) -> &str {
    if let Some(first) = doc.memorandum_for.first() {
        let trimmed = first.trim();
        let upper = trimmed.to_ascii_uppercase();
        if upper == "MR ATTACHED" || upper == "MR ON REVERSE" {
            return trimmed;
        }
    }
    "MEMO FOR RECORD"
}

#[cfg(test)]
mod tests {
    use super::*;
    use mfr_core::{
        AttachmentItem, CourtesyCopyItem, DateFormat, DocumentKind, IndorsementBlock,
        LetterheadConfig, LetterheadMode, OriginAddress, Paragraph, ReferenceItem, SignatureBlock,
    };

    fn test_uuid(n: u8) -> String {
        format!("00000000-0000-0000-0000-0000000000{n:02}")
    }

    fn separate_page_mfr_fixture() -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("Summary of Flight Safety Coordination");
        doc.date = "2026-10-15".parse().unwrap();
        doc.date_format = DateFormat::MilitaryLong;
        doc.letterhead = LetterheadConfig {
            mode: LetterheadMode::ComputerGenerated,
            department_line: "DEPARTMENT OF THE AIR FORCE".into(),
            organization_line: "20TH FIGHTER WING (ACC)".into(),
            show_seal: true,
            custom_seal_path: None,
            unit_seal_path: None,
        };
        doc.paragraphs = vec![
            Paragraph::new(
                0,
                "On 14 October 2026, representatives from 79 FS/DO and 20 FW/SE met to review updated local flying area separation procedures and confirm compliance with wing safety guidance.",
            ),
            Paragraph::new(
                1,
                "All aircrew will review the updated departure corridor map prior to local sorties starting 1 November 2026.",
            ),
            Paragraph::new(
                1,
                "Squadron scheduling will incorporate a five-minute safety brief during weekly mass briefings.",
            ),
            Paragraph::new(
                0,
                "Direct questions regarding this record to Maj Jordan K. Vance at DSN 555-0142.",
            ),
        ];
        doc.signature = Some(SignatureBlock {
            name_line: "JORDAN K. VANCE".into(),
            title_or_office_line: "79 FS/DO".into(),
            organization_line: None,
            electronic_signed_stamp: true,
            person_id: None,
        });
        doc.attachments = vec![AttachmentItem {
            id: test_uuid(1).parse().unwrap(),
            description: "79 FS Departure Corridor Map, 14 Oct 26".into(),
            classification: None,
            copies: None,
            separate_cover: false,
            notal: false,
        }];
        doc
    }

    fn official_memo_fixture() -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("Updated Squadron Readiness Reporting Standards");
        doc.kind = DocumentKind::OfficialMemo;
        doc.date = "2026-10-15".parse().unwrap();
        doc.date_format = DateFormat::MilitaryLong;
        doc.letterhead = LetterheadConfig {
            mode: LetterheadMode::ComputerGenerated,
            department_line: "DEPARTMENT OF THE AIR FORCE".into(),
            organization_line: "20TH FIGHTER WING (ACC)".into(),
            show_seal: true,
            custom_seal_path: None,
            unit_seal_path: None,
        };
        doc.memorandum_for = vec!["79 FS/CC".into(), "55 FS/CC".into()];
        doc.attention = Some("Maj Thomas Moore".into());
        doc.from = Some(OriginAddress {
            org_symbol: "20 FW/CC".into(),
            street_address: Some("524 Stuart St".into()),
            city_state_zip: Some("Shaw AFB SC  29152-5000".into()),
        });
        doc.suspense_date = Some("2026-11-01".parse().unwrap());
        doc.references = vec![
            ReferenceItem {
                id: test_uuid(2).parse().unwrap(),
                citation: "AFMAN 33-326, 25 November 2011, Preparing Official Communications".into(),
                notal: false,
            },
            ReferenceItem {
                id: test_uuid(3).parse().unwrap(),
                citation: "ACC/A3 Memo, 12 August 2026, Wing Readiness Reporting".into(),
                notal: true,
            },
        ];
        doc.paragraphs = vec![
            Paragraph::new(
                0,
                "This memorandum establishes updated readiness reporting timelines across all operational fighter squadrons.",
            ),
            Paragraph::new(
                0,
                "If you have any questions, contact Capt Alex Morgan at DSN 555-0199 or alex.morgan@us.af.mil.",
            ),
        ];
        doc.authority_line = Some("FOR THE COMMANDER".into());
        doc.dual_signature_left = Some(SignatureBlock {
            name_line: "JANE A. DOE, Capt, USAF".into(),
            title_or_office_line: "Chief, Readiness Plans".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });
        doc.signature = Some(SignatureBlock {
            name_line: "MARGARETTE S. LEWIS, Colonel, USAF".into(),
            title_or_office_line: "Vice Commander".into(),
            organization_line: None,
            electronic_signed_stamp: true,
            person_id: None,
        });
        doc.attachments = vec![
            AttachmentItem {
                id: test_uuid(4).parse().unwrap(),
                description: "20 FW Readiness Checklist, 10 Oct 26".into(),
                classification: Some("U".into()),
                copies: Some(2),
                separate_cover: false,
                notal: false,
            },
            AttachmentItem {
                id: test_uuid(5).parse().unwrap(),
                description: "ACC Readiness Supplement, 1 Sep 26".into(),
                classification: None,
                copies: None,
                separate_cover: true,
                notal: true,
            },
        ];
        doc.courtesy_copies = vec![
            CourtesyCopyItem {
                id: test_uuid(6).parse().unwrap(),
                recipient: "HQ ACC/A3".into(),
                note: Some("wo/Atch".into()),
            },
            CourtesyCopyItem {
                id: test_uuid(7).parse().unwrap(),
                recipient: "20 OG/CC".into(),
                note: None,
            },
        ];
        doc.distribution = vec!["79 FS/DO".into(), "55 FS/DO".into()];
        doc.automated_file_designator = Some("AFD: 20FW/XP/readiness_2026.mfr".into());
        doc
    }

    fn explanatory_note_fixture() -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("");
        doc.kind = DocumentKind::MfrExplanatoryNote;
        doc.date = "2026-10-15".parse().unwrap();
        doc.date_format = DateFormat::MilitaryLong; // Intentionally long; exporter must emit MilitaryShort
        doc.paragraphs = vec![Paragraph::new(
            0,
            "Coordinated verbally with 20 FW/JA on 14 Oct 26; legal concurred with no changes to the draft waiver language.",
        )];
        doc.signature = Some(SignatureBlock {
            name_line: "JORDAN K. VANCE".into(),
            title_or_office_line: "79 FS/DO".into(),
            organization_line: Some("79th Fighter Squadron".into()),
            electronic_signed_stamp: false,
            person_id: None,
        });
        doc
    }

    fn compact_note_fixture() -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("");
        doc.kind = DocumentKind::MfrCompactNote;
        doc.date = "2026-02-19".parse().unwrap();
        doc.paragraphs = vec![Paragraph::new(
            0,
            "Verified schedule change with 79 FS/DO via phone.",
        )];
        doc.signature = Some(SignatureBlock {
            name_line: "MARTEL R. WESTHALLER III, Colonel, USAF".into(),
            title_or_office_line: "Commander".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });
        doc
    }

    #[test]
    fn plain_text_export_formats_mfr_header() {
        let doc = MfrDocument::new_mfr("Export Smoke Test");
        let bytes = export_document(&doc, ExportFormat::PlainText).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("MEMORANDUM FOR  RECORD"));
        assert!(text.contains("SUBJECT:  Export Smoke Test"));
    }

    #[test]
    fn golden_separate_page_mfr_plain_text() {
        let doc = separate_page_mfr_fixture();
        let actual = String::from_utf8(export_document(&doc, ExportFormat::PlainText).unwrap()).unwrap();
        let expected = concat!(
            "                         DEPARTMENT OF THE AIR FORCE\n",
            "                           20TH FIGHTER WING (ACC)\n",
            "\n",
            "                                                               15 October 2026\n",
            "\n",
            "MEMORANDUM FOR  RECORD\n",
            "\n",
            "SUBJECT:  Summary of Flight Safety Coordination\n",
            "\n",
            "1.  On 14 October 2026, representatives from 79 FS/DO and 20 FW/SE met to\n",
            "review updated local flying area separation procedures and confirm compliance\n",
            "with wing safety guidance.\n",
            "\n",
            "    a.  All aircrew will review the updated departure corridor map prior to\n",
            "local sorties starting 1 November 2026.\n",
            "\n",
            "    b.  Squadron scheduling will incorporate a five-minute safety brief during\n",
            "weekly mass briefings.\n",
            "\n",
            "2.  Direct questions regarding this record to Maj Jordan K. Vance at DSN\n",
            "555-0142.\n",
            "\n",
            "\n",
            "\n",
            "                                          //SIGNED//\n",
            "                                          JORDAN K. VANCE\n",
            "                                          79 FS/DO\n",
            "\n",
            "\n",
            "Attachment:\n",
            "79 FS Departure Corridor Map, 14 Oct 26\n",
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn golden_separate_page_mfr_markdown() {
        let doc = separate_page_mfr_fixture();
        let actual = String::from_utf8(export_document(&doc, ExportFormat::Markdown).unwrap()).unwrap();
        let expected = concat!(
            "# DEPARTMENT OF THE AIR FORCE\n",
            "## 20TH FIGHTER WING (ACC)\n",
            "\n",
            "- **Date:** 15 October 2026\n",
            "- **MEMORANDUM FOR:** RECORD\n",
            "- **SUBJECT:** Summary of Flight Safety Coordination\n",
            "\n",
            "---\n",
            "\n",
            "1. On 14 October 2026, representatives from 79 FS/DO and 20 FW/SE met to review updated local flying area separation procedures and confirm compliance with wing safety guidance.\n",
            "   - **a.** All aircrew will review the updated departure corridor map prior to local sorties starting 1 November 2026.\n",
            "   - **b.** Squadron scheduling will incorporate a five-minute safety brief during weekly mass briefings.\n",
            "\n",
            "2. Direct questions regarding this record to Maj Jordan K. Vance at DSN 555-0142.\n",
            "\n",
            "---\n",
            "\n",
            "> //SIGNED//\\\n",
            "> **JORDAN K. VANCE**\\\n",
            "> 79 FS/DO\n",
            "\n",
            "### Attachment\n",
            "\n",
            "- 79 FS Departure Corridor Map, 14 Oct 26\n",
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn golden_official_memo_plain_text() {
        let doc = official_memo_fixture();
        let actual = String::from_utf8(export_document(&doc, ExportFormat::PlainText).unwrap()).unwrap();
        let expected = concat!(
            "                         DEPARTMENT OF THE AIR FORCE\n",
            "                           20TH FIGHTER WING (ACC)\n",
            "\n",
            "                                                               15 October 2026\n",
            "\n",
            "MEMORANDUM FOR  79 FS/CC\n",
            "                55 FS/CC\n",
            "                ATTENTION:  MAJ THOMAS MOORE\n",
            "\n",
            "FROM:  20 FW/CC\n",
            "       524 Stuart St\n",
            "       Shaw AFB SC  29152-5000\n",
            "\n",
            "SUBJECT:  Updated Squadron Readiness Reporting Standards (SUSPENSE: 1 November\n",
            "          2026)\n",
            "\n",
            "References:  (a) AFMAN 33-326, 25 November 2011, Preparing Official\n",
            "                 Communications\n",
            "             (b) ACC/A3 Memo, 12 August 2026, Wing Readiness Reporting (NOTAL)\n",
            "\n",
            "1.  This memorandum establishes updated readiness reporting timelines across\n",
            "all operational fighter squadrons.\n",
            "\n",
            "2.  If you have any questions, contact Capt Alex Morgan at DSN 555-0199 or\n",
            "alex.morgan@us.af.mil.\n",
            "\n",
            "                                          FOR THE COMMANDER\n",
            "\n",
            "\n",
            "\n",
            "                                          //SIGNED//\n",
            "JANE A. DOE, Capt, USAF                   MARGARETTE S. LEWIS, Colonel, USAF\n",
            "Chief, Readiness Plans                    Vice Commander\n",
            "\n",
            "\n",
            "2 Attachments:\n",
            "1. 20 FW Readiness Checklist, 10 Oct 26 (U)(2)\n",
            "2. ACC Readiness Supplement, 1 Sep 26 (sep cover) (NOTAL)\n",
            "\n",
            "cc:\n",
            "HQ ACC/A3 wo/Atch\n",
            "20 OG/CC\n",
            "\n",
            "DISTRIBUTION:\n",
            "79 FS/DO\n",
            "55 FS/DO\n",
            "\n",
            "AFD: 20FW/XP/readiness_2026.mfr\n",
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn golden_official_memo_markdown() {
        let doc = official_memo_fixture();
        let actual = String::from_utf8(export_document(&doc, ExportFormat::Markdown).unwrap()).unwrap();
        let expected = concat!(
            "# DEPARTMENT OF THE AIR FORCE\n",
            "## 20TH FIGHTER WING (ACC)\n",
            "\n",
            "- **Date:** 15 October 2026\n",
            "- **MEMORANDUM FOR:**\n",
            "  - 79 FS/CC\n",
            "  - 55 FS/CC\n",
            "- **ATTENTION:** MAJ THOMAS MOORE\n",
            "- **FROM:**\n",
            "  - 20 FW/CC\n",
            "  - 524 Stuart St\n",
            "  - Shaw AFB SC  29152-5000\n",
            "- **SUBJECT:** Updated Squadron Readiness Reporting Standards (SUSPENSE: 1 November 2026)\n",
            "- **References:**\n",
            "  - (a) AFMAN 33-326, 25 November 2011, Preparing Official Communications\n",
            "  - (b) ACC/A3 Memo, 12 August 2026, Wing Readiness Reporting (NOTAL)\n",
            "\n",
            "---\n",
            "\n",
            "1. This memorandum establishes updated readiness reporting timelines across all operational fighter squadrons.\n",
            "\n",
            "2. If you have any questions, contact Capt Alex Morgan at DSN 555-0199 or alex.morgan@us.af.mil.\n",
            "\n",
            "---\n",
            "\n",
            "*FOR THE COMMANDER*\n",
            "\n",
            "| | |\n",
            "|---|---|\n",
            "| **JANE A. DOE, Capt, USAF**<br>Chief, Readiness Plans | //SIGNED//<br>**MARGARETTE S. LEWIS, Colonel, USAF**<br>Vice Commander |\n",
            "\n",
            "### 2 Attachments\n",
            "\n",
            "1. 20 FW Readiness Checklist, 10 Oct 26 (U)(2)\n",
            "2. ACC Readiness Supplement, 1 Sep 26 (sep cover) (NOTAL)\n",
            "\n",
            "**cc:**\n",
            "\n",
            "- HQ ACC/A3 wo/Atch\n",
            "- 20 OG/CC\n",
            "\n",
            "**DISTRIBUTION:**\n",
            "\n",
            "- 79 FS/DO\n",
            "- 55 FS/DO\n",
            "\n",
            "`AFD: 20FW/XP/readiness_2026.mfr`\n",
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn golden_explanatory_note_plain_text_and_markdown() {
        let doc = explanatory_note_fixture();

        let txt = String::from_utf8(export_document(&doc, ExportFormat::PlainText).unwrap()).unwrap();
        let expected_txt = concat!(
            "MEMO FOR RECORD                                                      15 Oct 26\n",
            "\n",
            "Coordinated verbally with 20 FW/JA on 14 Oct 26; legal concurred with no\n",
            "changes to the draft waiver language.\n",
            "                                          VANCE\n",
        );
        assert_eq!(txt, expected_txt);
        assert!(!txt.contains("SUBJECT:"));
        assert!(!txt.contains("FROM:"));
        assert!(!txt.contains("79th Fighter Squadron"));

        let md = String::from_utf8(export_document(&doc, ExportFormat::Markdown).unwrap()).unwrap();
        let expected_md = concat!(
            "## MEMO FOR RECORD\n",
            "\n",
            "- **Date:** 15 Oct 26\n",
            "\n",
            "---\n",
            "\n",
            "Coordinated verbally with 20 FW/JA on 14 Oct 26; legal concurred with no changes to the draft waiver language.\n",
            "\n",
            "> **VANCE**\n",
        );
        assert_eq!(md, expected_md);

        // Verify MR ON REVERSE variant support
        let mut reverse_doc = doc.clone();
        reverse_doc.memorandum_for = vec!["MR ON REVERSE".into()];
        let rev_txt =
            String::from_utf8(export_document(&reverse_doc, ExportFormat::PlainText).unwrap())
                .unwrap();
        assert!(rev_txt.starts_with("MR ON REVERSE"));
    }

    #[test]
    fn golden_compact_note_plain_text_and_markdown() {
        let doc = compact_note_fixture();

        let txt = String::from_utf8(export_document(&doc, ExportFormat::PlainText).unwrap()).unwrap();
        // AFH 33-337 p. 188: last name and day/month sign-off below the text at 4.5".
        let expected_txt = concat!(
            "MR:  Verified schedule change with 79 FS/DO via phone.\n",
            "                                          WESTHALLER\n",
            "                                          19 Feb\n",
        );
        assert_eq!(txt, expected_txt);

        let md = String::from_utf8(export_document(&doc, ExportFormat::Markdown).unwrap()).unwrap();
        let expected_md =
            "**MR:** Verified schedule change with 79 FS/DO via phone. — *WESTHALLER, 19 Feb*\n";
        assert_eq!(md, expected_md);
    }

    #[test]
    fn in_turn_and_indorsement_variants_render_cleanly() {
        // IN TURN memo
        let mut in_turn = MfrDocument::new_mfr("Quarterly Exercise Routing");
        in_turn.kind = DocumentKind::InTurnMemo;
        in_turn.date = "2026-10-15".parse().unwrap();
        in_turn.letterhead.mode = LetterheadMode::PlainBond;
        in_turn.memorandum_for = vec!["79 FS/DO".into(), "79 FS/CC".into(), "20 OG/CC".into()];
        in_turn.from = Some(OriginAddress {
            org_symbol: "20 FW/XP".into(),
            street_address: None,
            city_state_zip: None,
        });
        in_turn.paragraphs = vec![Paragraph::new(0, "Review and initial in sequence.")];

        let in_turn_txt =
            String::from_utf8(export_document(&in_turn, ExportFormat::PlainText).unwrap()).unwrap();
        assert!(in_turn_txt.contains(
            "MEMORANDUM FOR  79 FS/DO\n                79 FS/CC\n                20 OG/CC\n                IN TURN\n"
        ));
        assert!(!in_turn_txt.contains("DEPARTMENT OF THE AIR FORCE"));

        let in_turn_md =
            String::from_utf8(export_document(&in_turn, ExportFormat::Markdown).unwrap()).unwrap();
        assert!(in_turn_md.contains("  - *IN TURN*\n"));

        // Indorsement memo
        let mut ind_doc = MfrDocument::new_mfr("Training Request");
        ind_doc.kind = DocumentKind::IndorsementMemo;
        ind_doc.date = "2026-10-15".parse().unwrap();
        ind_doc.letterhead.mode = LetterheadMode::PlainBond;
        ind_doc.memorandum_for = vec!["20 OG/CC".into()];
        ind_doc.from = Some(OriginAddress {
            org_symbol: "79 FS/CC".into(),
            street_address: None,
            city_state_zip: None,
        });
        ind_doc.paragraphs = vec![Paragraph::new(0, "Request approval for TDY attendance.")];
        ind_doc.indorsements = vec![
            IndorsementBlock {
                id: test_uuid(8).parse().unwrap(),
                number: 1,
                office_symbol: "20 OG/CC".into(),
                date: "2026-10-16".parse().unwrap(),
                memorandum_for: "20 FW/CC".into(),
                paragraphs: vec![Paragraph::new(0, "Concur and recommend approval.")],
                signature: Some(SignatureBlock {
                    name_line: "SAMUEL T. COLE, Colonel, USAF".into(),
                    title_or_office_line: "Commander".into(),
                    organization_line: None,
                    electronic_signed_stamp: false,
                    person_id: None,
                }),
            },
            IndorsementBlock {
                id: test_uuid(9).parse().unwrap(),
                number: 2,
                office_symbol: "20 FW/CC".into(),
                date: "2026-10-17".parse().unwrap(),
                memorandum_for: "79 FS/CC".into(),
                paragraphs: vec![Paragraph::new(0, "Approved.")],
                signature: None,
            },
        ];

        let ind_txt =
            String::from_utf8(export_document(&ind_doc, ExportFormat::PlainText).unwrap()).unwrap();
        assert!(ind_txt.contains(
            "1st Ind, 20 OG/CC                                              16 October 2026"
        ));
        assert!(ind_txt.contains("MEMORANDUM FOR  20 FW/CC"));
        assert!(ind_txt.contains(
            "2d Ind, 20 FW/CC                                               17 October 2026"
        ));

        let ind_md =
            String::from_utf8(export_document(&ind_doc, ExportFormat::Markdown).unwrap()).unwrap();
        assert!(ind_md.contains("## 1st Ind, 20 OG/CC"));
        assert!(ind_md.contains("## 2d Ind, 20 FW/CC"));
    }

    #[test]
    fn seven_level_hierarchy_wraps_flush_left_within_78_columns() {
        let mut doc = MfrDocument::new_mfr("Seven Level Hierarchy Test");
        doc.letterhead.mode = LetterheadMode::PlainBond;
        doc.date = "2026-10-15".parse().unwrap();
        let long_tail = "This paragraph contains enough words to guarantee wrapping onto a second line at column zero per AFH 33-337.";
        doc.paragraphs = (0..=6)
            .map(|depth| Paragraph::new(depth, format!("Level {depth} text. {long_tail}")))
            .collect();

        let txt = String::from_utf8(export_document(&doc, ExportFormat::PlainText).unwrap()).unwrap();

        for line in txt.lines() {
            assert!(
                line.chars().count() <= plaintext::LINE_WIDTH,
                "line exceeded 78 columns ({} chars): {:?}",
                line.chars().count(),
                line
            );
        }

        // Verify all 7 labels appear on their indented first lines
        assert!(txt.contains("\n1.  Level 0 text."));
        assert!(txt.contains("\n    a.  Level 1 text."));
        assert!(txt.contains("\n        (1)  Level 2 text."));
        assert!(txt.contains("\n             (a)  Level 3 text."));
        assert!(txt.contains("\n                  1  Level 4 text."));
        assert!(txt.contains("\n                     a  Level 5 text."));
        assert!(txt.contains("\n                        [1]  Level 6 text."));

        // Verify continuation lines start flush left (col 0, no leading whitespace)
        let body_start = txt.find("\n1.  Level 0").unwrap() + 1;
        for block in txt[body_start..].split("\n\n") {
            let mut lines = block.lines();
            let _first = lines.next().unwrap();
            for cont in lines {
                assert!(
                    !cont.starts_with(' '),
                    "continuation line must wrap flush left, got: {cont:?}"
                );
            }
        }

        // Verify Markdown renders underlined labels for depths 4 and 5
        let md = String::from_utf8(export_document(&doc, ExportFormat::Markdown).unwrap()).unwrap();
        assert!(md.contains("**<u>1</u>**"));
        assert!(md.contains("**<u>a</u>**"));
        assert!(md.contains("**[1]**"));
    }

    #[test]
    fn clipboard_formatter_avoids_hard_wraps_and_ascii_padding() {
        let doc = separate_page_mfr_fixture();
        let clip = export_clipboard_text(&doc);

        // Date is left-aligned (not padded with 60 spaces)
        assert!(clip.starts_with("15 October 2026\n\n"));
        // Long paragraph stays on a single logical line for smooth reflow in email/Word
        assert!(clip.contains(
            "1.  On 14 October 2026, representatives from 79 FS/DO and 20 FW/SE met to review updated local flying area separation procedures and confirm compliance with wing safety guidance.\n"
        ));
        // Signature block has no 42-space ASCII padding
        assert!(clip.contains("//SIGNED//\nJORDAN K. VANCE\n79 FS/DO\n"));
        assert!(!clip.contains("                                          JORDAN"));

        // Compact & Explanatory clipboard outputs
        let compact_clip = export_clipboard_text(&compact_note_fixture());
        assert_eq!(
            compact_clip,
            "MR:  Verified schedule change with 79 FS/DO via phone.\nWESTHALLER\n19 Feb\n"
        );

        let expl_clip = export_clipboard_text(&explanatory_note_fixture());
        assert!(expl_clip.starts_with("MEMO FOR RECORD — 15 Oct 26\n"));
        // Explanatory notes are signed with the last name only (p. 188).
        assert!(expl_clip.ends_with("waiver language.\nVANCE\n"), "{expl_clip}");
        assert!(!expl_clip.contains("79 FS/DO\n"));
    }

    #[test]
    fn mfr_never_emits_from_line_and_stubs_remain_intact() {
        let mut doc = MfrDocument::new_mfr("MFR Without From");
        doc.from = Some(OriginAddress {
            org_symbol: "20 FW/CC".into(),
            street_address: None,
            city_state_zip: None,
        });

        let txt = String::from_utf8(export_document(&doc, ExportFormat::PlainText).unwrap()).unwrap();
        let md = String::from_utf8(export_document(&doc, ExportFormat::Markdown).unwrap()).unwrap();
        let clip = export_clipboard_text(&doc);
        assert!(!txt.contains("FROM:"));
        assert!(!md.contains("**FROM:**"));
        assert!(!clip.contains("FROM:"));

        // Both Pdf and Docx exporters succeed without emitting FROM:
        let pdf_bytes = export_document(&doc, ExportFormat::Pdf).unwrap();
        assert!(pdf_bytes.starts_with(b"%PDF-1.7\n"));
        assert!(!String::from_utf8_lossy(&pdf_bytes).contains("(FROM:"));
        let docx_bytes = export_document(&doc, ExportFormat::Docx).unwrap();
        assert!(docx_bytes.starts_with(b"PK\x03\x04"));
        assert!(!String::from_utf8_lossy(&docx_bytes).contains("FROM:"));
    }

    #[test]
    fn helper_ordinals_and_last_names() {
        assert_eq!(format_ordinal(1), "1st");
        assert_eq!(format_ordinal(2), "2d");
        assert_eq!(format_ordinal(3), "3d");
        assert_eq!(format_ordinal(4), "4th");
        assert_eq!(format_ordinal(11), "11th");
        assert_eq!(format_ordinal(12), "12th");
        assert_eq!(format_ordinal(13), "13th");
        assert_eq!(format_ordinal(21), "21st");

        assert_eq!(extract_last_name("MARGARETTE S. LEWIS, Colonel, USAF"), "LEWIS");
        assert_eq!(extract_last_name("MARTEL R. WESTHALLER III, Col, USAF"), "WESTHALLER");
        assert_eq!(extract_last_name("SMITH"), "SMITH");

        assert_eq!(format_attention_line("Maj Jones"), "ATTENTION:  MAJ JONES");
        assert_eq!(format_attention_line("ATTN: 20 FW/JA"), "ATTN:  20 FW/JA");
        assert_eq!(format_attention_line("THROUGH: 20 OG/CC"), "THROUGH:  20 OG/CC");
    }

    #[test]
    fn single_paragraph_single_reference_and_long_signature_wrap() {
        let mut doc = MfrDocument::new_mfr("Single Paragraph Check");
        doc.kind = DocumentKind::OfficialMemo;
        doc.date = "2026-10-15".parse().unwrap();
        doc.letterhead.mode = LetterheadMode::PlainBond;
        doc.memorandum_for = vec!["20 FW/DO".into()];
        doc.attention = Some("THROUGH: 20 OG/CC".into());
        doc.from = Some(OriginAddress {
            org_symbol: "79 FS/CC".into(),
            street_address: None,
            city_state_zip: None,
        });
        doc.references = vec![ReferenceItem {
            id: test_uuid(10).parse().unwrap(),
            citation: "AFH 33-337, 27 May 2015, The Tongue and Quill".into(),
            notal: true,
        }];
        doc.paragraphs = vec![Paragraph::new(
            0,
            "A single-paragraph memorandum is never numbered per AFH 33-337.",
        )];
        doc.signature = Some(SignatureBlock {
            name_line: "JOSE V. MUNEZ, CMSgt, USAF".into(),
            title_or_office_line: "Chief, Computer Systems and Information Technology Customer Service".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });

        let txt = String::from_utf8(export_document(&doc, ExportFormat::PlainText).unwrap()).unwrap();
        assert!(txt.contains("                THROUGH:  20 OG/CC\n"));
        assert!(txt.contains("Reference:  AFH 33-337, 27 May 2015, The Tongue and Quill (NOTAL)\n"));
        assert!(txt.contains("\nA single-paragraph memorandum is never numbered per AFH 33-337.\n"));
        assert!(!txt.contains("\n1.  A single-paragraph"));
        // Long signature duty title wraps indented under 3rd character (42 + 2 = 44 spaces)
        assert!(txt.contains("                                          Chief, Computer Systems and\n"));
        assert!(txt.contains("                                            Information Technology Customer\n"));
        assert!(txt.contains("                                            Service\n"));

        let md = String::from_utf8(export_document(&doc, ExportFormat::Markdown).unwrap()).unwrap();
        assert!(md.contains("- **THROUGH:** 20 OG/CC\n"));
        assert!(md.contains("- **Reference:** AFH 33-337, 27 May 2015, The Tongue and Quill (NOTAL)\n"));
        assert!(md.contains("\nA single-paragraph memorandum is never numbered per AFH 33-337.\n"));
    }

    #[test]
    fn no_trailing_whitespace_and_empty_document_safety() {
        let fixtures = vec![
            separate_page_mfr_fixture(),
            official_memo_fixture(),
            explanatory_note_fixture(),
            compact_note_fixture(),
            MfrDocument::new_mfr(""),
        ];

        for doc in fixtures {
            let txt =
                String::from_utf8(export_document(&doc, ExportFormat::PlainText).unwrap()).unwrap();
            let md =
                String::from_utf8(export_document(&doc, ExportFormat::Markdown).unwrap()).unwrap();
            let clip = export_clipboard_text(&doc);

            for (label, output) in [("txt", &txt), ("md", &md), ("clip", &clip)] {
                for line in output.lines() {
                    assert_eq!(
                        line,
                        line.trim_end(),
                        "{label} output for {:?} had trailing whitespace on line: {line:?}",
                        doc.kind
                    );
                }
            }
        }
    }

    // ---- Tasker 23 export-audit regressions -------------------------------------------

    #[test]
    fn markdown_escapes_user_text_so_markup_characters_render_literally() {
        let mut doc = official_memo_fixture();
        doc.subject = "Test *bold* and _under_ with <tag> | pipe `tick` \\ slash".into();
        doc.memorandum_for = vec!["79_FS/CC".into()];
        doc.paragraphs = vec![
            Paragraph::new(0, "2. looks like a list and has *stars* and file_name.txt"),
            Paragraph::new(1, "# not a heading"),
        ];
        doc.signature = Some(SignatureBlock {
            name_line: "A *B* C_D, Maj, USAF".into(),
            title_or_office_line: "Chief | Boss".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });
        doc.dual_signature_left = None;
        doc.automated_file_designator = Some("afd`tick".into());
        let md = String::from_utf8(export_document(&doc, ExportFormat::Markdown).unwrap()).unwrap();

        assert!(md.contains(
            "- **SUBJECT:** Test \\*bold\\* and \\_under\\_ with \\<tag> \\| pipe \\`tick\\` \\\\ slash"
        ), "{md}");
        assert!(md.contains("- **MEMORANDUM FOR:** 79\\_FS/CC"), "{md}");
        assert!(md.contains("1. 2. looks like a list and has \\*stars\\* and file\\_name.txt"), "{md}");
        assert!(md.contains("   - **a.** # not a heading"), "{md}");
        assert!(md.contains("> **A \\*B\\* C\\_D, Maj, USAF**\\\n> Chief \\| Boss"), "{md}");
        assert!(md.contains("`` afd`tick ``"), "{md}");

        // Unnumbered single paragraphs that would start a list/heading are neutralized too.
        let mut single = separate_page_mfr_fixture();
        single.paragraphs = vec![Paragraph::new(0, "3. not a list, # not a heading")];
        let md = String::from_utf8(export_document(&single, ExportFormat::Markdown).unwrap()).unwrap();
        assert!(md.contains("\n3\\. not a list, # not a heading\n"), "{md}");

        // Compact notes escape their body and last name too.
        let mut compact = compact_note_fixture();
        compact.paragraphs = vec![Paragraph::new(0, "ran *test_suite*")];
        let md = String::from_utf8(export_document(&compact, ExportFormat::Markdown).unwrap()).unwrap();
        assert!(md.contains("ran \\*test\\_suite\\*"), "{md}");
    }

    #[test]
    fn markdown_signature_pipe_in_dual_table_cell_is_escaped_once() {
        let mut doc = official_memo_fixture();
        doc.dual_signature_left.as_mut().unwrap().title_or_office_line = "A | B".into();
        let md = String::from_utf8(export_document(&doc, ExportFormat::Markdown).unwrap()).unwrap();
        assert!(md.contains("A \\| B"), "{md}");
        assert!(!md.contains("A \\\\| B"), "double-escaped pipe: {md}");
    }

    // ---- Tasker 23 export-audit regressions: cross-format parity ----------------------

    /// Words the PDF draws (layout elements in reading order, minus letterhead and page numbers).
    fn pdf_words(doc: &MfrDocument) -> Vec<String> {
        use mfr_layout::ElementKind;
        let r = mfr_layout::layout_document(doc);
        let mut rows: Vec<(usize, i32, f32, String)> = Vec::new();
        for page in &r.pages {
            for e in &page.elements {
                if matches!(
                    e.kind,
                    ElementKind::PageNumber
                        | ElementKind::LetterheadDepartment
                        | ElementKind::LetterheadOrganization
                ) {
                    continue;
                }
                rows.push((page.index, (e.y_pt * 10.0).round() as i32, e.x_pt, e.text.clone()));
            }
        }
        rows.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)).then(a.2.total_cmp(&b.2)));
        rows.iter()
            .flat_map(|r| r.3.split_whitespace().map(str::to_string).collect::<Vec<_>>())
            .collect()
    }

    fn text_words(doc: &MfrDocument) -> Vec<String> {
        let txt = String::from_utf8(export_document(doc, ExportFormat::PlainText).unwrap()).unwrap();
        let letterhead = [
            doc.letterhead.department_line.trim(),
            doc.letterhead.organization_line.trim(),
        ];
        txt.lines()
            .filter(|l| !letterhead.contains(&l.trim()))
            .flat_map(|l| l.split_whitespace().map(str::to_string).collect::<Vec<_>>())
            .collect()
    }

    fn parity_fixtures() -> Vec<(&'static str, MfrDocument)> {
        let mut indorsed = official_memo_fixture();
        indorsed.kind = DocumentKind::IndorsementMemo;
        indorsed.add_indorsement("20 OG/CC", "20 FW/CC").paragraphs =
            vec![Paragraph::new(0, "Concur. Recommend approval.")];
        let mut in_turn = official_memo_fixture();
        in_turn.kind = DocumentKind::InTurnMemo;
        vec![
            ("separate-page MFR", separate_page_mfr_fixture()),
            ("official memo", official_memo_fixture()),
            ("in turn", in_turn),
            ("indorsement", indorsed),
            ("explanatory note", explanatory_note_fixture()),
            ("compact note", compact_note_fixture()),
            ("decision memo", decision_memo_fixture()),
        ]
    }

    /// Single-signer decision memo with an AFD, a decided decision block, and a 1st Ind.
    fn decision_memo_fixture() -> MfrDocument {
        let mut doc = official_memo_fixture();
        doc.dual_signature_left = None;
        doc.set_document_kind(DocumentKind::DecisionMemo, None);
        let d = &mut doc.decision_blocks[0];
        d.heading = Some("20 FW/CC DECISION".into());
        d.date = "2026-10-20".parse().ok();
        d.signature = Some(SignatureBlock {
            name_line: "JANE R. ROE, Colonel, USAF".into(),
            title_or_office_line: "Commander".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });
        doc.add_indorsement("20 OG/CC", "20 FW/CC").paragraphs =
            vec![Paragraph::new(0, "Concur. Recommend approval.")];
        doc.kind = DocumentKind::DecisionMemo;
        doc
    }

    #[test]
    fn pdf_and_plain_text_carry_the_same_words_in_the_same_order() {
        for (label, doc) in parity_fixtures() {
            let mut pdf = pdf_words(&doc);
            let mut txt = text_words(&doc);
            if label == "compact note" {
                // The PDF sets the sign-off on its own lines; text/markdown keep it inline in
                // parentheses (SPEC "inline"), so compare the words without that punctuation.
                for w in pdf.iter_mut().chain(txt.iter_mut()) {
                    *w = w.trim_matches(|c| matches!(c, '(' | ')' | ',')).to_string();
                }
            }
            if doc.dual_signature_left.is_some() {
                // Side-by-side signature columns interleave row by row in reading order.
                pdf.sort();
                txt.sort();
            }
            if pdf != txt {
                let first = pdf.iter().zip(&txt).position(|(a, b)| a != b).unwrap_or(pdf.len().min(txt.len()));
                panic!(
                    "{label}: PDF and plain-text word streams diverge at word {first}\n pdf: {:?}\n txt: {:?}",
                    &pdf[first.saturating_sub(3)..(first + 6).min(pdf.len())],
                    &txt[first.saturating_sub(3)..(first + 6).min(txt.len())],
                );
            }
        }
    }

    // ---- AFH 33-337 compliance-fix regressions ----------------------------------------

    fn txt(doc: &MfrDocument) -> String {
        String::from_utf8(export_document(doc, ExportFormat::PlainText).unwrap()).unwrap()
    }

    fn md(doc: &MfrDocument) -> String {
        String::from_utf8(export_document(doc, ExportFormat::Markdown).unwrap()).unwrap()
    }

    #[test]
    fn empty_memorandum_for_defaults_to_record() {
        let mut doc = separate_page_mfr_fixture();
        doc.memorandum_for.clear();
        assert!(txt(&doc).contains("\nMEMORANDUM FOR  RECORD\n"));
        assert!(md(&doc).contains("- **MEMORANDUM FOR:** RECORD\n"));
        assert!(export_clipboard_text(&doc).contains("MEMORANDUM FOR  RECORD\n"));
        doc.memorandum_for = vec!["  ".into()];
        assert!(txt(&doc).contains("\nMEMORANDUM FOR  RECORD\n"));
    }

    #[test]
    fn plain_text_aligns_two_digit_labels_under_parent_text() {
        let mut doc = MfrDocument::new_mfr("Ten Paragraphs");
        doc.letterhead.mode = LetterheadMode::PlainBond;
        doc.paragraphs = (0..10).map(|i| Paragraph::new(0, format!("Para {i}."))).collect();
        doc.paragraphs.push(Paragraph::new(1, "Sub a."));
        doc.paragraphs.push(Paragraph::new(1, "Sub b."));
        doc.paragraphs.extend((0..10).map(|i| Paragraph::new(2, format!("Deep {i}."))));
        let t = txt(&doc);
        // `10.  ` puts the parent text at column 5, so `a.` starts there.
        assert!(t.contains("\n10.  Para 9.\n"), "{t}");
        assert!(t.contains("\n     a.  Sub a.\n"), "{t}");
        // `(1)` aligns under the `b.` text (5 + 4 = 9); `(10)` takes the same column.
        assert!(t.contains("\n         (1)  Deep 0.\n"), "{t}");
        assert!(t.contains("\n         (10)  Deep 9.\n"), "{t}");
    }

    #[test]
    fn plain_text_indorsement_and_afd_spacing() {
        let mut doc = official_memo_fixture();
        doc.kind = DocumentKind::IndorsementMemo;
        doc.attachments.clear();
        doc.courtesy_copies.clear();
        doc.distribution.clear();
        doc.automated_file_designator = None;
        doc.add_indorsement("20 OG/CC", "20 FW/CC").paragraphs[0].text = "Concur.".into();
        let t = txt(&doc);
        // 1st Ind on the 2nd line below the last element (1 blank line, p. 182).
        assert!(t.contains("Vice Commander\n\n1st Ind, 20 OG/CC"), "{t}");

        // AFD: 2nd line below DISTRIBUTION (1 blank line); 3rd line below a bare signature.
        let t = txt(&official_memo_fixture());
        assert!(t.contains("55 FS/DO\n\nAFD: "), "{t}");
        let mut bare = official_memo_fixture();
        bare.attachments.clear();
        bare.courtesy_copies.clear();
        bare.distribution.clear();
        assert!(txt(&bare).contains("Vice Commander\n\n\nAFD: "));
    }

    #[test]
    fn plain_text_separate_page_indorsement_heading() {
        let mut doc = official_memo_fixture();
        doc.kind = DocumentKind::IndorsementMemo;
        doc.auto_fit_font = false;
        let ind = doc.add_indorsement("20 OG/CC", "20 FW/CC");
        ind.date = "2026-10-16".parse().unwrap();
        ind.paragraphs[0].text = "Concur.".into();
        while mfr_layout::layout_document(&doc).separate_page_indorsements.is_empty() {
            doc.paragraphs.insert(0, Paragraph::new(0, "Additional justification line."));
            assert!(doc.paragraphs.len() < 80);
        }
        let t = txt(&doc);
        let expected = concat!(
            "\u{c}\n",
            "1st Ind to 20 FW/CC, 15 October 2026, Updated Squadron Readiness Reporting\n",
            "Standards\n",
            "\n",
            "20 OG/CC                                                       16 October 2026\n",
            "\n",
            "MEMORANDUM FOR  20 FW/CC\n",
        );
        assert!(t.contains(expected), "{t}");
        assert!(!t.contains("1st Ind, 20 OG/CC"));
    }

    #[test]
    fn plain_text_closing_without_signer_follows_text_after_one_blank_line() {
        let mut doc = separate_page_mfr_fixture();
        doc.signature = None;
        let t = txt(&doc);
        assert!(t.ends_with("555-0142.\n\nAttachment:\n79 FS Departure Corridor Map, 14 Oct 26\n"), "{t}");
    }

    #[test]
    fn clipboard_attention_aligns_under_first_addressee() {
        let clip = export_clipboard_text(&official_memo_fixture());
        assert!(clip.contains(
            "MEMORANDUM FOR  79 FS/CC\n                55 FS/CC\n                ATTENTION:  MAJ THOMAS MOORE\n"
        ), "{clip}");
    }

    // ---- Decision memorandum & AFH 33-337 pass-2 regressions -------------------------

    #[test]
    fn decision_blocks_render_in_text_markdown_and_clipboard_after_the_afd() {
        let mut doc = decision_memo_fixture();
        doc.decision_blocks[0].outcome = Some(mfr_core::DecisionOutcome::Approved);
        doc.decision_blocks[0].comments = Some("Execute in FY27.".into());
        let t = txt(&doc);
        let afd = t.find("AFD: ").unwrap();
        let choice = t.find("[X] APPROVE / DISAPPROVE").expect("decision line");
        let ind = t.find("1st Ind").unwrap();
        assert!(afd < choice && choice < ind, "{t}");
        assert!(t.contains("Comments:  Execute in FY27.\n"));
        // 4 blank signing lines, approver at column 42.
        assert!(t.contains(&format!("Execute in FY27.\n\n\n\n\n{}JANE R. ROE, Colonel, USAF\n", " ".repeat(42))), "{t}");

        let m = md(&doc);
        assert!(m.find("`AFD: ").unwrap() < m.find("### 20 FW/CC DECISION").unwrap());
        assert!(m.contains("- **Decision:** [x] <u>APPROVE</u> / [ ] DISAPPROVE\n"), "{m}");
        assert!(m.find("### 20 FW/CC DECISION").unwrap() < m.find("1st Ind").unwrap());

        let c = export_clipboard_text(&doc);
        assert!(c.find("AFD: ").unwrap() < c.find("[X] APPROVE / DISAPPROVE").unwrap());
        assert!(c.find("[X] APPROVE").unwrap() < c.find("1st Ind").unwrap());
    }

    #[test]
    fn afd_precedes_indorsements_in_text_and_markdown() {
        let mut doc = official_memo_fixture();
        doc.kind = DocumentKind::IndorsementMemo;
        doc.add_indorsement("20 OG/CC", "20 FW/CC").paragraphs[0].text = "Concur.".into();
        let t = txt(&doc);
        assert!(t.find("AFD: ").unwrap() < t.find("1st Ind").unwrap(), "{t}");
        let m = md(&doc);
        assert!(m.find("`AFD: ").unwrap() < m.find("1st Ind").unwrap(), "{m}");
    }

    #[test]
    fn record_copy_markers_carry_no_date_in_text_and_markdown() {
        let mut doc = explanatory_note_fixture();
        for marker in ["MR ATTACHED", "MR ON REVERSE"] {
            doc.memorandum_for = vec![marker.into()];
            let t = txt(&doc);
            assert!(t.starts_with(&format!("{marker}\n")), "{t}");
            assert!(!t.contains("15 Oct 26"), "{t}");
            let m = md(&doc);
            assert!(m.starts_with(&format!("## {marker}\n")));
            assert!(!m.contains("**Date:**"), "{m}");
        }
        doc.memorandum_for = vec!["RECORD".into()];
        assert!(txt(&doc).lines().next().unwrap().ends_with("15 Oct 26"));
        assert!(md(&doc).contains("- **Date:** 15 Oct 26\n"));
    }

    #[test]
    fn plain_text_long_single_signer_name_moves_left_and_from_is_uppercase() {
        let mut doc = official_memo_fixture();
        doc.dual_signature_left = None;
        doc.from.as_mut().unwrap().org_symbol = "20 fw/cc".into();
        let long = "BARTHOLOMEW A. MONTGOMERY-WESTHALLER, Lieutenant General, USAF";
        doc.signature.as_mut().unwrap().name_line = long.into();
        let t = txt(&doc);
        let line = t.lines().find(|l| l.contains("BARTHOLOMEW")).unwrap();
        assert_eq!(line.trim_start(), long, "name is never wrapped");
        assert_eq!(line.len(), plaintext::LINE_WIDTH, "flush with the right margin");
        assert!(t.contains("\nFROM:  20 FW/CC\n"));
        assert!(md(&doc).contains("20 FW/CC"));
    }

    #[test]
    fn pdf_reserves_signature_fields_for_indorsers_and_approvers() {
        let mut doc = decision_memo_fixture();
        doc.indorsements[0].signature = Some(SignatureBlock {
            name_line: "PAT Q. MORGAN, Colonel, USAF".into(),
            title_or_office_line: "Commander".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });
        let pdf = PdfExporter::new().reserve_signature_field(true).render(&doc).unwrap();
        let raw = String::from_utf8_lossy(&pdf);
        for name in ["SignaturePrimary", "SignatureApprover1", "SignatureIndorser1"] {
            assert!(raw.contains(name), "missing {name}");
        }
        let r = mfr_layout::layout_document(&doc);
        assert!(r.signatures.iter().any(|s| s.role == mfr_layout::SignatureRole::Approver(0)));
        assert!(r.signatures.iter().any(|s| s.role == mfr_layout::SignatureRole::Indorser(0)));
    }
}

