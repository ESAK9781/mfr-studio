use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::format::{DateFormat, format_date};
use crate::person::PersonRecord;

/// Maximum 0-indexed paragraph depth allowed by AFH 33-337 p. 180 (7 levels: `0..=6`).
pub const MAX_PARAGRAPH_DEPTH: u8 = 6;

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
    /// Request / proposal / decision memorandum: an Official Memorandum closing with one or
    /// more approver decision blocks (`APPROVE / DISAPPROVE`, `CONCUR / NONCONCUR`).
    DecisionMemo,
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
            Self::DecisionMemo => "Request / Decision Memo",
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
    /// Optional path to a PNG/JPEG image that replaces the packaged DAF seal (upper left).
    /// Absent (or unreadable) means "use the default DAF seal"; older `.mfr` files and
    /// SQLite documents without this key deserialize to `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_seal_path: Option<String>,
    /// Optional second seal (e.g. a unit/organization seal) drawn at the upper right of the
    /// letterhead, in addition to the DAF seal on the left. `None` = no right-hand seal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_seal_path: Option<String>,
}

impl Default for LetterheadConfig {
    fn default() -> Self {
        Self {
            mode: LetterheadMode::ComputerGenerated,
            department_line: "DEPARTMENT OF THE AIR FORCE".to_string(),
            organization_line: "APPROVED ORGANIZATIONAL LETTERHEAD".to_string(),
            show_seal: true,
            custom_seal_path: None,
            unit_seal_path: None,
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

impl SignatureBlock {
    /// Signer's last name from the name line (`BESTIN D. BLUE` / `MARTEL R. WESTHALLER III,
    /// Col, USAF` -> `BLUE` / `WESTHALLER`), used for the last-name sign-off of Explanatory
    /// and Compact Note MFRs (AFH 33-337 p. 188). Generational suffixes are skipped.
    pub fn last_name(&self) -> String {
        let base = self.name_line.split(',').next().unwrap_or("").trim();
        let mut tokens: Vec<&str> = base.split_whitespace().collect();
        if tokens.len() >= 2
            && tokens.last().is_some_and(|t| {
                matches!(
                    t.trim_end_matches('.').to_ascii_uppercase().as_str(),
                    "JR" | "SR" | "II" | "III" | "IV" | "V"
                )
            })
        {
            tokens.pop();
        }
        tokens.last().copied().unwrap_or("").to_string()
    }
}

/// Brings one signature block in line with `new_kind` (AFH 33-337 pp. 170 & 188):
/// MFR kinds use `NAME` / `ORG/SYMBOL`; official memos use `NAME, Rank, Service` / duty title /
/// optional organization. The signer's own record, when known, rebuilds the block (keeping the
/// `//SIGNED//` stamp); otherwise the existing text is reformatted as far as it can be.
fn reformat_signature(
    sig: &mut SignatureBlock,
    old_kind: DocumentKind,
    new_kind: DocumentKind,
    person: Option<&PersonRecord>,
    fallback_office: Option<&str>,
) {
    let to_mfr = new_kind.omits_from_line();
    let style_changed = old_kind.omits_from_line() != to_mfr;
    if let Some(person) = person
        && style_changed
    {
        let stamp = sig.electronic_signed_stamp;
        *sig = person.to_signature_block(new_kind);
        sig.electronic_signed_stamp = stamp;
        return;
    }
    if !to_mfr {
        // Rank and service cannot be invented without the signer's record.
        return;
    }
    // MFR kinds never carry `, Rank, Service` or an organization line.
    sig.name_line = sig
        .name_line
        .split(',')
        .next()
        .unwrap_or("")
        .trim()
        .to_uppercase();
    sig.organization_line = None;
    if style_changed {
        let office = fallback_office
            .map(str::trim)
            .filter(|o| !o.is_empty() && !o.eq_ignore_ascii_case("ORG/SYMBOL"))
            .unwrap_or(sig.title_or_office_line.trim());
        sig.title_or_office_line = office.to_uppercase();
    }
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

impl AttachmentItem {
    /// Closing-list text per AFH 33-337 p. 172 examples: the description followed by the
    /// classification symbol and copy count in parentheses (`SAF CIO/A6 Memo, 30 Jun 12 (U)(2)`),
    /// then `(sep cover)` and `(NOTAL)`. Tags already typed into the description are not repeated.
    pub fn formatted_description(&self) -> String {
        let mut out = self.description.trim().to_string();
        let lower = out.to_ascii_lowercase();
        let mut tags = String::new();
        if let Some(c) = self.classification.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
            let tag = if c.starts_with('(') && c.ends_with(')') {
                c.to_string()
            } else {
                format!("({c})")
            };
            if !out.contains(&tag) {
                tags.push_str(&tag);
            }
        }
        if let Some(copies) = self.copies.filter(|&c| c > 1) {
            let tag = format!("({copies})");
            if !out.contains(&tag) {
                tags.push_str(&tag);
            }
        }
        let push = |out: &mut String, tag: &str| {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(tag);
        };
        if !tags.is_empty() {
            push(&mut out, &tags);
        }
        if self.separate_cover && !lower.contains("sep cover") {
            push(&mut out, "(sep cover)");
        }
        if self.notal && !lower.contains("(notal)") {
            push(&mut out, "(NOTAL)");
        }
        out
    }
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

impl IndorsementBlock {
    /// Formats the AFH 33-337 ordinal label using military ordinals (p. 182):
    /// `1st Ind`, `2d Ind`, `3d Ind`, `4th Ind` (never `2nd` / `3rd`).
    pub fn ordinal_label(&self) -> String {
        let n = self.number;
        let suffix = match n % 100 {
            11..=13 => "th",
            _ => match n % 10 {
                1 => "st",
                2 | 3 => "d",
                _ => "th",
            },
        };
        format!("{n}{suffix} Ind")
    }
}

/// Choices offered by a [`DecisionBlock`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DecisionStyle {
    /// `APPROVE / DISAPPROVE` (request, proposal, or waiver approval).
    ApproveDisapprove,
    /// `CONCUR / NONCONCUR` (coordination).
    ConcurNonconcur,
    /// `CONCUR / CONCUR WITH COMMENT / NONCONCUR` (coordination with comments).
    ConcurWithComments,
}

impl DecisionStyle {
    /// Uppercase choice labels printed on the decision line, in order.
    pub fn choices(&self) -> &'static [&'static str] {
        match self {
            Self::ApproveDisapprove => &["APPROVE", "DISAPPROVE"],
            Self::ConcurNonconcur => &["CONCUR", "NONCONCUR"],
            Self::ConcurWithComments => &["CONCUR", "CONCUR WITH COMMENT", "NONCONCUR"],
        }
    }

    /// The `APPROVE / DISAPPROVE` style decision line.
    pub fn choice_line(&self) -> String {
        self.choices().join(" / ")
    }

    /// Index into [`Self::choices`] of the label matching a recorded outcome, if any.
    /// `Concur` on a [`Self::ConcurWithComments`] block with comments selects
    /// `CONCUR WITH COMMENT`.
    pub fn choice_index(&self, outcome: DecisionOutcome, has_comments: bool) -> Option<usize> {
        match (self, outcome) {
            (Self::ApproveDisapprove, DecisionOutcome::Approved) => Some(0),
            (Self::ApproveDisapprove, DecisionOutcome::Disapproved) => Some(1),
            (Self::ConcurNonconcur, DecisionOutcome::Concur) => Some(0),
            (Self::ConcurNonconcur, DecisionOutcome::Nonconcur) => Some(1),
            (Self::ConcurWithComments, DecisionOutcome::Concur) => {
                Some(if has_comments { 1 } else { 0 })
            }
            (Self::ConcurWithComments, DecisionOutcome::Nonconcur) => Some(2),
            _ => None,
        }
    }
}

/// Decision recorded by the approving / coordinating official.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DecisionOutcome {
    Approved,
    Disapproved,
    Concur,
    Nonconcur,
}

impl DecisionOutcome {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Approved => "APPROVED",
            Self::Disapproved => "DISAPPROVED",
            Self::Concur => "CONCUR",
            Self::Nonconcur => "NONCONCUR",
        }
    }
}

