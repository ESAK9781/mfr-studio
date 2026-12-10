//! Golden fixtures reproducing the nine AFH 33-337 Chapter 14 example memorandums.
//!
//! Every fixture is a fully-populated, deterministic [`MfrDocument`] (fixed ids-independent
//! content and a fixed date) so the lint, layout, export and signing suites can assert the
//! same invariants across all nine examples.

use chrono::NaiveDate;
use mfr_core::{
    AttachmentItem, CourtesyCopyItem, DateFormat, DocumentKind, LetterheadConfig, MfrDocument,
    OriginAddress, Paragraph, ReferenceItem, SignatureBlock,
};
use uuid::Uuid;

/// One golden example from AFH 33-337 Chapter 14.
pub struct Golden {
    /// Short stable name used in assertion messages.
    pub name: &'static str,
    /// AFH 33-337 page the example reproduces.
    pub afh_page: &'static str,
    pub doc: MfrDocument,
}

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).expect("valid fixture date")
}

fn p(depth: u8, text: &str) -> Paragraph {
    Paragraph::new(depth, text)
}

/// Two-line MFR modified signature block (`NAME` + `ORG/SYMBOL`).
pub fn mfr_sig(name: &str, office: &str) -> SignatureBlock {
    SignatureBlock {
        name_line: name.into(),
        title_or_office_line: office.into(),
        organization_line: None,
        electronic_signed_stamp: false,
        person_id: None,
    }
}

/// Official Memorandum signature block (`NAME, Rank, USAF` / duty title / organization).
pub fn memo_sig(name_line: &str, title: &str, org: Option<&str>) -> SignatureBlock {
    SignatureBlock {
        name_line: name_line.into(),
        title_or_office_line: title.into(),
        organization_line: org.map(str::to_string),
        electronic_signed_stamp: false,
        person_id: None,
    }
}

pub fn attachment(description: &str) -> AttachmentItem {
    AttachmentItem {
        id: Uuid::new_v4(),
        description: description.into(),
        classification: None,
        copies: None,
        separate_cover: false,
        notal: false,
    }
}

fn cc(recipient: &str) -> CourtesyCopyItem {
    CourtesyCopyItem {
        id: Uuid::new_v4(),
        recipient: recipient.into(),
        note: None,
    }
}

fn reference(citation: &str) -> ReferenceItem {
    ReferenceItem {
        id: Uuid::new_v4(),
        citation: citation.into(),
        notal: false,
    }
}

fn origin(org: &str) -> OriginAddress {
    OriginAddress {
        org_symbol: org.into(),
        street_address: None,
        city_state_zip: None,
    }
}

/// Starts a document of `kind` with deterministic date/format and the standard letterhead.
fn base(kind: DocumentKind, subject: &str, d: NaiveDate) -> MfrDocument {
    let mut doc = MfrDocument::new_mfr(subject);
    doc.kind = kind;
    doc.date = d;
    doc.date_format = DateFormat::MilitaryLong;
    doc.letterhead = LetterheadConfig::default();
    doc.paragraphs.clear();
    doc.memorandum_for = vec!["RECORD".into()];
    doc.from = None;
    doc
}

/// AFH 33-337 p. 178 — Official Memorandum (single-line `FROM:`, authority line, attachment, cc).
pub fn official_memo() -> MfrDocument {
    let mut doc = base(
        DocumentKind::OfficialMemo,
        "Fiscal Year 2027 Squadron Training Plan Submission",
        date(2026, 10, 15),
    );
    doc.memorandum_for = vec!["79 FS/DO".into()];
    doc.attention = Some("Maj Jones".into());
    doc.from = Some(origin("79 FS/CC"));
    doc.references = vec![
        reference("AFI 36-2201, Air Force Training Program, 15 September 2010"),
        reference("79 FS/DO Memo, Annual Training Guidance, 1 September 2026"),
    ];
    doc.paragraphs = vec![
        p(0, "In accordance with references (a) and (b), submit the squadron's fiscal year 2027 training plan for wing review. The plan is at Attachment 1 and follows the standard wing format."),
        p(0, "The training plan reflects the following priorities:"),
        p(1, "Maintain full upgrade-training currency for every assigned aircrew member."),
        p(1, "Complete all annual ground training requirements by 30 June 2027."),
        p(0, "If you have any questions, please contact Capt Bestin D. Blue at DSN 555-1234 or bestin.blue@us.af.mil."),
    ];
    doc.authority_line = Some("FOR THE COMMANDER".into());
    doc.signature = Some(memo_sig(
        "BESTIN D. BLUE, Capt, USAF",
        "Director of Operations",
        Some("79th Fighter Squadron"),
    ));
    doc.attachments = vec![attachment("FY27 Squadron Training Plan, 15 October 2026")];
    doc.courtesy_copies = vec![cc("79 FS/CC"), cc("20 OG/CC")];
    doc
}

