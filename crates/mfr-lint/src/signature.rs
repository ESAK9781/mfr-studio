//! Closing / signature block rules: `TNQ-SIG-001` .. `TNQ-SIG-009`.

use mfr_core::{DateFormat, DocumentKind, MfrDocument, Rank, SignatureBlock};
use mfr_layout::LayoutMetrics;

use crate::util::contains_phrase;
use crate::{Diagnostic, DiagnosticTarget, FixAction, Severity};

/// Academic/legal degrees and ecclesiastical titles AFH 33-337 keeps out of signature
/// blocks (compared without dots).
const DEGREES: &[&str] = &[
    "phd", "jd", "mba", "edd", "dba", "llm", "psyd", "dsc", "esq", "md", "dds", "rev", "mdiv",
    "dmin", "thd", "dd", "fr", "dr",
];

/// Titles that may also lead the name (`REV JOHN A. DOE`).
const LEADING_TITLES: &[&str] = &["rev", "fr", "dr"];

/// Maximum number of lines in a signature block.
const MAX_SIGNATURE_LINES: usize = 3;

/// Service / component designators that end an Official Memorandum name line.
const SERVICES: &[&str] = &[
    "USAF", "USSF", "DAF", "USAFR", "ANG", "USA", "USAR", "ARNG", "USN", "USNR", "USMC",
    "USMCR", "USCG", "USCGR",
];

pub(crate) fn check(doc: &MfrDocument, metrics: &LayoutMetrics, out: &mut Vec<Diagnostic>) {
    for sig in [&doc.signature, &doc.dual_signature_left].into_iter().flatten() {
        check_block(sig, out);
        if doc.kind == DocumentKind::MfrSeparatePage {
            check_mfr_two_line_block(sig, out);
        }
        if !doc.kind.omits_from_line() {
            check_official_name_line(sig, out);
        }
    }
    // Indorsers and approvers always sign official (full) signature blocks.
    for sig in doc
        .indorsements
        .iter()
        .filter_map(|i| i.signature.as_ref())
        .chain(doc.decision_blocks.iter().filter_map(|d| d.signature.as_ref()))
    {
        check_block(sig, out);
        check_official_name_line(sig, out);
    }
    check_dual_order(doc, out);

    // TNQ-SIG-002: signature block alone on a continuation page
    if metrics.signature_orphaned {
        out.push(Diagnostic::new(
            "TNQ-SIG-002",
            Severity::Error,
            "Signature block must never appear alone on a continuation page.",
            "AFH 33-337, p. 164 & p. 170",
            DiagnosticTarget::Signature,
            Some(FixAction::EnableAutoFitFont),
        ));
    }

    check_authority_line(doc, out);
}

