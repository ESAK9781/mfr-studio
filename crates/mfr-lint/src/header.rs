//! Heading rules: `TNQ-HDR-001` .. `TNQ-HDR-008`.

use mfr_core::{DateFormat, DocumentKind, MfrDocument, to_title_case};

use crate::util::trimmed_token_spans;
use crate::{Diagnostic, DiagnosticTarget, FixAction, Severity};

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// MAJCOM symbols that never take `HQ` when followed by `/CC` or `/CV`.
const MAJCOMS: &[&str] = &[
    "ACC",
    "AETC",
    "AFGSC",
    "AFMC",
    "AFRC",
    "AFSOC",
    "AFSPC",
    "AMC",
    "PACAF",
    "USAFE",
    "USAFE-AFAFRICA",
];

/// Abbreviated ranks/titles that start with two tokens (must be tried first).
const TWO_TOKEN_RANKS: &[(&str, &str)] = &[
    ("2d", "Lt"),
    ("1st", "Lt"),
    ("Lt", "Col"),
    ("Brig", "Gen"),
    ("Maj", "Gen"),
    ("Lt", "Gen"),
];

const ONE_TOKEN_RANKS: &[&str] = &[
    "AB", "Amn", "A1C", "SrA", "SSgt", "TSgt", "MSgt", "SMSgt", "CMSgt", "Capt", "Maj", "Col",
    "Gen", "Mr", "Mrs", "Ms", "Dr",
];

pub(crate) fn check(doc: &MfrDocument, out: &mut Vec<Diagnostic>) {
    // TNQ-HDR-001: Separate-Page MFR omits FROM:
    if doc.kind.omits_from_line() && doc.from.is_some() {
        out.push(Diagnostic::new(
            "TNQ-HDR-001",
            Severity::Error,
            "Memorandum for Record omits the FROM: element because the writer is both sender and receiver.",
            "AFH 33-337, p. 188",
            DiagnosticTarget::Header("FROM"),
            Some(FixAction::RemoveFromField),
        ));
    }

    let has_subject = !doc.subject.trim().is_empty()
        && !matches!(
            doc.kind,
            DocumentKind::MfrExplanatoryNote | DocumentKind::MfrCompactNote
        );

    // TNQ-HDR-002: SUBJECT must be in Title Case
    if has_subject {
        let expected = to_title_case(&doc.subject);
        if expected != doc.subject.trim() {
            out.push(Diagnostic::new(
                "TNQ-HDR-002",
                Severity::Error,
                format!("SUBJECT should be in Title Case: \"{expected}\""),
                "AFH 33-337, p. 167",
                DiagnosticTarget::Header("SUBJECT"),
                Some(FixAction::TitleCaseSubject),
            ));
        }
    }

    check_dates(doc, out);

    // TNQ-HDR-004: more than one person named in SUBJECT:
    if has_subject && named_people(&doc.subject) >= 2 {
        out.push(Diagnostic::new(
            "TNQ-HDR-004",
            Severity::Warning,
            "SUBJECT: names more than one person; name no more than one individual in the subject line.",
            "AFH 33-337, p. 167",
            DiagnosticTarget::Header("SUBJECT"),
            None,
        ));
    }

    // TNQ-HDR-005: FROM: city/state/ZIP spacing
    if let Some(csz) = doc
        .from
        .as_ref()
        .and_then(|f| f.city_state_zip.as_deref())
        && normalize_city_state_zip(csz) != csz
    {
        out.push(Diagnostic::new(
            "TNQ-HDR-005",
            Severity::Warning,
            format!(
                "FROM: city line must read \"City ST  ZIP+4\" with no comma and two spaces before the ZIP: \"{}\"",
                normalize_city_state_zip(csz)
            ),
            "AFH 33-337, p. 166",
            DiagnosticTarget::Header("FROM"),
            Some(FixAction::FixCityStateZip),
        ));
    }

    check_hq(doc, out);
    check_uppercase_addressees(doc, out);

    // TNQ-HDR-008: FROM: is required on Official / IN TURN / Indorsement memorandums.
    let has_from = doc
        .from
        .as_ref()
        .is_some_and(|f| !f.org_symbol.trim().is_empty());
    if !doc.kind.omits_from_line() && !has_from {
        out.push(Diagnostic::new(
            "TNQ-HDR-008",
            Severity::Warning,
            "Official memorandums require a FROM: element (the originator's ORG/SYMBOL).",
            "AFH 33-337, p. 166",
            DiagnosticTarget::Header("FROM"),
            None,
        ));
    }
}