/// AFH 33-337 p. 180 — Subdividing Paragraphs: all seven outline levels, no orphan subparagraphs.
pub fn subdividing_paragraphs() -> MfrDocument {
    let mut doc = base(
        DocumentKind::OfficialMemo,
        "Guidance on Subdividing Paragraphs",
        date(2026, 10, 15),
    );
    doc.memorandum_for = vec!["ALL SQUADRON PERSONNEL".into()];
    doc.from = Some(origin("79 FS/CC"));
    doc.paragraphs = vec![
        p(0, "Overview. This memorandum demonstrates the seven authorized paragraph levels."),
        p(0, "Levels. Number and letter subparagraphs as follows:"),
        p(1, "First-level subparagraph that is lettered."),
        p(1, "Second subparagraph at the lettered level:"),
        p(2, "First numbered-in-parentheses subparagraph."),
        p(2, "Second numbered-in-parentheses subparagraph:"),
        p(3, "First lettered-in-parentheses subparagraph."),
        p(3, "Second lettered-in-parentheses subparagraph:"),
        p(4, "First underlined-number subparagraph."),
        p(4, "Second underlined-number subparagraph:"),
        p(5, "First underlined-letter subparagraph."),
        p(5, "Second underlined-letter subparagraph:"),
        p(6, "First bracketed-number subparagraph."),
        p(6, "Second bracketed-number subparagraph."),
        p(0, "Point of contact. Contact Capt Blue at DSN 555-1234 or bestin.blue@us.af.mil."),
    ];
    doc.signature = Some(memo_sig(
        "BESTIN D. BLUE, Capt, USAF",
        "Commander",
        Some("79th Fighter Squadron"),
    ));
    doc
}

/// AFH 33-337 p. 182 — Indorsement chain (`1st Ind`, `2nd Ind`).
pub fn indorsement() -> MfrDocument {
    let mut doc = base(
        DocumentKind::OfficialMemo,
        "Request for Temporary Duty Funding",
        date(2026, 10, 15),
    );
    doc.memorandum_for = vec!["20 FW/CC".into()];
    doc.from = Some(origin("79 FS/CC"));
    doc.paragraphs = vec![
        p(0, "Request approval and funding for two aircrew members to attend the training conference."),
        p(0, "If you have any questions, please contact Capt Blue at DSN 555-1234 or bestin.blue@us.af.mil."),
    ];
    doc.signature = Some(memo_sig(
        "BESTIN D. BLUE, Capt, USAF",
        "Commander",
        Some("79th Fighter Squadron"),
    ));

    {
        let first = doc.add_indorsement("20 OG/CC", "20 FW/CC");
        first.date = date(2026, 10, 20);
        first.paragraphs = vec![p(0, "Recommend approval. The conference directly supports group upgrade-training goals.")];
        first.signature = Some(memo_sig(
            "ALEX R. GRANT, Lt Col, USAF",
            "Commander",
            Some("20th Operations Group"),
        ));
    }
    {
        let second = doc.add_indorsement("20 FW/CC", "79 FS/CC");
        second.date = date(2026, 10, 27);
        second.paragraphs = vec![p(0, "Approved. Funding is authorized from the wing training account.")];
        second.signature = Some(memo_sig(
            "PAT Q. MORGAN, Colonel, USAF",
            "Commander",
            Some("20th Fighter Wing"),
        ));
    }
    doc
}

