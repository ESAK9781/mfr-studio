//! Attachment rules: `TNQ-ATCH-001` and `TNQ-ATCH-002`.

use mfr_core::MfrDocument;

use crate::util::contains_phrase;
use crate::{Diagnostic, DiagnosticTarget, Severity};

const VAGUE_PHRASES: &[&str] = &["as stated", "as described above", "a/s"];

pub(crate) fn check(doc: &MfrDocument, out: &mut Vec<Diagnostic>) {
    // TNQ-ATCH-001: vague attachment wording
    for atch in &doc.attachments {
        let lower = atch.description.to_lowercase();
        if VAGUE_PHRASES.iter().any(|p| contains_phrase(&lower, p)) {
            out.push(Diagnostic::new(
                "TNQ-ATCH-001",
                Severity::Error,
                "Avoid vague attachment descriptions like \"as stated\" or \"a/s\"; describe the attachment.",
                "AFH 33-337, p. 171",
                DiagnosticTarget::Attachment(atch.id),
                None,
            ));
        }
    }

    check_references(doc, out);
}

/// Attachment mentions found in one block of text.
#[derive(Default)]
struct Mentions {
    /// 1-based attachment numbers cited explicitly (`Attachment 2`, `Atch 1-3`).
    numbers: Vec<usize>,
    /// A mention with no number (`see the attachment`).
    bare: bool,
}

/// Finds `attachment(s)` / `atch(s)` mentions and the numbers that follow them.
fn scan_mentions(text: &str) -> Mentions {
    let lower = text.to_ascii_lowercase();
    let b = lower.as_bytes();
    let mut m = Mentions::default();
    let mut i = 0;
    while i < b.len() {
        // Longest keywords first so `attachments` is not read as `attachment` + `s`.
        let kw = ["attachments", "attachment", "atchs", "atch"]
            .iter()
            .find(|kw| b[i..].starts_with(kw.as_bytes()))
            .map(|kw| kw.len());
        let at_word_start = i == 0 || !b[i - 1].is_ascii_alphanumeric();
        match kw {
            Some(len) if at_word_start && !b.get(i + len).is_some_and(u8::is_ascii_alphanumeric) => {
                let (numbers, end) = parse_numbers(&lower, i + len);
                m.bare |= numbers.is_empty();
                m.numbers.extend(numbers);
                i = end.max(i + len);
            }
            _ => i += 1,
        }
    }
    m
}

