use serde::{Deserialize, Serialize};

use crate::document::{DocumentKind, MfrDocument, OriginAddress, Paragraph};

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
            id: "official-memo".into(),
            name: "Official Memorandum".into(),
            description: "Full formal Air Force memorandum with FROM:, SUBJECT:, and full signature block.".into(),
            kind: DocumentKind::OfficialMemo,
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
                    "If you have any questions, please contact [Rank Name] at DSN XXX-XXXX or [email].",
                ),
            ];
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
