//! Military-aware style, acronym, and confusable-word checker (AFH 33-337 pp. 162 & 190).
//!
//! Pure Rust `std` implementation with zero external crate dependencies:
//! - `TNQ-STYLE-001`: Weak/wordy modifiers and passive-voice heuristics (AFH 33-337, p. 162).
//! - `TNQ-STYLE-002`: Unexpanded acronyms on first use with built-in USAF/DoD whitelist.
//! - `TNQ-STYLE-003`: AFH 33-337 p. 190 *Spell Chequer* confusables and duplicate words.

use std::collections::HashSet;

use mfr_core::{MfrDocument, Paragraph};
use uuid::Uuid;

use crate::{Diagnostic, DiagnosticTarget, Severity};

/// Runs all style, acronym, and confusable-word checks (`TNQ-STYLE-001..003`) on the document.
pub fn lint_style(doc: &MfrDocument, diags: &mut Vec<Diagnostic>) {
    let mut defined_acronyms = HashSet::new();
    let mut flagged_acronyms = HashSet::new();

    // Harvest acronym definitions declared in SUBJECT: and References: first so body uses
    // of acronyms introduced in the heading/references are not flagged as unexpanded.
    extract_defined_acronyms(&doc.subject, &mut defined_acronyms);
    for reference in &doc.references {
        extract_defined_acronyms(&reference.citation, &mut defined_acronyms);
    }

    for para in &doc.paragraphs {
        lint_paragraph(para, &mut defined_acronyms, &mut flagged_acronyms, diags);
    }

    for indorsement in &doc.indorsements {
        for para in &indorsement.paragraphs {
            lint_paragraph(para, &mut defined_acronyms, &mut flagged_acronyms, diags);
        }
    }
}

fn lint_paragraph(
    para: &Paragraph,
    defined_acronyms: &mut HashSet<String>,
    flagged_acronyms: &mut HashSet<String>,
    diags: &mut Vec<Diagnostic>,
) {
    if para.text.trim().is_empty() {
        return;
    }

    let tokens = tokenize(&para.text);
    if tokens.is_empty() {
        return;
    }

    check_weak_modifiers_and_passive(para.id, &tokens, diags);
    check_unexpanded_acronyms(
        para.id,
        &tokens,
        defined_acronyms,
        flagged_acronyms,
        diags,
    );
    check_confusables_and_duplicates(para.id, &tokens, diags);
}

/// A single whitespace-separated token with punctuation metadata preserved.
#[derive(Debug)]
struct Token<'a> {
    /// Core token after stripping outer quotes/brackets/terminal punctuation.
    raw: &'a str,
    /// Lowercased core token with curly apostrophes normalized to ASCII `'`.
    lower: String,
    /// Leading punctuation stripped from this whitespace chunk.
    leading_punct: &'a str,
    /// Trailing punctuation stripped from this whitespace chunk.
    trailing_punct: &'a str,
    /// True if sentence/clause punctuation separates this token from the previous token.
    boundary_before: bool,
}

fn tokenize(text: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut prev_ended_boundary = true;

    for chunk in text.split_whitespace() {
        let (leading_punct, rest) = split_leading_punct(chunk);
        let (raw, trailing_punct) = split_trailing_punct(rest);

        let boundary_before = prev_ended_boundary || has_opening_boundary(leading_punct);
        prev_ended_boundary = has_closing_boundary(trailing_punct);

        if raw.is_empty() {
            // Standalone punctuation (e.g., `—` or `-`) acts as a clause boundary.
            prev_ended_boundary = true;
            continue;
        }

        let lower = normalize_lower(raw);
        tokens.push(Token {
            raw,
            lower,
            leading_punct,
            trailing_punct,
            boundary_before,
        });
    }

    tokens
}

fn split_leading_punct(s: &str) -> (&str, &str) {
    let idx = s
        .find(|c: char| !is_outer_leading_punct(c))
        .unwrap_or(s.len());
    (&s[..idx], &s[idx..])
}

fn split_trailing_punct(s: &str) -> (&str, &str) {
    let end = s
        .rfind(|c: char| !is_outer_trailing_punct(c))
        .map(|pos| pos + s[pos..].chars().next().map_or(0, char::len_utf8))
        .unwrap_or(0);
    (&s[..end], &s[end..])
}

fn is_outer_leading_punct(c: char) -> bool {
    matches!(
        c,
        '(' | '[' | '{' | '"' | '\'' | '\u{201C}' | '\u{2018}' | '—' | '–'
    )
}

fn is_outer_trailing_punct(c: char) -> bool {
    matches!(
        c,
        ')' | ']'
            | '}'
            | '"'
            | '\''
            | '\u{201D}'
            | '\u{2019}'
            | '.'
            | ','
            | ';'
            | ':'
            | '!'
            | '?'
            | '—'
            | '–'
    )
}

fn has_opening_boundary(punct: &str) -> bool {
    punct
        .chars()
        .any(|c| matches!(c, '(' | '[' | '{' | '"' | '\u{201C}' | '—' | '–'))
}

fn has_closing_boundary(punct: &str) -> bool {
    punct.chars().any(|c| {
        matches!(
            c,
            '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '"' | '\u{201D}' | '—' | '–'
        )
    })
}

fn normalize_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c == '\u{2019}' || c == '\u{2018}' {
            out.push('\'');
        } else {
            for lc in c.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out
}

// ============================================================================
// TNQ-STYLE-001: Weak / Wordy Modifiers & Passive Voice (AFH 33-337, p. 162)
// ============================================================================

const WEAK_MODIFIERS: &[(&str, &str)] = &[
    (
        "actually",
        "Weak filler \"actually\"; omit for direct, concise writing.",
    ),
    (
        "basically",
        "Weak filler \"basically\"; omit for direct, concise writing.",
    ),
    (
        "extremely",
        "Weak modifier \"extremely\"; omit it or choose a stronger, more precise word.",
    ),
    (
        "literally",
        "Weak modifier \"literally\"; omit unless distinguishing literal from figurative meaning.",
    ),
    (
        "really",
        "Weak modifier \"really\"; omit it or choose a stronger, more precise word.",
    ),
    (
        "very",
        "Weak modifier \"very\"; omit it or choose a stronger, more precise word.",
    ),
];

const WORDY_PHRASES: &[(&[&str], &str)] = &[
    (
        &["at", "this", "point", "in", "time"],
        "Wordy phrase \"at this point in time\"; simplify to \"now\" or \"currently\".",
    ),
    (
        &["due", "to", "the", "fact", "that"],
        "Wordy phrase \"due to the fact that\"; simplify to \"because\".",
    ),
    (
        &["for", "the", "purpose", "of"],
        "Wordy phrase \"for the purpose of\"; simplify to \"for\" or \"to\".",
    ),
    (
        &["in", "order", "to"],
        "Wordy phrase \"in order to\"; simplify to \"to\".",
    ),
    (
        &["in", "the", "event", "that"],
        "Wordy phrase \"in the event that\"; simplify to \"if\".",
    ),
];

/// Sorted list of "to be" auxiliary verbs used in passive voice detection.
const BE_AUXILIARIES: &[&str] = &["am", "are", "be", "been", "being", "is", "was", "were"];

/// Sorted list of common non-`-ly` adverbs that may intervene between a "to be" verb
/// and a past participle (e.g., `was not approved`, `were never issued`).
const PASSIVE_INTERVENING_ADVERBS: &[&str] = &[
    "already", "also", "always", "ever", "just", "never", "not", "now", "often", "still",
];

/// Sorted list of `-ed` predicate adjectives, nouns, and non-participle words excluded
/// from passive-voice detection to prevent false positives.
const NON_PASSIVE_ED_WORDS: &[&str] = &[
    "aged",
    "armed",
    "ashamed",
    "based",
    "beloved",
    "bleed",
    "blessed",
    "bored",
    "breed",
    "closed",
    "complicated",
    "concerned",
    "confused",
    "creed",
    "crowded",
    "dedicated",
    "deed",
    "detailed",
    "determined",
    "disabled",
    "disappointed",
    "educated",
    "embarrassed",
    "entitled",
    "exceed",
    "excited",
    "exhausted",
    "experienced",
    "expired",
    "feed",
    "fled",
    "frightened",
    "greed",
    "heed",
    "hundred",
    "impressed",
    "indeed",
    "informed",
    "interested",
    "involved",
    "limited",
    "located",
    "married",
    "motivated",
    "naked",
    "need",
    "organized",
    "pleased",
    "prepared",
    "proceed",
    "qualified",
    "reed",
    "related",
    "relaxed",
    "retired",
    "sacred",
    "satisfied",
    "scared",
    "scheduled",
    "seed",
    "shed",
    "shocked",
    "situated",
    "skilled",
    "sled",
    "sophisticated",
    "speed",
    "steed",
    "stressed",
    "succeed",
    "surprised",
    "talented",
    "tired",
    "unarmed",
    "unemployed",
    "unexpected",
    "unified",
    "united",
    "unmanned",
    "unrelated",
    "weed",
    "wicked",
    "worried",
    "wounded",
];

/// Sorted list of common irregular past participles that do not end in `-ed`.
const IRREGULAR_PAST_PARTICIPLES: &[&str] = &[
    "begun",
    "broken",
    "brought",
    "built",
    "caught",
    "chosen",
    "done",
    "drawn",
    "driven",
    "eaten",
    "flown",
    "forbidden",
    "forgiven",
    "forgotten",
    "fought",
    "found",
    "frozen",
    "given",
    "grown",
    "heard",
    "held",
    "hidden",
    "kept",
    "known",
    "laid",
    "led",
    "lent",
    "lost",
    "made",
    "meant",
    "paid",
    "proven",
    "put",
    "ridden",
    "run",
    "said",
    "seen",
    "sent",
    "shaken",
    "shown",
    "shut",
    "sold",
    "sought",
    "spent",
    "spoken",
    "stolen",
    "struck",
    "sworn",
    "taken",
    "taught",
    "thought",
    "thrown",
    "told",
    "torn",
    "understood",
    "undertaken",
    "withdrawn",
    "won",
    "worn",
    "written",
];