fn check_block(sig: &SignatureBlock, out: &mut Vec<Diagnostic>) {
    let mut push = |rule_id: &'static str, severity, message: String, reference, fix| {
        out.push(Diagnostic::new(
            rule_id,
            severity,
            message,
            reference,
            DiagnosticTarget::Signature,
            fix,
        ));
    };

    // TNQ-SIG-006: the name is typed in uppercase (`JOHN A. DOE`, p. 170).
    let name = sig.name_line.split(',').next().unwrap_or("");
    if name.chars().any(char::is_lowercase) {
        push(
            "TNQ-SIG-006",
            Severity::Warning,
            format!("Type the signer's name in uppercase: \"{}\".", name.trim().to_uppercase()),
            "AFH 33-337, p. 170",
            None,
        );
    }

    // TNQ-SIG-001: Colonels and General Officers are never abbreviated
    if spell_out_rank(&sig.name_line).is_some() {
        push(
            "TNQ-SIG-001",
            Severity::Error,
            "Spell out Colonel and General Officer ranks in signature blocks.".into(),
            "AFH 33-337, p. 170",
            Some(FixAction::SpellOutSignatureRank),
        );
    }

    // TNQ-SIG-003: forbidden phrases
    let lines = [
        Some(sig.name_line.as_str()),
        Some(sig.title_or_office_line.as_str()),
        sig.organization_line.as_deref(),
    ];
    let lowered: Vec<String> = lines.iter().flatten().map(|l| l.trim().to_lowercase()).collect();
    if lowered.iter().any(|l| l == "for" || l.starts_with("for ")) {
        push(
            "TNQ-SIG-003",
            Severity::Error,
            "Do not use \"for\" in the signature block; use the authority line (e.g., FOR THE COMMANDER) instead.".into(),
            "AFH 33-337, p. 170",
            None,
        );
    }
    if lowered.iter().any(|l| contains_phrase(l, "in the absence of")) {
        push(
            "TNQ-SIG-003",
            Severity::Error,
            "Do not use \"in the absence of\" in the signature block.".into(),
            "AFH 33-337, p. 170",
            None,
        );
    }
    if lowered
        .iter()
        .any(|l| contains_phrase(l, "acting") && contains_phrase(l, "commander"))
    {
        push(
            "TNQ-SIG-003",
            Severity::Error,
            "Do not use \"Acting\" with Commander in the signature block; a commander is not \"acting\".".into(),
            "AFH 33-337, p. 170",
            None,
        );
    }

    // TNQ-SIG-004: more than 3 lines / degrees
    let line_count: usize = lines
        .iter()
        .flatten()
        .map(|l| l.lines().filter(|s| !s.trim().is_empty()).count())
        .sum();
    if line_count > MAX_SIGNATURE_LINES {
        push(
            "TNQ-SIG-004",
            Severity::Warning,
            format!("Signature block has {line_count} lines; limit it to {MAX_SIGNATURE_LINES}."),
            "AFH 33-337, p. 170",
            None,
        );
    }
    if strip_degrees(&sig.name_line).is_some() {
        push(
            "TNQ-SIG-004",
            Severity::Warning,
            "Remove academic and legal degrees (PhD, JD, MBA) from the signature block.".into(),
            "AFH 33-337, p. 170",
            Some(FixAction::StripSignatureDegrees),
        );
    }
}

/// `true` for a civilian grade (`GS-13`, `SES`, `NH-03`, `WG-10`, `YA-02`).
fn is_civilian_grade(part: &str) -> bool {
    if matches!(Rank::parse(part), Some(Rank::Gs(_) | Rank::Ses)) {
        return true;
    }
    let b = part.trim().as_bytes();
    b.len() >= 4
        && b[0].is_ascii_alphabetic()
        && b[1].is_ascii_alphabetic()
        && b[2] == b'-'
        && b[3..].iter().all(u8::is_ascii_digit)
}

/// TNQ-SIG-008: an Official Memorandum name line reads `NAME, Rank, Service`
/// (`JOHN A. DOE, Capt, USAF`; civilians `JANE A. DOE, GS-13, DAF` or `JANE A. DOE, DAF`),
/// and Air Force civilians sign with `DAF`, never `USAF` (AFH 33-337 p. 170).
fn check_official_name_line(sig: &SignatureBlock, out: &mut Vec<Diagnostic>) {
    let parts: Vec<&str> = sig
        .name_line
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return;
    }
    let service = parts
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, p)| SERVICES.contains(&p.to_ascii_uppercase().as_str()));
    let message = match service {
        None if parts.len() < 2 => {
            "Official memorandum signature blocks show rank and service after the name (\"JOHN A. DOE, Capt, USAF\").".to_string()
        }
        None => "Add the service after the rank (\"..., Capt, USAF\" or \"..., GS-13, DAF\").".to_string(),
        Some((idx, svc)) => {
            let grades = &parts[1..idx];
            let svc = svc.to_ascii_uppercase();
            let civilian = grades.iter().any(|g| is_civilian_grade(g));
            if civilian && matches!(svc.as_str(), "USAF" | "USSF") {
                format!("Air Force civilians sign with DAF, not {svc} (\"..., GS-13, DAF\").")
            } else if grades.is_empty() && svc != "DAF" {
                "Add the rank between the name and the service (\"JOHN A. DOE, Capt, USAF\").".to_string()
            } else {
                return;
            }
        }
    };
    out.push(Diagnostic::new(
        "TNQ-SIG-008",
        Severity::Warning,
        message,
        "AFH 33-337, p. 170",
        DiagnosticTarget::Signature,
        None,
    ));
}