/// Parses `1`, `1, 2`, `1 and 2`, `1-3`, `1 through 3` starting at byte `pos`.
fn parse_numbers(s: &str, mut pos: usize) -> (Vec<usize>, usize) {
    let b = s.as_bytes();
    let mut nums: Vec<usize> = Vec::new();
    let mut range_pending = false;
    let skip_ws = |mut p: usize| {
        while b.get(p).is_some_and(u8::is_ascii_whitespace) {
            p += 1;
        }
        p
    };
    loop {
        let start = skip_ws(pos);
        let digits = b[start.min(b.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 || digits > 3 {
            break;
        }
        let n: usize = s[start..start + digits].parse().unwrap_or(0);
        if range_pending {
            if let Some(&from) = nums.last() {
                nums.extend(from + 1..=n.max(from));
            }
            range_pending = false;
        } else {
            nums.push(n);
        }
        pos = start + digits;

        // Separator before the next number, if any.
        let sep = skip_ws(pos);
        let rest = &s[sep..];
        if rest.starts_with('-') || rest.starts_with('\u{2013}') {
            range_pending = true;
            pos = sep + rest.chars().next().map_or(1, char::len_utf8);
        } else if let Some(r) = ["through", "thru"].iter().find(|w| rest.starts_with(**w)) {
            range_pending = true;
            pos = sep + r.len();
        } else if rest.starts_with(',') || rest.starts_with('&') {
            pos = sep + 1;
            let after = skip_ws(pos);
            if s[after..].starts_with("and ") {
                pos = after + 3;
            }
        } else if rest.starts_with("and ") {
            pos = sep + 3;
        } else {
            break;
        }
    }
    (nums, pos)
}

// ---------------------------------------------------------------------------
// TNQ-ATCH-002: closing list vs. body references
// ---------------------------------------------------------------------------

fn check_references(doc: &MfrDocument, out: &mut Vec<Diagnostic>) {
    let count = doc.attachments.len();
    let body = doc
        .paragraphs
        .iter()
        .chain(doc.indorsements.iter().flat_map(|i| i.paragraphs.iter()));

    let mut cited = vec![false; count];
    let mut any_bare = false;
    // Attachment numbers in the order they are first mentioned.
    let mut first_mentions: Vec<usize> = Vec::new();

    for p in body {
        let m = scan_mentions(&p.text);
        any_bare |= m.bare;
        let mut dangling = m.bare && count == 0;
        for &n in &m.numbers {
            match n.checked_sub(1).and_then(|i| cited.get_mut(i)) {
                Some(slot) => {
                    if !*slot {
                        first_mentions.push(n);
                    }
                    *slot = true;
                }
                None => dangling = true,
            }
        }
        if dangling {
            out.push(Diagnostic::new(
                "TNQ-ATCH-002",
                Severity::Warning,
                "Body text refers to an attachment that is not listed in the closing attachments.",
                "AFH 33-337, p. 171",
                DiagnosticTarget::Paragraph(p.id),
                None,
            ));
        }
    }

    // Attachments are numbered in the order they are first mentioned in the text.
    if first_mentions.windows(2).any(|w| w[0] > w[1]) {
        out.push(Diagnostic::new(
            "TNQ-ATCH-002",
            Severity::Warning,
            format!(
                "List attachments in the order they are mentioned in the text (mentioned as {}).",
                first_mentions
                    .iter()
                    .map(|n| format!("Atch {n}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            "AFH 33-337, p. 171",
            DiagnosticTarget::Document,
            None,
        ));
    }

    // A numberless mention ("see the attachment") cannot be tied to one item, so it covers all.
    for (atch, cited) in doc.attachments.iter().zip(cited) {
        if !cited && !any_bare {
            out.push(Diagnostic::new(
                "TNQ-ATCH-002",
                Severity::Warning,
                "Attachment is listed in the closing but never referenced in the body text.",
                "AFH 33-337, p. 171",
                DiagnosticTarget::Attachment(atch.id),
                None,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lint_document;
    use mfr_core::{AttachmentItem, Paragraph};
    use mfr_layout::compute_layout_metrics;
    use uuid::Uuid;

    fn atch(desc: &str) -> AttachmentItem {
        AttachmentItem {
            id: Uuid::new_v4(),
            description: desc.into(),
            classification: None,
            copies: None,
            separate_cover: false,
            notal: false,
        }
    }

    fn doc(body: &[&str], atchs: &[&str]) -> MfrDocument {
        let mut d = MfrDocument::new_mfr("Clean Subject");
        d.paragraphs = body.iter().map(|t| Paragraph::new(0, *t)).collect();
        d.attachments = atchs.iter().map(|a| atch(a)).collect();
        d
    }

    fn diags(d: &MfrDocument, rule: &str) -> Vec<Diagnostic> {
        lint_document(d, &compute_layout_metrics(d))
            .into_iter()
            .filter(|x| x.rule_id == rule)
            .collect()
    }

    #[test]
    fn atch_001_flags_vague_wording() {
        for vague in ["As stated", "Roster, a/s", "Memo as described above", "AS STATED"] {
            let d = doc(&["See Attachment 1."], &[vague]);
            let hits = diags(&d, "TNQ-ATCH-001");
            assert_eq!(hits.len(), 1, "{vague}");
            assert_eq!(hits[0].severity, Severity::Error);
            assert_eq!(hits[0].target, DiagnosticTarget::Attachment(d.attachments[0].id));
            assert!(hits[0].fix.is_none());
        }
    }

    #[test]
    fn atch_001_accepts_specific_descriptions() {
        for ok in ["Training Roster, 12 Oct 2026", "Data/summary sheet", "Has stated goals"] {
            let d = doc(&["See Attachment 1."], &[ok]);
            assert!(diags(&d, "TNQ-ATCH-001").is_empty(), "{ok}");
        }
    }

    #[test]
    fn atch_002_unreferenced_attachment() {
        let d = doc(&["No mention of anything."], &["Roster"]);
        let hits = diags(&d, "TNQ-ATCH-002");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].severity, Severity::Warning);
        assert_eq!(hits[0].target, DiagnosticTarget::Attachment(d.attachments[0].id));
    }

    #[test]
    fn atch_002_numbered_references_are_matched_per_item() {
        let d = doc(&["See Attachment 1 and the Atch 3."], &["One", "Two", "Three"]);
        let hits = diags(&d, "TNQ-ATCH-002");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].target, DiagnosticTarget::Attachment(d.attachments[1].id));

        for text in [
            "Attachments 1, 2, and 3 apply.",
            "Attachments 1-3 apply.",
            "Atchs 1 through 3 apply.",
            "See atch 1 & 2 and attachment 3.",
        ] {
            let d = doc(&[text], &["One", "Two", "Three"]);
            assert!(diags(&d, "TNQ-ATCH-002").is_empty(), "{text}");
        }
    }

    #[test]
    fn atch_002_bare_reference_covers_attachments() {
        let d = doc(&["Please review the attachment."], &["Roster"]);
        assert!(diags(&d, "TNQ-ATCH-002").is_empty());
        let d = doc(&["The attachments are enclosed."], &["One", "Two"]);
        assert!(diags(&d, "TNQ-ATCH-002").is_empty());
    }

    #[test]
    fn atch_002_reference_without_listed_attachment() {
        let d = doc(&["Intro.", "See Attachment 2."], &["Only one"]);
        let hits = diags(&d, "TNQ-ATCH-002");
        // Atch 1 is unreferenced, and "Attachment 2" points past the list.
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().any(|h| h.target == DiagnosticTarget::Paragraph(d.paragraphs[1].id)));

        let d = doc(&["See the attachment."], &[]);
        let hits = diags(&d, "TNQ-ATCH-002");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].target, DiagnosticTarget::Paragraph(d.paragraphs[0].id));
    }

    #[test]
    fn atch_002_ignores_unrelated_words_and_empty_documents() {
        let d = doc(&["Airmen attached to the squadron and a hatch."], &[]);
        assert!(diags(&d, "TNQ-ATCH-002").is_empty());
        let d = doc(&["Emotional attachments matter, and so does dispatch."], &[]);
        // `attachments` is a keyword, so a bare mention with no list is flagged...
        assert_eq!(diags(&d, "TNQ-ATCH-002").len(), 1);
        // ...while substrings such as "dispatch" and "hatch" never are.
        let d = doc(&["Dispatch the hatch."], &[]);
        assert!(diags(&d, "TNQ-ATCH-002").is_empty());
    }

    #[test]
    fn scan_mentions_parses_ranges_and_lists() {
        assert_eq!(scan_mentions("Attachment 1, 2 and 4").numbers, vec![1, 2, 4]);
        assert_eq!(scan_mentions("atch 2-4").numbers, vec![2, 3, 4]);
        let m = scan_mentions("see attachment");
        assert!(m.bare && m.numbers.is_empty());
        let m = scan_mentions("Attachment 1 and the attachment");
        assert!(m.bare);
        assert_eq!(m.numbers, vec![1]);
    }

    #[test]
    fn atch_002_flags_attachments_out_of_order_of_mention() {
        let d = doc(&["See Atch 2 first.", "Then Attachment 1."], &["One", "Two"]);
        let hits = diags(&d, "TNQ-ATCH-002");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].target, DiagnosticTarget::Document);
        assert!(hits[0].message.contains("order"));

        let d = doc(&["See Atch 1.", "Then Attachments 2 and 1 again."], &["One", "Two"]);
        assert!(diags(&d, "TNQ-ATCH-002").is_empty());
    }
}