// ---------------------------------------------------------------------------
// TNQ-HDR-007: MEMORANDUM FOR / ATTENTION: in uppercase
// ---------------------------------------------------------------------------

fn has_lowercase(text: &str) -> bool {
    text.chars().any(char::is_lowercase)
}

fn check_uppercase_addressees(doc: &MfrDocument, out: &mut Vec<Diagnostic>) {
    let mut flag = |what: &str, target: &'static str| {
        out.push(Diagnostic::new(
            "TNQ-HDR-007",
            Severity::Warning,
            format!("{what} must be typed in uppercase."),
            "AFH 33-337, pp. 164-166",
            DiagnosticTarget::Header(target),
            None,
        ));
    };
    // The compact note has no address line at all.
    if doc.kind != DocumentKind::MfrCompactNote
        && doc.memorandum_for.iter().any(|r| has_lowercase(r))
    {
        flag("MEMORANDUM FOR addressees", "MEMORANDUM FOR");
    }
    if doc.attention.as_deref().is_some_and(has_lowercase) {
        flag("The ATTENTION: line", "ATTENTION");
    }
    if doc.indorsements.iter().any(|i| has_lowercase(&i.memorandum_for)) {
        flag("Indorsement MEMORANDUM FOR addressees", "Indorsement");
    }
}

// ---------------------------------------------------------------------------
// TNQ-HDR-003: military date consistency
// ---------------------------------------------------------------------------

fn check_dates(doc: &MfrDocument, out: &mut Vec<Diagnostic>) {
    let short = doc.date_format == DateFormat::MilitaryShort;
    let mut flag = |target: DiagnosticTarget| {
        out.push(Diagnostic::new(
            "TNQ-HDR-003",
            Severity::Error,
            "Inconsistent military date format; abbreviate both month and year (\"15 Oct 26\") or spell out both (\"15 October 2026\").",
            "AFH 33-337, p. 164",
            target,
            Some(FixAction::NormalizeDates),
        ));
    };
    if rewrite_dates(&doc.subject, short).is_some() {
        flag(DiagnosticTarget::Header("SUBJECT"));
    }
    for p in &doc.paragraphs {
        if rewrite_dates(&p.text, short).is_some() {
            flag(DiagnosticTarget::Paragraph(p.id));
        }
    }
    for a in &doc.attachments {
        if rewrite_dates(&a.description, short).is_some() {
            flag(DiagnosticTarget::Attachment(a.id));
        }
    }
    if doc
        .references
        .iter()
        .any(|r| rewrite_dates(&r.citation, short).is_some())
    {
        flag(DiagnosticTarget::Header("References"));
    }
    for p in doc.indorsements.iter().flat_map(|i| &i.paragraphs) {
        if rewrite_dates(&p.text, short).is_some() {
            flag(DiagnosticTarget::Paragraph(p.id));
        }
    }
}

/// Finds `D Month YYYY` / `D Mon YY` style dates whose month and year disagree
/// (abbreviated month + 4-digit year, or full month + 2-digit year) and rewrites them
/// to the requested style. Returns `None` when the text has no inconsistent date.
pub(crate) fn rewrite_dates(text: &str, short: bool) -> Option<String> {
    let toks = trimmed_token_spans(text);
    if toks.len() < 3 {
        return None;
    }
    let mut out = String::new();
    let mut copied = 0usize;
    let mut changed = false;
    let mut i = 0;
    while i + 2 < toks.len() {
        if let Some(replacement) = rewrite_one_date(text, &toks[i..i + 3], short) {
            out.push_str(&text[copied..toks[i].0]);
            out.push_str(&replacement);
            copied = toks[i + 2].1;
            changed = true;
            i += 3;
        } else {
            i += 1;
        }
    }
    if !changed {
        return None;
    }
    out.push_str(&text[copied..]);
    Some(out)
}

