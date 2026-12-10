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

/// Small words left lowercase in Title Case unless first or last word (AFH 33-337 p. 167).
const MINOR_WORDS: &[&str] = &[
    "a", "an", "the", "and", "but", "for", "nor", "or", "so", "yet", "as", "at", "by", "in", "of",
    "off", "on", "per", "to", "up", "via", "with", "from", "into", "onto", "over",
];

/// Converts a subject string into AFH 33-337 Title Case while preserving ALL-CAPS acronyms.
pub fn to_title_case(input: &str) -> String {
    let words: Vec<&str> = input.split_whitespace().collect();
    let len = words.len();
    words
        .into_iter()
        .enumerate()
        .map(|(idx, word)| {
            let is_edge = idx == 0 || idx + 1 == len;
            // Preserve acronyms like USAF, MFR, AFI, PACAF, SUSPENSE:
            if word.len() >= 2
                && word
                    .chars()
                    .filter(|c| c.is_alphabetic())
                    .all(|c| c.is_uppercase())
                && word.chars().any(|c| c.is_alphabetic())
            {
                return word.to_string();
            }
            let lower = word.to_lowercase();
            if !is_edge && MINOR_WORDS.contains(&lower.as_str()) {
                return lower;
            }
            let mut chars = lower.chars();
            match chars.next() {
                None => String::new(),
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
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
        ];
        let labels = compute_paragraph_labels(&paras);
        let texts: Vec<&str> = labels.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, vec!["1.", "a.", "(1)", "(a)", "1", "a", "[1]", "b."]);
        assert!(labels[4].underlined);
        assert!(labels[5].underlined);
        assert!(!labels[6].underlined);
    }

    #[test]
    fn title_case_preserves_acronyms_and_minor_words() {
        assert_eq!(
            to_title_case("format for the official memorandum in USAF"),
            "Format for the Official Memorandum in USAF"
        );
    }
}