/// Approver decision block closing a request / proposal / decision memorandum: an optional
/// heading and date, the `APPROVE / DISAPPROVE` (or `CONCUR / NONCONCUR`) line, blank signing
/// space, and the approver's signature block at 4.5".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionBlock {
    pub id: Uuid,
    pub style: DecisionStyle,
    /// Optional heading (e.g. `20 FW/CC DECISION`).
    #[serde(default)]
    pub heading: Option<String>,
    /// Recorded decision; `None` while the memorandum awaits a decision.
    #[serde(default)]
    pub outcome: Option<DecisionOutcome>,
    /// Date of the decision.
    #[serde(default)]
    pub date: Option<NaiveDate>,
    /// Approver comments (required by `ConcurWithComments` when concurring with comment).
    #[serde(default)]
    pub comments: Option<String>,
    /// Approving official's signature block.
    #[serde(default)]
    pub signature: Option<SignatureBlock>,
}

impl DecisionBlock {
    /// An empty, undecided block of the given style.
    pub fn new(style: DecisionStyle) -> Self {
        Self {
            id: Uuid::new_v4(),
            style,
            heading: None,
            outcome: None,
            date: None,
            comments: None,
            signature: None,
        }
    }

    /// Trimmed, non-empty comments.
    pub fn comments_text(&self) -> Option<&str> {
        self.comments.as_deref().map(str::trim).filter(|c| !c.is_empty())
    }

    /// Index of the selected choice in [`DecisionStyle::choices`], if a decision is recorded.
    pub fn selected_choice(&self) -> Option<usize> {
        self.outcome
            .and_then(|o| self.style.choice_index(o, self.comments_text().is_some()))
    }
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

    /// Approver decision blocks (for `DocumentKind::DecisionMemo`). Absent in older `.mfr`
    /// files and SQLite rows, which deserialize to an empty list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decision_blocks: Vec<DecisionBlock>,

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
            decision_blocks: Vec::new(),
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