fn rewrite_one_date(text: &str, toks: &[(usize, usize)], short: bool) -> Option<String> {
    // Tokens must be separated by whitespace only (no commas/periods between them).
    if toks.windows(2).any(|w| {
        !text[w[0].1..w[1].0]
            .chars()
            .all(|c| c.is_whitespace())
    }) {
        return None;
    }
    let day = &text[toks[0].0..toks[0].1];
    let month = &text[toks[1].0..toks[1].1];
    let year = &text[toks[2].0..toks[2].1];

    if day.len() > 2 || !day.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if !matches!(day.parse::<u8>(), Ok(1..=31)) {
        return None;
    }
    if !year.bytes().all(|b| b.is_ascii_digit()) || !(year.len() == 2 || year.len() == 4) {
        return None;
    }
    let (idx, month_is_full) = month_index(month)?;
    // "May" is both the full and abbreviated form, so it never conflicts.
    let mixed = idx != 4
        && ((!month_is_full && year.len() == 4) || (month_is_full && year.len() == 2));
    if !mixed {
        return None;
    }

    let full = MONTHS[idx];
    let month_out = if short { &full[..3] } else { full };
    let year_out = match (short, year.len()) {
        (true, 4) => year[2..].to_string(),
        (false, 2) => format!("20{year}"),
        _ => year.to_string(),
    };
    Some(format!("{day} {month_out} {year_out}"))
}

/// Returns the month index and whether the token is the full month name.
fn month_index(token: &str) -> Option<(usize, bool)> {
    MONTHS.iter().enumerate().find_map(|(i, full)| {
        if token.eq_ignore_ascii_case(full) {
            Some((i, true))
        } else if token.len() == 3 && token.eq_ignore_ascii_case(&full[..3]) {
            Some((i, false))
        } else {
            None
        }
    })
}

// ---------------------------------------------------------------------------
// TNQ-HDR-004: names in SUBJECT
// ---------------------------------------------------------------------------

/// Counts `Rank Name` / `Mr. Name` pairs in a subject line.
fn named_people(subject: &str) -> usize {
    let toks: Vec<&str> = trimmed_token_spans(subject)
        .into_iter()
        .map(|(s, e)| &subject[s..e])
        .collect();
    let looks_like_name = |t: &str| {
        t.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && t.chars().skip(1).any(|c| c.is_ascii_lowercase())
    };
    let mut count = 0;
    let mut i = 0;
    while i < toks.len() {
        let rank_len = if i + 1 < toks.len()
            && TWO_TOKEN_RANKS
                .iter()
                .any(|(a, b)| toks[i] == *a && toks[i + 1] == *b)
        {
            2
        } else if ONE_TOKEN_RANKS.contains(&toks[i]) {
            1
        } else {
            0
        };
        if rank_len > 0 && toks.get(i + rank_len).is_some_and(|t| looks_like_name(t)) {
            count += 1;
            i += rank_len + 1;
        } else {
            i += 1;
        }
    }
    count
}

// ---------------------------------------------------------------------------
// TNQ-HDR-005: City ST  ZIP+4
// ---------------------------------------------------------------------------

fn is_zip(token: &str) -> bool {
    let b = token.as_bytes();
    let digits = |s: &[u8]| s.iter().all(u8::is_ascii_digit);
    match b.len() {
        5 => digits(b),
        10 => digits(&b[..5]) && b[5] == b'-' && digits(&b[6..]),
        _ => false,
    }
}

/// Rewrites a `FROM:` city line as `City ST  ZIP+4` (no comma, exactly two spaces before the ZIP).
pub(crate) fn normalize_city_state_zip(input: &str) -> String {
    let cleaned = input.replace(',', " ");
    let mut tokens: Vec<&str> = cleaned.split_whitespace().collect();
    match tokens.last() {
        Some(last) if tokens.len() > 1 && is_zip(last) => {
            let zip = tokens.pop().unwrap_or_default();
            format!("{}  {zip}", tokens.join(" "))
        }
        _ => tokens.join(" "),
    }
}

// ---------------------------------------------------------------------------
// TNQ-HDR-006: HQ with MAJCOM/CC or /CV
// ---------------------------------------------------------------------------