/// The Separate-Page MFR uses a *modified* 2-line signature block: `NAME` and `ORG/SYMBOL`
/// (AFH 33-337 p. 188), never a third organization line.
fn check_mfr_two_line_block(sig: &SignatureBlock, out: &mut Vec<Diagnostic>) {
    // TNQ-SIG-009: the modified block's first line is the name alone (no `, Rank, Service`).
    if sig
        .name_line
        .split_once(',')
        .is_some_and(|(_, rest)| !rest.trim().is_empty())
    {
        out.push(Diagnostic::new(
            "TNQ-SIG-009",
            Severity::Warning,
            format!(
                "A Memorandum for Record signature block shows the name only, without rank and service: \"{}\".",
                sig.name_line.split(',').next().unwrap_or("").trim().to_uppercase()
            ),
            "AFH 33-337, p. 188",
            DiagnosticTarget::Signature,
            None,
        ));
    }
    if sig
        .organization_line
        .as_deref()
        .is_some_and(|l| !l.trim().is_empty())
    {
        out.push(Diagnostic::new(
            "TNQ-SIG-004",
            Severity::Warning,
            "A Memorandum for Record uses the modified 2-line signature block (NAME and ORG/SYMBOL); remove the third line.",
            "AFH 33-337, p. 188",
            DiagnosticTarget::Signature,
            None,
        ));
    }
}

/// TNQ-SIG-007: dual signatures put the junior official at the left margin and the senior
/// official at 4.5" (AFH 33-337 p. 170).
fn check_dual_order(doc: &MfrDocument, out: &mut Vec<Diagnostic>) {
    let (Some(senior), Some(junior)) = (&doc.signature, &doc.dual_signature_left) else {
        return;
    };
    let grade = |sig: &SignatureBlock| {
        sig.name_line
            .split(',')
            .skip(1)
            .find_map(Rank::parse)
            .map(|r| r.paygrade_precedence())
    };
    if let (Some(right), Some(left)) = (grade(senior), grade(junior))
        && left > right
    {
        out.push(Diagnostic::new(
            "TNQ-SIG-007",
            Severity::Warning,
            "Dual signatures: the junior official signs at the left margin and the senior official on the right; swap the signature blocks.",
            "AFH 33-337, p. 170",
            DiagnosticTarget::Signature,
            None,
        ));
    }
}

fn check_authority_line(doc: &MfrDocument, out: &mut Vec<Diagnostic>) {
    // TNQ-SIG-005: authority line misuse
    let Some(authority) = doc.authority_line.as_deref().filter(|a| !a.trim().is_empty()) else {
        return;
    };

    // TNQ-SIG-006: the authority line is typed in uppercase (`FOR THE COMMANDER`, p. 170).
    if authority.chars().any(char::is_lowercase) {
        out.push(Diagnostic::new(
            "TNQ-SIG-006",
            Severity::Warning,
            format!(
                "Type the authority line in uppercase: \"{}\".",
                authority.trim().to_uppercase()
            ),
            "AFH 33-337, p. 170",
            DiagnosticTarget::Signature,
            None,
        ));
    }

    let title = doc
        .signature
        .as_ref()
        .map(|s| s.title_or_office_line.to_lowercase())
        .unwrap_or_default();
    let is_commander = contains_phrase(&title, "commander");
    let vice_or_deputy = contains_phrase(&title, "vice") || contains_phrase(&title, "deputy");
    let commander_signing = is_commander && !vice_or_deputy;
    let outside_dod = doc.date_format == DateFormat::Civilian;
    let reason = if doc.kind.omits_from_line() {
        "writing a Memorandum for Record"
    } else if commander_signing {
        "the Commander is signing"
    } else if is_commander && vice_or_deputy {
        "the Vice or Deputy Commander is signing (unless the command action is directed by law)"
    } else if outside_dod {
        "the memorandum is addressed outside the DoD"
    } else {
        return;
    };
    out.push(Diagnostic::new(
        "TNQ-SIG-005",
        Severity::Warning,
        format!("Remove the authority line: it must not be used when {reason}."),
        "AFH 33-337, p. 170",
        DiagnosticTarget::Signature,
        Some(FixAction::RemoveAuthorityLine),
    ));
}