    /// Inserts a new paragraph after `idx`, clamping its depth to `<= MAX_PARAGRAPH_DEPTH` (6)
    /// and `<= prev.depth + 1`. Never panics, even when `paragraphs` is empty or `idx` is out of bounds.
    ///
    /// Returns the index of the newly inserted paragraph.
    pub fn insert_paragraph_after(
        &mut self,
        idx: usize,
        depth: u8,
        text: impl Into<String>,
    ) -> usize {
        if self.paragraphs.is_empty() {
            self.paragraphs.push(Paragraph::new(0, text));
            self.updated_at = Utc::now();
            return 0;
        }

        let insert_idx = idx.saturating_add(1).min(self.paragraphs.len());
        let prev_depth = self.paragraphs[insert_idx - 1].depth;
        let clamped_depth = depth
            .min(prev_depth.saturating_add(1))
            .min(MAX_PARAGRAPH_DEPTH);
        self.paragraphs
            .insert(insert_idx, Paragraph::new(clamped_depth, text));
        self.normalize_paragraph_depths();
        self.updated_at = Utc::now();
        insert_idx
    }

    /// Indents the paragraph at `idx` by 1 level, clamped to `<= MAX_PARAGRAPH_DEPTH` (6)
    /// and `<= prev.depth + 1`. The first paragraph (`idx == 0`) always remains at depth `0`.
    ///
    /// Returns `true` if the paragraph's depth changed.
    pub fn indent_paragraph(&mut self, idx: usize) -> bool {
        if idx == 0 || idx >= self.paragraphs.len() {
            return false;
        }
        let max_depth = self.paragraphs[idx - 1]
            .depth
            .saturating_add(1)
            .min(MAX_PARAGRAPH_DEPTH);
        let current = self.paragraphs[idx].depth;
        let next = current.saturating_add(1).min(max_depth);
        if next == current {
            return false;
        }
        self.paragraphs[idx].depth = next;
        self.updated_at = Utc::now();
        true
    }

    /// Outdents the paragraph at `idx` by 1 level, clamped at `0`.
    /// Subsequent subparagraphs are normalized so no depth exceeds `prev.depth + 1`.
    ///
    /// Returns `true` if the paragraph's depth changed.
    pub fn outdent_paragraph(&mut self, idx: usize) -> bool {
        let Some(p) = self.paragraphs.get_mut(idx) else {
            return false;
        };
        if p.depth == 0 {
            return false;
        }
        p.depth -= 1;
        self.normalize_paragraph_depths();
        self.updated_at = Utc::now();
        true
    }

    /// Deletes the paragraph at `idx`, guaranteeing at least one paragraph always remains.
    ///
    /// Returns `true` if a paragraph was removed.
    pub fn delete_paragraph(&mut self, idx: usize) -> bool {
        if self.paragraphs.is_empty() {
            self.paragraphs.push(Paragraph::new(0, ""));
            return false;
        }
        if self.paragraphs.len() <= 1 || idx >= self.paragraphs.len() {
            return false;
        }
        self.paragraphs.remove(idx);
        self.normalize_paragraph_depths();
        self.updated_at = Utc::now();
        true
    }

    /// Moves the paragraph at `idx` up by one position, normalizing depths to preserve
    /// AFH 33-337 outline invariants.
    ///
    /// Returns `true` if the paragraph moved.
    pub fn move_paragraph_up(&mut self, idx: usize) -> bool {
        if idx == 0 || idx >= self.paragraphs.len() {
            return false;
        }
        self.paragraphs.swap(idx - 1, idx);
        self.normalize_paragraph_depths();
        self.updated_at = Utc::now();
        true
    }

    /// Moves the paragraph at `idx` down by one position, normalizing depths to preserve
    /// AFH 33-337 outline invariants.
    ///
    /// Returns `true` if the paragraph moved.
    pub fn move_paragraph_down(&mut self, idx: usize) -> bool {
        if self.paragraphs.len() < 2 || idx >= self.paragraphs.len() - 1 {
            return false;
        }
        self.paragraphs.swap(idx, idx + 1);
        self.normalize_paragraph_depths();
        self.updated_at = Utc::now();
        true
    }

    /// Enforces outline depth invariants: paragraph 0 is at depth 0, and every subsequent
    /// paragraph has `depth <= prev.depth + 1` and `depth <= MAX_PARAGRAPH_DEPTH`.
    fn normalize_paragraph_depths(&mut self) {
        if let Some(first) = self.paragraphs.first_mut() {
            first.depth = 0;
        }
        for i in 1..self.paragraphs.len() {
            let max_depth = self.paragraphs[i - 1]
                .depth
                .saturating_add(1)
                .min(MAX_PARAGRAPH_DEPTH);
            if self.paragraphs[i].depth > max_depth {
                self.paragraphs[i].depth = max_depth;
            }
        }
    }

    /// Switches the document to `new_kind` and updates AFH 33-337 structural fields:
    /// - Removes `FROM:` and `authority_line` on MFR kinds; ensures `FROM:` is present on Official Memo kinds.
    /// - Adjusts `memorandum_for` between `["RECORD"]` and recipient placeholders (preserving existing custom recipients).
    /// - Reformats the signature block between 2-line MFR and 2/3-line Official Memo formats.
    pub fn set_document_kind(&mut self, new_kind: DocumentKind, author: Option<&PersonRecord>) {
        self.set_document_kind_with_roster(new_kind, author, &[]);
    }