fn check_weak_modifiers_and_passive(
    para_id: Uuid,
    tokens: &[Token<'_>],
    diags: &mut Vec<Diagnostic>,
) {
    let mut seen_keys = HashSet::new();

    for (idx, tok) in tokens.iter().enumerate() {
        // 1. Weak modifiers (single word)
        if let Ok(pos) = WEAK_MODIFIERS.binary_search_by_key(&tok.lower.as_str(), |&(w, _)| w) {
            let (word, msg) = WEAK_MODIFIERS[pos];
            if seen_keys.insert(format!("mod:{word}")) {
                diags.push(Diagnostic {
                    rule_id: "TNQ-STYLE-001",
                    severity: Severity::Info,
                    message: msg.to_string(),
                    reference: "AFH 33-337, p. 162",
                    target: DiagnosticTarget::Paragraph(para_id),
                    fix: None,
                });
            }
        }

        // 2. Wordy multi-word phrases
        for &(phrase, msg) in WORDY_PHRASES {
            if matches_phrase_at(tokens, idx, phrase) {
                let key = format!("phrase:{}", phrase.join(" "));
                if seen_keys.insert(key) {
                    diags.push(Diagnostic {
                        rule_id: "TNQ-STYLE-001",
                        severity: Severity::Info,
                        message: msg.to_string(),
                        reference: "AFH 33-337, p. 162",
                        target: DiagnosticTarget::Paragraph(para_id),
                        fix: None,
                    });
                }
            }
        }

        // 3. Passive voice heuristic: <be-verb> [optional adverb] <past-participle>
        if BE_AUXILIARIES.binary_search(&tok.lower.as_str()).is_ok()
            && let Some(next) = tokens.get(idx + 1)
            && !next.boundary_before
        {
            if is_passive_participle(next) {
                let phrase = format!("{} {}", tok.raw, next.raw);
                if seen_keys.insert(format!("pv:{}", phrase.to_lowercase())) {
                    diags.push(Diagnostic {
                        rule_id: "TNQ-STYLE-001",
                        severity: Severity::Info,
                        message: format!(
                            "Possible passive voice (\"{phrase}\"); consider active voice with a clear actor."
                        ),
                        reference: "AFH 33-337, p. 162",
                        target: DiagnosticTarget::Paragraph(para_id),
                        fix: None,
                    });
                }
            } else if is_intervening_adverb(next)
                && let Some(participle) = tokens.get(idx + 2)
                && !participle.boundary_before
                && is_passive_participle(participle)
            {
                let phrase = format!("{} {} {}", tok.raw, next.raw, participle.raw);
                if seen_keys.insert(format!("pv:{}", phrase.to_lowercase())) {
                    diags.push(Diagnostic {
                        rule_id: "TNQ-STYLE-001",
                        severity: Severity::Info,
                        message: format!(
                            "Possible passive voice (\"{phrase}\"); consider active voice with a clear actor."
                        ),
                        reference: "AFH 33-337, p. 162",
                        target: DiagnosticTarget::Paragraph(para_id),
                        fix: None,
                    });
                }
            }
        }
    }
}

fn is_intervening_adverb(tok: &Token<'_>) -> bool {
    if !tok.raw.chars().all(|c| c.is_ascii_lowercase()) {
        return false;
    }
    if PASSIVE_INTERVENING_ADVERBS
        .binary_search(&tok.lower.as_str())
        .is_ok()
    {
        return true;
    }
    tok.lower.len() >= 4 && tok.lower.ends_with("ly")
}

fn is_passive_participle(tok: &Token<'_>) -> bool {
    // Require lowercase ASCII to avoid false positives on proper nouns (e.g., "was Jared",
    // "is United States", "were Allied").
    if !tok.raw.chars().all(|c| c.is_ascii_lowercase()) {
        return false;
    }
    let word = tok.lower.as_str();
    if IRREGULAR_PAST_PARTICIPLES.binary_search(&word).is_ok() {
        return true;
    }
    word.len() >= 4
        && word.ends_with("ed")
        && NON_PASSIVE_ED_WORDS.binary_search(&word).is_err()
}

// ============================================================================
// TNQ-STYLE-002: Unexpanded Acronyms on First Use (AFH 33-337, p. 162)
// ============================================================================

/// Sorted built-in USAF/DoD acronym, rank, state, Roman numeral, and standard correspondence
/// whitelist excluded from `TNQ-STYLE-002`.
const WHITELISTED_ACRONYMS: &[&str] = &[
    "AAFES", "AAR", "AB", "ABW", "AC", "ACC", "ACO", "ACSC", "ACW", "ADM", "ADSC", "ADSCD", "AE",
    "AES", "AETC", "AF", "AFB", "AFBS", "AFD", "AFDD", "AFDP", "AFGM", "AFGSC", "AFH", "AFI",
    "AFIT", "AFMAN", "AFMC", "AFPC", "AFPD", "AFRC", "AFROTC", "AFSC", "AFSOC", "AFSPC", "AFTO",
    "AFVA", "AI", "AK", "AKA", "AKDT", "AKST", "AL", "ALL", "ALS", "ALSO", "AM", "AMC", "AMDS",
    "AMN", "AMW", "AMXS", "AN", "AND", "ANG", "AO", "AOC", "AOR", "API", "APO", "APR", "AR", "ARE",
    "ARW", "AS", "ASAP", "AT", "ATCH", "ATO", "ATTN", "AU", "AUG", "AW", "AWC", "AZ", "BAH", "BAS",
    "BCC", "BE", "BEEN", "BMT", "BSC", "BUT", "BW", "BX", "BY", "CA", "CAC", "CAFSC", "CAN", "CAP",
    "CAPT", "CAS", "CBRN", "CC", "CCE", "CCF", "CCM", "CCT", "CD", "CDC", "CDR", "CDT", "CE",
    "CEO", "CES", "CFO", "CGO", "CH", "CIO", "CIV", "CJCS", "CJCSI", "CJCSM", "CLASS", "CM", "CMS",
    "CMSAF", "CMSGT", "CO", "COB", "COL", "COLA", "COMM", "COMSEC", "CONOPS", "CONS", "CONUS",
    "COO", "COR", "CPL", "CPO", "CPTS", "CPU", "CS", "CSAF", "CSAR", "CSM", "CSO", "CSS", "CST",
    "CSV", "CT", "CTO", "CTR", "CUI", "CV", "CY", "CYBER", "DAF", "DAFH", "DAFI", "DAFMAN",
    "DAFPD", "DAFSC", "DC", "DCA", "DD", "DE", "DEAD", "DEC", "DECA", "DEFCON", "DEROS", "DFAS",
    "DIST", "DNS", "DO", "DOB", "DOCX", "DOD", "DODD", "DODI", "DODID", "DODM", "DONE", "DOR",
    "DOS", "DPO", "DRU", "DS", "DSN", "DTS", "DVD", "EACH", "EDIPI", "EDT", "EMS", "ENCL", "END",
    "ENS", "EOD", "EOF", "EPB", "EPR", "EST", "ETS", "EUCOM", "FAIL", "FAQ", "FAX", "FEB", "FGO",
    "FL", "FM", "FOA", "FOB", "FOIA", "FOR", "FOUO", "FP", "FPCON", "FPO", "FRAGO", "FRI", "FROM",
    "FSS", "FT", "FTW", "FY", "FYI", "GA", "GAF", "GEN", "GG", "GHZ", "GM", "GMT", "GO", "GPC",
    "GPS", "GPU", "GS", "GU", "HAD", "HAF", "HAS", "HAVE", "HC", "HDMI", "HE", "HER", "HF", "HI",
    "HIPAA", "HIS", "HO", "HOW", "HQ", "HR", "HST", "HTML", "HTTP", "HTTPS", "HUD", "HYT", "HZ",
    "IA", "IAW", "ID", "IED", "IF", "IFF", "IG", "II", "III", "IL", "IMT", "IN", "INCL", "INFO",
    "INTO", "IP", "IPR", "IS", "ISM", "ISR", "ISSM", "ISSO", "IT", "ITS", "IV", "IX", "JA", "JAG",
    "JAN", "JB", "JCS", "JP", "JSON", "JTAC", "JUL", "JUN", "JWICS", "KG", "KHZ", "KM", "KO", "KS",
    "KTS", "KW", "KY", "LA", "LAN", "LAST", "LB", "LBS", "LCDR", "LES", "LG", "LNO", "LOA", "LOC",
    "LOR", "LRS", "LT", "LTCOL", "LTJG", "MA", "MAJ", "MAJCOM", "MAR", "MAY", "MC", "MCAS", "MCPO",
    "MD", "MDG", "MDOS", "MDSS", "MDT", "ME", "MEMO", "MFD", "MFR", "MHZ", "MI", "ML", "MM", "MMM", "MN",
    "MO", "MOA", "MOB", "MON", "MOPP", "MORE", "MOST", "MOU", "MP", "MPF", "MPH", "MR", "MS",
    "MSC", "MSG", "MSGT", "MST", "MT", "MUNS", "MUST", "MW", "MWR", "MX", "MXG", "MXS", "MY", "NA",
    "NAF", "NAS", "NATO", "NC", "NCO", "NCOA", "NCOIC", "ND", "NE", "NET", "NEW", "NEXT", "NGB",
    "NH", "NIPR", "NJ", "NLT", "NM", "NO", "NOFORN", "NONE", "NORAD", "NOT", "NOTAL", "NOTE",
    "NOV", "NOW", "NV", "NVG", "NY", "OCA", "OCONUS", "OCR", "OCT", "OF", "OFF", "OG", "OH", "OI",
    "OIC", "OK", "OLD", "ON", "ONE", "ONLY", "OPB", "OPEN", "OPLAN", "OPORD", "OPR", "OPSEC", "OR",
    "ORG", "OS", "OSD", "OSS", "OTS", "OUR", "OUT", "OVER", "OWN", "PA", "PACAF", "PACOM", "PAFSC",
    "PASS", "PCA", "PCS", "PDF", "PDT", "PER", "PERSEC", "PFA", "PFC", "PHA", "PHI", "PII", "PIN",
    "PIV", "PJ", "PKCS", "PKI", "PM", "PME", "PMO", "PO", "POC", "PR", "PRF", "PST", "PT", "PVT",
    "PWS", "PX", "QA", "QC", "QTR", "RA", "RADM", "RAM", "RD", "RDML", "RECORD", "REF", "REFS",
    "REL", "RF", "RI", "ROE", "ROI", "ROTC", "RPA", "RSA", "RW", "SAF", "SAP", "SAR", "SAT",
    "SATCOM", "SC", "SCI", "SCPO", "SD", "SE", "SEAD", "SECAF", "SECDEF", "SEE", "SEI", "SEL",
    "SEP", "SERE", "SES", "SF", "SFB", "SFC", "SFS", "SG", "SGM", "SGT", "SHA", "SHE", "SHRED",
    "SIGNED", "SIPR", "SL", "SLA", "SME", "SMSGT", "SNCO", "SNCOA", "SNCOIC", "SO", "SOCOM",
    "SOME", "SOP", "SOS", "SOW", "SPC", "SPINS", "SPOC", "SQL", "SRA", "SSC", "SSGT", "SSH", "SSN",
    "ST", "SUCH", "SUN", "SW", "SYM", "TACP", "TAFMSD", "TBA", "TBD", "TBN", "TDY", "THAN", "THAT",
    "THE", "THEM", "THEN", "THEY", "THIS", "THRU", "THU", "TLS", "TN", "TO", "TOO", "TRW", "TS",
    "TSGT", "TUE", "TURN", "TV", "TW", "TWO", "TX", "UAV", "UCMJ", "UDM", "UFPM", "UHF", "UI", "UIF", "UK",
    "UN", "UP", "UPON", "URI", "URL", "US", "USA", "USAF", "USAFA", "USAFE", "USAFR", "USB",
    "USCG", "USD", "USE", "USM", "USMC", "USN", "USSF", "UT", "UTC", "UTM", "UX", "UXO", "VA",
    "VADM", "VC", "VCO", "VHF", "VI", "VOLT", "VPN", "VT", "WA", "WAN", "WAY", "WE", "WED", "WERE",
    "WG", "WHAT", "WHEN", "WHO", "WHY", "WI", "WILL", "WITH", "WL", "WS", "WV", "WY", "XI", "XII",
    "XIII", "XIV", "XIX", "XML", "XP", "XV", "XVI", "XVII", "XVIII", "XX", "XXX", "XXXX", "YES",
    "YOU", "YY", "YYYY", "ZIP", "ZULU",
];

/// Sorted USAF unit type suffixes that form a valid unit designator when preceded by a
/// unit number or ordinal (e.g., `79 FS`, `20 FW`, `1st SOW`, `88 ABW`, `552 ACW`).
const USAF_UNIT_SUFFIXES: &[&str] = &[
    "ABG", "ABW", "ACW", "AF", "AGOW", "ALF", "AMDS", "AMOG", "AMOS", "AMW", "AMXS", "AOC", "ARG",
    "ARS", "ARW", "AS", "ASOG", "ASOS", "ATS", "AW", "BG", "BS", "BW", "CBRN", "CES", "CG", "CMS",
    "CONS", "COS", "CPT", "CPTS", "CRG", "CRS", "CRW", "CS", "CYB", "DEL", "DET", "EMS", "EOD",
    "FG", "FLT", "FLTS", "FS", "FSS", "FTG", "FTS", "FTW", "FW", "GP", "HCOS", "IS", "ISRG", "ISRW",
    "LRS", "MDG", "MDOS", "MDSS", "MSG", "MUNS", "MW", "MXG", "MXS", "NAF", "OG", "OL", "OMRS",
    "OSS", "RG", "RS", "RW", "SFS", "SLD", "SOG", "SOS", "SOW", "SPCS", "SQ", "SW", "TES", "TRG",
    "TRS", "TRW", "TS", "TW", "TWG", "WG", "WS",
];

/// Sorted USAF/DoD rank abbreviations (both standard mixed-case and uppercase forms).
const USAF_RANKS: &[&str] = &[
    "1SG", "1ST LT", "2D LT", "A1C", "AB", "ADM", "AMN", "BRIG GEN", "CAPT", "CCM", "CDR", "CIV",
    "CMSAF", "CMSGT", "COL", "CPL", "CPO", "CSM", "CW2", "CW3", "CW4", "CW5", "ENS", "GEN", "GG",
    "GM", "GS", "LCDR", "LT", "LT COL", "LT GEN", "LTCOL", "LTJG", "MAJ", "MAJ GEN", "MCPO", "MSG",
    "MSGT", "NH", "PFC", "PO1", "PO2", "PO3", "PV2", "PVT", "RADM", "RDML", "SCPO", "SES", "SFC",
    "SGM", "SGT", "SL", "SMSGT", "SPC", "SPC1", "SPC2", "SPC3", "SPC4", "SRA", "SSGT", "ST",
    "TSGT", "VADM", "WO1",
];

/// Returns `true` if `token` is in the built-in USAF/DoD acronym whitelist.
pub fn is_whitelisted_acronym(token: &str) -> bool {
    let upper = token.to_ascii_uppercase();
    WHITELISTED_ACRONYMS.binary_search(&upper.as_str()).is_ok()
}

/// Returns `true` if `token` is a recognized USAF/DoD rank abbreviation.
pub fn is_usaf_rank(token: &str) -> bool {
    let upper = token.trim().to_ascii_uppercase();
    if USAF_RANKS.binary_search(&upper.as_str()).is_ok() {
        return true;
    }
    // GS-01..GS-15, E-1..E-9, O-1..O-10, W-1..W-5
    if let Some(rest) = upper.strip_prefix("GS-") {
        return !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit());
    }
    false
}