/// Rewrites abbreviated Colonel / General Officer ranks in a `NAME, Rank, Service` line.
/// Returns `None` when nothing needs changing.
pub(crate) fn spell_out_rank(name_line: &str) -> Option<String> {
    const RANKS: &[(&str, &str)] = &[
        ("col", "Colonel"),
        ("brig gen", "Brigadier General"),
        ("maj gen", "Major General"),
        ("lt gen", "Lieutenant General"),
        ("gen", "General"),
    ];
    let mut changed = false;
    let parts: Vec<String> = name_line
        .split(',')
        .enumerate()
        .map(|(i, seg)| {
            let trimmed = seg.trim();
            if i > 0 {
                let key = trimmed.trim_end_matches('.');
                if let Some((_, full)) = RANKS.iter().find(|(abbr, _)| key.eq_ignore_ascii_case(abbr)) {
                    changed = true;
                    return (*full).to_string();
                }
            }
            trimmed.to_string()
        })
        .collect();
    changed.then(|| parts.join(", "))
}

fn is_degree(token: &str) -> bool {
    let normalized: String = token
        .chars()
        .filter(|c| *c != '.')
        .flat_map(char::to_lowercase)
        .collect();
    DEGREES.contains(&normalized.as_str())
}

/// Removes degree tokens from a signature name line. Returns `None` when there are none.
pub(crate) fn strip_degrees(name_line: &str) -> Option<String> {
    let mut changed = false;
    let mut parts: Vec<String> = Vec::new();
    for (i, seg) in name_line.split(',').enumerate() {
        let mut tokens: Vec<&str> = seg.split_whitespace().collect();
        let before = tokens.len();
        if i == 0 {
            // `JOHN A. DOE PhD` — only a trailing degree after the name itself — and a leading
            // ecclesiastical/honorific title (`REV JOHN A. DOE`).
            if tokens.len() >= 2 && tokens.last().is_some_and(|t| is_degree(t)) {
                tokens.pop();
            }
            if tokens.len() >= 2
                && tokens.first().is_some_and(|t| {
                    let t = t.trim_end_matches('.').to_ascii_lowercase();
                    LEADING_TITLES.contains(&t.as_str())
                })
            {
                tokens.remove(0);
            }
        } else {
            tokens.retain(|t| !is_degree(t));
        }
        changed |= tokens.len() != before;
        if !tokens.is_empty() {
            parts.push(tokens.join(" "));
        }
    }
    changed.then(|| parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{apply_fix, lint_document};
    use mfr_core::DocumentKind;
    use mfr_layout::compute_layout_metrics;

    fn sig(name: &str, title: &str) -> SignatureBlock {
        SignatureBlock {
            name_line: name.into(),
            title_or_office_line: title.into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        }
    }

    fn doc_with_sig(name: &str, title: &str) -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("Clean Subject");
        doc.signature = Some(sig(name, title));
        doc
    }

    fn rules(doc: &MfrDocument) -> Vec<&'static str> {
        lint_document(doc, &compute_layout_metrics(doc))
            .iter()
            .map(|d| d.rule_id)
            .collect()
    }

    fn has(doc: &MfrDocument, rule: &str) -> bool {
        rules(doc).contains(&rule)
    }

    #[test]
    fn sig_001_spells_out_colonels_and_generals() {
        let cases = [
            ("JANE DOE, Col, USAF", "JANE DOE, Colonel, USAF"),
            ("JANE DOE, Brig Gen, USAF", "JANE DOE, Brigadier General, USAF"),
            ("JANE DOE, Maj Gen, USAF", "JANE DOE, Major General, USAF"),
            ("JANE DOE, Lt Gen, USAF", "JANE DOE, Lieutenant General, USAF"),
            ("JANE DOE, Gen, USAF", "JANE DOE, General, USAF"),
            ("JANE DOE, Col., USAF", "JANE DOE, Colonel, USAF"),
        ];
        for (before, after) in cases {
            let mut doc = doc_with_sig(before, "Commander");
            assert!(has(&doc, "TNQ-SIG-001"), "{before}");
            apply_fix(&mut doc, &FixAction::SpellOutSignatureRank);
            assert_eq!(doc.signature.as_ref().unwrap().name_line, after);
            assert!(!has(&doc, "TNQ-SIG-001"));
        }
    }

    #[test]
    fn sig_001_leaves_lieutenant_colonel_and_full_names_alone() {
        for ok in ["JANE DOE, Lt Col, USAF", "JANE DOE, Colonel, USAF", "JANE DOE", "COL MARTIN, Maj, USAF"] {
            assert!(!has(&doc_with_sig(ok, "Chief"), "TNQ-SIG-001"), "{ok}");
        }
    }

    #[test]
    fn sig_001_covers_dual_signature_left_block() {
        let mut doc = doc_with_sig("A B, Maj, USAF", "Chief");
        doc.dual_signature_left = Some(sig("C D, Col, USAF", "Director"));
        assert!(has(&doc, "TNQ-SIG-001"));
        apply_fix(&mut doc, &FixAction::SpellOutSignatureRank);
        assert_eq!(doc.dual_signature_left.as_ref().unwrap().name_line, "C D, Colonel, USAF");
    }

    #[test]
    fn sig_002_orphan_signature_from_layout_metrics() {
        let mut doc = MfrDocument::new_mfr("Clean Subject");
        doc.auto_fit_font = false;
        let mut metrics = compute_layout_metrics(&doc);
        assert!(!lint_document(&doc, &metrics).iter().any(|d| d.rule_id == "TNQ-SIG-002"));
        metrics.signature_orphaned = true;
        let d = lint_document(&doc, &metrics);
        let hit = d.iter().find(|d| d.rule_id == "TNQ-SIG-002").unwrap();
        assert_eq!(hit.severity, Severity::Error);
        assert_eq!(hit.fix, Some(FixAction::EnableAutoFitFont));
        apply_fix(&mut doc, &FixAction::EnableAutoFitFont);
        assert!(doc.auto_fit_font);
    }

    #[test]
    fn sig_003_forbidden_phrases() {
        for (name, title) in [
            ("JANE DOE, Col, USAF", "for the Commander"),
            ("for JANE DOE", "Director"),
            ("JANE DOE", "Director, in the absence of the Commander"),
            ("JANE DOE, Lt Col, USAF", "Acting Commander"),
        ] {
            assert!(has(&doc_with_sig(name, title), "TNQ-SIG-003"), "{name} / {title}");
        }
    }

    #[test]
    fn sig_003_allows_legitimate_titles() {
        for title in [
            "Acting Director of Operations",
            "Deputy Chief of Staff for Operations",
            "Commander",
            "Information Technology",
        ] {
            assert!(!has(&doc_with_sig("JANE DOE, Lt Col, USAF", title), "TNQ-SIG-003"), "{title}");
        }
        let d = lint_document(
            &doc_with_sig("JANE DOE", "Acting Commander"),
            &compute_layout_metrics(&MfrDocument::new_mfr("x")),
        );
        let hit = d.iter().find(|d| d.rule_id == "TNQ-SIG-003").unwrap();
        assert!(hit.fix.is_none());
        assert_eq!(hit.target, DiagnosticTarget::Signature);
    }

    #[test]
    fn sig_004_degrees_are_flagged_and_stripped() {
        for (before, after) in [
            ("JANE DOE, Lt Col, USAF, PhD", "JANE DOE, Lt Col, USAF"),
            ("JANE DOE, JD", "JANE DOE"),
            ("JANE DOE, Ph.D.", "JANE DOE"),
            ("JANE DOE MBA, Maj, USAF", "JANE DOE, Maj, USAF"),
            ("JANE DOE, Capt, USAF, J.D., MBA", "JANE DOE, Capt, USAF"),
        ] {
            let mut doc = doc_with_sig(before, "Chief");
            assert!(has(&doc, "TNQ-SIG-004"), "{before}");
            apply_fix(&mut doc, &FixAction::StripSignatureDegrees);
            assert_eq!(doc.signature.as_ref().unwrap().name_line, after);
            assert!(!has(&doc, "TNQ-SIG-004"));
        }
        // Initials like "J. D." are not degrees.
        assert!(!has(&doc_with_sig("J. D. DOE, Maj, USAF", "Chief"), "TNQ-SIG-004"));
    }

    #[test]
    fn sig_004_more_than_three_lines() {
        let mut doc = doc_with_sig("JANE DOE, Maj, USAF", "Chief");
        doc.kind = DocumentKind::OfficialMemo;
        doc.signature.as_mut().unwrap().organization_line = Some("20th Fighter Wing".into());
        assert!(!has(&doc, "TNQ-SIG-004"));
        doc.signature.as_mut().unwrap().organization_line = Some("20th Fighter Wing\nShaw AFB SC".into());
        let d = lint_document(&doc, &compute_layout_metrics(&doc));
        let hit = d.iter().find(|d| d.rule_id == "TNQ-SIG-004").unwrap();
        assert_eq!(hit.severity, Severity::Warning);
        assert!(hit.fix.is_none());
    }

    #[test]
    fn sig_004_mfr_block_is_two_lines_only() {
        let mut doc = doc_with_sig("BESTIN D. BLUE", "ACSC/CCS");
        assert!(!has(&doc, "TNQ-SIG-004"));
        doc.signature.as_mut().unwrap().organization_line = Some("Air Command and Staff College".into());
        assert!(has(&doc, "TNQ-SIG-004"));
        // The same 3-line block is fine on an Official Memorandum.
        doc.kind = DocumentKind::OfficialMemo;
        assert!(!has(&doc, "TNQ-SIG-004"));
    }

    #[test]
    fn sig_rules_cover_indorsement_signatures_and_more_degrees() {
        let mut doc = doc_with_sig("JANE DOE, Lt Col, USAF", "Chief");
        doc.kind = DocumentKind::OfficialMemo;
        let ind = doc.add_indorsement("20 OG/CC", "20 FW/CC");
        ind.signature = Some(sig("PAT Q. MORGAN, Col, USAF", "Commander"));
        assert!(has(&doc, "TNQ-SIG-001"));
        assert!(has(&doc_with_sig("JANE DOE, Maj, USAF, LLM", "Chief"), "TNQ-SIG-004"));
        assert!(has(&doc_with_sig("JANE DOE, Esq.", "Chief"), "TNQ-SIG-004"));
    }

    #[test]
    fn sig_005_authority_line_with_commander_signing() {
        let mut doc = doc_with_sig("JANE DOE, Col, USAF", "Commander");
        doc.kind = DocumentKind::OfficialMemo;
        doc.authority_line = Some("FOR THE COMMANDER".into());
        assert!(has(&doc, "TNQ-SIG-005"));
        apply_fix(&mut doc, &FixAction::RemoveAuthorityLine);
        assert!(doc.authority_line.is_none());
        assert!(!has(&doc, "TNQ-SIG-005"));
    }

    #[test]
    fn sig_005_authority_line_outside_dod_and_valid_uses() {
        let mut doc = doc_with_sig("JOHN ROE, Lt Col, USAF", "Director of Operations");
        doc.kind = DocumentKind::OfficialMemo;
        doc.authority_line = Some("FOR THE COMMANDER".into());
        assert!(!has(&doc, "TNQ-SIG-005"));
        doc.date_format = DateFormat::Civilian;
        assert!(has(&doc, "TNQ-SIG-005"));
        doc.date_format = DateFormat::MilitaryLong;
        // AFH 33-337 p. 170 item 2: no authority line when the vice/deputy commander signs,
        // unless the command action is directed by law.
        doc.signature.as_mut().unwrap().title_or_office_line = "Vice Commander".into();
        assert!(has(&doc, "TNQ-SIG-005"));
        doc.signature.as_mut().unwrap().title_or_office_line = "Deputy Commander".into();
        assert!(has(&doc, "TNQ-SIG-005"));
        doc.signature.as_mut().unwrap().title_or_office_line = "Commander".into();
        doc.authority_line = None;
        assert!(!has(&doc, "TNQ-SIG-005"));
    }

    // ---- AFH 33-337 compliance-fix regressions ------------------------------------

    fn diag<'a>(doc: &MfrDocument, rule: &str, out: &'a mut Vec<Diagnostic>) -> Option<&'a Diagnostic> {
        *out = lint_document(doc, &compute_layout_metrics(doc));
        out.iter().find(|d| d.rule_id == rule)
    }

    #[test]
    fn authority_line_must_be_uppercase_and_not_on_mfrs() {
        let mut doc = doc_with_sig("JOHN ROE, Lt Col, USAF", "Director of Operations");
        doc.kind = DocumentKind::OfficialMemo;
        doc.authority_line = Some("For the Commander".into());
        assert!(has(&doc, "TNQ-SIG-006"));
        doc.authority_line = Some("FOR THE COMMANDER".into());
        assert!(!has(&doc, "TNQ-SIG-006"));
        assert!(!has(&doc, "TNQ-SIG-005"));

        // MFR kinds never take an authority line.
        for kind in [
            DocumentKind::MfrSeparatePage,
            DocumentKind::MfrExplanatoryNote,
            DocumentKind::MfrCompactNote,
        ] {
            doc.kind = kind;
            let mut all = Vec::new();
            let d = diag(&doc, "TNQ-SIG-005", &mut all).expect("flagged on MFR");
            assert_eq!(d.fix, Some(FixAction::RemoveAuthorityLine));
            assert!(d.message.contains("Memorandum for Record"));
        }
    }

    #[test]
    fn signature_name_must_be_uppercase() {
        assert!(has(&doc_with_sig("John A. Doe, Capt, USAF", "Chief"), "TNQ-SIG-006"));
        assert!(!has(&doc_with_sig("JOHN A. DOE, Capt, USAF", "Chief"), "TNQ-SIG-006"));
        let mut doc = doc_with_sig("JOHN A. DOE", "20 FW/CC");
        doc.kind = DocumentKind::OfficialMemo;
        doc.add_indorsement("20 OG/CC", "20 FW/CC").signature = Some(sig("Pat Morgan, Col, USAF", "Commander"));
        assert!(has(&doc, "TNQ-SIG-006"));
    }

    #[test]
    fn dual_signatures_junior_left_senior_right() {
        let mut doc = doc_with_sig("MARGARETTE S. LEWIS, Colonel, USAF", "Commander");
        doc.kind = DocumentKind::OfficialMemo;
        doc.dual_signature_left = Some(sig("JANE A. DOE, Capt, USAF", "Chief"));
        assert!(!has(&doc, "TNQ-SIG-007"));
        std::mem::swap(&mut doc.signature, &mut doc.dual_signature_left);
        assert!(has(&doc, "TNQ-SIG-007"));
        // Unknown grades are not guessed at.
        doc.dual_signature_left = Some(sig("JANE A. DOE", "Chief"));
        assert!(!has(&doc, "TNQ-SIG-007"));
    }

    #[test]
    fn ecclesiastical_titles_are_stripped_like_degrees() {
        for name in [
            "JOHN A. DOE, Chaplain, Lt Col, USAF, MDiv",
            "JOHN A. DOE, Capt, USAF, DMin",
            "REV JOHN A. DOE, Capt, USAF",
            "JOHN A. DOE, Maj, USAF, ThD",
        ] {
            let mut doc = doc_with_sig(name, "Chaplain");
            assert!(has(&doc, "TNQ-SIG-004"), "{name}");
            apply_fix(&mut doc, &FixAction::StripSignatureDegrees);
            assert!(!has(&doc, "TNQ-SIG-004"), "{name}");
        }
        assert_eq!(strip_degrees("REV JOHN A. DOE, Capt, USAF").unwrap(), "JOHN A. DOE, Capt, USAF");
    }

    #[test]
    fn signature_fixes_reach_indorsement_signatures() {
        let mut doc = doc_with_sig("JANE DOE, Lt Col, USAF", "Chief");
        doc.kind = DocumentKind::OfficialMemo;
        doc.add_indorsement("20 OG/CC", "20 FW/CC").signature =
            Some(sig("PAT Q. MORGAN, Col, USAF, PhD", "Commander"));
        apply_fix(&mut doc, &FixAction::SpellOutSignatureRank);
        apply_fix(&mut doc, &FixAction::StripSignatureDegrees);
        let ind_sig = doc.indorsements[0].signature.as_ref().unwrap();
        assert_eq!(ind_sig.name_line, "PAT Q. MORGAN, Colonel, USAF");
        assert!(!has(&doc, "TNQ-SIG-001"));
        assert!(!has(&doc, "TNQ-SIG-004"));
    }

    fn rule_ids(doc: &MfrDocument) -> Vec<&'static str> {
        lint_document(doc, &compute_layout_metrics(doc))
            .iter()
            .map(|d| d.rule_id)
            .collect()
    }

    fn official_with(name: &str) -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("Clean Subject");
        doc.kind = DocumentKind::OfficialMemo;
        doc.signature = Some(sig(name, "Commander"));
        doc
    }

    #[test]
    fn sig_008_official_name_line_needs_rank_and_service() {
        for bad in [
            "JOHN A. DOE",
            "JOHN A. DOE, Capt",
            "JOHN A. DOE, USAF",
            "JANE A. DOE, GS-13, USAF",
            "ALEX S. RIVERA, NH-03, USAF",
        ] {
            assert!(rule_ids(&official_with(bad)).contains(&"TNQ-SIG-008"), "{bad}");
        }
        for good in [
            "JOHN A. DOE, Capt, USAF",
            "JANE A. DOE, GS-13, DAF",
            "JANE A. DOE, DAF",
            "MARTEL R. WESTHALLER, Colonel, USAF, MC",
            "ELLEN C. CAMPANA, SES, DAF",
        ] {
            assert!(!rule_ids(&official_with(good)).contains(&"TNQ-SIG-008"), "{good}");
        }
        // Approver and indorser blocks are official signature blocks too.
        let mut doc = official_with("JOHN A. DOE, Capt, USAF");
        doc.add_decision_block(mfr_core::DecisionStyle::ApproveDisapprove).signature =
            Some(sig("JANE R. ROE", "Commander"));
        assert!(rule_ids(&doc).contains(&"TNQ-SIG-008"));
        // MFRs never get this rule.
        let mut mfr = MfrDocument::new_mfr("Clean Subject");
        mfr.signature = Some(sig("JOHN A. DOE", "20 FW/CC"));
        assert!(!rule_ids(&mfr).contains(&"TNQ-SIG-008"));
    }

    #[test]
    fn sig_009_mfr_two_line_block_has_no_rank_or_service() {
        let mut doc = MfrDocument::new_mfr("Clean Subject");
        doc.signature = Some(sig("JOHN A. DOE, Capt, USAF", "20 FW/CC"));
        assert!(rule_ids(&doc).contains(&"TNQ-SIG-009"));
        doc.signature = Some(sig("JOHN A. DOE", "20 FW/CC"));
        assert!(!rule_ids(&doc).contains(&"TNQ-SIG-009"));
        doc.kind = DocumentKind::OfficialMemo;
        doc.signature = Some(sig("JOHN A. DOE, Capt, USAF", "Commander"));
        assert!(!rule_ids(&doc).contains(&"TNQ-SIG-009"));
    }

    #[test]
    fn approver_signature_fixes_apply_to_decision_blocks() {
        let mut doc = official_with("JOHN A. DOE, Capt, USAF");
        doc.add_decision_block(mfr_core::DecisionStyle::ConcurNonconcur).signature =
            Some(sig("JANE R. ROE, Col, USAF", "Commander"));
        assert!(rule_ids(&doc).contains(&"TNQ-SIG-001"));
        apply_fix(&mut doc, &FixAction::SpellOutSignatureRank);
        assert_eq!(
            doc.decision_blocks[0].signature.as_ref().unwrap().name_line,
            "JANE R. ROE, Colonel, USAF"
        );
        assert!(!rule_ids(&doc).contains(&"TNQ-SIG-001"));
    }
}