    /// [`Self::set_document_kind`] that can also resolve the existing signers (primary, junior,
    /// and indorsement signers) in `roster`, so their blocks are rebuilt for `new_kind` from
    /// their own record (`NAME` / `ORG/SYMBOL` for MFRs, `NAME, Rank, Service` / duty title /
    /// organization for official memos) instead of being replaced by the default author.
    /// Signers that cannot be resolved keep their text, reformatted as far as possible
    /// (`, Rank, Service` and the organization line are dropped on MFRs).
    pub fn set_document_kind_with_roster(
        &mut self,
        new_kind: DocumentKind,
        author: Option<&PersonRecord>,
        roster: &[PersonRecord],
    ) {
        let old_kind = self.kind;
        let old_from_org = self.from.as_ref().map(|f| f.org_symbol.clone());
        let old_sig_office = self
            .signature
            .as_ref()
            .map(|s| s.title_or_office_line.clone());

        self.kind = new_kind;

        if new_kind.omits_from_line() {
            self.from = None;
            self.authority_line = None;
            self.memorandum_for = vec!["RECORD".to_string()];
        } else {
            if self.from.is_none() {
                if let Some(person) = author {
                    self.from = Some(person.to_origin_address());
                } else {
                    let fallback_org = if old_kind.omits_from_line() {
                        old_sig_office
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_uppercase)
                            .unwrap_or_else(|| "ORG/SYMBOL".to_string())
                    } else {
                        "ORG/SYMBOL".to_string()
                    };
                    self.from = Some(OriginAddress {
                        org_symbol: fallback_org,
                        street_address: None,
                        city_state_zip: None,
                    });
                }
            }

            let is_record_only = self.memorandum_for.is_empty()
                || (self.memorandum_for.len() == 1
                    && self.memorandum_for[0].trim().eq_ignore_ascii_case("RECORD"));
            if is_record_only {
                self.memorandum_for = vec!["ORG/SYMBOL".to_string()];
            }
        }

        let find_signer = |sig: &SignatureBlock| -> Option<&PersonRecord> {
            let name = sig.name_line.split(',').next().unwrap_or("").trim().to_uppercase();
            let known = || roster.iter().chain(author);
            sig.person_id
                .and_then(|id| known().find(|p| p.id == id))
                .or_else(|| {
                    (!name.is_empty())
                        .then(|| known().find(|p| p.uppercase_full_name() == name))
                        .flatten()
                })
        };

        if let Some(sig) = &mut self.signature {
            let office = old_from_org.as_deref();
            reformat_signature(sig, old_kind, new_kind, find_signer(sig), office);
        } else if let Some(person) = author {
            self.signature = Some(person.to_signature_block(new_kind));
        }
        if let Some(sig) = &mut self.dual_signature_left {
            reformat_signature(sig, old_kind, new_kind, find_signer(sig), None);
        }
        for ind in &mut self.indorsements {
            if let Some(sig) = &mut ind.signature {
                reformat_signature(sig, old_kind, new_kind, find_signer(sig), None);
            }
        }

        // A decision memorandum always closes with at least one approver decision block.
        if new_kind == DocumentKind::DecisionMemo && self.decision_blocks.is_empty() {
            self.decision_blocks
                .push(DecisionBlock::new(DecisionStyle::ApproveDisapprove));
        }

