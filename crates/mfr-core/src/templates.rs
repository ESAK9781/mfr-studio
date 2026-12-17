use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::document::{
    DecisionBlock, DecisionStyle, DocumentKind, MfrDocument, OriginAddress, Paragraph,
    SignatureBlock,
};
use crate::person::PersonRecord;

/// Reusable template descriptor for fast MFR creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateSpec {
    pub id: String,
    pub name: String,
    pub description: String,
    pub kind: DocumentKind,
}

/// Returns the catalog of built-in AFH 33-337 templates.
pub fn builtin_templates() -> Vec<TemplateSpec> {
    vec![
        TemplateSpec {
            id: "mfr-blank".into(),
            name: "Blank MFR (Separate Page)".into(),
            description: "Standard Tongue & Quill Memorandum for Record (omits FROM:).".into(),
            kind: DocumentKind::MfrSeparatePage,
        },
        TemplateSpec {
            id: "mfr-meeting".into(),
            name: "Meeting / Verbal Tasking MFR".into(),
            description: "Records attendees, key decisions, and action items with suspenses.".into(),
            kind: DocumentKind::MfrSeparatePage,
        },
        TemplateSpec {
            id: "mfr-policy-waiver".into(),
            name: "Policy / Waiver Justification MFR".into(),
            description: "Documents rationale, risk mitigation, and approval window.".into(),
            kind: DocumentKind::MfrSeparatePage,
        },
        TemplateSpec {
            id: "mfr-counseling".into(),
            name: "Disciplinary / Counseling Record MFR".into(),
            description: "Incident facts, standards violated, member response, and corrective action.".into(),
            kind: DocumentKind::MfrSeparatePage,
        },
        TemplateSpec {
            id: "official-memo".into(),
            name: "Official Memorandum".into(),
            description: "Full formal Air Force memorandum with FROM:, SUBJECT:, and full signature block.".into(),
            kind: DocumentKind::OfficialMemo,
        },
        TemplateSpec {
            id: "in-turn-memo".into(),
            name: "IN TURN Coordination Memo".into(),
            description: "Sequential routing memorandum addressed to multiple offices IN TURN.".into(),
            kind: DocumentKind::InTurnMemo,
        },
        TemplateSpec {
            id: "decision-request-memo".into(),
            name: "Request / Decision Memo".into(),
            description: "Purpose, background, discussion, and recommendation closing with an APPROVE / DISAPPROVE decision block.".into(),
            kind: DocumentKind::DecisionMemo,
        },
        TemplateSpec {
            id: "indorsement-memo".into(),
            name: "Indorsement Memorandum".into(),
            description: "Official memorandum routed for action with a 1st Ind (AFH 33-337 p. 182).".into(),
            kind: DocumentKind::IndorsementMemo,
        },
        TemplateSpec {
            id: "trip-report".into(),
            name: "Trip Report".into(),
            description: "Who, what, when, where, why, costs, and recommendations (AFH 33-337 p. 186).".into(),
            kind: DocumentKind::OfficialMemo,
        },
        TemplateSpec {
            id: "after-action-report".into(),
            name: "After-Action Report (AAR)".into(),
            description: "Event overview, execution summary, lessons learned, and recommendations.".into(),
            kind: DocumentKind::OfficialMemo,
        },
        TemplateSpec {
            id: "mfr-explanatory".into(),
            name: "Explanatory Note MFR".into(),
            description: "Short synopsis appended to a record copy (omits SUBJECT:).".into(),
            kind: DocumentKind::MfrExplanatoryNote,
        },
        TemplateSpec {
            id: "mfr-compact".into(),
            name: "Compact Note MFR".into(),
            description: "Shortest inline MR: format when page space is limited.".into(),
            kind: DocumentKind::MfrCompactNote,
        },
    ]
}

/// Standard closing point-of-contact paragraph (AFH 33-337 p. 169: contact information goes in
/// the last paragraph). Filled from the default author by [`expand_template_variables`].
pub const CONTACT_PARAGRAPH: &str =
    "If you have any questions, please contact {{AUTHOR_NAME}} at DSN {{AUTHOR_DSN}} or {{AUTHOR_EMAIL}}.";