/// `true` when `rest` starts with a `<MAJCOM>/CC` or `<MAJCOM>/CV` office symbol.
fn is_majcom_command_office(rest: &str) -> bool {
    let token = rest.split(char::is_whitespace).next().unwrap_or("");
    let Some((org, office)) = token.split_once('/') else {
        return false;
    };
    if !MAJCOMS.contains(&org.to_ascii_uppercase().as_str()) {
        return false;
    }
    let office_tok = office
        .split(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    matches!(office_tok.as_str(), "CC" | "CV")
}

/// Removes every `HQ` / `Headquarters` that precedes a MAJCOM Commander or Vice Commander
/// office symbol (`HQ ACC/CC` -> `ACC/CC`), anywhere in `text` (so multi-column
/// `MEMORANDUM FOR` lines are covered). Returns `None` when there is nothing to strip.
pub(crate) fn strip_hq(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    let mut i = 0;
    'scan: while i < text.len() {
        let word_start = text[..i]
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || c == '(');
        if word_start {
            for prefix in ["headquarters", "hq"] {
                if !lower[i..].starts_with(prefix) {
                    continue;
                }
                let after = &text[i + prefix.len()..];
                if !after.starts_with(char::is_whitespace) {
                    continue;
                }
                let rest = after.trim_start();
                if is_majcom_command_office(rest) {
                    i = text.len() - rest.len();
                    changed = true;
                    continue 'scan;
                }
            }
        }
        let c = text[i..].chars().next().unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
    }
    changed.then_some(out)
}