        self.updated_at = Utc::now();
    }

    /// Appends an approver [`DecisionBlock`] and ensures `self.kind` is
    /// [`DocumentKind::DecisionMemo`].
    pub fn add_decision_block(&mut self, style: DecisionStyle) -> &mut DecisionBlock {
        self.kind = DocumentKind::DecisionMemo;
        self.decision_blocks.push(DecisionBlock::new(style));
        self.updated_at = Utc::now();
        self.decision_blocks
            .last_mut()
            .expect("decision block was just pushed")
    }

    /// Appends a sequentially numbered [`IndorsementBlock`] (`1st Ind`, `2nd Ind`, ...)
    /// and ensures `self.kind` is [`DocumentKind::IndorsementMemo`].
    pub fn add_indorsement(
        &mut self,
        office_symbol: impl Into<String>,
        memorandum_for: impl Into<String>,
    ) -> &mut IndorsementBlock {
        self.kind = DocumentKind::IndorsementMemo;
        let next_number = self
            .indorsements
            .iter()
            .map(|ind| ind.number)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let block = IndorsementBlock {
            id: Uuid::new_v4(),
            number: next_number,
            office_symbol: office_symbol.into().trim().to_string(),
            date: Utc::now().date_naive(),
            memorandum_for: memorandum_for.into().trim().to_string(),
            paragraphs: vec![Paragraph::new(0, "")],
            signature: None,
        };
        self.indorsements.push(block);
        self.updated_at = Utc::now();
        self.indorsements
            .last_mut()
            .expect("indorsement was just pushed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::person::{Branch, Rank};

    fn sample_author() -> PersonRecord {
        PersonRecord {
            id: Uuid::new_v4(),
            first_name: "Margarette".into(),
            middle_initial: Some("S".into()),
            last_name: "Lewis".into(),
            suffix: None,
            rank: Rank::Col,
            custom_rank: None,
            branch: Branch::USAF,
            credentials: None,
            duty_title: "Commander".into(),
            org_symbol: "20 FW/CC".into(),
            org_name: Some("20th Fighter Wing".into()),
            street_address: Some("516 Shaw Dr".into()),
            city_state_zip: Some("Shaw AFB SC  29152-5000".into()),
            dsn_phone: Some("965-1110".into()),
            comm_phone: None,
            email: Some("margarette.lewis@us.af.mil".into()),
            is_default_author: true,
            use_count: 1,
            last_used_at: None,
        }
    }

    #[test]
    fn outline_insert_indent_outdent_enforces_clamping() {
        let mut doc = MfrDocument::new_mfr("Outline Test");
        doc.paragraphs[0].text = "Root".into();

        // First paragraph cannot be indented.
        assert!(!doc.indent_paragraph(0));
        assert_eq!(doc.paragraphs[0].depth, 0);

        // Insert with excessive depth gets clamped to prev.depth + 1 (= 1).
        let idx = doc.insert_paragraph_after(0, 5, "Sub a");
        assert_eq!(idx, 1);
        assert_eq!(doc.paragraphs[1].depth, 1);

        // Cannot indent beyond prev.depth + 1.
        assert!(!doc.indent_paragraph(1));
        assert_eq!(doc.paragraphs[1].depth, 1);

        // Build down to depth 6 (7th level).
        for level in 2..=6u8 {
            let new_idx = doc.insert_paragraph_after(level as usize - 1, level, format!("Level {level}"));
            assert_eq!(doc.paragraphs[new_idx].depth, level);
        }
        // Adding after depth 6 clamps at MAX_PARAGRAPH_DEPTH (6).
        let deep_idx = doc.insert_paragraph_after(6, 7, "Still level 6");
        assert_eq!(doc.paragraphs[deep_idx].depth, 6);
        assert!(!doc.indent_paragraph(deep_idx));
        assert_eq!(doc.paragraphs[deep_idx].depth, 6);

        // Outdenting cascades normalization to descendants so no depth jumps > 1.
        assert!(doc.outdent_paragraph(1));
        assert_eq!(doc.paragraphs[1].depth, 0);
        assert_eq!(doc.paragraphs[2].depth, 1);
        assert_eq!(doc.paragraphs[3].depth, 2);

        // Outdenting at 0 is a no-op.
        assert!(!doc.outdent_paragraph(0));
        assert_eq!(doc.paragraphs[0].depth, 0);
    }

    #[test]
    fn outline_delete_always_keeps_at_least_one_paragraph() {
        let mut doc = MfrDocument::new_mfr("Delete Test");
        doc.paragraphs[0].text = "Only".into();

        // Cannot delete last remaining paragraph.
        assert!(!doc.delete_paragraph(0));
        assert_eq!(doc.paragraphs.len(), 1);
        assert_eq!(doc.paragraphs[0].text, "Only");

        // Deleting paragraph 0 promotes paragraph 1 to depth 0.
        doc.insert_paragraph_after(0, 1, "Child");
        assert_eq!(doc.paragraphs[1].depth, 1);
        assert!(doc.delete_paragraph(0));
        assert_eq!(doc.paragraphs.len(), 1);
        assert_eq!(doc.paragraphs[0].text, "Child");
        assert_eq!(doc.paragraphs[0].depth, 0);
    }

    #[test]
    fn outline_move_up_down_and_out_of_bounds_never_panic() {
        let mut doc = MfrDocument::new_mfr("Move Test");
        doc.paragraphs[0].text = "First".into();
        doc.insert_paragraph_after(0, 1, "Second");
        doc.insert_paragraph_after(1, 2, "Third");

        assert!(!doc.move_paragraph_up(0));
        assert!(!doc.move_paragraph_down(2));
        assert!(!doc.move_paragraph_up(usize::MAX));
        assert!(!doc.move_paragraph_down(usize::MAX));
        assert!(!doc.indent_paragraph(usize::MAX));
        assert!(!doc.outdent_paragraph(usize::MAX));
        assert!(!doc.delete_paragraph(usize::MAX));

        // Moving child to index 0 normalizes its depth to 0.
        assert!(doc.move_paragraph_up(1));
        assert_eq!(doc.paragraphs[0].text, "Second");
        assert_eq!(doc.paragraphs[0].depth, 0);
        assert_eq!(doc.paragraphs[1].text, "First");
        assert_eq!(doc.paragraphs[1].depth, 0);
        // Third was depth 2, now normalized to <= First(0) + 1 = 1.
        assert_eq!(doc.paragraphs[2].depth, 1);

        assert!(doc.move_paragraph_down(0));
        assert_eq!(doc.paragraphs[0].text, "First");
        assert_eq!(doc.paragraphs[1].text, "Second");

        // Empty paragraphs vector handled safely.
        doc.paragraphs.clear();
        assert!(!doc.delete_paragraph(0));
        assert_eq!(doc.paragraphs.len(), 1);
        doc.paragraphs.clear();
        assert_eq!(doc.insert_paragraph_after(usize::MAX, 3, "Recovered"), 0);
        assert_eq!(doc.paragraphs[0].depth, 0);
    }

    #[test]
    fn set_document_kind_transitions_between_mfr_and_official_memo() {
        let author = sample_author();
        let mut doc = MfrDocument::new_mfr("Kind Transition");
        doc.signature = Some(author.to_signature_block(DocumentKind::MfrSeparatePage));
        doc.signature.as_mut().unwrap().electronic_signed_stamp = true;

        // MFR -> Official Memo
        doc.set_document_kind(DocumentKind::OfficialMemo, Some(&author));
        assert_eq!(doc.kind, DocumentKind::OfficialMemo);
        assert_eq!(doc.memorandum_for, vec!["ORG/SYMBOL"]);
        let from = doc.from.as_ref().expect("FROM should be populated");
        assert_eq!(from.org_symbol, "20 FW/CC");
        assert_eq!(from.street_address.as_deref(), Some("516 Shaw Dr"));
        assert_eq!(
            from.city_state_zip.as_deref(),
            Some("Shaw AFB SC  29152-5000")
        );
        let sig = doc.signature.as_ref().unwrap();
        assert_eq!(sig.name_line, "MARGARETTE S. LEWIS, Colonel, USAF");
        assert_eq!(sig.title_or_office_line, "Commander");
        assert_eq!(sig.organization_line.as_deref(), Some("20th Fighter Wing"));
        assert!(sig.electronic_signed_stamp);

        // Preserve custom recipients when switching between Official Memo variants
        doc.memorandum_for = vec!["HQ ACC/A3".into(), "20 OG/CC".into()];
        doc.authority_line = Some("FOR THE COMMANDER".into());
        doc.set_document_kind(DocumentKind::InTurnMemo, Some(&author));
        assert_eq!(doc.memorandum_for, vec!["HQ ACC/A3", "20 OG/CC"]);

        // Official Memo -> MFR strips FROM:, authority_line, resets MEMORANDUM FOR, uses 2-line sig
        doc.set_document_kind(DocumentKind::MfrSeparatePage, Some(&author));
        assert_eq!(doc.kind, DocumentKind::MfrSeparatePage);
        assert!(doc.from.is_none());
        assert!(doc.authority_line.is_none());
        assert_eq!(doc.memorandum_for, vec!["RECORD"]);
        let sig = doc.signature.as_ref().unwrap();
        assert_eq!(sig.name_line, "MARGARETTE S. LEWIS");
        assert_eq!(sig.title_or_office_line, "20 FW/CC");
        assert!(sig.organization_line.is_none());
        assert!(sig.electronic_signed_stamp);
    }

    #[test]
    fn set_document_kind_without_author_reformats_existing_signature() {
        let author = sample_author();
        let mut doc = MfrDocument::new_mfr("No Author Switch");
        doc.set_document_kind(DocumentKind::OfficialMemo, Some(&author));

        // Now switch back to MFR without passing author
        doc.set_document_kind(DocumentKind::MfrSeparatePage, None);
        assert!(doc.from.is_none());
        assert_eq!(doc.memorandum_for, vec!["RECORD"]);
        let sig = doc.signature.as_ref().unwrap();
        assert_eq!(sig.name_line, "MARGARETTE S. LEWIS");
        assert_eq!(sig.title_or_office_line, "20 FW/CC");
        assert!(sig.organization_line.is_none());

        // Switching back to Official Memo without author carries over office symbol to FROM:
        doc.set_document_kind(DocumentKind::OfficialMemo, None);
        assert_eq!(doc.from.as_ref().unwrap().org_symbol, "20 FW/CC");
        assert_eq!(doc.memorandum_for, vec!["ORG/SYMBOL"]);
    }

    fn other_person() -> PersonRecord {
        let mut p = sample_author();
        p.id = Uuid::new_v4();
        p.first_name = "Jordan".into();
        p.middle_initial = Some("K".into());
        p.last_name = "Vance".into();
        p.rank = Rank::Capt;
        p.duty_title = "Chief, Readiness Plans".into();
        p.org_symbol = "20 FW/XP".into();
        p.org_name = Some("20th Operations Support Squadron".into());
        p.is_default_author = false;
        p
    }

    #[test]
    fn kind_switch_rebuilds_each_signer_from_their_own_record_without_stale_lines() {
        let author = sample_author();
        let junior = other_person();
        let roster = vec![author.clone(), junior.clone()];
        let mut doc = MfrDocument::new_mfr("Dual Switch");
        // The primary signer is NOT the default author.
        doc.signature = Some(junior.to_signature_block(DocumentKind::MfrSeparatePage));
        doc.dual_signature_left = Some(junior.to_signature_block(DocumentKind::MfrSeparatePage));
        doc.signature.as_mut().unwrap().electronic_signed_stamp = true;

        doc.set_document_kind_with_roster(DocumentKind::OfficialMemo, Some(&author), &roster);
        for sig in [doc.signature.as_ref().unwrap(), doc.dual_signature_left.as_ref().unwrap()] {
            assert_eq!(sig.name_line, "JORDAN K. VANCE, Capt, USAF", "{sig:?}");
            assert_eq!(sig.title_or_office_line, "Chief, Readiness Plans");
            assert_eq!(sig.organization_line.as_deref(), Some("20th Operations Support Squadron"));
        }
        assert!(doc.signature.as_ref().unwrap().electronic_signed_stamp);

        // Official -> Official keeps hand edits to the duty title.
        doc.signature.as_mut().unwrap().title_or_office_line = "Acting Chief".into();
        doc.set_document_kind_with_roster(DocumentKind::InTurnMemo, Some(&author), &roster);
        assert_eq!(doc.signature.as_ref().unwrap().title_or_office_line, "Acting Chief");

        // Official -> every MFR kind: two-line block, no leftover rank/service or org line.
        for kind in [DocumentKind::MfrSeparatePage, DocumentKind::MfrExplanatoryNote, DocumentKind::MfrCompactNote] {
            doc.set_document_kind_with_roster(DocumentKind::OfficialMemo, Some(&author), &roster);
            doc.set_document_kind_with_roster(kind, Some(&author), &roster);
            for sig in [doc.signature.as_ref().unwrap(), doc.dual_signature_left.as_ref().unwrap()] {
                assert_eq!(sig.name_line, "JORDAN K. VANCE");
                assert_eq!(sig.title_or_office_line, "20 FW/XP");
                assert!(sig.organization_line.is_none());
            }
        }
    }

    #[test]
    fn kind_switch_without_records_strips_rank_org_and_keeps_text_consistent() {
        let mut doc = MfrDocument::new_mfr("Unknown Signers");
        doc.kind = DocumentKind::OfficialMemo;
        doc.from = Some(OriginAddress { org_symbol: "20 fw/xp".into(), street_address: None, city_state_zip: None });
        let typed = |name: &str| SignatureBlock {
            name_line: name.into(),
            title_or_office_line: "Chief of Plans".into(),
            organization_line: Some("Some Squadron".into()),
            electronic_signed_stamp: true,
            person_id: None,
        };
        doc.signature = Some(typed("pat q. morgan, Colonel, USAF"));
        doc.dual_signature_left = Some(typed("Sam R. Lee, Capt, USAF"));
        let ind = doc.add_indorsement("20 OG/CC", "20 FW/CC");
        ind.signature = Some(typed("Lee Q. Ng, Maj, USAF"));

        doc.set_document_kind(DocumentKind::MfrSeparatePage, None);
        let sig = doc.signature.as_ref().unwrap();
        assert_eq!(sig.name_line, "PAT Q. MORGAN");
        assert_eq!(sig.title_or_office_line, "20 FW/XP", "office symbol replaces the duty title");
        assert!(sig.organization_line.is_none());
        assert!(sig.electronic_signed_stamp);
        let left = doc.dual_signature_left.as_ref().unwrap();
        assert_eq!(left.name_line, "SAM R. LEE");
        assert!(left.organization_line.is_none());
        assert_eq!(doc.indorsements[0].signature.as_ref().unwrap().name_line, "LEE Q. NG");

        // Back to an official memo: text cannot gain a rank it never had, but nothing stale
        // from the MFR form (such as an organization line) is invented either.
        doc.set_document_kind(DocumentKind::OfficialMemo, None);
        assert_eq!(doc.signature.as_ref().unwrap().name_line, "PAT Q. MORGAN");
    }

    #[test]
    fn add_indorsement_numbers_sequentially_and_formats_ordinals() {
        let mut doc = MfrDocument::new_mfr("Indorsement Chain");
        {
            let first = doc.add_indorsement("20 OG/CC", "20 FW/CC");
            assert_eq!(first.number, 1);
            assert_eq!(first.ordinal_label(), "1st Ind");
            assert_eq!(first.office_symbol, "20 OG/CC");
            assert_eq!(first.memorandum_for, "20 FW/CC");
            assert_eq!(first.paragraphs.len(), 1);
            first.paragraphs[0].text = "Concur.".into();
        }
        assert_eq!(doc.kind, DocumentKind::IndorsementMemo);

        let second = doc.add_indorsement("20 FW/CC", "9 AF/CC");
        assert_eq!(second.number, 2);
        assert_eq!(second.ordinal_label(), "2d Ind");

        let third = doc.add_indorsement("9 AF/CC", "ACC/CC");
        assert_eq!(third.number, 3);
        assert_eq!(third.ordinal_label(), "3d Ind");

        let fourth = doc.add_indorsement("ACC/CC", "HQ USAF/A3");
        assert_eq!(fourth.number, 4);
        assert_eq!(fourth.ordinal_label(), "4th Ind");

        // Verify teen ordinals (11th, 12th, 13th) and 21st.
        let mut block = fourth.clone();
        block.number = 11;
        assert_eq!(block.ordinal_label(), "11th Ind");
        block.number = 12;
        assert_eq!(block.ordinal_label(), "12th Ind");
        block.number = 13;
        assert_eq!(block.ordinal_label(), "13th Ind");
        block.number = 21;
        assert_eq!(block.ordinal_label(), "21st Ind");
        block.number = 22;
        assert_eq!(block.ordinal_label(), "22d Ind");
        block.number = 23;
        assert_eq!(block.ordinal_label(), "23d Ind");
    }

    #[test]
    fn signature_last_name_skips_rank_service_and_suffix() {
        let sig = |name: &str| SignatureBlock {
            name_line: name.into(),
            title_or_office_line: String::new(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        };
        assert_eq!(sig("BESTIN D. BLUE").last_name(), "BLUE");
        assert_eq!(sig("MARTEL R. WESTHALLER III, Col, USAF, DC").last_name(), "WESTHALLER");
        assert_eq!(sig("").last_name(), "");
    }

    #[test]
    fn attachment_description_follows_tongue_and_quill_examples() {
        let item = |desc: &str, cls: Option<&str>, copies: Option<u8>, sep: bool, notal: bool| {
            AttachmentItem {
                id: Uuid::new_v4(),
                description: desc.into(),
                classification: cls.map(Into::into),
                copies,
                separate_cover: sep,
                notal,
            }
        };
        assert_eq!(
            item("SAF CIO/A6 Memo, 30 Jun 12", Some("U"), Some(2), false, false)
                .formatted_description(),
            "SAF CIO/A6 Memo, 30 Jun 12 (U)(2)"
        );
        assert_eq!(
            item("380 FMS/CC Msg, 232300Z May 12", None, Some(1), false, true)
                .formatted_description(),
            "380 FMS/CC Msg, 232300Z May 12 (NOTAL)"
        );
        assert_eq!(
            item("AFI XX-XXXX, 14 May 12", None, None, true, false).formatted_description(),
            "AFI XX-XXXX, 14 May 12 (sep cover)"
        );
        // Tags already typed by the author are not duplicated.
        assert_eq!(
            item("SAF/CIO Memo, 3 Aug 12 (S)", Some("(S)"), None, false, false)
                .formatted_description(),
            "SAF/CIO Memo, 3 Aug 12 (S)"
        );
    }

    #[test]
    fn letterhead_custom_seal_path_is_backward_compatible() {
        // Documents written before custom seals existed have no `custom_seal_path` key.
        let old = r#"{"mode":"ComputerGenerated","department_line":"DEPARTMENT OF THE AIR FORCE","organization_line":"X","show_seal":true}"#;
        let lh: LetterheadConfig = serde_json::from_str(old).unwrap();
        assert_eq!(lh.custom_seal_path, None);
        assert_eq!(lh.unit_seal_path, None);
        // Default config does not emit the key at all.
        assert!(!serde_json::to_string(&lh).unwrap().contains("seal_path"));
        // A custom path round-trips.
        let lh = LetterheadConfig {
            custom_seal_path: Some("/data/seals/daf.png".into()),
            unit_seal_path: Some("/data/seals/unit.png".into()),
            ..lh
        };
        let back: LetterheadConfig = serde_json::from_str(&serde_json::to_string(&lh).unwrap()).unwrap();
        assert_eq!(back, lh);
    }

    #[test]
    fn decision_memo_kind_and_backward_compatible_serde() {
        assert_eq!(DocumentKind::DecisionMemo.display_name(), "Request / Decision Memo");
        assert!(!DocumentKind::DecisionMemo.omits_from_line());

        // Documents saved before `decision_blocks` existed still load.
        let mut doc = MfrDocument::new_mfr("Legacy");
        let json = serde_json::to_string(&doc).unwrap();
        assert!(!json.contains("decision_blocks"), "empty list is not serialized");
        let back: MfrDocument = serde_json::from_str(&json).unwrap();
        assert!(back.decision_blocks.is_empty());

        doc.set_document_kind(DocumentKind::DecisionMemo, None);
        assert_eq!(doc.decision_blocks.len(), 1);
        assert!(doc.from.is_some());
        let block = &mut doc.decision_blocks[0];
        block.outcome = Some(DecisionOutcome::Approved);
        block.heading = Some("20 FW/CC DECISION".into());
        let json = serde_json::to_string(&doc).unwrap();
        let back: MfrDocument = serde_json::from_str(&json).unwrap();
        assert_eq!(back, doc);

        let mut other = MfrDocument::new_mfr("X");
        other.add_decision_block(DecisionStyle::ConcurWithComments).comments = Some("Fund in FY27.".into());
        assert_eq!(other.kind, DocumentKind::DecisionMemo);
        assert_eq!(
            DecisionStyle::ConcurWithComments.choice_line(),
            "CONCUR / CONCUR WITH COMMENT / NONCONCUR"
        );
        let b = &mut other.decision_blocks[0];
        b.outcome = Some(DecisionOutcome::Concur);
        assert_eq!(b.selected_choice(), Some(1));
        b.outcome = Some(DecisionOutcome::Approved);
        assert_eq!(b.selected_choice(), None);
    }

    #[test]
    fn attachment_copy_count_tag_is_never_duplicated() {
        let item = AttachmentItem {
            id: Uuid::new_v4(),
            description: "Roster (2) (sep cover)".into(),
            classification: None,
            copies: Some(2),
            separate_cover: true,
            notal: false,
        };
        assert_eq!(item.formatted_description(), "Roster (2) (sep cover)");
    }
}
