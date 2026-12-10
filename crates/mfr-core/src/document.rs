use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::format::{DateFormat, format_date};

/// AFH 33-337 Chapter 14 memorandum variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentKind {
    /// Separate-page Memorandum for Record (omits FROM:, modified 2-line signature block).
    MfrSeparatePage,
    /// Explanatory note MFR appended to bottom/reverse/separate sheet of a record copy.
    MfrExplanatoryNote,
    /// Compact note MFR (`MR: ...` with last-name & short-date sign-off).
    MfrCompactNote,
    /// Full Air Force Official Memorandum.
    OfficialMemo,
    /// Official Memorandum routed sequentially (`IN TURN`).
    InTurnMemo,
    /// Official Memorandum with indorsement chain (`1st Ind`, `2nd Ind`, ...).
    IndorsementMemo,
}

impl DocumentKind {
    pub fn display_name(&self) -> &'static str {
        match self {
            Self::MfrSeparatePage => "MFR (Separate Page)",
            Self::MfrExplanatoryNote => "MFR (Explanatory Note)",
            Self::MfrCompactNote => "MFR (Compact Note)",
            Self::OfficialMemo => "Official Memorandum",
            Self::InTurnMemo => "IN TURN Memorandum",
            Self::IndorsementMemo => "Indorsement Memorandum",
        }
    }

    pub fn omits_from_line(&self) -> bool {
        matches!(
            self,
            Self::MfrSeparatePage | Self::MfrExplanatoryNote | Self::MfrCompactNote
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LetterheadMode {
    /// Computer-generated standard Air Force letterhead (Copperplate Gothic Bold).
    ComputerGenerated,
    /// Reserve space at top for pre-printed organizational letterhead stationery.
    PrePrintedReserve,
    /// Plain bond paper (no letterhead).
    PlainBond,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LetterheadConfig {
    pub mode: LetterheadMode,
    pub department_line: String,
    pub organization_line: String,
    pub show_seal: bool,
}

impl Default for LetterheadConfig {
    fn default() -> Self {
        Self {
            mode: LetterheadMode::ComputerGenerated,
            department_line: "DEPARTMENT OF THE AIR FORCE".to_string(),
            organization_line: "APPROVED ORGANIZATIONAL LETTERHEAD".to_string(),
            show_seal: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OriginAddress {
    /// Organization abbreviation and office symbol, e.g. `20 FW/CC`.
    pub org_symbol: String,
    /// Optional delivery street address (required only for off-installation correspondence).
    pub street_address: Option<String>,
    /// Optional city or installation name + state + ZIP+4 (`Maxwell AFB AL  36112-6430`).
    pub city_state_zip: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReferenceItem {
    pub id: Uuid,
    pub citation: String,
    pub notal: bool,
}

/// A single paragraph in the body outline.
///
/// Depth is 0-indexed (`0` = `1.`, `1` = `a.`, `2` = `(1)`, `3` = `(a)`, `4` = `1`, `5` = `a`, `6` = `[1]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paragraph {
    pub id: Uuid,
    pub depth: u8,
    pub text: String,
}

impl Paragraph {
    pub fn new(depth: u8, text: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            depth,
            text: text.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureBlock {
    /// Line 1: Uppercase name (plus `, Rank, Service` for Official Memorandums).
    pub name_line: String,
    /// Line 2: `ORG/SYMBOL` for MFRs, or Duty Title for Official Memorandums.
    pub title_or_office_line: String,
    /// Optional Line 3: Organization name if not in letterhead/heading.
    pub organization_line: Option<String>,
    /// Optional `//SIGNED//` electronic stamp above signature block.
    pub electronic_signed_stamp: bool,
    /// Linked cached person ID, if inserted from the personnel directory.
    pub person_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentItem {
    pub id: Uuid,
    pub description: String,
    pub classification: Option<String>,
    pub copies: Option<u8>,
    pub separate_cover: bool,
    pub notal: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CourtesyCopyItem {
    pub id: Uuid,
    pub recipient: String,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndorsementBlock {
    pub id: Uuid,
    pub number: u8,
    pub office_symbol: String,
    pub date: NaiveDate,
    pub memorandum_for: String,
    pub paragraphs: Vec<Paragraph>,
    pub signature: Option<SignatureBlock>,
}

/// Canonical representation of an Air Force Memorandum / MFR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MfrDocument {
    pub id: Uuid,
    pub kind: DocumentKind,
    pub letterhead: LetterheadConfig,
    pub date: NaiveDate,
    pub date_format: DateFormat,

    /// Recipients for `MEMORANDUM FOR` (for Separate-Page MFR, defaults to `["RECORD"]`).
    pub memorandum_for: Vec<String>,
    /// Optional `ATTENTION:` / `ATTN:` / `THROUGH:` line.
    pub attention: Option<String>,
    /// `FROM:` element (omitted on Separate-Page MFR per AFH 33-337 p. 188).
    pub from: Option<OriginAddress>,
    /// `SUBJECT:` line (Title Case).
    pub subject: String,
    /// Optional suspense date displayed in `SUBJECT:` or body.
    pub suspense_date: Option<NaiveDate>,
    /// Optional `Reference:` / `References:` entries.
    pub references: Vec<ReferenceItem>,

    /// Structured body paragraphs.
    pub paragraphs: Vec<Paragraph>,

    /// Optional authority line (e.g., `FOR THE COMMANDER`).
    pub authority_line: Option<String>,
    /// Primary (right-side, 4.5") signature block.
    pub signature: Option<SignatureBlock>,
    /// Optional junior (left-margin) dual signature block.
    pub dual_signature_left: Option<SignatureBlock>,

    /// Closing attachments, `cc:`, `DISTRIBUTION:`, and optional AFD.
    pub attachments: Vec<AttachmentItem>,
    pub courtesy_copies: Vec<CourtesyCopyItem>,
    pub distribution: Vec<String>,
    pub automated_file_designator: Option<String>,

    /// Indorsements (for `DocumentKind::IndorsementMemo`).
    pub indorsements: Vec<IndorsementBlock>,

    /// Layout overrides
    pub auto_margins: bool,
    pub auto_fit_font: bool,
    pub show_page_numbers_on_two_page: bool,

    pub tags: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl MfrDocument {
    /// Creates a new default Separate-Page MFR compliant with AFH 33-337.
    pub fn new_mfr(subject: impl Into<String>) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            kind: DocumentKind::MfrSeparatePage,
            letterhead: LetterheadConfig::default(),
            date: now.date_naive(),
            date_format: DateFormat::MilitaryLong,
            memorandum_for: vec!["RECORD".to_string()],
            attention: None,
            from: None,
            subject: subject.into(),
            suspense_date: None,
            references: Vec::new(),
            paragraphs: vec![Paragraph::new(0, "")],
            authority_line: None,
            signature: None,
            dual_signature_left: None,
            attachments: Vec::new(),
            courtesy_copies: Vec::new(),
            distribution: Vec::new(),
            automated_file_designator: None,
            indorsements: Vec::new(),
            auto_margins: true,
            auto_fit_font: true,
            show_page_numbers_on_two_page: true,
            tags: Vec::new(),
            created_at: now,
            updated_at: now,
        }
    }

    pub fn formatted_date(&self) -> String {
        format_date(self.date, self.date_format)
    }

    pub fn word_count(&self) -> usize {
        self.paragraphs
            .iter()
            .map(|p| p.text.split_whitespace().count())
            .sum()
    }
}