/// Returns `true` if `token` matches an Air Force office symbol pattern (e.g., `FS/DO`,
/// `FW/CC`, `79FS/DO`, `USAF/A2/6`, `ORG/SYM`, `SAF/AQ`, `AETC/CC`).
pub fn is_office_symbol(token: &str) -> bool {
    if !token.contains('/') {
        return false;
    }
    let segments: Vec<&str> = token.split('/').collect();
    if segments.len() < 2 || segments.iter().any(|s| s.is_empty()) {
        return false;
    }
    segments.iter().all(|seg| {
        seg.len() <= 10
            && seg
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '-')
            && seg
                .chars()
                .any(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    })
}

/// Extracts acronyms defined in `text` via `Full Term (ACRO)` or `ACRO (Full Term)` into `defined`.
pub fn extract_defined_acronyms(text: &str, defined: &mut HashSet<String>) {
    let tokens = tokenize(text);
    for (idx, tok) in tokens.iter().enumerate() {
        if let Some(acro) = acronym_base(tok.raw)
            && (is_parenthetical_definition(&tokens, idx) || is_reverse_definition(&tokens, idx))
        {
            defined.insert(acro.to_string());
        }
    }
}

fn check_unexpanded_acronyms(
    para_id: Uuid,
    tokens: &[Token<'_>],
    defined_acronyms: &mut HashSet<String>,
    flagged_acronyms: &mut HashSet<String>,
    diags: &mut Vec<Diagnostic>,
) {
    let mut idx = 0;
    while idx < tokens.len() {
        let tok = &tokens[idx];

        // Skip runs of 3+ consecutive ALL-CAPS words (e.g., an all-caps heading or stamp
        // like "MEMORANDUM FOR RECORD" or "ACTION REQUIRED IMMEDIATELY").
        if is_pure_upper_word(tok.raw) && count_consecutive_upper_run(tokens, idx) >= 3 {
            let run = count_consecutive_upper_run(tokens, idx);
            idx += run;
            continue;
        }

        // Skip template variable placeholders like `{{TODAY}}` or `{{AUTHOR_ORG}}`.
        if tok.leading_punct.contains("{{") && tok.trailing_punct.contains("}}") {
            idx += 1;
            continue;
        }

        if is_office_symbol(tok.raw) || is_usaf_rank(tok.raw) {
            idx += 1;
            continue;
        }

        // `{{TODAY}}`-style template placeholders are expanded later, not acronyms.
        if tok.leading_punct.contains('{') && tok.trailing_punct.contains('}') {
            idx += 1;
            continue;
        }

        if let Some(acro) = acronym_base(tok.raw) {
            // Check if this occurrence defines the acronym: `Full Name (ACRO)` or `ACRO (Full Name)`.
            if is_parenthetical_definition(tokens, idx) || is_reverse_definition(tokens, idx) {
                defined_acronyms.insert(acro.to_string());
                idx += 1;
                continue;
            }

            // Skip USAF unit designators preceded by a unit number/ordinal (e.g., `79 FS`, `1st SOW`).
            if idx > 0
                && !tok.boundary_before
                && is_unit_number_prefix(tokens[idx - 1].raw)
                && USAF_UNIT_SUFFIXES.binary_search(&acro).is_ok()
            {
                idx += 1;
                continue;
            }

            if !is_whitelisted_acronym(acro)
                && !defined_acronyms.contains(acro)
                && flagged_acronyms.insert(acro.to_string())
            {
                diags.push(Diagnostic {
                    rule_id: "TNQ-STYLE-002",
                    severity: Severity::Info,
                    message: format!(
                        "Acronym \"{acro}\" is used without being spelled out on first use (e.g., \"Full Name ({acro})\")."
                    ),
                    reference: "AFH 33-337, p. 162",
                    target: DiagnosticTarget::Paragraph(para_id),
                    fix: None,
                });
            }
        }

        idx += 1;
    }
}

/// Returns the base acronym (`2..=6` uppercase ASCII letters) if `raw` is an acronym token,
/// stripping optional plural `'s'` or possessive `"'s"` (e.g., `QTPs` -> `Some("QTP")`).
fn acronym_base(raw: &str) -> Option<&str> {
    let base = raw
        .strip_suffix("'s")
        .or_else(|| raw.strip_suffix("\u{2019}s"))
        .or_else(|| {
            if raw.len() >= 3 && raw.ends_with('s') {
                Some(&raw[..raw.len() - 1])
            } else {
                None
            }
        })
        .unwrap_or(raw);

    if (2..=6).contains(&base.len()) && base.bytes().all(|b| b.is_ascii_uppercase()) {
        Some(base)
    } else {
        None
    }
}

fn is_pure_upper_word(raw: &str) -> bool {
    raw.len() >= 2 && raw.bytes().all(|b| b.is_ascii_uppercase())
}

fn count_consecutive_upper_run(tokens: &[Token<'_>], start: usize) -> usize {
    let mut count = 0;
    for (offset, tok) in tokens[start..].iter().enumerate() {
        if offset > 0 && tok.boundary_before {
            break;
        }
        if is_pure_upper_word(tok.raw) {
            count += 1;
        } else {
            break;
        }
    }
    count
}

/// Detects `Full Name (ACRO)` or `(hereafter ACRO)`.
fn is_parenthetical_definition(tokens: &[Token<'_>], idx: usize) -> bool {
    let tok = &tokens[idx];
    if !tok.trailing_punct.contains(')') {
        return false;
    }

    // Pattern 1: `(ACRO)` immediately following non-empty text in the same sentence.
    if tok.leading_punct.contains('(') && idx > 0 {
        let prev = &tokens[idx - 1];
        let sentence_break = prev
            .trailing_punct
            .chars()
            .any(|c| matches!(c, '.' | '!' | '?'));
        if !sentence_break {
            return true;
        }
    }

    // Pattern 2: `(hereafter ACRO)` / `(hereinafter ACRO)`
    if idx > 0 {
        let prev = &tokens[idx - 1];
        if prev.leading_punct.contains('(')
            && matches!(prev.lower.as_str(), "hereafter" | "hereinafter")
        {
            return true;
        }
    }

    false
}

/// Detects `ACRO (Full Name)` where the parenthetical contains 2+ words with lowercase letters.
fn is_reverse_definition(tokens: &[Token<'_>], idx: usize) -> bool {
    let Some(next) = tokens.get(idx + 1) else {
        return false;
    };
    if !next.leading_punct.contains('(') {
        return false;
    }

    let mut word_count = 0usize;
    let mut has_lowercase = false;
    for tok in &tokens[(idx + 1)..] {
        word_count += 1;
        if tok.raw.chars().any(|c| c.is_ascii_lowercase()) {
            has_lowercase = true;
        }
        if tok.trailing_punct.contains(')') {
            return word_count >= 2 && has_lowercase;
        }
        if word_count > 10 {
            break;
        }
    }
    false
}

fn is_unit_number_prefix(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    let digits = lower
        .strip_suffix("st")
        .or_else(|| lower.strip_suffix("nd"))
        .or_else(|| lower.strip_suffix("rd"))
        .or_else(|| lower.strip_suffix("th"))
        .or_else(|| lower.strip_suffix('d'))
        .unwrap_or(&lower);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

// ============================================================================
// TNQ-STYLE-003: AFH 33-337 p. 190 Spell Chequer (Confusables & Duplicates)
// ============================================================================

const SINGLE_WORD_TYPOS: &[(&str, &str)] = &[
    (
        "alot",
        "Confusable/typo \"alot\"; write \"a lot\" or use a more precise quantifier (\"many\", \"much\").",
    ),
    (
        "irregardless",
        "Nonstandard word \"irregardless\"; use \"regardless\".",
    ),
];

/// High-precision confusable phrase checks grounded in AFH 33-337 p. 190 (*Spell Chequer*).
const CONFUSABLE_PHRASES: &[(&[&str], &str)] = &[
    // affect / effect
    (
        &["adverse", "affect"],
        "Confusable \"adverse affect\"; use \"effect\" as a noun (\"adverse effect\").",
    ),
    (
        &["adversely", "effect"],
        "Confusable \"adversely effect\"; use \"affect\" as a verb (\"adversely affect\").",
    ),
    (
        &["adversely", "effected"],
        "Confusable \"adversely effected\"; use \"affected\" (\"adversely affected\").",
    ),
    (
        &["an", "affect"],
        "Confusable \"an affect\"; use \"effect\" as a noun (\"an effect\").",
    ),
    (
        &["can", "effect"],
        "Confusable \"can effect\"; verify whether you mean the verb \"affect\" (influence).",
    ),
    (
        &["could", "effect"],
        "Confusable \"could effect\"; verify whether you mean the verb \"affect\" (influence).",
    ),
    (
        &["direct", "affect"],
        "Confusable \"direct affect\"; use \"effect\" as a noun (\"direct effect\").",
    ),
    (
        &["directly", "effect"],
        "Confusable \"directly effect\"; use \"affect\" as a verb (\"directly affect\").",
    ),
    (
        &["directly", "effected"],
        "Confusable \"directly effected\"; use \"affected\" (\"directly affected\").",
    ),
    (
        &["in", "affect"],
        "Confusable \"in affect\"; use \"in effect\".",
    ),
    (
        &["into", "affect"],
        "Confusable \"into affect\"; use \"into effect\".",
    ),
    (
        &["may", "effect"],
        "Confusable \"may effect\"; verify whether you mean the verb \"affect\" (influence).",
    ),
    (
        &["might", "effect"],
        "Confusable \"might effect\"; verify whether you mean the verb \"affect\" (influence).",
    ),
    (
        &["mission", "affect"],
        "Confusable \"mission affect\"; use \"effect\" as a noun (\"mission effect\").",
    ),
    (
        &["must", "effect"],
        "Confusable \"must effect\"; verify whether you mean the verb \"affect\" (influence).",
    ),
    (
        &["negative", "affect"],
        "Confusable \"negative affect\"; use \"effect\" as a noun (\"negative effect\").",
    ),
    (
        &["negatively", "effect"],
        "Confusable \"negatively effect\"; use \"affect\" as a verb (\"negatively affect\").",
    ),
    (
        &["negatively", "effected"],
        "Confusable \"negatively effected\"; use \"affected\" (\"negatively affected\").",
    ),
    (
        &["no", "affect"],
        "Confusable \"no affect\"; use \"effect\" as a noun (\"no effect\").",
    ),
    (
        &["positive", "affect"],
        "Confusable \"positive affect\"; use \"effect\" as a noun (\"positive effect\").",
    ),
    (
        &["positively", "effect"],
        "Confusable \"positively effect\"; use \"affect\" as a verb (\"positively affect\").",
    ),
    (
        &["positively", "effected"],
        "Confusable \"positively effected\"; use \"affected\" (\"positively affected\").",
    ),
    (
        &["should", "effect"],
        "Confusable \"should effect\"; verify whether you mean the verb \"affect\" (influence).",
    ),
    (
        &["side", "affect"],
        "Confusable \"side affect\"; use \"side effect\".",
    ),
    (
        &["significant", "affect"],
        "Confusable \"significant affect\"; use \"effect\" as a noun (\"significant effect\").",
    ),
    (
        &["significantly", "effect"],
        "Confusable \"significantly effect\"; use \"affect\" as a verb (\"significantly affect\").",
    ),
    (
        &["significantly", "effected"],
        "Confusable \"significantly effected\"; use \"affected\" (\"significantly affected\").",
    ),
    (
        &["take", "affect"],
        "Confusable \"take affect\"; use \"take effect\".",
    ),
    (
        &["takes", "affect"],
        "Confusable \"takes affect\"; use \"takes effect\".",
    ),
    (
        &["the", "affect"],
        "Confusable \"the affect\"; use \"effect\" as a noun (\"the effect\").",
    ),
    (
        &["will", "effect"],
        "Confusable \"will effect\"; verify whether you mean the verb \"affect\" (influence).",
    ),
    (
        &["would", "effect"],
        "Confusable \"would effect\"; verify whether you mean the verb \"affect\" (influence).",
    ),
    // advise / advice
    (
        &["can", "advice"],
        "Confusable \"can advice\"; use \"advise\" as a verb (\"can advise\").",
    ),
    (
        &["could", "advice"],
        "Confusable \"could advice\"; use \"advise\" as a verb (\"could advise\").",
    ),
    (
        &["expert", "advise"],
        "Confusable \"expert advise\"; use \"advice\" as a noun (\"expert advice\").",
    ),
    (
        &["for", "advise"],
        "Confusable \"for advise\"; use \"advice\" as a noun (\"for advice\").",
    ),
    (
        &["gave", "advise"],
        "Confusable \"gave advise\"; use \"advice\" as a noun (\"gave advice\").",
    ),
    (
        &["give", "advise"],
        "Confusable \"give advise\"; use \"advice\" as a noun (\"give advice\").",
    ),
    (
        &["good", "advise"],
        "Confusable \"good advise\"; use \"advice\" as a noun (\"good advice\").",
    ),
    (
        &["legal", "advise"],
        "Confusable \"legal advise\"; use \"advice\" as a noun (\"legal advice\").",
    ),
    (
        &["may", "advice"],
        "Confusable \"may advice\"; use \"advise\" as a verb (\"may advise\").",
    ),
    (
        &["medical", "advise"],
        "Confusable \"medical advise\"; use \"advice\" as a noun (\"medical advice\").",
    ),
    (
        &["must", "advice"],
        "Confusable \"must advice\"; use \"advise\" as a verb (\"must advise\").",
    ),
    (
        &["my", "advise"],
        "Confusable \"my advise\"; use \"advice\" as a noun (\"my advice\").",
    ),
    (
        &["need", "advise"],
        "Confusable \"need advise\"; use \"advice\" as a noun (\"need advice\").",
    ),
    (
        &["offer", "advise"],
        "Confusable \"offer advise\"; use \"advice\" as a noun (\"offer advice\").",
    ),
    (
        &["our", "advise"],
        "Confusable \"our advise\"; use \"advice\" as a noun (\"our advice\").",
    ),
    (
        &["please", "advice"],
        "Confusable \"please advice\"; use \"advise\" as a verb (\"please advise\").",
    ),
    (
        &["provide", "advise"],
        "Confusable \"provide advise\"; use \"advice\" as a noun (\"provide advice\").",
    ),
    (
        &["seek", "advise"],
        "Confusable \"seek advise\"; use \"advice\" as a noun (\"seek advice\").",
    ),
    (
        &["seeking", "advise"],
        "Confusable \"seeking advise\"; use \"advice\" as a noun (\"seeking advice\").",
    ),
    (
        &["should", "advice"],
        "Confusable \"should advice\"; use \"advise\" as a verb (\"should advise\").",
    ),
    (
        &["sound", "advise"],
        "Confusable \"sound advise\"; use \"advice\" as a noun (\"sound advice\").",
    ),
    (
        &["strongly", "advice"],
        "Confusable \"strongly advice\"; use \"advise\" as a verb (\"strongly advise\").",
    ),
    (
        &["the", "advise"],
        "Confusable \"the advise\"; use \"advice\" as a noun (\"the advice\").",
    ),
    (
        &["their", "advise"],
        "Confusable \"their advise\"; use \"advice\" as a noun (\"their advice\").",
    ),
    (
        &["to", "advice"],
        "Confusable \"to advice\"; use \"advise\" as a verb (\"to advise\").",
    ),
    (
        &["we", "advice"],
        "Confusable \"we advice\"; use \"advise\" as a verb (\"we advise\").",
    ),
    (
        &["will", "advice"],
        "Confusable \"will advice\"; use \"advise\" as a verb (\"will advise\").",
    ),
    (
        &["would", "advice"],
        "Confusable \"would advice\"; use \"advise\" as a verb (\"would advise\").",
    ),
    (
        &["your", "advise"],
        "Confusable \"your advise\"; use \"advice\" as a noun (\"your advice\").",
    ),
    // principal / principle
    (
        &["basic", "principal"],
        "Confusable \"basic principal\"; use \"principle\" for a rule or standard.",
    ),
    (
        &["basic", "principals"],
        "Confusable \"basic principals\"; use \"principles\" for rules or standards.",
    ),
    (
        &["core", "principal"],
        "Confusable \"core principal\"; use \"principle\" for a rule or belief.",
    ),
    (
        &["core", "principals"],
        "Confusable \"core principals\"; use \"principles\" for rules or beliefs.",
    ),
    (
        &["ethical", "principal"],
        "Confusable \"ethical principal\"; use \"principle\" for a moral standard.",
    ),
    (
        &["fundamental", "principal"],
        "Confusable \"fundamental principal\"; use \"principle\" for a foundational rule.",
    ),
    (
        &["fundamental", "principals"],
        "Confusable \"fundamental principals\"; use \"principles\" for foundational rules.",
    ),
    (
        &["guiding", "principal"],
        "Confusable \"guiding principal\"; use \"principle\" for a guiding rule.",
    ),
    (
        &["in", "principal"],
        "Confusable \"in principal\"; use \"in principle\".",
    ),
    (
        &["matter", "of", "principal"],
        "Confusable \"matter of principal\"; use \"matter of principle\".",
    ),
    (
        &["moral", "principal"],
        "Confusable \"moral principal\"; use \"principle\" for a moral standard.",
    ),
    (
        &["on", "principal"],
        "Confusable \"on principal\"; use \"on principle\".",
    ),
    (
        &["principle", "advisor"],
        "Confusable \"principle advisor\"; use \"principal\" meaning primary or chief.",
    ),
    (
        &["principle", "assistant"],
        "Confusable \"principle assistant\"; use \"principal\" meaning primary or chief.",
    ),
    (
        &["principle", "cause"],
        "Confusable \"principle cause\"; use \"principal\" meaning primary or main.",
    ),
    (
        &["principle", "concern"],
        "Confusable \"principle concern\"; use \"principal\" meaning primary or main.",
    ),
    (
        &["principle", "deputy"],
        "Confusable \"principle deputy\"; use \"principal\" meaning primary or chief.",
    ),
    (
        &["principle", "driver"],
        "Confusable \"principle driver\"; use \"principal\" meaning primary or main.",
    ),
    (
        &["principle", "duty"],
        "Confusable \"principle duty\"; use \"principal\" meaning primary or main.",
    ),
    (
        &["principle", "factor"],
        "Confusable \"principle factor\"; use \"principal\" meaning primary or main.",
    ),
    (
        &["principle", "focus"],
        "Confusable \"principle focus\"; use \"principal\" meaning primary or main.",
    ),
    (
        &["principle", "goal"],
        "Confusable \"principle goal\"; use \"principal\" meaning primary or main.",
    ),
    (
        &["principle", "issue"],
        "Confusable \"principle issue\"; use \"principal\" meaning primary or main.",
    ),
    (
        &["principle", "mission"],
        "Confusable \"principle mission\"; use \"principal\" meaning primary or main.",
    ),
    (
        &["principle", "objective"],
        "Confusable \"principle objective\"; use \"principal\" meaning primary or main.",
    ),
    (
        &["principle", "officer"],
        "Confusable \"principle officer\"; use \"principal\" meaning primary or chief.",
    ),
    (
        &["principle", "purpose"],
        "Confusable \"principle purpose\"; use \"principal\" meaning primary or main.",
    ),
    (
        &["principle", "reason"],
        "Confusable \"principle reason\"; use \"principal\" meaning primary or main.",
    ),
    (
        &["principle", "responsibility"],
        "Confusable \"principle responsibility\"; use \"principal\" meaning primary or main.",
    ),
    // stationary / stationery
    (
        &["bond", "stationary"],
        "Confusable \"bond stationary\"; use \"stationery\" for paper or letterhead.",
    ),
    (
        &["command", "stationary"],
        "Confusable \"command stationary\"; use \"stationery\" for paper or letterhead.",
    ),
    (
        &["is", "stationery"],
        "Confusable \"is stationery\"; use \"stationary\" meaning immobile.",
    ),
    (
        &["letterhead", "stationary"],
        "Confusable \"letterhead stationary\"; use \"stationery\" for writing paper/letterhead.",
    ),
    (
        &["office", "stationary"],
        "Confusable \"office stationary\"; use \"stationery\" for writing paper/supplies.",
    ),
    (
        &["official", "stationary"],
        "Confusable \"official stationary\"; use \"stationery\" for writing paper/letterhead.",
    ),
    (
        &["on", "stationary"],
        "Confusable \"on stationary\"; use \"stationery\" when referring to paper/letterhead.",
    ),
    (
        &["pre-printed", "stationary"],
        "Confusable \"pre-printed stationary\"; use \"stationery\" for letterhead paper.",
    ),
    (
        &["preprinted", "stationary"],
        "Confusable \"preprinted stationary\"; use \"stationery\" for letterhead paper.",
    ),
    (
        &["printed", "stationary"],
        "Confusable \"printed stationary\"; use \"stationery\" for letterhead paper.",
    ),
    (
        &["remain", "stationery"],
        "Confusable \"remain stationery\"; use \"stationary\" meaning immobile.",
    ),
    (
        &["remained", "stationery"],
        "Confusable \"remained stationery\"; use \"stationary\" meaning immobile.",
    ),
    (
        &["remains", "stationery"],
        "Confusable \"remains stationery\"; use \"stationary\" meaning immobile.",
    ),
    (
        &["stationary", "paper"],
        "Confusable \"stationary paper\"; use \"stationery\" for writing paper.",
    ),
    (
        &["stationary", "supplies"],
        "Confusable \"stationary supplies\"; use \"stationery\" for paper supplies.",
    ),
    (
        &["stationery", "aircraft"],
        "Confusable \"stationery aircraft\"; use \"stationary\" meaning not moving.",
    ),
    (
        &["stationery", "position"],
        "Confusable \"stationery position\"; use \"stationary\" meaning not moving.",
    ),
    (
        &["stationery", "target"],
        "Confusable \"stationery target\"; use \"stationary\" meaning not moving.",
    ),
    (
        &["stationery", "targets"],
        "Confusable \"stationery targets\"; use \"stationary\" meaning not moving.",
    ),
    (
        &["stationery", "vehicle"],
        "Confusable \"stationery vehicle\"; use \"stationary\" meaning not moving.",
    ),
    (
        &["stay", "stationery"],
        "Confusable \"stay stationery\"; use \"stationary\" meaning immobile.",
    ),
    (
        &["unit", "stationary"],
        "Confusable \"unit stationary\"; use \"stationery\" for organizational letterhead.",
    ),
    (
        &["was", "stationery"],
        "Confusable \"was stationery\"; use \"stationary\" meaning immobile.",
    ),
    // compliment / complement
    (
        &["aircraft", "compliment"],
        "Confusable \"aircraft compliment\"; use \"complement\" for full staffing or equipment.",
    ),
    (
        &["authorized", "compliment"],
        "Confusable \"authorized compliment\"; use \"complement\" for full staffing or equipment.",
    ),
    (
        &["complete", "compliment"],
        "Confusable \"complete compliment\"; use \"complement\" for a complete set or crew.",
    ),
    (
        &["crew", "compliment"],
        "Confusable \"crew compliment\"; use \"complement\" for crew staffing.",
    ),
    (
        &["full", "compliment"],
        "Confusable \"full compliment\"; use \"complement\" for full staffing or equipment.",
    ),
    (
        &["my", "complements"],
        "Confusable \"my complements\"; use \"compliments\" for praise or regards.",
    ),
    (
        &["our", "complements"],
        "Confusable \"our complements\"; use \"compliments\" for praise or regards.",
    ),
    (
        &["pay", "a", "complement"],
        "Confusable \"pay a complement\"; use \"compliment\" for praise.",
    ),
    (
        &["personnel", "compliment"],
        "Confusable \"personnel compliment\"; use \"complement\" for staffing.",
    ),
    (
        &["with", "complements"],
        "Confusable \"with complements\"; use \"compliments\" for regards.",
    ),
    (
        &["with", "the", "complements"],
        "Confusable \"with the complements\"; use \"compliments\" for regards.",
    ),
    // its / it's
    (
        &["it's", "own"],
        "Confusable \"it's own\"; use possessive \"its own\" without an apostrophe.",
    ),
    (
        &["its", "been"],
        "Confusable \"its been\"; use \"it has been\" (or \"it's been\").",
    ),
    (
        &["its", "clear"],
        "Confusable \"its clear\"; use \"it is clear\" (avoid contractions in formal memos).",
    ),
    (
        &["its", "critical"],
        "Confusable \"its critical\"; use \"it is critical\".",
    ),
    (
        &["its", "essential"],
        "Confusable \"its essential\"; use \"it is essential\".",
    ),
    (
        &["its", "imperative"],
        "Confusable \"its imperative\"; use \"it is imperative\".",
    ),
    (
        &["its", "important"],
        "Confusable \"its important\"; use \"it is important\".",
    ),
    (
        &["its", "likely"],
        "Confusable \"its likely\"; use \"it is likely\".",
    ),
    (
        &["its", "necessary"],
        "Confusable \"its necessary\"; use \"it is necessary\".",
    ),
    (
        &["its", "not"],
        "Confusable \"its not\"; use \"it is not\".",
    ),
    (
        &["its", "possible"],
        "Confusable \"its possible\"; use \"it is possible\".",
    ),
    (
        &["its", "recommended"],
        "Confusable \"its recommended\"; use \"it is recommended\".",
    ),
    (
        &["its", "requested"],
        "Confusable \"its requested\"; use \"it is requested\".",
    ),
    (
        &["its", "required"],
        "Confusable \"its required\"; use \"it is required\".",
    ),
    // Classic military & AFH 33-337 p. 190 confusables
    (
        &["all", "personal"],
        "Confusable \"all personal\"; did you mean \"all personnel\"?",
    ),
    (
        &["assigned", "personal"],
        "Confusable \"assigned personal\"; did you mean \"assigned personnel\"?",
    ),
    (
        &["bare", "in", "mind"],
        "Confusable \"bare in mind\"; use \"bear in mind\".",
    ),
    (
        &["could", "of"],
        "Confusable \"could of\"; use \"could have\".",
    ),
    (
        &["court", "marshal"],
        "Confusable \"court marshal\"; use \"court-martial\".",
    ),
    (
        &["explosive", "ordinance"],
        "Confusable \"explosive ordinance\"; use \"ordnance\" for military munitions.",
    ),
    (
        &["for", "all", "intensive", "purposes"],
        "Confusable \"for all intensive purposes\"; use \"for all intents and purposes\".",
    ),
    (
        &["high", "moral"],
        "Confusable \"high moral\"; use \"morale\" for unit spirit/confidence.",
    ),
    (
        &["low", "moral"],
        "Confusable \"low moral\"; use \"morale\" for unit spirit/confidence.",
    ),
    (
        &["marshal", "law"],
        "Confusable \"marshal law\"; use \"martial law\".",
    ),
    (
        &["military", "personal"],
        "Confusable \"military personal\"; did you mean \"military personnel\"?",
    ),
    (
        &["more", "then"],
        "Confusable \"more then\"; use \"more than\" for comparisons.",
    ),
    (
        &["less", "then"],
        "Confusable \"less then\"; use \"less than\" for comparisons.",
    ),
    (
        &["greater", "then"],
        "Confusable \"greater then\"; use \"greater than\" for comparisons.",
    ),
    (
        &["better", "then"],
        "Confusable \"better then\"; use \"better than\" for comparisons.",
    ),
    (
        &["rather", "then"],
        "Confusable \"rather then\"; use \"rather than\".",
    ),
    (
        &["must", "of"],
        "Confusable \"must of\"; use \"must have\".",
    ),
    (
        &["mute", "point"],
        "Confusable \"mute point\"; use \"moot point\".",
    ),
    (
        &["ordinance", "disposal"],
        "Confusable \"ordinance disposal\"; use \"ordnance disposal\" for munitions.",
    ),
    (
        &["per", "say"],
        "Confusable \"per say\"; use \"per se\".",
    ),
    (
        &["should", "of"],
        "Confusable \"should of\"; use \"should have\".",
    ),
    (
        &["suppose", "to"],
        "Confusable \"suppose to\"; use \"supposed to\".",
    ),
    (
        &["their", "are"],
        "Confusable \"their are\"; use \"there are\".",
    ),
    (
        &["their", "is"],
        "Confusable \"their is\"; use \"there is\".",
    ),
    (
        &["unexploded", "ordinance"],
        "Confusable \"unexploded ordinance\"; use \"unexploded ordnance\".",
    ),
    (
        &["unit", "moral"],
        "Confusable \"unit moral\"; use \"unit morale\".",
    ),
    (
        &["unit", "personal"],
        "Confusable \"unit personal\"; did you mean \"unit personnel\"?",
    ),
    (
        &["wave", "the", "policy"],
        "Confusable \"wave the policy\"; use \"waive\" when granting a waiver.",
    ),
    (
        &["wave", "the", "requirement"],
        "Confusable \"wave the requirement\"; use \"waive\" when granting a waiver.",
    ),
    (
        &["would", "of"],
        "Confusable \"would of\"; use \"would have\".",
    ),
    (
        &["wreck", "havoc"],
        "Confusable \"wreck havoc\"; use \"wreak havoc\".",
    ),
];

/// Sorted context words indicating financial insurance (suppresses `insure` -> `ensure` warning).
const INSURANCE_CONTEXT_WORDS: &[&str] = &[
    "beneficiary",
    "claim",
    "claims",
    "coverage",
    "deductible",
    "health",
    "insurance",
    "insurer",
    "liability",
    "life",
    "premium",
    "premiums",
    "property",
    "underwrite",
    "underwriter",
    "vehicle",
];

/// Sorted words after which `it's` is a possessive misuse that should be `its`.
const POSSESSIVE_ITS_PRECEDERS: &[&str] = &[
    "about",
    "accomplish",
    "accomplished",
    "achieve",
    "achieved",
    "against",
    "among",
    "around",
    "at",
    "between",
    "beyond",
    "by",
    "change",
    "changed",
    "complete",
    "completed",
    "decrease",
    "decreased",
    "despite",
    "during",
    "exceed",
    "exceeded",
    "expand",
    "expanded",
    "for",
    "from",
    "fulfill",
    "fulfilled",
    "had",
    "has",
    "have",
    "held",
    "hold",
    "in",
    "increase",
    "increased",
    "into",
    "issue",
    "issued",
    "keep",
    "kept",
    "lose",
    "lost",
    "maintain",
    "maintained",
    "meet",
    "met",
    "of",
    "on",
    "onto",
    "over",
    "perform",
    "performed",
    "reach",
    "reached",
    "reduce",
    "reduced",
    "remove",
    "removed",
    "replace",
    "replaced",
    "review",
    "reviewed",
    "revise",
    "revised",
    "sign",
    "signed",
    "submit",
    "submitted",
    "through",
    "to",
    "toward",
    "towards",
    "under",
    "update",
    "updated",
    "use",
    "used",
    "uses",
    "using",
    "with",
    "within",
];

fn check_confusables_and_duplicates(
    para_id: Uuid,
    tokens: &[Token<'_>],
    diags: &mut Vec<Diagnostic>,
) {
    let mut seen_keys = HashSet::new();

    let has_insurance_context = tokens
        .iter()
        .any(|t| INSURANCE_CONTEXT_WORDS.binary_search(&t.lower.as_str()).is_ok());

    for (idx, tok) in tokens.iter().enumerate() {
        // 1. Repeated consecutive words (e.g., "the the", "to to")
        if idx > 0 && !tok.boundary_before {
            let prev = &tokens[idx - 1];
            if prev.lower == tok.lower
                && prev.lower != "had"
                && !tok.lower.is_empty()
                && tok.lower.bytes().all(|b| b.is_ascii_alphabetic())
            {
                let key = format!("dup:{}", tok.lower);
                if seen_keys.insert(key) {
                    diags.push(Diagnostic {
                        rule_id: "TNQ-STYLE-003",
                        severity: Severity::Info,
                        message: format!("Repeated duplicate word \"{} {}\".", prev.raw, tok.raw),
                        reference: "AFH 33-337, p. 190",
                        target: DiagnosticTarget::Paragraph(para_id),
                        fix: None,
                    });
                }
            }
        }

        // 2. Single-word typos
        if let Ok(pos) = SINGLE_WORD_TYPOS.binary_search_by_key(&tok.lower.as_str(), |&(w, _)| w) {
            let (word, msg) = SINGLE_WORD_TYPOS[pos];
            if seen_keys.insert(format!("typo:{word}")) {
                diags.push(Diagnostic {
                    rule_id: "TNQ-STYLE-003",
                    severity: Severity::Info,
                    message: msg.to_string(),
                    reference: "AFH 33-337, p. 190",
                    target: DiagnosticTarget::Paragraph(para_id),
                    fix: None,
                });
            }
        }

        // 3. insure / ensure check when paragraph is not about financial insurance
        if !has_insurance_context
            && matches!(tok.lower.as_str(), "insure" | "insures" | "insuring")
            && seen_keys.insert("conf:insure".to_string())
        {
            diags.push(Diagnostic {
                rule_id: "TNQ-STYLE-003",
                severity: Severity::Info,
                message: format!(
                    "Confusable \"{}\"; use \"ensure\" to mean \"make certain\" (reserve \"insure\" for financial coverage).",
                    tok.raw
                ),
                reference: "AFH 33-337, p. 190",
                target: DiagnosticTarget::Paragraph(para_id),
                fix: None,
            });
        }

        // 3b. Possessive `it's` after prepositions or transitive verbs (e.g., "updated it's", "in it's")
        if idx > 0 && !tok.boundary_before && tok.lower == "it's" {
            let prev = &tokens[idx - 1];
            if POSSESSIVE_ITS_PRECEDERS
                .binary_search(&prev.lower.as_str())
                .is_ok()
            {
                let key = format!("conf:{} it's", prev.lower);
                if seen_keys.insert(key) {
                    diags.push(Diagnostic {
                        rule_id: "TNQ-STYLE-003",
                        severity: Severity::Info,
                        message: format!(
                            "Confusable \"{} {}\"; use possessive \"its\" without an apostrophe.",
                            prev.raw, tok.raw
                        ),
                        reference: "AFH 33-337, p. 190",
                        target: DiagnosticTarget::Paragraph(para_id),
                        fix: None,
                    });
                }
            }
        }

        // 4. Multi-word confusable phrases
        for &(phrase, msg) in CONFUSABLE_PHRASES {
            if matches_phrase_at(tokens, idx, phrase) {
                let key = format!("conf:{}", phrase.join(" "));
                if seen_keys.insert(key) {
                    diags.push(Diagnostic {
                        rule_id: "TNQ-STYLE-003",
                        severity: Severity::Info,
                        message: msg.to_string(),
                        reference: "AFH 33-337, p. 190",
                        target: DiagnosticTarget::Paragraph(para_id),
                        fix: None,
                    });
                }
            }
        }
    }
}

fn matches_phrase_at(tokens: &[Token<'_>], start: usize, phrase: &[&str]) -> bool {
    if start + phrase.len() > tokens.len() {
        return false;
    }
    for (offset, &expected) in phrase.iter().enumerate() {
        let tok = &tokens[start + offset];
        if offset > 0 && tok.boundary_before {
            return false;
        }
        if tok.lower != expected {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lint_document;
    use mfr_core::{MfrDocument, Paragraph, ReferenceItem, builtin_templates, instantiate_template};
    use mfr_layout::compute_layout_metrics;
    use std::time::Instant;

    fn doc_with_paragraphs(texts: &[&str]) -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("Valid Title Case Subject");
        doc.paragraphs = texts.iter().map(|t| Paragraph::new(0, *t)).collect();
        doc
    }

    fn style_diags(doc: &MfrDocument) -> Vec<Diagnostic> {
        let mut diags = Vec::new();
        lint_style(doc, &mut diags);
        diags
    }

    #[test]
    fn static_sorted_tables_are_strictly_sorted() {
        fn assert_sorted(name: &str, items: &[&str]) {
            for pair in items.windows(2) {
                assert!(
                    pair[0] < pair[1],
                    "Table `{name}` is not strictly sorted: {:?} >= {:?}",
                    pair[0],
                    pair[1]
                );
            }
        }

        assert_sorted("BE_AUXILIARIES", BE_AUXILIARIES);
        assert_sorted("PASSIVE_INTERVENING_ADVERBS", PASSIVE_INTERVENING_ADVERBS);
        assert_sorted("NON_PASSIVE_ED_WORDS", NON_PASSIVE_ED_WORDS);
        assert_sorted("IRREGULAR_PAST_PARTICIPLES", IRREGULAR_PAST_PARTICIPLES);
        assert_sorted("WHITELISTED_ACRONYMS", WHITELISTED_ACRONYMS);
        assert_sorted("USAF_UNIT_SUFFIXES", USAF_UNIT_SUFFIXES);
        assert_sorted("USAF_RANKS", USAF_RANKS);
        assert_sorted("INSURANCE_CONTEXT_WORDS", INSURANCE_CONTEXT_WORDS);
        assert_sorted("POSSESSIVE_ITS_PRECEDERS", POSSESSIVE_ITS_PRECEDERS);

        let weak_keys: Vec<&str> = WEAK_MODIFIERS.iter().map(|&(k, _)| k).collect();
        assert_sorted("WEAK_MODIFIERS", &weak_keys);

        let typo_keys: Vec<&str> = SINGLE_WORD_TYPOS.iter().map(|&(k, _)| k).collect();
        assert_sorted("SINGLE_WORD_TYPOS", &typo_keys);
    }

    #[test]
    fn tnq_style_001_flags_weak_modifiers_and_wordy_phrases() {
        let doc = doc_with_paragraphs(&[
            "This is a very urgent task that is extremely critical and really requires basically everyone to actually comply literally today.",
            "We submitted the request in order to fix the issue due to the fact that funding expired at this point in time.",
        ]);
        let diags = style_diags(&doc);
        let style_001: Vec<&Diagnostic> = diags
            .iter()
            .filter(|d| d.rule_id == "TNQ-STYLE-001")
            .collect();

        assert!(style_001.iter().all(|d| d.severity == Severity::Info));
        assert!(style_001.iter().any(|d| d.message.contains("\"very\"")));
        assert!(style_001.iter().any(|d| d.message.contains("\"extremely\"")));
        assert!(style_001.iter().any(|d| d.message.contains("\"really\"")));
        assert!(style_001.iter().any(|d| d.message.contains("\"basically\"")));
        assert!(style_001.iter().any(|d| d.message.contains("\"actually\"")));
        assert!(style_001.iter().any(|d| d.message.contains("\"literally\"")));
        assert!(style_001.iter().any(|d| d.message.contains("in order to")));
        assert!(
            style_001
                .iter()
                .any(|d| d.message.contains("due to the fact that"))
        );
        assert!(
            style_001
                .iter()
                .any(|d| d.message.contains("at this point in time"))
        );
    }

    #[test]
    fn tnq_style_001_flags_passive_voice_without_adjective_false_positives() {
        let doc = doc_with_paragraphs(&[
            "The report was submitted yesterday and orders were not issued on time.",
            "The directive has been updated and the brief was written by the staff.",
            "The pilot is qualified and the squadron is located at Shaw AFB.",
            "The commander was concerned because the crew was tired and the office was closed.",
            "The commander approved the request and 79 FS/DO completed every checklist.",
        ]);
        let diags = style_diags(&doc);
        let passive: Vec<&Diagnostic> = diags
            .iter()
            .filter(|d| d.rule_id == "TNQ-STYLE-001" && d.message.contains("passive voice"))
            .collect();

        assert!(passive.iter().any(|d| d.message.contains("was submitted")));
        assert!(passive.iter().any(|d| d.message.contains("were not issued")));
        assert!(passive.iter().any(|d| d.message.contains("been updated")));
        assert!(passive.iter().any(|d| d.message.contains("was written")));

        // Paragraphs 2, 3, and 4 should produce zero passive-voice diagnostics.
        assert!(!passive.iter().any(|d| d.target == DiagnosticTarget::Paragraph(doc.paragraphs[2].id)));
        assert!(!passive.iter().any(|d| d.target == DiagnosticTarget::Paragraph(doc.paragraphs[3].id)));
        assert!(!passive.iter().any(|d| d.target == DiagnosticTarget::Paragraph(doc.paragraphs[4].id)));
    }

    #[test]
    fn tnq_style_002_flags_unexpanded_acronyms_and_respects_definitions() {
        let doc = doc_with_paragraphs(&[
            "All squadrons must submit their QTP before Friday. The QTP covers next quarter.",
            "The Weapons System Evaluation Program (WSEP) starts next month. WSEP results follow in 30 days.",
            "METL (Mission Essential Task List) reviews occur annually. Each flight updates its METL.",
        ]);
        let diags = style_diags(&doc);
        let acro_diags: Vec<&Diagnostic> = diags
            .iter()
            .filter(|d| d.rule_id == "TNQ-STYLE-002")
            .collect();

        // QTP should be flagged exactly once (first use only); WSEP and METL are defined.
        assert_eq!(acro_diags.len(), 1);
        assert!(acro_diags[0].message.contains("\"QTP\""));
        assert_eq!(acro_diags[0].severity, Severity::Info);
    }

    #[test]
    fn tnq_style_002_respects_definitions_in_subject_and_references() {
        let mut doc = MfrDocument::new_mfr("Quarterly Training Plan (QTP) Guidance");
        doc.references.push(ReferenceItem {
            id: Uuid::new_v4(),
            citation: "Weapons System Evaluation Program (WSEP) Charter".into(),
            notal: false,
        });
        doc.paragraphs = vec![Paragraph::new(
            0,
            "All units must complete QTP milestones and report WSEP readiness to 79 FS/DO.",
        )];

        let diags = style_diags(&doc);
        assert!(
            diags.iter().all(|d| d.rule_id != "TNQ-STYLE-002"),
            "Unexpected acronym diagnostics: {diags:?}"
        );
    }

    #[test]
    fn tnq_style_002_zero_false_positives_on_usaf_ranks_office_symbols_and_whitelist() {
        let doc = doc_with_paragraphs(&[
            "USAF, USSF, DoD, MFR, MR, AFI, AFMAN, AFH, AFPD, OPR, OCR, MAJCOM, TDY, DSN, CAC, PIV, CUI, and FOUO are standard.",
            "Contact NCO, NCOIC, SNCO, CC, CV, CD, DO, XP, JA, SE, PA, IG, HQ, or POC IAW CONUS and OCONUS NOTAL rules on NIPR or SIPR.",
            "Route through 79 FS/DO, 20 FW/CC, 552 ACW/XP, 88 ABW/JA, HQ USAF/A1, SAF/AQ, AF/A2/6, and 1st SOW/CC.",
            "Unit designators like 79 FS, 20 FW, 88 ABW, 552 ACW, 12 AF, 355th FW, 20 OG, 20 MSG, 20 MXG, and 618 AOC are valid.",
            "Attendees included AB King, Amn Hall, A1C Lee, SrA Brown, SSgt Miller, TSgt Clark, MSgt Davis, SMSgt Wilson, CMSgt Taylor, 2d Lt Adams, 1st Lt Baker, Capt Hill, Maj Jones, Lt Col Doe, Col Smith, Brig Gen Roe, Maj Gen Poe, Lt Gen Coe, Gen Grant, GS-13 Vance, and SES Cole.",
            "Uppercase ranks like AB, AMN, A1C, SRA, SSGT, TSGT, MSGT, SMSGT, CMSGT, CAPT, MAJ, COL, GEN, GS, SES, and CIV cause no false positives.",
            "F-16, F-35A, C-17, KC-135, B-52, MQ-9, US, UN, EOF, and Shaw AFB SC 29152-5028 are clean.",
        ]);

        let diags = style_diags(&doc);
        assert!(
            diags.is_empty(),
            "Expected zero false positives on USAF ranks, office symbols, and whitelisted acronyms, got: {diags:?}"
        );
    }

    #[test]
    fn tnq_style_003_flags_confusables_and_duplicate_words() {
        let doc = doc_with_paragraphs(&[
            "The new policy will effect readiness and have an adverse affect on operations.",
            "Commanders must insure compliance across all flights.",
            "This is the principle reason we follow core principals and seek legal advise.",
            "Please advice on the full compliment of unit stationary supplies.",
            "The wing updated it's checklist because its important to review the the schedule.",
        ]);

        let diags = style_diags(&doc);
        let style_003: Vec<&Diagnostic> = diags
            .iter()
            .filter(|d| d.rule_id == "TNQ-STYLE-003")
            .collect();

        assert!(style_003.iter().any(|d| d.message.contains("will effect")));
        assert!(style_003.iter().any(|d| d.message.contains("adverse affect")));
        assert!(style_003.iter().any(|d| d.message.contains("insure")));
        assert!(
            style_003
                .iter()
                .any(|d| d.message.contains("principle reason"))
        );
        assert!(
            style_003
                .iter()
                .any(|d| d.message.contains("core principals"))
        );
        assert!(style_003.iter().any(|d| d.message.contains("legal advise")));
        assert!(style_003.iter().any(|d| d.message.contains("please advice")));
        assert!(
            style_003
                .iter()
                .any(|d| d.message.contains("full compliment"))
        );
        assert!(
            style_003
                .iter()
                .any(|d| d.message.contains("unit stationary"))
        );
        assert!(
            style_003
                .iter()
                .any(|d| d.message.contains("updated it's"))
        );
        assert!(
            style_003
                .iter()
                .any(|d| d.message.contains("its important"))
        );
        assert!(style_003.iter().any(|d| d.message.contains("the the")));
    }

    #[test]
    fn tnq_style_003_zero_false_positives_on_correct_usage() {
        let doc = doc_with_paragraphs(&[
            "The new policy will affect readiness and produce a positive effect on operations.",
            "Commanders must ensure compliance across all flights.",
            "Members must insure their personal vehicle with adequate insurance liability coverage.",
            "This is the principal reason we uphold core principles and seek legal advice from 20 FW/JA.",
            "Please advise 79 FS/DO when the full complement of aircraft arrives and order letterhead stationery.",
            "The aircraft remained stationary on the ramp while the unit updated its checklist.",
            "It is important to verify every item before submission.",
        ]);

        let diags = style_diags(&doc);
        assert!(
            diags.is_empty(),
            "Expected zero false positives on correct usage, got: {diags:?}"
        );
    }

    #[test]
    fn tnq_style_002_handles_plurals_ordering_and_parenthetical_references() {
        let doc = doc_with_paragraphs(&[
            "Submit QTPs before Friday (see WSEP). The Quarterly Training Plan (QTP) begins next week.",
            "Standard MFRs, TDYs, OPRs, AFIs, and USAF's policies do not trigger false positives.",
            "Later QTPs remain valid once QTP has been defined.",
        ]);
        let diags = style_diags(&doc);
        let acro_diags: Vec<&Diagnostic> = diags
            .iter()
            .filter(|d| d.rule_id == "TNQ-STYLE-002")
            .collect();

        assert_eq!(acro_diags.len(), 2, "Unexpected diagnostics: {acro_diags:?}");
        assert!(acro_diags.iter().any(|d| d.message.contains("\"QTP\"")));
        assert!(acro_diags.iter().any(|d| d.message.contains("\"WSEP\"")));
    }

    #[test]
    fn tnq_style_003_flags_military_confusables_and_curly_apostrophes() {
        let doc = doc_with_paragraphs(&[
            "Do not wave the requirement for explosive ordinance disposal or court marshal review.",
            "All military personal must maintain high moral; we should of checked alot earlier.",
            "The squadron updated it\u{2019}s roster irregardless of the stationary paper shortage.",
        ]);
        let diags = style_diags(&doc);
        let style_003: Vec<&Diagnostic> = diags
            .iter()
            .filter(|d| d.rule_id == "TNQ-STYLE-003")
            .collect();

        assert!(style_003.iter().any(|d| d.message.contains("wave the requirement")));
        assert!(style_003.iter().any(|d| d.message.contains("explosive ordinance")));
        assert!(style_003.iter().any(|d| d.message.contains("court marshal")));
        assert!(style_003.iter().any(|d| d.message.contains("military personal")));
        assert!(style_003.iter().any(|d| d.message.contains("high moral")));
        assert!(style_003.iter().any(|d| d.message.contains("should of")));
        assert!(style_003.iter().any(|d| d.message.contains("\"alot\"")));
        assert!(style_003.iter().any(|d| d.message.contains("updated it\u{2019}s")));
        assert!(style_003.iter().any(|d| d.message.contains("\"irregardless\"")));
        assert!(style_003.iter().any(|d| d.message.contains("stationary paper")));
    }

    #[test]
    fn respects_word_and_sentence_boundaries() {
        let doc = doc_with_paragraphs(&[
            "Every recovery and delivery completed on time. Done. Done.",
            "The commander had had enough time to review the checklist.",
            "Status was. Approved items appear in Attachment 1.",
        ]);
        let diags = style_diags(&doc);
        assert!(
            diags.is_empty(),
            "Expected zero false positives across word/sentence boundaries, got: {diags:?}"
        );
    }

    #[test]
    fn lints_indorsement_paragraphs_with_inherited_acronym_definitions() {
        use mfr_core::IndorsementBlock;

        let mut doc = doc_with_paragraphs(&[
            "The Quarterly Training Plan (QTP) applies to all squadrons.",
        ]);
        doc.indorsements.push(IndorsementBlock {
            id: Uuid::new_v4(),
            number: 1,
            office_symbol: "20 OG/CC".into(),
            date: doc.date,
            memorandum_for: "20 FW/CC".into(),
            paragraphs: vec![Paragraph::new(
                0,
                "Concur with QTP implementation, though this is very urgent and needs XRAY review.",
            )],
            signature: None,
        });

        let diags = style_diags(&doc);
        // QTP was defined in main memo so not flagged; "very" and "XRAY" in indorsement ARE flagged.
        assert!(!diags.iter().any(|d| d.message.contains("\"QTP\"")));
        assert!(diags.iter().any(|d| d.rule_id == "TNQ-STYLE-001" && d.message.contains("\"very\"")));
        assert!(diags.iter().any(|d| d.rule_id == "TNQ-STYLE-002" && d.message.contains("\"XRAY\"")));
    }

    #[test]
    fn builtin_templates_have_zero_style_diagnostics() {
        for spec in builtin_templates() {
            let doc = instantiate_template(&spec.id);
            let diags = style_diags(&doc);
            assert!(
                diags.is_empty(),
                "Template `{}` produced unexpected style diagnostics: {diags:?}",
                spec.id
            );
        }
    }

    #[test]
    fn wired_into_lint_document_and_fast_on_five_page_mfr() {
        let mut doc = MfrDocument::new_mfr("Five Page Performance Test");
        let sample = "79 FS/DO directs all squadrons to ensure readiness IAW AFI 36-2903 and report status to 20 FW/CC via NIPR or DSN 555-1234. ";
        let long_para = sample.repeat(12); // ~240 words per paragraph
        doc.paragraphs = (0..8).map(|_| Paragraph::new(0, long_para.clone())).collect();
        doc.paragraphs.push(Paragraph::new(
            0,
            "This final paragraph uses a very weak modifier and an unexpanded QTP.",
        ));

        let metrics = compute_layout_metrics(&doc);
        let start = Instant::now();
        let diags = lint_document(&doc, &metrics);
        let elapsed = start.elapsed();

        assert!(diags.iter().any(|d| d.rule_id == "TNQ-STYLE-001"));
        assert!(diags.iter().any(|d| d.rule_id == "TNQ-STYLE-002"));
        // Generous debug-mode budget (well under 1ms in release mode).
        assert!(
            elapsed.as_millis() < 50,
            "lint_document took too long on 5-page MFR: {elapsed:?}"
        );
    }
}
