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
///
/// An entirely ALL-CAPS subject (`REQUEST FOR TDY FUNDING`) is first lowered word by word,
/// keeping genuine USAF acronyms and office symbols ([`is_known_acronym`], `20 FW/CC`) and
/// restoring canonical mixed-case abbreviations (`SSGT` -> `SSgt`), so it can be Title Cased
/// (`Request for TDY Funding`) instead of slipping through as "all acronyms".
pub fn to_title_case(input: &str) -> String {
    if is_all_caps_text(input) {
        let lowered = input
            .split_whitespace()
            .map(lower_all_caps_word)
            .collect::<Vec<_>>()
            .join(" ");
        return title_case_words(&lowered);
    }
    title_case_words(input)
}

/// Genuine acronyms / initialisms kept uppercase when an ALL-CAPS subject is Title Cased.
const KNOWN_ACRONYMS: &[&str] = &[
    "AAR", "ACC", "AD", "AEF", "AETC", "AF", "AFB", "AFGSC", "AFH", "AFI", "AFMAN", "AFMC",
    "AFOSI", "AFPC", "AFPD", "AFR", "AFRC", "AFSC", "AFSOC", "AFSPC", "AFTO", "AFTTP", "ALS",
    "AMC", "ANG", "AOR", "ASAP", "ATO", "CAC", "CC", "CCC", "CCV", "CD", "CES", "CFC", "CMSAF",
    "COMSEC", "CONUS", "COVID", "CSAF", "CSS", "CUI", "CV", "CY", "DAF", "DD", "DFAS", "DO",
    "DOD", "DRU", "DSN", "EPB", "EPR", "FOA", "FOUO", "FS", "FSS", "FW", "FY", "GS", "GTC", "HAF",
    "HQ", "IAW", "ID", "IDT", "IG", "II", "III", "IV", "JAG", "LOA", "LOC", "LOR", "LRS",
    "MAJCOM", "MDG", "MFR", "MOA", "MOU", "MPF", "MSG", "MXG", "NAF", "NATO", "NCO", "NCOIC",
    "NLT", "NOTAL", "OCONUS", "OCR", "OG", "OI", "OIC", "OPB", "OPR", "OPSEC", "OSD", "PACAF",
    "PCA", "PCS", "PIV", "PME", "POC", "PT", "RIF", "ROE", "SAF", "SES", "SFS", "SJA", "SNCO",
    "SOP", "SUSP", "SUSPENSE", "TDY", "TSP", "UCMJ", "USA", "USAF", "USAFE", "USAFR", "USCG",
    "USMC", "USN", "USSF", "UTA", "VA", "WG", "WIC",
];

/// Canonical mixed-case forms restored when an ALL-CAPS subject is lowered (`SSGT` -> `SSgt`).
const MIXED_CASE_FORMS: &[&str] = &[
    "SSgt", "TSgt", "MSgt", "SMSgt", "CMSgt", "SrA", "A1C", "DoD", "DoDI", "DoDD", "DoDM",
];

/// `true` when `word` (ignoring surrounding punctuation) is a known USAF acronym.
pub fn is_known_acronym(word: &str) -> bool {
    let core = word.trim_matches(|c: char| !c.is_alphanumeric());
    KNOWN_ACRONYMS.iter().any(|a| a.eq_ignore_ascii_case(core))
}

/// `true` when `text` has at least two alphabetic words and no lowercase letter.
fn is_all_caps_text(text: &str) -> bool {
    let words = text
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphabetic))
        .count();
    words >= 2 && !text.chars().any(char::is_lowercase)
}

/// Lowers one word of an ALL-CAPS subject unless it is an acronym or office symbol.
fn lower_all_caps_word(word: &str) -> String {
    // Office symbols (`FW/CC`, `ACC/A3`) and alphanumeric designators stay verbatim.
    if word.contains('/') {
        return word.to_string();
    }
    word.split('-')
        .map(|seg| {
            let core = seg.trim_matches(|c: char| !c.is_alphanumeric());
            if core.is_empty() || (core.chars().any(|c| c.is_ascii_digit()) && core != "A1C") {
                return seg.to_lowercase();
            }
            if let Some(form) = MIXED_CASE_FORMS.iter().find(|f| f.eq_ignore_ascii_case(core)) {
                return seg.replacen(core, form, 1);
            }
            if is_known_acronym(core) {
                return seg.to_string();
            }
            seg.to_lowercase()
        })
        .collect::<Vec<_>>()
        .join("-")
}