/// Fill-in-the-blank text for author placeholders that could not be expanded.
const AUTHOR_PLACEHOLDER_FALLBACKS: [(&str, &str); 4] = [
    ("{{AUTHOR_NAME}}", "[Rank Name]"),
    ("{{AUTHOR_ORG}}", "ORG/SYMBOL"),
    ("{{AUTHOR_DSN}}", "XXX-XXXX"),
    ("{{AUTHOR_EMAIL}}", "[email]"),
];

/// Instantiates a fresh [`MfrDocument`] from a built-in template ID.
pub fn instantiate_template(template_id: &str) -> MfrDocument {
    match template_id {
        "mfr-meeting" => {
            let mut doc = MfrDocument::new_mfr("Summary of [Meeting / Tasking Name]");
            doc.paragraphs = vec![
                Paragraph::new(
                    0,
                    "Purpose: This memorandum records the discussion and decisions from [meeting/call] held on [date] at [location/platform].",
                ),
                Paragraph::new(0, "Attendees: [Rank Name (ORG/SYM)], [Rank Name (ORG/SYM)]."),
                Paragraph::new(0, "Key Decisions and Action Items:"),
                Paragraph::new(1, "[Decision or tasking 1 — OPR: ORG/SYM, Suspense: DD Mmm YY]."),
                Paragraph::new(1, "[Decision or tasking 2 — OPR: ORG/SYM, Suspense: DD Mmm YY]."),
            ];
            doc
        }
        "mfr-policy-waiver" => {
            let mut doc = MfrDocument::new_mfr("Justification for [Policy Exception / Waiver]");
            doc.paragraphs = vec![
                Paragraph::new(
                    0,
                    "Background: This memorandum documents the requirement for a [waiver/exception] to [AFI/Policy].",
                ),
                Paragraph::new(0, "Justification and Mission Impact: [Explain operational necessity]."),
                Paragraph::new(0, "Risk Mitigation: [Describe compensating controls and duration]."),
            ];
            doc
        }
        "mfr-counseling" => {
            let mut doc = MfrDocument::new_mfr("Record of Counseling ([Rank Name])");
            doc.paragraphs = vec![
                Paragraph::new(
                    0,
                    "Incident Facts: On {{TODAY}}, [describe specific date, time, location, and factual events].",
                ),
                Paragraph::new(
                    0,
                    "Standards Violated: [Cite applicable AFI, AFMAN, UCMJ article, or unit standard].",
                ),
                Paragraph::new(
                    0,
                    "Member Response and Corrective Action: [Summarize member acknowledgment and expected improvement].",
                ),
            ];
            doc
        }
        "official-memo" => {
            let mut doc = MfrDocument::new_mfr("Official Memorandum Subject");
            doc.kind = DocumentKind::OfficialMemo;
            doc.memorandum_for = vec!["ORG/SYMBOL".into()];
            doc.from = Some(OriginAddress {
                org_symbol: "ORG/SYMBOL".into(),
                street_address: None,
                city_state_zip: None,
            });
            doc.paragraphs = vec![
                Paragraph::new(0, "State the purpose and key action requested in the opening paragraph."),
                Paragraph::new(
                    0,
                    CONTACT_PARAGRAPH,
                ),
            ];
            doc
        }
        "in-turn-memo" => {
            let mut doc = MfrDocument::new_mfr("Coordination on [Subject Title]");
            doc.kind = DocumentKind::InTurnMemo;
            doc.memorandum_for = vec!["ORG/SYMBOL 1".into(), "ORG/SYMBOL 2".into()];
            doc.from = Some(OriginAddress {
                org_symbol: "ORG/SYMBOL".into(),
                street_address: None,
                city_state_zip: None,
            });
            doc.paragraphs = vec![
                Paragraph::new(
                    0,
                    "Purpose: Request sequential coordination and review of [subject/package].",
                ),
                Paragraph::new(
                    0,
                    CONTACT_PARAGRAPH,
                ),
            ];
            doc
        }
        "decision-request-memo" => {
            let mut doc = MfrDocument::new_mfr("Request for [Action / Approval]");
            doc.kind = DocumentKind::DecisionMemo;
            doc.memorandum_for = vec!["ORG/CC".into()];
            doc.from = Some(OriginAddress {
                org_symbol: "ORG/SYMBOL".into(),
                street_address: None,
                city_state_zip: None,
            });
            doc.paragraphs = vec![
                Paragraph::new(0, "Purpose: Request approval of [action / proposal]."),
                Paragraph::new(0, "Background: [Relevant history, requirement, and authority]."),
                Paragraph::new(0, "Discussion: [Options considered, costs, and impacts]."),
                Paragraph::new(0, "Recommendation: Approve [recommended course of action]."),
                Paragraph::new(0, CONTACT_PARAGRAPH),
            ];
            doc.decision_blocks = vec![DecisionBlock::new(DecisionStyle::ApproveDisapprove)];
            doc
        }
        "indorsement-memo" => {
            let mut doc = MfrDocument::new_mfr("Request for [Action]");
            doc.kind = DocumentKind::IndorsementMemo;
            doc.memorandum_for = vec!["ORG/SYMBOL".into()];
            doc.from = Some(OriginAddress {
                org_symbol: "ORG/SYMBOL".into(),
                street_address: None,
                city_state_zip: None,
            });
            doc.paragraphs = vec![
                Paragraph::new(0, "State the request and the action required of the addressee."),
                Paragraph::new(
                    0,
                    CONTACT_PARAGRAPH,
                ),
            ];
            let ind = doc.add_indorsement("ORG/SYMBOL", "ORG/SYMBOL");
            ind.paragraphs = vec![Paragraph::new(0, "Approved. [Indorser comments or action taken].")];
            doc
        }
        "trip-report" => {
            let mut doc = MfrDocument::new_mfr("Trip Report: [Event / Location]");
            doc.kind = DocumentKind::OfficialMemo;
            doc.memorandum_for = vec!["ORG/CC".into()];
            doc.from = Some(OriginAddress {
                org_symbol: "ORG/SYMBOL".into(),
                street_address: None,
                city_state_zip: None,
            });
            doc.paragraphs = vec![
                Paragraph::new(0, "Purpose and Itinerary: [Who traveled, dates, location, and mission purpose]."),
                Paragraph::new(0, "Key Findings and Discussion: [Concise summary of outcomes]."),
                Paragraph::new(0, "Recommendations and Costs: [Actionable recommendations and total TDY cost]."),
                Paragraph::new(0, CONTACT_PARAGRAPH),
            ];
            doc
        }
        "after-action-report" => {
            let mut doc = MfrDocument::new_mfr("After-Action Report: [Operation / Exercise]");
            doc.kind = DocumentKind::OfficialMemo;
            doc.memorandum_for = vec!["ORG/CC".into()];
            doc.from = Some(OriginAddress {
                org_symbol: "ORG/SYMBOL".into(),
                street_address: None,
                city_state_zip: None,
            });
            doc.paragraphs = vec![
                Paragraph::new(0, "Executive Summary: [Overview of completed action or mission]."),
                Paragraph::new(0, "Observations and Lessons Learned:"),
                Paragraph::new(1, "[Strength or sustainment item]."),
                Paragraph::new(1, "[Area for improvement and recommended corrective action]."),
                Paragraph::new(0, CONTACT_PARAGRAPH),
            ];
            doc
        }
        "mfr-explanatory" => {
            let mut doc = MfrDocument::new_mfr("");
            doc.kind = DocumentKind::MfrExplanatoryNote;
            doc.paragraphs = vec![Paragraph::new(
                0,
                "Brief explanatory note providing background for the official record copy.",
            )];
            doc
        }
        "mfr-compact" => {
            let mut doc = MfrDocument::new_mfr("");
            doc.kind = DocumentKind::MfrCompactNote;
            doc.paragraphs = vec![Paragraph::new(
                0,
                "Concise record note for limited page space.",
            )];
            doc
        }
        _ => MfrDocument::new_mfr("Untitled Memorandum for Record"),
    }
}