fn check_hq(doc: &MfrDocument, out: &mut Vec<Diagnostic>) {
    let mut flag = |symbol: &str, target: DiagnosticTarget| {
        if let Some(fixed) = strip_hq(symbol) {
            out.push(Diagnostic::new(
                "TNQ-HDR-006",
                Severity::Warning,
                format!(
                    "Do not use HQ (or Headquarters) with MAJCOM Commander/Vice Commander offices: use \"{}\".",
                    fixed.trim()
                ),
                "AFH 33-337, p. 165",
                target,
                Some(FixAction::StripHq),
            ));
        }
    };
    for r in &doc.memorandum_for {
        flag(r, DiagnosticTarget::Header("MEMORANDUM FOR"));
    }
    if let Some(att) = &doc.attention {
        flag(att, DiagnosticTarget::Header("ATTENTION"));
    }
    if let Some(from) = &doc.from {
        flag(&from.org_symbol, DiagnosticTarget::Header("FROM"));
    }
    for sig in [&doc.signature, &doc.dual_signature_left].into_iter().flatten() {
        flag(&sig.title_or_office_line, DiagnosticTarget::Signature);
    }
    for cc in &doc.courtesy_copies {
        flag(&cc.recipient, DiagnosticTarget::Header("cc"));
    }
    for d in &doc.distribution {
        flag(d, DiagnosticTarget::Header("DISTRIBUTION"));
    }
    for ind in &doc.indorsements {
        flag(&ind.office_symbol, DiagnosticTarget::Header("Indorsement"));
        flag(&ind.memorandum_for, DiagnosticTarget::Header("Indorsement"));
        if let Some(sig) = &ind.signature {
            flag(&sig.title_or_office_line, DiagnosticTarget::Signature);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lint_document;
    use mfr_core::{AttachmentItem, OriginAddress, Paragraph, SignatureBlock};
    use mfr_layout::compute_layout_metrics;
    use uuid::Uuid;

    fn ids(doc: &MfrDocument) -> Vec<&'static str> {
        let metrics = compute_layout_metrics(doc);
        lint_document(doc, &metrics).iter().map(|d| d.rule_id).collect()
    }

    fn official() -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("Clean Subject");
        doc.kind = DocumentKind::OfficialMemo;
        doc.from = Some(OriginAddress {
            org_symbol: "20 FW/CC".into(),
            street_address: None,
            city_state_zip: None,
        });
        doc.paragraphs = vec![Paragraph::new(
            0,
            "Contact us at DSN 555-1234 or a@us.af.mil.",
        )];
        doc
    }

    #[test]
    fn hdr_001_only_for_mfr_kinds() {
        let mut doc = official();
        assert!(!ids(&doc).contains(&"TNQ-HDR-001"));
        doc.kind = DocumentKind::MfrSeparatePage;
        assert!(ids(&doc).contains(&"TNQ-HDR-001"));
    }

    #[test]
    fn hdr_002_title_case_and_fix() {
        let mut doc = MfrDocument::new_mfr("review of the usaf plan");
        let d = lint_document(&doc, &compute_layout_metrics(&doc));
        let hit = d.iter().find(|d| d.rule_id == "TNQ-HDR-002").unwrap();
        assert_eq!(hit.fix, Some(FixAction::TitleCaseSubject));
        crate::apply_fix(&mut doc, &FixAction::TitleCaseSubject);
        assert_eq!(doc.subject, "Review of the Usaf Plan");
        assert!(!ids(&doc).contains(&"TNQ-HDR-002"));
    }

    #[test]
    fn hdr_002_accepts_tongue_and_quill_subject_examples() {
        // AFH 33-337 p. 167: none of these may be flagged as non-Title Case.
        for subject in [
            "Letter of Appreciation (SSgt Angela Harkins)",
            "Self-Inspection Checklist Completion (SUSPENSE: 23 September 2014)",
            "PACAF Work Center Standard (PACAF Memo, Same Subject, 6 June 2012)",
            "DoD Records Guidance",
        ] {
            let doc = MfrDocument::new_mfr(subject);
            assert!(!ids(&doc).contains(&"TNQ-HDR-002"), "{subject}");
        }
        let mut doc = MfrDocument::new_mfr("self-inspection checklist completion");
        crate::apply_fix(&mut doc, &FixAction::TitleCaseSubject);
        assert_eq!(doc.subject, "Self-Inspection Checklist Completion");
    }

    #[test]
    fn hdr_002_skipped_for_note_kinds() {
        let mut doc = MfrDocument::new_mfr("lower case");
        doc.kind = DocumentKind::MfrCompactNote;
        assert!(!ids(&doc).contains(&"TNQ-HDR-002"));
    }

    #[test]
    fn hdr_003_flags_and_normalizes_mixed_dates() {
        let mut doc = MfrDocument::new_mfr("Clean Subject");
        doc.paragraphs = vec![Paragraph::new(0, "Meet on 15 Oct 2026 and (3 January 26).")];
        doc.attachments = vec![AttachmentItem {
            id: Uuid::new_v4(),
            description: "Roster dated 4 Nov 2026".into(),
            classification: None,
            copies: None,
            separate_cover: false,
            notal: false,
        }];
        doc.subject = "Report Due 1 Feb 2027".into();
        let d = lint_document(&doc, &compute_layout_metrics(&doc));
        let hdr3: Vec<_> = d.iter().filter(|d| d.rule_id == "TNQ-HDR-003").collect();
        assert_eq!(hdr3.len(), 3);
        assert!(hdr3.iter().all(|d| d.severity == Severity::Error));
        assert!(
            hdr3.iter()
                .any(|d| d.target == DiagnosticTarget::Header("SUBJECT"))
        );

        crate::apply_fix(&mut doc, &FixAction::NormalizeDates);
        assert_eq!(
            doc.paragraphs[0].text,
            "Meet on 15 October 2026 and (3 January 2026)."
        );
        assert_eq!(doc.attachments[0].description, "Roster dated 4 November 2026");
        assert_eq!(doc.subject, "Report Due 1 February 2027");
        assert!(!ids(&doc).contains(&"TNQ-HDR-003"));
    }

    #[test]
    fn hdr_003_normalizes_to_short_style_when_selected() {
        let mut doc = MfrDocument::new_mfr("Clean Subject");
        doc.date_format = DateFormat::MilitaryShort;
        doc.paragraphs = vec![Paragraph::new(0, "On 15 October 26 and 2 Nov 2026 we met.")];
        assert!(ids(&doc).contains(&"TNQ-HDR-003"));
        crate::apply_fix(&mut doc, &FixAction::NormalizeDates);
        assert_eq!(doc.paragraphs[0].text, "On 15 Oct 26 and 2 Nov 26 we met.");
    }

    #[test]
    fn hdr_003_ignores_consistent_dates() {
        assert!(rewrite_dates("15 Oct 26, 15 October 2026, May 2026, 15 May 2026, 15 May 26", false).is_none());
        // Not dates at all.
        assert!(rewrite_dates("Room 40 Oct 2026", false).is_none());
        assert!(rewrite_dates("Oct 15, 2026 and 3 Mar, 2026", false).is_none());
    }

    #[test]
    fn hdr_004_multiple_names_in_subject() {
        let mut doc = MfrDocument::new_mfr("Award for Maj Smith and Capt Jones");
        let d = lint_document(&doc, &compute_layout_metrics(&doc));
        let hit = d.iter().find(|d| d.rule_id == "TNQ-HDR-004").unwrap();
        assert_eq!(hit.severity, Severity::Warning);
        assert!(hit.fix.is_none());

        doc.subject = "Award for Maj Smith".into();
        assert!(!ids(&doc).contains(&"TNQ-HDR-004"));
        doc.subject = "Award for Lt Col Smith and Maj Gen Jones".into();
        assert!(ids(&doc).contains(&"TNQ-HDR-004"));
        // Rank words without a following name are not names.
        doc.subject = "Maj and Capt Duties".into();
        assert!(!ids(&doc).contains(&"TNQ-HDR-004"));
    }

    #[test]
    fn hdr_005_city_state_zip_spacing_and_fix() {
        let mut doc = official();
        for bad in [
            "Maxwell AFB, AL 36112-6430",
            "Maxwell AFB AL 36112-6430",
            "Maxwell AFB AL   36112-6430",
            "Maxwell AFB, AL  36112",
        ] {
            doc.from.as_mut().unwrap().city_state_zip = Some(bad.into());
            assert!(ids(&doc).contains(&"TNQ-HDR-005"), "{bad}");
            crate::apply_fix(&mut doc, &FixAction::FixCityStateZip);
            let fixed = doc.from.as_ref().unwrap().city_state_zip.clone().unwrap();
            assert!(fixed.starts_with("Maxwell AFB AL  3611"), "{fixed}");
            assert!(!ids(&doc).contains(&"TNQ-HDR-005"));
        }
        doc.from.as_mut().unwrap().city_state_zip = Some("Maxwell AFB AL  36112-6430".into());
        assert!(!ids(&doc).contains(&"TNQ-HDR-005"));
    }

    #[test]
    fn hdr_006_hq_with_majcom_cc_cv() {
        let mut doc = official();
        doc.memorandum_for = vec!["HQ ACC/CC".into(), "HQ AMC/CV".into(), "HQ ACC/A3".into()];
        doc.from.as_mut().unwrap().org_symbol = "HQ USAFE-AFAFRICA/CC".into();
        let d = lint_document(&doc, &compute_layout_metrics(&doc));
        assert_eq!(d.iter().filter(|d| d.rule_id == "TNQ-HDR-006").count(), 3);

        crate::apply_fix(&mut doc, &FixAction::StripHq);
        assert_eq!(doc.memorandum_for, vec!["ACC/CC", "AMC/CV", "HQ ACC/A3"]);
        assert_eq!(doc.from.as_ref().unwrap().org_symbol, "USAFE-AFAFRICA/CC");
        assert!(!ids(&doc).contains(&"TNQ-HDR-006"));
    }

    #[test]
    fn hdr_006_also_checks_signature_office_symbol() {
        let mut doc = MfrDocument::new_mfr("Clean Subject");
        doc.signature = Some(SignatureBlock {
            name_line: "JOHN A. DOE".into(),
            title_or_office_line: "HQ AFMC/CV".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });
        assert!(ids(&doc).contains(&"TNQ-HDR-006"));
        crate::apply_fix(&mut doc, &FixAction::StripHq);
        assert_eq!(doc.signature.unwrap().title_or_office_line, "AFMC/CV");
    }

    #[test]
    fn strip_hq_ignores_non_majcom_and_other_offices() {
        assert!(strip_hq("HQ 12 AF/CC").is_none());
        assert!(strip_hq("HQ ACC/CCE").is_none());
        assert!(strip_hq("HQACC/CC").is_none());
        assert!(strip_hq("ACC/CC").is_none());
        assert_eq!(strip_hq("hq acc/cc (GEN SMITH)").unwrap(), "acc/cc (GEN SMITH)");
    }

    // ---- AFH 33-337 compliance-fix regressions ------------------------------------

    #[test]
    fn hdr_006_cites_page_165_and_covers_every_address_field() {
        let mut doc = official();
        doc.memorandum_for = vec!["HQ ACC/CC  Headquarters AMC/CV  20 FW/CC".into()];
        doc.courtesy_copies = vec![mfr_core::CourtesyCopyItem {
            id: Uuid::new_v4(),
            recipient: "Headquarters PACAF/CC".into(),
            note: None,
        }];
        doc.distribution = vec!["HQ AFMC/CV".into()];
        let ind = doc.add_indorsement("HQ ACC/CC", "HQ AETC/CV");
        ind.paragraphs[0].text = "Concur; contact DSN 555-1234.".into();
        let d = lint_document(&doc, &compute_layout_metrics(&doc));
        let hits: Vec<_> = d.iter().filter(|d| d.rule_id == "TNQ-HDR-006").collect();
        assert_eq!(hits.len(), 5, "{hits:?}");
        assert!(hits.iter().all(|d| d.reference == "AFH 33-337, p. 165"));

        crate::apply_fix(&mut doc, &FixAction::StripHq);
        assert_eq!(doc.memorandum_for, vec!["ACC/CC  AMC/CV  20 FW/CC"]);
        assert_eq!(doc.courtesy_copies[0].recipient, "PACAF/CC");
        assert_eq!(doc.distribution, vec!["AFMC/CV"]);
        assert_eq!(doc.indorsements[0].office_symbol, "ACC/CC");
        assert_eq!(doc.indorsements[0].memorandum_for, "AETC/CV");
        assert!(!ids(&doc).contains(&"TNQ-HDR-006"));
    }

    #[test]
    fn hdr_003_covers_references_and_indorsements() {
        let mut doc = official();
        doc.references = vec![mfr_core::ReferenceItem {
            id: Uuid::new_v4(),
            citation: "AFI 33-360, 1 Dec 2015, Publications".into(),
            notal: false,
        }];
        doc.add_indorsement("20 OG/CC", "20 FW/CC").paragraphs[0].text =
            "Approved on 3 Mar 2026; contact DSN 555-1234.".into();
        let d = lint_document(&doc, &compute_layout_metrics(&doc));
        assert_eq!(d.iter().filter(|d| d.rule_id == "TNQ-HDR-003").count(), 2);
        crate::apply_fix(&mut doc, &FixAction::NormalizeDates);
        assert_eq!(doc.references[0].citation, "AFI 33-360, 1 December 2015, Publications");
        assert_eq!(
            doc.indorsements[0].paragraphs[0].text,
            "Approved on 3 March 2026; contact DSN 555-1234."
        );
        assert!(!ids(&doc).contains(&"TNQ-HDR-003"));
    }

    #[test]
    fn hdr_007_memorandum_for_and_attention_uppercase() {
        let mut doc = official();
        doc.memorandum_for = vec!["20 OG/CC".into()];
        assert!(!ids(&doc).contains(&"TNQ-HDR-007"));
        doc.attention = Some("Maj Jones".into());
        assert!(ids(&doc).contains(&"TNQ-HDR-007"));
        doc.attention = Some("ATTENTION:  MAJ JONES".into());
        assert!(!ids(&doc).contains(&"TNQ-HDR-007"));
        doc.memorandum_for = vec!["20 og/cc".into()];
        assert!(ids(&doc).contains(&"TNQ-HDR-007"));
    }

    #[test]
    fn hdr_008_from_required_on_official_memos() {
        let mut doc = official();
        assert!(!ids(&doc).contains(&"TNQ-HDR-008"));
        doc.from = None;
        for kind in [
            DocumentKind::OfficialMemo,
            DocumentKind::InTurnMemo,
            DocumentKind::IndorsementMemo,
        ] {
            doc.kind = kind;
            assert!(ids(&doc).contains(&"TNQ-HDR-008"), "{kind:?}");
        }
        doc.kind = DocumentKind::MfrSeparatePage;
        assert!(!ids(&doc).contains(&"TNQ-HDR-008"));
    }
}