fn title_case_words(input: &str) -> String {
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
    // Enlisted ranks and DoD abbreviations have one canonical casing (`ssgt` -> `SSgt`,
    // `dod` -> `DoD`), as in the AFH 33-337 p. 167 example `(SSgt Angela Harkins)`.
    let raw_core = seg.trim_matches(|c: char| !c.is_alphanumeric());
    if let Some(form) = MIXED_CASE_FORMS.iter().find(|f| f.eq_ignore_ascii_case(raw_core)) {
        return seg.replacen(raw_core, form, 1);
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
        let letter = alpha_label(n);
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

/// Military ordinal (AFH 33-337 p. 182): `1st`, `2d`, `3d`, `4th`, `11th`, `21st`, `22d`
/// (never `2nd` / `3rd`).
pub fn military_ordinal(n: u32) -> String {
    let suffix = match n % 100 {
        11..=13 => "th",
        _ => match n % 10 {
            1 => "st",
            2 | 3 => "d",
            _ => "th",
        },
    };
    format!("{n}{suffix}")
}

/// `true` for a generational name suffix (`Jr`, `Sr.`, `II`, `III`, `IV`, `V`), ignoring
/// surrounding punctuation and case.
pub fn is_name_suffix(word: &str) -> bool {
    matches!(
        word.trim_matches(|c: char| !c.is_alphanumeric())
            .to_ascii_uppercase()
            .as_str(),
        "JR" | "SR" | "II" | "III" | "IV" | "V"
    )
}

/// Last name from a signature name line (`BESTIN D. BLUE` / `MARTEL R. WESTHALLER III, Col,
/// USAF` -> `BLUE` / `WESTHALLER`), skipping a generational suffix.
pub fn last_name_from_name_line(name_line: &str) -> String {
    let base = name_line.split(',').next().unwrap_or("").trim();
    let mut tokens: Vec<&str> = base.split_whitespace().collect();
    if tokens.len() >= 2 && tokens.last().is_some_and(|t| is_name_suffix(t)) {
        tokens.pop();
    }
    tokens.last().copied().unwrap_or("").to_string()
}

/// 1-based lowercase letter label: `1 -> a`, `26 -> z`, `27 -> aa` (`0` is treated as `1`).
pub fn alpha_label(n: usize) -> String {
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
            "Letter of Appreciation (SSgt Angela Harkins)"
        );
        assert_eq!(to_title_case("dod guidance for a1c training"), "DoD Guidance for A1C Training");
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
    fn shared_label_helpers() {
        let ords: Vec<String> = [1, 2, 3, 4, 11, 12, 13, 21, 22, 23, 101, 112].map(military_ordinal).into();
        assert_eq!(ords, ["1st", "2d", "3d", "4th", "11th", "12th", "13th", "21st", "22d", "23d", "101st", "112th"]);
        assert_eq!([1, 2, 26, 27, 28, 52, 53].map(alpha_label), ["a", "b", "z", "aa", "ab", "az", "ba"]);
        assert_eq!(last_name_from_name_line("MARTEL R. WESTHALLER III, Colonel, USAF"), "WESTHALLER");
        assert_eq!(last_name_from_name_line("JOHN Q. PUBLIC, JR."), "PUBLIC");
        assert_eq!(last_name_from_name_line("JOHN PUBLIC Jr."), "PUBLIC");
        assert_eq!(last_name_from_name_line("CHER"), "CHER");
        assert!(is_name_suffix("Jr.") && is_name_suffix("III") && !is_name_suffix("JONES"));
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

    #[test]
    fn all_caps_subject_is_title_cased_preserving_usaf_acronyms() {
        assert_eq!(
            to_title_case("REQUEST FOR TDY FUNDING FOR THE USAF CAC OFFICE"),
            "Request for TDY Funding for the USAF CAC Office"
        );
        assert_eq!(
            to_title_case("MFR OF THE 20 FW/CC STAFF MEETING (SUSPENSE: 1 MAY 2026)"),
            "MFR of the 20 FW/CC Staff Meeting (SUSPENSE: 1 May 2026)"
        );
        assert_eq!(
            to_title_case("LETTER OF APPRECIATION (SSGT JANE DOE)"),
            "Letter of Appreciation (SSgt Jane Doe)"
        );
        assert_eq!(to_title_case("AFI 36-2903 SELF-INSPECTION"), "AFI 36-2903 Self-Inspection");
        // All-acronym subjects and mixed-case subjects keep their acronyms untouched.
        assert_eq!(to_title_case("USAF MFR"), "USAF MFR");
        assert_eq!(to_title_case("PACAF Work Center Standard"), "PACAF Work Center Standard");
        assert!(is_known_acronym("(TDY)"));
        assert!(!is_known_acronym("REQUEST"));
    }
}