/// Expands `{{variable}}` template placeholders across all text fields of `doc`.
///
/// Supported variables:
/// - `{{TODAY}}` — `doc.formatted_date()` (respects `doc.date` and `doc.date_format`)
/// - `{{AUTHOR_NAME}}` — author's abbreviated rank and full name (e.g., `Capt Bestin D. Blue`)
/// - `{{AUTHOR_ORG}}` — author's uppercase office symbol (e.g., `79 FS/DO`)
/// - `{{AUTHOR_DSN}}` — author's DSN phone number
/// - `{{AUTHOR_EMAIL}}` — author's email address
///
/// Placeholders whose backing author or optional field is `None`/empty are left intact.
pub fn expand_template_variables(doc: &mut MfrDocument, author: Option<&PersonRecord>) {
    let today = doc.formatted_date();
    let author_name = author
        .map(PersonRecord::display_rank_and_name)
        .filter(|s| !s.is_empty());
    let author_org = author
        .map(|p| p.org_symbol.trim().to_uppercase())
        .filter(|s| !s.is_empty());
    let author_dsn = author
        .and_then(|p| p.dsn_phone.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    // No DSN on file (e.g. cadets): "DSN {{AUTHOR_DSN}}" becomes the commercial number.
    let author_comm = author
        .and_then(|p| p.comm_phone.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let author_email = author
        .and_then(|p| p.email.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let replace_in = |text: &mut String| {
        if !text.contains("{{") {
            return;
        }
        let mut out = text.replace("{{TODAY}}", &today);
        if let Some(ref val) = author_name {
            out = out.replace("{{AUTHOR_NAME}}", val);
        }
        if let Some(ref val) = author_org {
            out = out.replace("{{AUTHOR_ORG}}", val);
        }
        if let Some(ref val) = author_dsn {
            out = out.replace("{{AUTHOR_DSN}}", val);
        } else if let Some(ref val) = author_comm {
            out = out
                .replace("DSN {{AUTHOR_DSN}}", val)
                .replace("{{AUTHOR_DSN}}", val);
        }
        if let Some(ref val) = author_email {
            out = out.replace("{{AUTHOR_EMAIL}}", val);
        }
        *text = out;
    };

    for_each_text_field(doc, replace_in);
    doc.updated_at = Utc::now();
}

/// Calls `f` on every user-visible text field of `doc` (heading, body, closing, indorsements,
/// and decision blocks).
fn for_each_text_field<F: FnMut(&mut String)>(doc: &mut MfrDocument, mut f: F) {
    let sig_fields = |sig: &mut SignatureBlock, f: &mut F| {
        f(&mut sig.name_line);
        f(&mut sig.title_or_office_line);
        if let Some(org) = &mut sig.organization_line {
            f(org);
        }
    };

    f(&mut doc.letterhead.department_line);
    f(&mut doc.letterhead.organization_line);
    for recipient in &mut doc.memorandum_for {
        f(recipient);
    }
    if let Some(attn) = &mut doc.attention {
        f(attn);
    }
    if let Some(from) = &mut doc.from {
        f(&mut from.org_symbol);
        if let Some(street) = &mut from.street_address {
            f(street);
        }
        if let Some(csz) = &mut from.city_state_zip {
            f(csz);
        }
    }
    f(&mut doc.subject);
    for reference in &mut doc.references {
        f(&mut reference.citation);
    }
    for paragraph in &mut doc.paragraphs {
        f(&mut paragraph.text);
    }
    if let Some(auth) = &mut doc.authority_line {
        f(auth);
    }
    if let Some(sig) = &mut doc.signature {
        sig_fields(sig, &mut f);
    }
    if let Some(sig) = &mut doc.dual_signature_left {
        sig_fields(sig, &mut f);
    }
    for attachment in &mut doc.attachments {
        f(&mut attachment.description);
    }
    for cc in &mut doc.courtesy_copies {
        f(&mut cc.recipient);
        if let Some(note) = &mut cc.note {
            f(note);
        }
    }
    for dist in &mut doc.distribution {
        f(dist);
    }
    if let Some(afd) = &mut doc.automated_file_designator {
        f(afd);
    }
    for ind in &mut doc.indorsements {
        f(&mut ind.office_symbol);
        f(&mut ind.memorandum_for);
        for p in &mut ind.paragraphs {
            f(&mut p.text);
        }
        if let Some(sig) = &mut ind.signature {
            sig_fields(sig, &mut f);
        }
    }
    for decision in &mut doc.decision_blocks {
        if let Some(heading) = &mut decision.heading {
            f(heading);
        }
        if let Some(comments) = &mut decision.comments {
            f(comments);
        }
        if let Some(sig) = &mut decision.signature {
            sig_fields(sig, &mut f);
        }
    }
}

/// Replaces `{{AUTHOR_*}}` placeholders that [`expand_template_variables`] left intact (no
/// default author, or the field is empty) with visible fill-in-the-blank text (`[Rank Name]`,
/// `ORG/SYMBOL`, `XXX-XXXX`, `[email]`) so raw template syntax never reaches a memorandum.
pub fn fill_unresolved_author_placeholders(doc: &mut MfrDocument) {
    let fill = |text: &mut String| {
        if text.contains("{{AUTHOR_") {
            for (var, blank) in AUTHOR_PLACEHOLDER_FALLBACKS {
                *text = text.replace(var, blank);
            }
        }
    };
    for_each_text_field(doc, fill);
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use uuid::Uuid;

    use super::*;

    #[test]
    fn unresolved_author_placeholders_become_fill_in_blanks() {
        for spec in builtin_templates() {
            let mut doc = instantiate_template(&spec.id);
            expand_template_variables(&mut doc, None);
            fill_unresolved_author_placeholders(&mut doc);
            let mut leftovers = Vec::new();
            for_each_text_field(&mut doc, |t| {
                if t.contains("{{") {
                    leftovers.push(t.clone());
                }
            });
            assert!(leftovers.is_empty(), "{}: {leftovers:?}", spec.id);
        }
        let mut doc = instantiate_template("in-turn-memo");
        fill_unresolved_author_placeholders(&mut doc);
        assert_eq!(
            doc.paragraphs.last().unwrap().text,
            "If you have any questions, please contact [Rank Name] at DSN XXX-XXXX or [email]."
        );
    }

    use crate::document::ReferenceItem;
    use crate::format::DateFormat;
    use crate::person::{Branch, Rank};

    fn sample_author() -> PersonRecord {
        PersonRecord {
            id: Uuid::new_v4(),
            first_name: "Bestin".into(),
            middle_initial: Some("D".into()),
            last_name: "Blue".into(),
            suffix: None,
            rank: Rank::Capt,
            custom_rank: None,
            branch: Branch::USAF,
            credentials: None,
            duty_title: "Director of Operations".into(),
            org_symbol: "79 fs/do".into(),
            org_name: Some("79th Fighter Squadron".into()),
            street_address: None,
            city_state_zip: None,
            dsn_phone: Some("965-4321".into()),
            comm_phone: None,
            email: Some("bestin.blue@us.af.mil".into()),
            is_default_author: true,
            use_count: 3,
            last_used_at: None,
        }
    }

    #[test]
    fn expands_all_supported_template_variables_across_document() {
        let author = sample_author();
        let mut doc = MfrDocument::new_mfr("Briefing Summary ({{TODAY}}) - {{AUTHOR_ORG}}");
        doc.date = NaiveDate::from_ymd_opt(2026, 10, 15).unwrap();
        doc.date_format = DateFormat::MilitaryLong;
        doc.from = Some(OriginAddress {
            org_symbol: "{{AUTHOR_ORG}}".into(),
            street_address: None,
            city_state_zip: None,
        });
        doc.references.push(ReferenceItem {
            id: Uuid::new_v4(),
            citation: "{{AUTHOR_ORG}} Memo, {{TODAY}}".into(),
            notal: false,
        });
        doc.paragraphs = vec![Paragraph::new(
            0,
            "Contact {{AUTHOR_NAME}} at DSN {{AUTHOR_DSN}} or {{AUTHOR_EMAIL}} regarding {{TODAY}}.",
        )];
        doc.add_indorsement("{{AUTHOR_ORG}}", "20 FW/CC").paragraphs[0].text =
            "Indorsed by {{AUTHOR_NAME}} on {{TODAY}}.".into();

        expand_template_variables(&mut doc, Some(&author));

        assert_eq!(doc.subject, "Briefing Summary (15 October 2026) - 79 FS/DO");
        assert_eq!(doc.from.as_ref().unwrap().org_symbol, "79 FS/DO");
        assert_eq!(doc.references[0].citation, "79 FS/DO Memo, 15 October 2026");
        assert_eq!(
            doc.paragraphs[0].text,
            "Contact Capt Bestin D. Blue at DSN 965-4321 or bestin.blue@us.af.mil regarding 15 October 2026."
        );
        assert_eq!(doc.indorsements[0].office_symbol, "79 FS/DO");
        assert_eq!(
            doc.indorsements[0].paragraphs[0].text,
            "Indorsed by Capt Bestin D. Blue on 15 October 2026."
        );
    }

    #[test]
    fn expands_today_without_author_and_preserves_missing_author_placeholders() {
        let mut doc = MfrDocument::new_mfr("Memo for {{TODAY}}");
        doc.date = NaiveDate::from_ymd_opt(2026, 2, 19).unwrap();
        doc.date_format = DateFormat::MilitaryShort;
        doc.paragraphs = vec![Paragraph::new(
            0,
            "POC: {{AUTHOR_NAME}}, {{AUTHOR_ORG}}, DSN {{AUTHOR_DSN}}, {{AUTHOR_EMAIL}}.",
        )];

        expand_template_variables(&mut doc, None);

        assert_eq!(doc.subject, "Memo for 19 Feb 26");
        assert_eq!(
            doc.paragraphs[0].text,
            "POC: {{AUTHOR_NAME}}, {{AUTHOR_ORG}}, DSN {{AUTHOR_DSN}}, {{AUTHOR_EMAIL}}."
        );

        // Partial author: missing DSN/email remain unexpanded rather than empty
        let mut partial = sample_author();
        partial.dsn_phone = None;
        partial.email = None;
        expand_template_variables(&mut doc, Some(&partial));
        assert_eq!(
            doc.paragraphs[0].text,
            "POC: Capt Bestin D. Blue, 79 FS/DO, DSN {{AUTHOR_DSN}}, {{AUTHOR_EMAIL}}."
        );

        // No DSN but a commercial number: the "DSN" label is replaced too.
        let mut doc = MfrDocument::new_mfr("Phone");
        doc.paragraphs = vec![Paragraph::new(0, "Call DSN {{AUTHOR_DSN}}.")];
        partial.comm_phone = Some("(719) 333-1234".into());
        expand_template_variables(&mut doc, Some(&partial));
        assert_eq!(doc.paragraphs[0].text, "Call (719) 333-1234.");
    }

    #[test]
    fn all_builtin_templates_instantiate_cleanly() {
        let catalog = builtin_templates();
        assert_eq!(catalog.len(), 12);
        for spec in &catalog {
            let doc = instantiate_template(&spec.id);
            assert_eq!(doc.kind, spec.kind, "template {} kind mismatch", spec.id);
            assert!(
                !doc.paragraphs.is_empty(),
                "template {} should have at least one paragraph",
                spec.id
            );
        }
    }

    #[test]
    fn decision_request_template_seeds_approve_disapprove_block() {
        let doc = instantiate_template("decision-request-memo");
        assert_eq!(doc.kind, DocumentKind::DecisionMemo);
        assert_eq!(doc.subject, "Request for [Action / Approval]");
        assert_eq!(doc.paragraphs.len(), 5);
        assert!(doc.paragraphs[0].text.starts_with("Purpose:"));
        assert!(doc.paragraphs[3].text.starts_with("Recommendation:"));
        assert_eq!(doc.paragraphs[4].text, CONTACT_PARAGRAPH);
        assert_eq!(doc.decision_blocks.len(), 1);
        assert_eq!(doc.decision_blocks[0].style, DecisionStyle::ApproveDisapprove);
        assert!(doc.from.is_some());

        let ind = instantiate_template("indorsement-memo");
        assert_eq!(ind.kind, DocumentKind::IndorsementMemo);
        assert_eq!(ind.indorsements.len(), 1);
        assert_eq!(ind.indorsements[0].ordinal_label(), "1st Ind");
    }
}