/// AFH 33-337 p. 184 — IN TURN memorandum routed through several offices.
pub fn in_turn() -> MfrDocument {
    let mut doc = base(
        DocumentKind::InTurnMemo,
        "Coordination on Annual Safety Program Review",
        date(2026, 10, 15),
    );
    doc.memorandum_for = vec!["20 OG/CC".into(), "20 MXG/CC".into(), "20 MSG/CC".into()];
    doc.from = Some(origin("20 FW/SE"));
    doc.paragraphs = vec![
        p(0, "Request your review and coordination of the annual safety program review at Attachment 1. Please return the package to 20 FW/SE within five duty days of receipt."),
        p(0, "If you have any questions, please contact Maj Lewis at DSN 555-9876 or margarette.lewis@us.af.mil."),
    ];
    doc.signature = Some(memo_sig(
        "MARGARETTE S. LEWIS, Maj, USAF",
        "Chief of Wing Safety",
        None,
    ));
    doc.attachments = vec![attachment("Annual Safety Program Review, 1 October 2026")];
    doc
}

/// AFH 33-337 p. 185 — After-Action Report.
pub fn after_action_report() -> MfrDocument {
    let mut doc = base(
        DocumentKind::OfficialMemo,
        "After Action Report for Exercise Desert Lightning 26-3",
        date(2026, 11, 3),
    );
    doc.memorandum_for = vec!["20 FW/CC".into()];
    doc.from = Some(origin("20 OG/OGV"));
    doc.paragraphs = vec![
        p(0, "Executive Summary. Exercise Desert Lightning 26-3 was conducted from 19 to 23 October 2026. All exercise objectives were met."),
        p(0, "Execution Summary. The exercise proceeded in two phases:"),
        p(1, "Phase I: deployment and generation of twelve aircraft within the planned timeline."),
        p(1, "Phase II: sustained employment with no mission-impacting delays."),
        p(0, "Lessons Learned. Observations are as follows:"),
        p(1, "Sustain the pre-deployment checklist, which prevented any equipment shortfalls."),
        p(1, "Improve communication between the operations center and maintenance control."),
        p(0, "Detailed Observations. The evaluation team recorded the following results across each functional area during the five-day exercise window:"),
        p(1, "Operations. Crews flew 96 sorties with a 98 percent mission-effectiveness rate, and every tasked training event was completed on the first attempt."),
        p(1, "Maintenance. Aircraft generation met every scheduled launch time, and the average turn time improved by eleven minutes compared with the previous exercise."),
        p(1, "Logistics. The deployment line moved all assigned cargo within the planned window, although two pallets required re-weighing before loading."),
        p(1, "Communications. Secure voice and data services remained available throughout, with one brief outage that was restored in under twenty minutes."),
        p(0, "Recommendations. Update the deployment checklist and brief changes at the next group staff meeting."),
        p(0, "If you have any questions, please contact Capt Blue at DSN 555-1234 or bestin.blue@us.af.mil."),
    ];
    doc.signature = Some(memo_sig(
        "BESTIN D. BLUE, Capt, USAF",
        "Chief, Exercise Evaluation",
        Some("20th Operations Group"),
    ));
    doc
}

/// AFH 33-337 p. 186 — Trip Report with off-base three-line `FROM:` and two attachments.
pub fn trip_report() -> MfrDocument {
    let mut doc = base(
        DocumentKind::OfficialMemo,
        "Trip Report for Air Education and Training Command Safety Summit",
        date(2026, 11, 12),
    );
    doc.memorandum_for = vec!["20 FW/CC".into()];
    doc.from = Some(OriginAddress {
        org_symbol: "20 FW/SE".into(),
        street_address: Some("255 Maintenance Avenue".into()),
        city_state_zip: Some("Shaw AFB SC  29152-5000".into()),
    });
    doc.references = vec![reference("20 FW/CC Memo, TDY Authorization, 1 October 2026")];
    doc.paragraphs = vec![
        p(0, "Purpose and Itinerary. Maj Lewis traveled to Randolph AFB TX from 2 to 6 November 2026 to attend the annual safety summit."),
        p(0, "Key Findings and Discussion. The summit covered three major topics:"),
        p(1, "Updated mishap-reporting procedures take effect on 1 January 2027."),
        p(1, "New risk-assessment tools will be fielded to all wings by the third quarter."),
        p(1, "Wing safety offices must submit quarterly trend data to the command safety office."),
        p(0, "Recommendations and Costs. Recommend the wing adopt the new risk-assessment tools early (see Attachments 1 and 2). Total TDY cost was $2,150, funded by the wing safety account."),
        p(0, "If you have any questions, please contact Maj Lewis at DSN 555-9876 or margarette.lewis@us.af.mil."),
    ];
    doc.signature = Some(memo_sig(
        "MARGARETTE S. LEWIS, Maj, USAF",
        "Chief of Wing Safety",
        None,
    ));
    doc.attachments = vec![
        attachment("Summit Agenda, 2 November 2026"),
        attachment("Mishap Reporting Brief, 4 November 2026"),
    ];
    doc
}

