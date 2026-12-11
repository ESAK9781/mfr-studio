use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::document::Paragraph;

/// AFH 33-337 p. 164 date formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DateFormat {
    /// Military standard: `15 October 2026`
    MilitaryLong,
    /// Military abbreviated: `15 Oct 26` (both month and year abbreviated for consistency)
    MilitaryShort,
    /// Civilian addressee: `October 15, 2026`
    Civilian,
}

pub fn format_date(date: NaiveDate, fmt: DateFormat) -> String {
    match fmt {
        DateFormat::MilitaryLong => date.format("%-d %B %Y").to_string(),
        DateFormat::MilitaryShort => date.format("%-d %b %y").to_string(),
        DateFormat::Civilian => date.format("%B %-d, %Y").to_string(),
    }
}

/// Canonical `ATTENTION:` / `ATTN:` / `THROUGH:` line (AFH 33-337 pp. 166, 182): the element
/// label in uppercase, exactly 2 spaces after the colon, and the addressee in uppercase
/// (`ATTENTION:  MAJ JONES`). A bare value gets the `ATTENTION:` label.
pub fn format_attention_line(attn: &str) -> String {
    let trimmed = attn.trim();
    let upper = trimmed.to_uppercase();
    for label in ["ATTENTION:", "ATTN:", "THROUGH:"] {
        if let Some(rest) = upper.strip_prefix(label) {
            return format!("{label}  {}", rest.trim());
        }
    }
    format!("ATTENTION:  {upper}")
}

/// Small words left lowercase in Title Case unless first or last word (AFH 33-337 p. 167).
const MINOR_WORDS: &[&str] = &[
    "a", "an", "the", "and", "but", "for", "nor", "or", "so", "yet", "as", "at", "by", "in", "of",
    "off", "on", "per", "to", "up", "via", "with", "from", "into", "onto", "over",
];

/// Converts a subject string into AFH 33-337 Title Case (p. 167): capitalize the first letter
/// of each word except articles, prepositions and conjunctions.
///
/// - The first and last words, the first word after a colon (`(SUSPENSE: ...)`), and the first
///   word inside parentheses are always capitalized.
/// - ALL-CAPS acronyms (`USAF`, `PACAF`, `SUSPENSE:`) and intentionally mixed-case words
///   (`SSgt`, `DoD`, `McDonald`) are preserved verbatim.
/// - Each part of a hyphenated compound is cased on its own (`Self-Inspection`).
/// - Leading punctuation is skipped and words starting with a digit (`1st`, `36-2903`) are left
///   alone, so `(ssgt` never becomes `(ssgt` and `1st` never becomes `1St`.
pub fn to_title_case(input: &str) -> String {
    let words: Vec<&str> = input.split_whitespace().collect();
    let len = words.len();
    let mut force_next = false;
    words
        .into_iter()
        .enumerate()
        .map(|(idx, word)| {
            let force = idx == 0 || idx + 1 == len || force_next || word.starts_with('(');
            force_next = word.ends_with(':');
            // AFH 33-337 p. 167: the suspense tag is always uppercase (`(SUSPENSE: ...)`,
            // `(SUSP: ...)`), whatever case the writer typed.
            let core = word.trim_start_matches(|c: char| !c.is_alphabetic());
            if core.eq_ignore_ascii_case("suspense:") || core.eq_ignore_ascii_case("susp:") {
                return word.to_uppercase();
            }
            word.split('-')
                .enumerate()
                .map(|(i, seg)| title_case_segment(seg, force && i == 0))
                .collect::<Vec<_>>()
                .join("-")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn title_case_segment(seg: &str, force: bool) -> String {
    let alpha: Vec<char> = seg.chars().filter(|c| c.is_alphabetic()).collect();
    if alpha.is_empty() {
        return seg.to_string();
    }
    // Acronyms (2+ letters, all uppercase) and deliberate mixed case (SSgt, DoD) are kept.
    let all_upper = alpha.len() >= 2 && alpha.iter().all(|c| c.is_uppercase());
    let mixed = alpha.iter().skip(1).any(|c| c.is_uppercase());
    if all_upper || mixed {
        return seg.to_string();
    }
    let lower = seg.to_lowercase();
    let core = lower.trim_matches(|c: char| !c.is_alphanumeric());
    if !force && MINOR_WORDS.contains(&core) {
        return lower;
    }
    let mut out = String::with_capacity(lower.len());
    let mut done = false;
    for c in lower.chars() {
        if !done && c.is_alphanumeric() {
            done = true;
            if c.is_alphabetic() {
                out.extend(c.to_uppercase());
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// Computed label for a paragraph in the AFH 33-337 p. 180 7-level hierarchy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParagraphLabel {
    pub text: String,
    pub underlined: bool,
}

/// Computes automatic AFH 33-337 paragraph labels for a flat outline of [`Paragraph`]s.
///
/// - If there is only 1 paragraph at depth 0, returns an empty label (single paragraphs are NOT numbered).
/// - Depth 0: `1.`
/// - Depth 1: `a.`
/// - Depth 2: `(1)`
/// - Depth 3: `(a)`
/// - Depth 4: `1` (underlined)
/// - Depth 5: `a` (underlined)
/// - Depth 6: `[1]`
pub fn compute_paragraph_labels(paragraphs: &[Paragraph]) -> Vec<ParagraphLabel> {
    if paragraphs.len() == 1 && paragraphs[0].depth == 0 {
        return vec![ParagraphLabel {
            text: String::new(),
            underlined: false,
        }];
    }

    let mut counters = [0usize; 7];
    let mut labels = Vec::with_capacity(paragraphs.len());

    for p in paragraphs {
        let d = (p.depth as usize).min(6);
        counters[d] += 1;
        for lower in &mut counters[(d + 1)..] {
            *lower = 0;
        }
        let n = counters[d];
        let letter = index_to_alpha(n);
        let label = match d {
            0 => ParagraphLabel {
                text: format!("{n}."),
                underlined: false,
            },
            1 => ParagraphLabel {
                text: format!("{letter}."),
                underlined: false,
            },
            2 => ParagraphLabel {
                text: format!("({n})"),
                underlined: false,
            },
            3 => ParagraphLabel {
                text: format!("({letter})"),
                underlined: false,
            },
            4 => ParagraphLabel {
                text: format!("{n}"),
                underlined: true,
            },
            5 => ParagraphLabel {
                text: letter,
                underlined: true,
            },
            _ => ParagraphLabel {
                text: format!("[{n}]"),
                underlined: false,
            },
        };
        labels.push(label);
    }

    labels
}

fn index_to_alpha(n: usize) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_paragraph_is_unnumbered() {
        let paras = vec![Paragraph::new(0, "Only one paragraph.")];
        let labels = compute_paragraph_labels(&paras);
        assert_eq!(labels[0].text, "");
    }

    #[test]
    fn seven_level_hierarchy_matches_tongue_and_quill() {
        let paras = vec![
            Paragraph::new(0, "One"),
            Paragraph::new(1, "Sub a"),
            Paragraph::new(2, "Sub (1)"),
            Paragraph::new(3, "Sub (a)"),
            Paragraph::new(4, "Sub 1"),
            Paragraph::new(5, "Sub a"),
            Paragraph::new(6, "Sub [1]"),
            Paragraph::new(1, "Sub b"),
            Paragraph::new(0, "Two"),
        ];
        let labels = compute_paragraph_labels(&paras);
        let texts: Vec<&str> = labels.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, vec!["1.", "a.", "(1)", "(a)", "1", "a", "[1]", "b.", "2."]);
        assert!(labels[4].underlined);
        assert!(labels[5].underlined);
        assert!(!labels[6].underlined);
    }

    #[test]
    fn title_case_matches_tongue_and_quill_examples() {
        // AFH 33-337 p. 167 examples must be left unchanged.
        for subject in [
            "Official Memorandum Format Standards",
            "Letter of Appreciation (SSgt Angela Harkins)",
            "Self-Inspection Checklist Completion (SUSPENSE: 23 September 2014)",
            "PACAF Work Center Standard (PACAF Memo, Same Subject, 6 June 2012)",
            "DoD Guidance for the 1st Quarter",
        ] {
            assert_eq!(to_title_case(subject), subject);
        }
        assert_eq!(
            to_title_case("letter of appreciation (ssgt angela harkins)"),
            "Letter of Appreciation (Ssgt Angela Harkins)"
        );
        assert_eq!(to_title_case("self-inspection results"), "Self-Inspection Results");
        assert_eq!(
            to_title_case("training due (suspense: 1 june 2026)"),
            "Training Due (SUSPENSE: 1 June 2026)"
        );
        assert_eq!(
            to_title_case("report due (susp: 1 june 2026)"),
            "Report Due (SUSP: 1 June 2026)"
        );
        assert_eq!(
            to_title_case("Report Due (Suspense: 1 June 2026)"),
            "Report Due (SUSPENSE: 1 June 2026)"
        );
        assert_eq!(to_title_case("plan for the 2d quarter"), "Plan for the 2d Quarter");
    }

    #[test]
    fn attention_line_is_uppercase_with_two_spaces() {
        assert_eq!(format_attention_line("Maj Jones"), "ATTENTION:  MAJ JONES");
        assert_eq!(format_attention_line("attn: Maj Jones"), "ATTN:  MAJ JONES");
        assert_eq!(format_attention_line("THROUGH:20 FW/CC"), "THROUGH:  20 FW/CC");
        assert_eq!(format_attention_line("  Attention:   capt doe "), "ATTENTION:  CAPT DOE");
    }

    #[test]
    fn title_case_preserves_acronyms_and_minor_words() {
        assert_eq!(
            to_title_case("format for the official memorandum in USAF"),
            "Format for the Official Memorandum in USAF"
        );
    }
}