/// AFH 33-337 pp. 188-189 — Separate-page MFR (omits `FROM:`, modified signature block).
pub fn separate_page_mfr() -> MfrDocument {
    let mut doc = base(
        DocumentKind::MfrSeparatePage,
        "Verbal Counseling of Technical Sergeant Smith",
        date(2026, 10, 15),
    );
    doc.paragraphs = vec![
        p(0, "On 14 October 2026, I verbally counseled TSgt Smith regarding repeated late arrivals to the duty section."),
        p(0, "TSgt Smith acknowledged the standard and agreed to arrive no later than 0730 each duty day."),
        p(0, "I will review attendance records again on 15 November 2026 and record the results."),
    ];
    doc.signature = Some(mfr_sig("BESTIN D. BLUE", "79 FS/DO"));
    doc
}

/// AFH 33-337 p. 188 — Explanatory Note MFR (`MEMO FOR RECORD`, last-name sign-off, no subject).
pub fn explanatory_note_mfr() -> MfrDocument {
    let mut doc = base(
        DocumentKind::MfrExplanatoryNote,
        "",
        date(2026, 2, 19),
    );
    doc.date_format = DateFormat::MilitaryShort;
    doc.paragraphs = vec![p(
        0,
        "Verbally coordinated this change with the contracting office on 18 Feb. No objections were raised and the revised schedule takes effect immediately.",
    )];
    doc.signature = Some(mfr_sig("BESTIN D. BLUE", "79 FS/DO"));
    doc
}

/// AFH 33-337 p. 188 — Compact Note MFR (inline `MR:` with last name and short date).
pub fn compact_note_mfr() -> MfrDocument {
    let mut doc = base(DocumentKind::MfrCompactNote, "", date(2026, 2, 19));
    doc.date_format = DateFormat::MilitaryShort;
    doc.paragraphs = vec![p(
        0,
        "Spoke with the vendor on 19 Feb; the replacement part ships Monday and no further action is required.",
    )];
    doc.signature = Some(mfr_sig("BESTIN D. BLUE", "79 FS/DO"));
    doc
}

/// All nine golden examples, in AFH 33-337 page order.
pub fn all() -> Vec<Golden> {
    vec![
        Golden { name: "official_memo", afh_page: "p. 178", doc: official_memo() },
        Golden { name: "subdividing_paragraphs", afh_page: "p. 180", doc: subdividing_paragraphs() },
        Golden { name: "indorsement", afh_page: "p. 182", doc: indorsement() },
        Golden { name: "in_turn", afh_page: "p. 184", doc: in_turn() },
        Golden { name: "after_action_report", afh_page: "p. 185", doc: after_action_report() },
        Golden { name: "trip_report", afh_page: "p. 186", doc: trip_report() },
        Golden { name: "separate_page_mfr", afh_page: "pp. 188-189", doc: separate_page_mfr() },
        Golden { name: "explanatory_note_mfr", afh_page: "p. 188", doc: explanatory_note_mfr() },
        Golden { name: "compact_note_mfr", afh_page: "p. 188", doc: compact_note_mfr() },
    ]
}

/// A deterministic five-page MFR used by the performance-budget tests.
pub fn five_page_mfr() -> MfrDocument {
    let mut doc = base(
        DocumentKind::MfrSeparatePage,
        "Annual Review of Squadron Operating Instructions",
        date(2026, 10, 15),
    );
    let sentence = "The squadron will review every operating instruction for accuracy, update each outdated procedure, and brief the results to the commander during the next staff meeting. ";
    for i in 0..19 {
        let mut text = format!("Section {} requires coordination. ", i + 1);
        text.push_str(&sentence.repeat(4));
        doc.paragraphs.push(p(0, text.trim()));
        if i % 3 == 0 {
            doc.paragraphs.push(p(1, "Review the existing procedure for accuracy and currency."));
            doc.paragraphs.push(p(1, "Submit proposed changes to the operations officer for approval."));
        }
    }
    doc.signature = Some(mfr_sig("BESTIN D. BLUE", "79 FS/DO"));
    doc
}
