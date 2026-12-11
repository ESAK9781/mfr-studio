//! Personnel Cache Manager & Quick Signature Picker Modal (AFH 33-337 §4, §5.3).
//!
//! Keyboard-first modal (`Cmd/Ctrl+Shift+P`) for:
//! - Frecency-sorted fuzzy search across cached personnel (<3 keystrokes to insert).
//! - One-keystroke insertion into Signature, Dual Signature (auto junior-left / senior-right),
//!   Indorsement Signature, Decision Signature, `MEMORANDUM FOR`, `ATTENTION:`, `FROM:`, `cc:`,
//!   or Contact Paragraph.
//! - Inline Add / Edit / Delete person, "Set as Default Author", "Import from CAC"
//!   (via `mfr_sign::default_provider` + `parse_dod_cn`), and "Save to People" from an
//!   unsaved document signature block.

use chrono::{DateTime, Utc};
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent, MouseButton,
    SharedString, Subscription, Window, div, prelude::*, px,
};
use mfr_core::{
    Branch, CourtesyCopyItem, MfrDocument, OriginAddress, Paragraph, PersonRecord, Rank,
    SignatureBlock,
};
use mfr_sign::{SigningCertificate, default_provider, parse_dod_cn};
use mfr_store::frecency_score;
use uuid::Uuid;

use crate::text_input::{InputColors, TextInput, TextInputEvent};
use crate::theme::{Theme, format_shortcut, render_footer_hint, render_keycap};

/// Where in the active [`MfrDocument`] a selected person will be inserted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum InsertTarget {
    Signature,
    DualSignature,
    IndorsementSignature(usize),
    DecisionSignature(Uuid),
    MemorandumFor,
    Attention,
    From,
    CourtesyCopy,
    ContactParagraph,
}

impl InsertTarget {
    pub const ALL: [Self; 7] = [
        Self::Signature,
        Self::DualSignature,
        Self::MemorandumFor,
        Self::Attention,
        Self::From,
        Self::CourtesyCopy,
        Self::ContactParagraph,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Signature => "Right Sig (Senior)",
            Self::DualSignature => "Left Sig (Junior)",
            Self::IndorsementSignature(_) => "Indorsement Sig",
            Self::DecisionSignature(_) => "Decision Sig",
            Self::MemorandumFor => "MEMO FOR",
            Self::Attention => "ATTENTION:",
            Self::From => "FROM:",
            Self::CourtesyCopy => "cc:",
            Self::ContactParagraph => "Contact",
        }
    }

    pub fn display_label(self) -> String {
        match self {
            Self::IndorsementSignature(idx) => {
                let n = idx + 1;
                let suffix = match n % 100 {
                    11..=13 => "th",
                    _ => match n % 10 {
                        1 => "st",
                        2 | 3 => "d",
                        _ => "th",
                    },
                };
                format!("{n}{suffix} Ind Sig")
            }
            other => other.label().to_string(),
        }
    }

    pub fn is_slot_specific(self) -> bool {
        matches!(
            self,
            Self::IndorsementSignature(_) | Self::DecisionSignature(_)
        )
    }

    pub fn next(self) -> Self {
        match Self::ALL.iter().position(|&t| t == self) {
            Some(idx) => Self::ALL[(idx + 1) % Self::ALL.len()],
            None => Self::ALL[0],
        }
    }

    pub fn prev(self) -> Self {
        match Self::ALL.iter().position(|&t| t == self) {
            Some(idx) => Self::ALL[(idx + Self::ALL.len() - 1) % Self::ALL.len()],
            None => Self::ALL[Self::ALL.len() - 1],
        }
    }
}

/// Snapshot of who currently occupies the document's Left (Junior) and Right (Senior)
/// signature slots, displayed live inside [`PeopleModal`] so the user always knows which
/// slot they are assigning to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignatureSlotsSummary {
    pub left: Option<String>,
    pub right: Option<String>,
}

impl SignatureSlotsSummary {
    pub fn from_document(doc: &MfrDocument) -> Self {
        let fmt = |sig: &SignatureBlock| {
            let name = sig.name_line.trim();
            if name.is_empty() {
                None
            } else {
                Some(name.to_string())
            }
        };
        Self {
            left: doc.dual_signature_left.as_ref().and_then(fmt),
            right: doc.signature.as_ref().and_then(fmt),
        }
    }
}

/// Events emitted by [`PeopleModal`] back to [`crate::workspace::WorkspaceView`].
#[derive(Debug, Clone)]
pub enum PeopleModalEvent {
    Close,
    InsertPerson {
        person: PersonRecord,
        target: InsertTarget,
        /// When `true`, keep the modal open after assigning (used by quick `Set Left` /
        /// `Set Right` buttons so both signers can be assigned in one pass).
        keep_open: bool,
    },
    SwapSignatures,
    SavePerson {
        person: PersonRecord,
    },
    DeletePerson {
        id: Uuid,
    },
    SetDefaultAuthor {
        id: Uuid,
    },
}

/// Available ranks for the inline Add/Edit selector.
pub const SELECTABLE_RANKS: &[Rank] = &[
    Rank::AB,
    Rank::Amn,
    Rank::A1C,
    Rank::SrA,
    Rank::SSgt,
    Rank::TSgt,
    Rank::MSgt,
    Rank::SMSgt,
    Rank::CMSgt,
    Rank::SecondLt,
    Rank::FirstLt,
    Rank::Capt,
    Rank::Maj,
    Rank::LtCol,
    Rank::Col,
    Rank::BrigGen,
    Rank::MajGen,
    Rank::LtGen,
    Rank::Gen,
    Rank::Gs(9),
    Rank::Gs(11),
    Rank::Gs(12),
    Rank::Gs(13),
    Rank::Gs(14),
    Rank::Gs(15),
    Rank::Ses,
    Rank::Civilian,
];

/// Available branches for the inline Add/Edit selector.
pub const SELECTABLE_BRANCHES: &[Branch] = &[
    Branch::USAF,
    Branch::USSF,
    Branch::USAFR,
    Branch::ANG,
    Branch::DAF,
    Branch::USA,
    Branch::USN,
    Branch::USMC,
    Branch::USCG,
];

/// Editable form draft for adding or editing a [`PersonRecord`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonDraft {
    pub editing_id: Option<Uuid>,
    pub first_name: String,
    pub middle_initial: String,
    pub last_name: String,
    pub suffix: String,
    pub rank: Rank,
    pub branch: Branch,
    pub credentials: String,
    pub duty_title: String,
    pub org_symbol: String,
    pub org_name: String,
    pub street_address: String,
    pub city_state_zip: String,
    pub dsn_phone: String,
    pub comm_phone: String,
    pub email: String,
    pub is_default_author: bool,
}

impl Default for PersonDraft {
    fn default() -> Self {
        Self {
            editing_id: None,
            first_name: String::new(),
            middle_initial: String::new(),
            last_name: String::new(),
            suffix: String::new(),
            rank: Rank::Capt,
            branch: Branch::USAF,
            credentials: String::new(),
            duty_title: String::new(),
            org_symbol: String::new(),
            org_name: String::new(),
            street_address: String::new(),
            city_state_zip: String::new(),
            dsn_phone: String::new(),
            comm_phone: String::new(),
            email: String::new(),
            is_default_author: false,
        }
    }
}

impl PersonDraft {
    pub fn from_person(person: &PersonRecord) -> Self {
        Self {
            editing_id: Some(person.id),
            first_name: person.first_name.clone(),
            middle_initial: person.middle_initial.clone().unwrap_or_default(),
            last_name: person.last_name.clone(),
            suffix: person.suffix.clone().unwrap_or_default(),
            rank: person.rank,
            branch: person.branch,
            credentials: person.credentials.clone().unwrap_or_default(),
            duty_title: person.duty_title.clone(),
            org_symbol: person.org_symbol.clone(),
            org_name: person.org_name.clone().unwrap_or_default(),
            street_address: person.street_address.clone().unwrap_or_default(),
            city_state_zip: person.city_state_zip.clone().unwrap_or_default(),
            dsn_phone: person.dsn_phone.clone().unwrap_or_default(),
            comm_phone: person.comm_phone.clone().unwrap_or_default(),
            email: person.email.clone().unwrap_or_default(),
            is_default_author: person.is_default_author,
        }
    }

    pub fn into_person(self, existing: Option<&PersonRecord>) -> Result<PersonRecord, String> {
        let first_name = self.first_name.trim().to_string();
        let last_name = self.last_name.trim().to_string();
        if first_name.is_empty() || last_name.is_empty() {
            return Err("First name and last name are required.".to_string());
        }
        let non_empty = |s: String| {
            let trimmed = s.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        };
        let middle_initial = non_empty(self.middle_initial).map(|mi| {
            mi.trim_end_matches('.')
                .chars()
                .next()
                .map(|c| c.to_ascii_uppercase().to_string())
                .unwrap_or_default()
        });
        let middle_initial = middle_initial.filter(|s| !s.is_empty());

        Ok(PersonRecord {
            id: self.editing_id.unwrap_or_else(Uuid::new_v4),
            first_name,
            middle_initial,
            last_name,
            suffix: non_empty(self.suffix),
            rank: self.rank,
            custom_rank: existing.and_then(|p| p.custom_rank.clone()),
            branch: self.branch,
            credentials: non_empty(self.credentials).map(|c| c.to_uppercase()),
            duty_title: self.duty_title.trim().to_string(),
            org_symbol: self.org_symbol.trim().to_uppercase(),
            org_name: non_empty(self.org_name),
            street_address: non_empty(self.street_address),
            city_state_zip: non_empty(self.city_state_zip),
            dsn_phone: non_empty(self.dsn_phone),
            comm_phone: non_empty(self.comm_phone),
            email: non_empty(self.email),
            is_default_author: self.is_default_author,
            use_count: existing.map_or(0, |p| p.use_count),
            last_used_at: existing.and_then(|p| p.last_used_at),
        })
    }

    fn field_mut(&mut self, field: FormField) -> &mut String {
        match field {
            FormField::FirstName => &mut self.first_name,
            FormField::MiddleInitial => &mut self.middle_initial,
            FormField::LastName => &mut self.last_name,
            FormField::Suffix => &mut self.suffix,
            FormField::Credentials => &mut self.credentials,
            FormField::OrgSymbol => &mut self.org_symbol,
            FormField::DutyTitle => &mut self.duty_title,
            FormField::OrgName => &mut self.org_name,
            FormField::StreetAddress => &mut self.street_address,
            FormField::CityStateZip => &mut self.city_state_zip,
            FormField::DsnPhone => &mut self.dsn_phone,
            FormField::CommPhone => &mut self.comm_phone,
            FormField::Email => &mut self.email,
        }
    }

    fn field_value(&self, field: FormField) -> &str {
        match field {
            FormField::FirstName => &self.first_name,
            FormField::MiddleInitial => &self.middle_initial,
            FormField::LastName => &self.last_name,
            FormField::Suffix => &self.suffix,
            FormField::Credentials => &self.credentials,
            FormField::OrgSymbol => &self.org_symbol,
            FormField::DutyTitle => &self.duty_title,
            FormField::OrgName => &self.org_name,
            FormField::StreetAddress => &self.street_address,
            FormField::CityStateZip => &self.city_state_zip,
            FormField::DsnPhone => &self.dsn_phone,
            FormField::CommPhone => &self.comm_phone,
            FormField::Email => &self.email,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormField {
    FirstName,
    MiddleInitial,
    LastName,
    Suffix,
    OrgSymbol,
    DutyTitle,
    OrgName,
    Credentials,
    DsnPhone,
    CommPhone,
    Email,
    StreetAddress,
    CityStateZip,
}

impl FormField {
    const ORDER: [Self; 13] = [
        Self::FirstName,
        Self::MiddleInitial,
        Self::LastName,
        Self::Suffix,
        Self::OrgSymbol,
        Self::DutyTitle,
        Self::OrgName,
        Self::Credentials,
        Self::DsnPhone,
        Self::CommPhone,
        Self::Email,
        Self::StreetAddress,
        Self::CityStateZip,
    ];

    fn next(self) -> Self {
        let idx = Self::ORDER.iter().position(|&f| f == self).unwrap_or(0);
        Self::ORDER[(idx + 1) % Self::ORDER.len()]
    }

    fn prev(self) -> Self {
        let idx = Self::ORDER.iter().position(|&f| f == self).unwrap_or(0);
        Self::ORDER[(idx + Self::ORDER.len() - 1) % Self::ORDER.len()]
    }

    fn label(self) -> &'static str {
        match self {
            Self::FirstName => "First Name *",
            Self::MiddleInitial => "MI",
            Self::LastName => "Last Name *",
            Self::Suffix => "Suffix",
            Self::OrgSymbol => "Office Symbol",
            Self::DutyTitle => "Duty Title",
            Self::OrgName => "Organization Name",
            Self::Credentials => "Credentials",
            Self::DsnPhone => "DSN Phone",
            Self::CommPhone => "Commercial Phone",
            Self::Email => "Email",
            Self::StreetAddress => "Street Address",
            Self::CityStateZip => "City ST  ZIP+4",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::FirstName => "Bestin",
            Self::MiddleInitial => "D",
            Self::LastName => "Blue",
            Self::Suffix => "III",
            Self::OrgSymbol => "79 FS/DO",
            Self::DutyTitle => "Director of Operations",
            Self::OrgName => "79th Fighter Squadron",
            Self::Credentials => "MSC / NC / MC",
            Self::DsnPhone => "965-5555",
            Self::CommPhone => "803-895-5555",
            Self::Email => "name@us.af.mil",
            Self::StreetAddress => "516 Shaw Dr",
            Self::CityStateZip => "Shaw AFB SC  29152-5000",
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Pure fuzzy search, frecency ranking, document insertion & draft extraction helpers
// ---------------------------------------------------------------------------------------------

fn person_searchable_fields(person: &PersonRecord) -> Vec<String> {
    let mut fields = vec![
        person.last_name.clone(),
        person.first_name.clone(),
        person.display_full_name(),
        person.rank.abbreviation(),
        person.rank.signature_block_display(),
        person.org_symbol.clone(),
        person.duty_title.clone(),
        person.branch.as_str().to_string(),
    ];
    if let Some(org) = &person.org_name {
        fields.push(org.clone());
    }
    if let Some(email) = &person.email {
        fields.push(email.clone());
    }
    fields
}

/// Scores a single lowercase query token against a lowercase haystack.
/// Returns `None` if the token is not a subsequence of `haystack`.
fn fuzzy_token_score(token: &str, haystack: &str) -> Option<i64> {
    if token.is_empty() {
        return Some(0);
    }
    if haystack == token {
        return Some(300);
    }
    if haystack.starts_with(token) {
        return Some(220 - (haystack.len() as i64 - token.len() as i64).min(60));
    }
    if let Some(pos) = haystack.find(token) {
        let prev_boundary = pos == 0
            || haystack[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_alphanumeric());
        let base = if prev_boundary { 160 } else { 110 };
        return Some(base - (pos as i64).min(50));
    }

    // Subsequence match with consecutive & word-boundary bonuses.
    let hay_chars: Vec<char> = haystack.chars().collect();
    let tok_chars: Vec<char> = token.chars().collect();
    let mut ti = 0usize;
    let mut prev_match: Option<usize> = None;
    let mut score: i64 = 30;

    for (hi, &hc) in hay_chars.iter().enumerate() {
        if ti < tok_chars.len() && hc == tok_chars[ti] {
            if let Some(pm) = prev_match {
                if hi == pm + 1 {
                    score += 18;
                } else {
                    score -= ((hi - pm - 1) as i64).min(12);
                }
            } else {
                score -= (hi as i64).min(15);
            }
            if hi == 0 || !hay_chars[hi - 1].is_alphanumeric() {
                score += 14;
            }
            prev_match = Some(hi);
            ti += 1;
            if ti == tok_chars.len() {
                return Some(score.max(1));
            }
        }
    }
    None
}

/// Computes a multi-token fuzzy match score across all searchable fields of `person`.
/// Every whitespace-separated query token must match at least one field or the combined text.
pub fn fuzzy_score_person(person: &PersonRecord, query: &str) -> Option<i64> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some(0);
    }
    let fields: Vec<String> = person_searchable_fields(person)
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect();
    let combined = fields.join(" ");

    let mut total = 0i64;
    for raw_token in trimmed.split_whitespace() {
        let token = raw_token.to_lowercase();
        let best_field = fields
            .iter()
            .filter_map(|f| fuzzy_token_score(&token, f))
            .max();
        let best = best_field.or_else(|| fuzzy_token_score(&token, &combined))?;
        total += best;
    }
    Some(total)
}

/// Filters `people` by fuzzy `query` and sorts by:
/// - When `query` is empty: default author first, then frecency desc, then alphabetical.
/// - When `query` is non-empty: fuzzy score desc, then default author, then frecency desc, then alphabetical.
pub fn rank_and_filter_people<'a>(
    people: &'a [PersonRecord],
    query: &str,
    now: DateTime<Utc>,
) -> Vec<&'a PersonRecord> {
    let has_query = !query.trim().is_empty();
    let mut scored: Vec<(&'a PersonRecord, i64, f64)> = people
        .iter()
        .filter_map(|p| {
            let fscore = fuzzy_score_person(p, query)?;
            let frec = frecency_score(p.use_count, p.last_used_at, now);
            Some((p, fscore, frec))
        })
        .collect();

    scored.sort_by(|(pa, fa, ra), (pb, fb, rb)| {
        let cmp = if has_query {
            fb.cmp(fa)
                .then_with(|| pb.is_default_author.cmp(&pa.is_default_author))
                .then_with(|| rb.total_cmp(ra))
        } else {
            pb.is_default_author
                .cmp(&pa.is_default_author)
                .then_with(|| rb.total_cmp(ra))
        };
        cmp.then_with(|| {
            (pa.last_name.to_lowercase(), pa.first_name.to_lowercase())
                .cmp(&(pb.last_name.to_lowercase(), pb.first_name.to_lowercase()))
        })
    });

    scored.into_iter().map(|(p, _, _)| p).collect()
}

/// Applies `person` to `doc` according to `target`, returning a concise status message.
///
/// Signature slot targeting is strictly explicit and deterministic:
/// - [`InsertTarget::Signature`] ONLY sets `doc.signature` (Right / Senior) and never modifies
///   `doc.dual_signature_left`.
/// - [`InsertTarget::DualSignature`] ONLY sets `doc.dual_signature_left` (Left / Junior) and
///   never clobbers or swaps `doc.signature`.
pub fn apply_person_to_document(
    doc: &mut MfrDocument,
    person: &PersonRecord,
    target: InsertTarget,
    _cached_people: &[PersonRecord],
) -> String {
    match target {
        InsertTarget::Signature => {
            let had_stamp = doc
                .signature
                .as_ref()
                .is_some_and(|s| s.electronic_signed_stamp);
            let mut sig = person.to_signature_block(doc.kind);
            sig.electronic_signed_stamp = had_stamp;
            doc.signature = Some(sig);
            format!(
                "Set Right Signature (Senior): {}",
                person.display_rank_and_name()
            )
        }
        InsertTarget::DualSignature => {
            let had_stamp = doc
                .dual_signature_left
                .as_ref()
                .is_some_and(|s| s.electronic_signed_stamp);
            let mut sig = person.to_signature_block(doc.kind);
            sig.electronic_signed_stamp = had_stamp;
            doc.dual_signature_left = Some(sig);
            format!(
                "Set Left Signature (Junior): {}",
                person.display_rank_and_name()
            )
        }
        InsertTarget::IndorsementSignature(idx) => {
            if let Some(ind) = doc.indorsements.get_mut(idx) {
                let had_stamp = ind
                    .signature
                    .as_ref()
                    .is_some_and(|s| s.electronic_signed_stamp);
                let mut sig = person.to_signature_block(doc.kind);
                sig.electronic_signed_stamp = had_stamp;
                ind.signature = Some(sig);
                format!(
                    "Inserted {} into {} Signature",
                    person.display_rank_and_name(),
                    ind.ordinal_label()
                )
            } else {
                format!("Indorsement #{} not found", idx + 1)
            }
        }
        InsertTarget::DecisionSignature(id) => {
            if let Some(ind) = doc.indorsements.iter_mut().find(|ind| ind.id == id) {
                let had_stamp = ind
                    .signature
                    .as_ref()
                    .is_some_and(|s| s.electronic_signed_stamp);
                let mut sig = person.to_signature_block(doc.kind);
                sig.electronic_signed_stamp = had_stamp;
                ind.signature = Some(sig);
                format!(
                    "Inserted {} into {} Signature",
                    person.display_rank_and_name(),
                    ind.ordinal_label()
                )
            } else {
                format!(
                    "No decision signature slot matching {id} in document"
                )
            }
        }
        InsertTarget::MemorandumFor => {
            let recipient = if !person.org_symbol.trim().is_empty() {
                person.org_symbol.trim().to_uppercase()
            } else {
                person.display_rank_and_name()
            };
            let is_placeholder = doc.memorandum_for.len() == 1
                && (doc.memorandum_for[0].trim().eq_ignore_ascii_case("RECORD")
                    || doc.memorandum_for[0]
                        .trim()
                        .eq_ignore_ascii_case("ORG/SYMBOL")
                    || doc.memorandum_for[0].trim().is_empty());
            if is_placeholder {
                doc.memorandum_for = vec![recipient.clone()];
            } else if !doc
                .memorandum_for
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&recipient))
            {
                doc.memorandum_for.push(recipient.clone());
            }
            format!("Inserted {recipient} into MEMORANDUM FOR")
        }
        InsertTarget::Attention => {
            let attn = match person.rank {
                Rank::Civilian => person.uppercase_full_name(),
                rank => format!(
                    "{} {}",
                    rank.abbreviation().to_uppercase(),
                    person.last_name.trim().to_uppercase()
                ),
            };
            doc.attention = Some(attn.clone());
            format!("Set ATTENTION: {attn}")
        }
        InsertTarget::From => {
            let origin = person.to_origin_address();
            let sym = origin.org_symbol.clone();
            doc.from = Some(origin);
            format!("Set FROM: {sym}")
        }
        InsertTarget::CourtesyCopy => {
            let recipient = if !person.org_symbol.trim().is_empty() {
                person.org_symbol.trim().to_uppercase()
            } else {
                person.display_rank_and_name()
            };
            if !doc
                .courtesy_copies
                .iter()
                .any(|c| c.recipient.eq_ignore_ascii_case(&recipient))
            {
                doc.courtesy_copies.push(CourtesyCopyItem {
                    id: Uuid::new_v4(),
                    recipient: recipient.clone(),
                    note: None,
                });
            }
            format!("Added {recipient} to cc:")
        }
        InsertTarget::ContactParagraph => {
            let text = format_contact_paragraph(person);
            if let Some(last) = doc.paragraphs.last_mut()
                && last.text.trim().is_empty()
            {
                last.depth = 0;
                last.text = text;
            } else {
                doc.paragraphs.push(Paragraph::new(0, text));
            }
            format!(
                "Inserted contact paragraph for {}",
                person.display_rank_and_name()
            )
        }
    }
}

/// Formats a Tongue & Quill compliant final contact paragraph for `person`.
pub fn format_contact_paragraph(person: &PersonRecord) -> String {
    let who = person.display_rank_and_name();
    let mut channels: Vec<String> = Vec::new();
    if let Some(dsn) = person
        .dsn_phone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        channels.push(format!("DSN {dsn}"));
    }
    if let Some(comm) = person
        .comm_phone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        channels.push(format!("commercial {comm}"));
    }
    if let Some(email) = person
        .email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        channels.push(email.to_string());
    }

    match channels.len() {
        0 => format!("If you have any questions, please contact {who}."),
        1 => format!(
            "If you have any questions, please contact {who} at {}.",
            channels[0]
        ),
        2 => format!(
            "If you have any questions, please contact {who} at {} or {}.",
            channels[0], channels[1]
        ),
        _ => format!(
            "If you have any questions, please contact {who} at {}, {}, or {}.",
            channels[0], channels[1], channels[2]
        ),
    }
}

/// Swaps the primary (right-side, 4.5") and junior (left-margin) signature blocks.
///
/// Returns `true` if at least one signature block was present and the slots were swapped.
pub fn swap_dual_signatures(doc: &mut MfrDocument) -> bool {
    if doc.signature.is_none() && doc.dual_signature_left.is_none() {
        return false;
    }
    std::mem::swap(&mut doc.signature, &mut doc.dual_signature_left);
    true
}

fn is_unsaved_signature(sig: &SignatureBlock, cached_people: &[PersonRecord]) -> bool {
    let name_part = sig
        .name_line
        .split(',')
        .next()
        .unwrap_or("")
        .trim()
        .to_uppercase();
    if name_part.is_empty() {
        return false;
    }
    if let Some(pid) = sig.person_id
        && cached_people.iter().any(|p| p.id == pid)
    {
        return false;
    }
    !cached_people
        .iter()
        .any(|p| p.uppercase_full_name() == name_part)
}

/// Returns `true` when any signature block in the document (primary, dual-left, or
/// indorsements) has a non-empty signer that is not yet saved in `cached_people` —
/// driving the subtle `"Save to People"` pill.
pub fn has_unsaved_signature_person(doc: &MfrDocument, cached_people: &[PersonRecord]) -> bool {
    if doc
        .signature
        .as_ref()
        .is_some_and(|sig| is_unsaved_signature(sig, cached_people))
    {
        return true;
    }
    if doc
        .dual_signature_left
        .as_ref()
        .is_some_and(|sig| is_unsaved_signature(sig, cached_people))
    {
        return true;
    }
    doc.indorsements.iter().any(|ind| {
        ind.signature
            .as_ref()
            .is_some_and(|sig| is_unsaved_signature(sig, cached_people))
    })
}

/// Extracts a [`PersonDraft`] from a document's [`SignatureBlock`] (and optional `FROM:` address)
/// for the `"Save to People"` quick-save workflow.
pub fn person_draft_from_signature(
    sig: &SignatureBlock,
    from: Option<&OriginAddress>,
) -> PersonDraft {
    let mut draft = PersonDraft::default();

    let segments: Vec<&str> = sig.name_line.split(',').map(str::trim).collect();
    if let Some(name_seg) = segments.first() {
        let tokens: Vec<&str> = name_seg.split_whitespace().collect();
        match tokens.len() {
            0 => {}
            1 => draft.last_name = title_case_word(tokens[0]),
            2 => {
                draft.first_name = title_case_word(tokens[0]);
                draft.last_name = title_case_word(tokens[1]);
            }
            _ => {
                draft.first_name = title_case_word(tokens[0]);
                let mut end = tokens.len();
                if matches!(
                    tokens[end - 1].to_uppercase().as_str(),
                    "JR" | "JR." | "SR" | "SR." | "II" | "III" | "IV"
                ) {
                    draft.suffix = tokens[end - 1].to_string();
                    end -= 1;
                }
                if end >= 3 {
                    draft.middle_initial = tokens[1]
                        .trim_end_matches('.')
                        .chars()
                        .next()
                        .map(|c| c.to_ascii_uppercase().to_string())
                        .unwrap_or_default();
                    draft.last_name = tokens[2..end]
                        .iter()
                        .map(|t| title_case_word(t))
                        .collect::<Vec<_>>()
                        .join(" ");
                } else if end == 2 {
                    draft.last_name = title_case_word(tokens[1]);
                }
            }
        }
    }

    if let Some(rank_seg) = segments.get(1)
        && let Some(rank) = parse_rank_str(rank_seg)
    {
        draft.rank = rank;
    }
    if let Some(branch_seg) = segments.get(2)
        && let Some(branch) = parse_branch_str(branch_seg)
    {
        draft.branch = branch;
    }
    if let Some(cred_seg) = segments.get(3) {
        draft.credentials = cred_seg.to_uppercase();
    }

    let line2 = sig.title_or_office_line.trim();
    if !line2.is_empty() {
        if line2.contains('/') && (!line2.contains(' ') || segments.len() == 1) {
            draft.org_symbol = line2.to_uppercase();
        } else {
            draft.duty_title = line2.to_string();
        }
    }
    if let Some(org_name) = &sig.organization_line {
        draft.org_name = org_name.clone();
    }
    if let Some(origin) = from {
        if draft.org_symbol.is_empty() && !origin.org_symbol.trim().is_empty() {
            draft.org_symbol = origin.org_symbol.trim().to_uppercase();
        }
        if let Some(street) = &origin.street_address {
            draft.street_address = street.clone();
        }
        if let Some(csz) = &origin.city_state_zip {
            draft.city_state_zip = csz.clone();
        }
    }
    draft
}

/// Maps a discovered CAC [`SigningCertificate`] into a pre-filled [`PersonDraft`]
/// using [`mfr_sign::parse_dod_cn`] and SAN email.
pub fn person_draft_from_cac_cert(cert: &SigningCertificate) -> PersonDraft {
    let mut draft = PersonDraft::default();
    if let Some(id) = parse_dod_cn(&cert.subject_cn) {
        draft.first_name = id.first_name;
        draft.last_name = id.last_name;
        draft.middle_initial = id.middle_initial.unwrap_or_default();
    }
    if let Some(email) = &cert.email {
        draft.email = email.clone();
    }
    draft
}

fn title_case_word(word: &str) -> String {
    let lower = word.to_lowercase();
    let mut chars = lower.chars();
    match chars.next() {
        None => String::new(),
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn parse_rank_str(raw: &str) -> Option<Rank> {
    let norm = raw.trim().to_lowercase();
    SELECTABLE_RANKS.iter().copied().find(|r| {
        r.abbreviation().to_lowercase() == norm
            || r.signature_block_display().to_lowercase() == norm
    })
}

fn parse_branch_str(raw: &str) -> Option<Branch> {
    let norm = raw.trim().to_uppercase();
    SELECTABLE_BRANCHES
        .iter()
        .copied()
        .find(|b| b.as_str() == norm)
}

// ---------------------------------------------------------------------------------------------
// GPUI PeopleModal View
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusKind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone)]
enum ModalMode {
    Picker,
    EditForm(Box<PersonDraft>),
}

/// Minimalist GPUI modal for fuzzy-searching cached personnel, quick-inserting into
/// AFH 33-337 document slots, managing records, and importing identity from a DoD CAC.
pub struct PeopleModal {
    theme: Theme,
    people: Vec<PersonRecord>,
    mode: ModalMode,
    query: String,
    search_input: Entity<TextInput>,
    _search_sub: Subscription,
    last_synced_dark: bool,
    pending_focus_search: bool,
    target: InsertTarget,
    selected_index: usize,
    active_field: FormField,
    status: Option<(String, StatusKind)>,
    cac_loading: bool,
    unsaved_sig_draft: Option<PersonDraft>,
    signature_slots: SignatureSlotsSummary,
    focus_handle: FocusHandle,
}

impl EventEmitter<PeopleModalEvent> for PeopleModal {}

impl Focusable for PeopleModal {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        match self.mode {
            ModalMode::Picker => self.search_input.focus_handle(cx),
            ModalMode::EditForm(_) => self.focus_handle.clone(),
        }
    }
}

impl PeopleModal {
    pub fn new(
        theme: Theme,
        people: Vec<PersonRecord>,
        initial_target: InsertTarget,
        unsaved_sig_draft: Option<PersonDraft>,
        signature_slots: SignatureSlotsSummary,
        cx: &mut Context<Self>,
    ) -> Self {
        let colors = Self::input_colors(theme);
        let search_input = cx.new(|cx| {
            let mut input = TextInput::new("", cx)
                .placeholder("Type name, rank, or office symbol (e.g. \"blu\", \"col\", \"79 fs\")...")
                .capture_tab(true);
            input.set_colors(colors, cx);
            input
        });
        let search_sub = cx.subscribe(
            &search_input,
            |this, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    this.query = input.read(cx).text().to_string();
                    this.selected_index = 0;
                    cx.notify();
                }
                TextInputEvent::NavigateUp => {
                    if this.selected_index > 0 {
                        this.selected_index -= 1;
                        cx.notify();
                    }
                }
                TextInputEvent::NavigateDown => {
                    let count = this.filtered_people().len();
                    if count > 0 && this.selected_index + 1 < count {
                        this.selected_index += 1;
                        cx.notify();
                    }
                }
                TextInputEvent::Tab => {
                    this.target = this.target.next();
                    cx.notify();
                }
                TextInputEvent::ShiftTab => {
                    this.target = this.target.prev();
                    cx.notify();
                }
                TextInputEvent::Enter => {
                    let filtered = this.filtered_people();
                    if let Some(person) = filtered.get(this.selected_index).cloned() {
                        cx.emit(PeopleModalEvent::InsertPerson {
                            person,
                            target: this.target,
                            keep_open: false,
                        });
                    }
                }
                _ => {}
            },
        );

        Self {
            theme,
            people,
            mode: ModalMode::Picker,
            query: String::new(),
            search_input,
            _search_sub: search_sub,
            last_synced_dark: theme.is_dark,
            pending_focus_search: false,
            target: initial_target,
            selected_index: 0,
            active_field: FormField::FirstName,
            status: None,
            cac_loading: false,
            unsaved_sig_draft,
            signature_slots,
            focus_handle: cx.focus_handle(),
        }
    }

    fn input_colors(theme: Theme) -> InputColors {
        InputColors {
            placeholder: theme.text_muted.opacity(0.65),
            cursor: theme.accent,
            selection: theme.accent.opacity(0.28),
        }
    }

    #[allow(dead_code)]
    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        self.last_synced_dark = theme.is_dark;
        let colors = Self::input_colors(theme);
        self.search_input
            .update(cx, |inp, cx| inp.set_colors(colors, cx));
        cx.notify();
    }

    pub fn open_with_draft(
        theme: Theme,
        people: Vec<PersonRecord>,
        draft: PersonDraft,
        signature_slots: SignatureSlotsSummary,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut modal = Self::new(
            theme,
            people,
            InsertTarget::Signature,
            None,
            signature_slots,
            cx,
        );
        modal.mode = ModalMode::EditForm(Box::new(draft));
        modal.active_field = FormField::FirstName;
        modal
    }

    pub fn sync_signature_slots(&mut self, slots: SignatureSlotsSummary, status: Option<String>) {
        self.signature_slots = slots;
        if let Some(msg) = status {
            self.status = Some((msg, StatusKind::Success));
        }
    }

    pub fn sync_people(&mut self, people: Vec<PersonRecord>, theme: Theme) {
        self.people = people;
        self.theme = theme;
        let filtered_len = rank_and_filter_people(&self.people, &self.query, Utc::now()).len();
        if filtered_len == 0 {
            self.selected_index = 0;
        } else if self.selected_index >= filtered_len {
            self.selected_index = filtered_len - 1;
        }
    }

    fn filtered_people(&self) -> Vec<PersonRecord> {
        rank_and_filter_people(&self.people, &self.query, Utc::now())
            .into_iter()
            .cloned()
            .collect()
    }

    fn start_add_person(&mut self, cx: &mut Context<Self>) {
        let mut draft = PersonDraft::default();
        if !self.query.trim().is_empty() {
            let parts: Vec<&str> = self.query.split_whitespace().collect();
            if parts.len() == 1 {
                draft.last_name = title_case_word(parts[0]);
            } else if parts.len() >= 2 {
                draft.first_name = title_case_word(parts[0]);
                draft.last_name = title_case_word(parts[1]);
            }
        }
        self.mode = ModalMode::EditForm(Box::new(draft));
        self.active_field = FormField::FirstName;
        self.status = None;
        cx.notify();
    }

    fn start_edit_person(&mut self, person: &PersonRecord, cx: &mut Context<Self>) {
        self.mode = ModalMode::EditForm(Box::new(PersonDraft::from_person(person)));
        self.active_field = FormField::FirstName;
        self.status = None;
        cx.notify();
    }

    fn save_active_draft(&mut self, cx: &mut Context<Self>) {
        let draft = match &self.mode {
            ModalMode::EditForm(d) => (**d).clone(),
            ModalMode::Picker => return,
        };
        let existing = draft
            .editing_id
            .and_then(|id| self.people.iter().find(|p| p.id == id));
        match draft.into_person(existing) {
            Ok(person) => {
                let name = person.display_rank_and_name();
                cx.emit(PeopleModalEvent::SavePerson { person });
                self.mode = ModalMode::Picker;
                self.pending_focus_search = true;
                self.unsaved_sig_draft = None;
                self.status = Some((format!("Saved {name} to People."), StatusKind::Success));
                cx.notify();
            }
            Err(msg) => {
                self.status = Some((msg, StatusKind::Error));
                cx.notify();
            }
        }
    }

    fn trigger_import_from_cac(&mut self, cx: &mut Context<Self>) {
        if self.cac_loading {
            return;
        }
        self.cac_loading = true;
        self.status = Some((
            "Scanning smart card / CAC certificates...".to_string(),
            StatusKind::Info,
        ));
        cx.notify();

        let task = cx.background_executor().spawn(async move {
            let provider = default_provider();
            let backend_name = provider.name();
            provider
                .list_signing_certificates()
                .map(|certs| (backend_name, certs))
                .map_err(|err| format!("{backend_name}: {err}"))
        });

        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |modal, cx| {
                modal.cac_loading = false;
                match result {
                    Ok((backend, certs)) => {
                        if let Some(cert) = certs.first() {
                            let draft = person_draft_from_cac_cert(cert);
                            let cn = cert.subject_cn.clone();
                            modal.mode = ModalMode::EditForm(Box::new(draft));
                            modal.active_field = FormField::OrgSymbol;
                            modal.status = Some((
                                format!("Imported CAC identity ({cn}) via {backend}. Complete office/rank & Save."),
                                StatusKind::Success,
                            ));
                        } else {
                            modal.status = Some((
                                format!("No valid Digital Signature certificate found via {backend}."),
                                StatusKind::Error,
                            ));
                        }
                    }
                    Err(err) => {
                        modal.status = Some((
                            format!("CAC import unavailable: {err}"),
                            StatusKind::Error,
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn handle_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;

        match &mut self.mode {
            ModalMode::Picker => match key {
                "escape" => {
                    cx.emit(PeopleModalEvent::Close);
                }
                "up" => {
                    if self.selected_index > 0 {
                        self.selected_index -= 1;
                        cx.notify();
                    }
                }
                "down" => {
                    let count = self.filtered_people().len();
                    if count > 0 && self.selected_index + 1 < count {
                        self.selected_index += 1;
                        cx.notify();
                    }
                }
                "tab" => {
                    self.target = if mods.shift {
                        self.target.prev()
                    } else {
                        self.target.next()
                    };
                    cx.notify();
                }
                "enter" => {
                    let filtered = self.filtered_people();
                    if let Some(person) = filtered.get(self.selected_index).cloned() {
                        cx.emit(PeopleModalEvent::InsertPerson {
                            person,
                            target: self.target,
                            keep_open: false,
                        });
                    }
                }
                _ => {}
            },
            ModalMode::EditForm(draft) => match key {
                "escape" => {
                    self.mode = ModalMode::Picker;
                    self.status = None;
                    let focus = self.search_input.focus_handle(cx);
                    window.focus(&focus, cx);
                    cx.notify();
                }
                "tab" => {
                    self.active_field = if mods.shift {
                        self.active_field.prev()
                    } else {
                        self.active_field.next()
                    };
                    cx.notify();
                }
                "enter" => {
                    if mods.platform || mods.control {
                        self.save_active_draft(cx);
                    } else {
                        self.active_field = self.active_field.next();
                        cx.notify();
                    }
                }
                "s" if mods.platform || mods.control => {
                    self.save_active_draft(cx);
                }
                "backspace" => {
                    draft.field_mut(self.active_field).pop();
                    cx.notify();
                }
                "v" if mods.platform || mods.control => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                        draft.field_mut(self.active_field).push_str(text.trim());
                        cx.notify();
                    }
                }
                _ => {
                    if !mods.platform
                        && !mods.control
                        && !mods.alt
                        && let Some(ch) = &event.keystroke.key_char
                        && !ch.chars().any(char::is_control)
                    {
                        draft.field_mut(self.active_field).push_str(ch);
                        cx.notify();
                    }
                }
            },
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let in_edit = matches!(self.mode, ModalMode::EditForm(_));

        div()
            .px_4()
            .py(px(10.0))
            .bg(t.bg_panel)
            .border_b_1()
            .border_color(t.border_subtle())
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text_primary)
                            .child(if in_edit {
                                "Personnel · Add / Edit"
                            } else {
                                "Personnel Directory"
                            }),
                    )
                    .child(
                        div()
                            .px(px(6.0))
                            .py(px(1.5))
                            .rounded_sm()
                            .bg(t.bg_input)
                            .border_1()
                            .border_color(t.border_subtle())
                            .text_size(px(10.5))
                            .text_color(t.text_muted)
                            .child(format!("{} cached", self.people.len())),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when_some(
                        (!in_edit).then(|| self.unsaved_sig_draft.clone()).flatten(),
                        |el, sig_draft| {
                            el.child(
                                div()
                                    .id("people-save-sig-pill")
                                    .px_2()
                                    .py(px(4.0))
                                    .rounded_md()
                                    .bg(t.accent_soft())
                                    .border_1()
                                    .border_color(t.accent_border())
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.accent)
                                    .hover(|s| s.opacity(0.88))
                                    .cursor_pointer()
                                    .child("+ Save Signature")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.mode = ModalMode::EditForm(Box::new(sig_draft.clone()));
                                        this.active_field = FormField::FirstName;
                                        this.status = Some((
                                            "Pre-filled from active signature block. Review & Save."
                                                .to_string(),
                                            StatusKind::Info,
                                        ));
                                        cx.notify();
                                    })),
                            )
                        },
                    )
                    .child(
                        div()
                            .id("people-import-cac")
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded_md()
                            .bg(t.bg_elevated)
                            .border_1()
                            .border_color(t.border)
                            .text_xs()
                            .text_color(t.text_primary)
                            .hover(move |s| s.bg(t.bg_hover))
                            .cursor_pointer()
                            .child(if self.cac_loading {
                                "Reading CAC…"
                            } else {
                                "Import CAC"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.trigger_import_from_cac(cx);
                            })),
                    )
                    .when(!in_edit, |el| {
                        el.child(
                            div()
                                .id("people-add-new")
                                .px(px(9.0))
                                .py(px(4.0))
                                .rounded_md()
                                .bg(t.accent)
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.on_accent)
                                .hover(|s| s.opacity(0.9))
                                .cursor_pointer()
                                .child("+ Add Person")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.start_add_person(cx);
                                })),
                        )
                    })
                    .child(
                        div()
                            .id("people-close-btn")
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.8))
                            .on_click(cx.listener(|_this, _, _, cx| {
                                cx.emit(PeopleModalEvent::Close);
                            }))
                            .child(render_keycap("Esc", t)),
                    ),
            )
    }

    fn render_status_banner(&self) -> impl IntoElement {
        let t = self.theme;
        div().when_some(self.status.as_ref(), |el, (msg, kind)| {
            let (bg, color) = match kind {
                StatusKind::Info => (t.accent_soft(), t.accent),
                StatusKind::Success => (t.success_soft(), t.success),
                StatusKind::Error => (t.error_soft(), t.error),
            };
            el.px_4()
                .py(px(6.0))
                .bg(bg)
                .border_b_1()
                .border_color(t.border_subtle())
                .text_xs()
                .text_color(color)
                .child(msg.clone())
        })
    }

    fn render_picker_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let filtered = self.filtered_people();
        let is_empty = filtered.is_empty();
        let rows: Vec<_> = filtered
            .into_iter()
            .enumerate()
            .map(|(idx, person)| self.render_person_row(idx, person, cx).into_any_element())
            .collect();

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                // Search input bar + target slot selector
                div()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(t.border_subtle())
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .px_3()
                            .py(px(7.0))
                            .rounded_md()
                            .bg(t.bg_input)
                            .border_1()
                            .border_color(t.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(t.accent)
                                            .child("›"),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_sm()
                                            .text_color(t.text_primary)
                                            .child(self.search_input.clone()),
                                    ),
                            )
                            .when(!self.query.is_empty(), |el| {
                                el.child(
                                    div()
                                        .id("people-clear-query")
                                        .px(px(6.0))
                                        .py(px(2.0))
                                        .rounded_sm()
                                        .text_xs()
                                        .text_color(t.text_muted)
                                        .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
                                        .cursor_pointer()
                                        .child("Clear")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.search_input
                                                .update(cx, |inp, cx| inp.set_text("", cx));
                                            this.query.clear();
                                            this.selected_index = 0;
                                            let focus = this.search_input.focus_handle(cx);
                                            window.focus(&focus, cx);
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .when(
                        matches!(self.target, InsertTarget::Signature | InsertTarget::DualSignature),
                        |el| el.child(self.render_signature_slot_switcher(cx)),
                    )
                    .child(
                        // Target slot selector pills
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .flex_wrap()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.text_faint())
                                    .pr_1()
                                    .child("Insert into"),
                            )
                            .when(self.target.is_slot_specific(), |el| {
                                let slot_target = self.target;
                                el.child(
                                    div()
                                        .id("target-slot-specific")
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded_sm()
                                        .border_1()
                                        .border_color(t.accent_border())
                                        .bg(t.accent_soft())
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.accent)
                                        .child(slot_target.display_label()),
                                )
                            })
                            .children(InsertTarget::ALL.iter().copied().map(|target| {
                                let is_active = self.target == target;
                                div()
                                    .id(SharedString::from(format!("target-{target:?}")))
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(if is_active {
                                        t.accent_border()
                                    } else {
                                        t.border_subtle()
                                    })
                                    .bg(if is_active { t.accent_soft() } else { t.bg_panel })
                                    .text_xs()
                                    .font_weight(if is_active {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if is_active {
                                        t.accent
                                    } else {
                                        t.text_muted
                                    })
                                    .hover(move |s| {
                                        if is_active {
                                            s
                                        } else {
                                            s.bg(t.bg_hover).text_color(t.text_primary)
                                        }
                                    })
                                    .cursor_pointer()
                                    .child(target.label())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.target = target;
                                        cx.notify();
                                    }))
                            })),
                    ),
            )
            .child(
                // Scrollable frecency-sorted list
                div()
                    .id("people-picker-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(6.0))
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .when(is_empty, |el| {
                        el.child(
                            div()
                                .p_8()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap_3()
                                .text_xs()
                                .text_color(t.text_muted)
                                .child("No cached people match your search.")
                                .child(
                                    div()
                                        .id("people-empty-add")
                                        .px_3()
                                        .py(px(5.0))
                                        .rounded_md()
                                        .bg(t.accent_soft())
                                        .border_1()
                                        .border_color(t.accent_border())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.accent)
                                        .hover(|s| s.opacity(0.88))
                                        .cursor_pointer()
                                        .child("+ Create New Person")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.start_add_person(cx);
                                        })),
                                ),
                        )
                    })
                    .children(rows),
            )
            .child(
                // Keyboard hint footer
                div()
                    .px_4()
                    .py(px(8.0))
                    .border_t_1()
                    .border_color(t.border_subtle())
                    .bg(t.bg_panel)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(render_footer_hint("↑↓", "Navigate", t))
                            .child(render_footer_hint("↵", "Insert", t))
                            .child(render_footer_hint("Tab", "Target", t))
                            .child(render_footer_hint("Esc", "Close", t)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded_sm()
                                    .bg(t.accent_soft())
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.accent)
                                    .child(format!("Target: {}", self.target.display_label())),
                            )
                            .child(render_keycap(format_shortcut("Cmd/Ctrl+Shift+P"), t)),
                    ),
            )
    }

    fn render_signature_slot_switcher(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let is_left = self.target == InsertTarget::DualSignature;
        let is_right = self.target == InsertTarget::Signature;
        let left_val = self
            .signature_slots
            .left
            .as_deref()
            .unwrap_or("Empty — click a person");
        let right_val = self
            .signature_slots
            .right
            .as_deref()
            .unwrap_or("Empty — click a person");
        let can_swap = self.signature_slots.left.is_some() || self.signature_slots.right.is_some();

        let slot_card = |id: &'static str,
                         title: &'static str,
                         current: String,
                         has_value: bool,
                         active: bool,
                         target: InsertTarget,
                         cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex_1()
                .min_w_0()
                .px(px(10.0))
                .py(px(7.0))
                .rounded_md()
                .border_1()
                .border_color(if active { t.accent_border() } else { t.border })
                .bg(if active { t.accent_soft() } else { t.bg_input })
                .cursor_pointer()
                .hover(move |s| {
                    if active {
                        s
                    } else {
                        s.bg(t.bg_hover).border_color(t.border_strong())
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.target = target;
                    cx.notify();
                }))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if active { t.accent } else { t.text_primary })
                                .child(title),
                        )
                        .when(active, |el| {
                            el.child(
                                div()
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded_sm()
                                    .bg(t.accent)
                                    .text_size(px(9.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.on_accent)
                                    .child("ACTIVE"),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(if has_value { t.text_muted } else { t.text_faint() })
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(current),
                )
        };

        div()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_muted)
                            .child("Assigning to signature slot (click a slot or use Set Left / Set Right below):"),
                    )
                    .when(can_swap, |el| {
                        el.child(
                            div()
                                .id("people-swap-sig-slots")
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded_sm()
                                .bg(t.bg_panel)
                                .border_1()
                                .border_color(t.border)
                                .text_size(px(11.0))
                                .text_color(t.text_primary)
                                .hover(move |s| s.bg(t.bg_hover).border_color(t.border_strong()))
                                .cursor_pointer()
                                .child("\u{21c4} Swap L/R")
                                .on_click(cx.listener(|_this, _, _, cx| {
                                    cx.emit(PeopleModalEvent::SwapSignatures);
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_stretch()
                    .gap_2()
                    .child(slot_card(
                        "sig-slot-left",
                        "Left Signature (Junior)",
                        left_val.to_string(),
                        self.signature_slots.left.is_some(),
                        is_left,
                        InsertTarget::DualSignature,
                        cx,
                    ))
                    .child(slot_card(
                        "sig-slot-right",
                        "Right Signature (Senior)",
                        right_val.to_string(),
                        self.signature_slots.right.is_some(),
                        is_right,
                        InsertTarget::Signature,
                        cx,
                    )),
            )
    }

    fn render_person_row(
        &self,
        idx: usize,
        person: PersonRecord,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let is_selected = idx == self.selected_index;
        let is_sig_mode = matches!(self.target, InsertTarget::Signature | InsertTarget::DualSignature);
        let person_for_insert = person.clone();
        let person_for_left = person.clone();
        let person_for_right = person.clone();
        let person_for_edit = person.clone();
        let person_id = person.id;
        let is_default = person.is_default_author;
        let subtitle = {
            let mut parts = Vec::new();
            if !person.org_symbol.is_empty() {
                parts.push(person.org_symbol.clone());
            }
            if !person.duty_title.is_empty() {
                parts.push(person.duty_title.clone());
            }
            if let Some(email) = &person.email {
                parts.push(email.clone());
            }
            parts.join(" · ")
        };

        div()
            .id(SharedString::from(format!("people-row-{}", person.id)))
            .px_3()
            .py(px(9.0))
            .rounded_md()
            .bg(if is_selected { t.bg_hover } else { t.bg_elevated })
            .border_1()
            .border_color(if is_selected {
                t.border_strong()
            } else {
                t.border_subtle()
            })
            .hover(move |s| s.bg(t.bg_hover))
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected_index = idx;
                cx.emit(PeopleModalEvent::InsertPerson {
                    person: person_for_insert.clone(),
                    target: this.target,
                    keep_open: false,
                });
            }))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text_primary)
                                    .child(format!(
                                        "{}, {}",
                                        person.display_rank_and_name(),
                                        person.branch.as_str()
                                    )),
                            )
                            .when(is_default, |el| {
                                el.child(
                                    div()
                                        .px(px(6.0))
                                        .py(px(1.5))
                                        .rounded_sm()
                                        .bg(t.success_soft())
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.success)
                                        .child("Default Author"),
                                )
                            }),
                    )
                    .child(div().text_xs().text_color(t.text_muted).child(subtitle)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(is_sig_mode, |el| {
                        el.child(
                            div()
                                .id(SharedString::from(format!("set-left-{}", person.id)))
                                .px(px(6.0))
                                .py(px(3.0))
                                .rounded_sm()
                                .bg(t.bg_panel)
                                .border_1()
                                .border_color(t.border)
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .hover(move |s| {
                                    s.bg(t.accent_soft())
                                        .text_color(t.accent)
                                        .border_color(t.accent_border())
                                })
                                .cursor_pointer()
                                .child("Set Left")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.target = InsertTarget::DualSignature;
                                    cx.emit(PeopleModalEvent::InsertPerson {
                                        person: person_for_left.clone(),
                                        target: InsertTarget::DualSignature,
                                        keep_open: true,
                                    });
                                })),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("set-right-{}", person.id)))
                                .px(px(6.0))
                                .py(px(3.0))
                                .rounded_sm()
                                .bg(t.bg_panel)
                                .border_1()
                                .border_color(t.border)
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .hover(move |s| {
                                    s.bg(t.accent_soft())
                                        .text_color(t.accent)
                                        .border_color(t.accent_border())
                                })
                                .cursor_pointer()
                                .child("Set Right")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.target = InsertTarget::Signature;
                                    cx.emit(PeopleModalEvent::InsertPerson {
                                        person: person_for_right.clone(),
                                        target: InsertTarget::Signature,
                                        keep_open: true,
                                    });
                                })),
                        )
                    })
                    .when(!is_default, |el| {
                        el.child(
                            div()
                                .id(SharedString::from(format!("default-{}", person.id)))
                                .px_2()
                                .py(px(3.0))
                                .rounded_sm()
                                .bg(t.bg_panel)
                                .border_1()
                                .border_color(t.border_subtle())
                                .text_xs()
                                .text_color(t.text_muted)
                                .hover(move |s| {
                                    s.bg(t.success_soft())
                                        .text_color(t.success)
                                        .border_color(t.success_border())
                                })
                                .cursor_pointer()
                                .child("Set Default")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.emit(PeopleModalEvent::SetDefaultAuthor { id: person_id });
                                    this.status = Some((
                                        "Updated Default Author.".to_string(),
                                        StatusKind::Success,
                                    ));
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        div()
                            .id(SharedString::from(format!("edit-{}", person.id)))
                            .px_2()
                            .py(px(3.0))
                            .rounded_sm()
                            .bg(t.bg_panel)
                            .border_1()
                            .border_color(t.border_subtle())
                            .text_xs()
                            .text_color(t.text_muted)
                            .hover(move |s| s.text_color(t.text_primary).border_color(t.border))
                            .cursor_pointer()
                            .child("Edit")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.start_edit_person(&person_for_edit, cx);
                            })),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("delete-{}", person.id)))
                            .px_2()
                            .py(px(3.0))
                            .rounded_sm()
                            .bg(t.bg_panel)
                            .border_1()
                            .border_color(t.border_subtle())
                            .text_xs()
                            .text_color(t.text_muted)
                            .hover(move |s| {
                                s.bg(t.error_soft())
                                    .text_color(t.error)
                                    .border_color(t.error_border())
                            })
                            .cursor_pointer()
                            .child("Del")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.emit(PeopleModalEvent::DeletePerson { id: person_id });
                                this.status = Some((
                                    "Deleted person from cache.".to_string(),
                                    StatusKind::Info,
                                ));
                                cx.notify();
                            })),
                    ),
            )
    }

    fn render_edit_form(&self, draft: &PersonDraft, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let rank_idx = SELECTABLE_RANKS
            .iter()
            .position(|&r| r == draft.rank)
            .unwrap_or(11);
        let branch_idx = SELECTABLE_BRANCHES
            .iter()
            .position(|&b| b == draft.branch)
            .unwrap_or(0);

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .id("people-form-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        // Name row
                        div()
                            .flex()
                            .gap_2()
                            .child(self.render_form_field(draft, FormField::FirstName, cx))
                            .child(
                                div()
                                    .w(px(64.0))
                                    .child(self.render_form_field(draft, FormField::MiddleInitial, cx)),
                            )
                            .child(self.render_form_field(draft, FormField::LastName, cx))
                            .child(
                                div()
                                    .w(px(72.0))
                                    .child(self.render_form_field(draft, FormField::Suffix, cx)),
                            ),
                    )
                    .child(
                        // Rank & Branch selectors + Default Author toggle
                        div()
                            .flex()
                            .items_end()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(div().text_xs().text_color(t.text_muted).child("Rank"))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .px_2()
                                            .py(px(5.0))
                                            .rounded_md()
                                            .bg(t.bg_input)
                                            .border_1()
                                            .border_color(t.border)
                                            .text_xs()
                                            .child(
                                                div()
                                                    .id("rank-prev")
                                                    .px_2()
                                                    .text_color(t.text_muted)
                                                    .hover(move |s| s.text_color(t.text_primary))
                                                    .cursor_pointer()
                                                    .child("◀")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if let ModalMode::EditForm(d) = &mut this.mode {
                                                            let next = (rank_idx + SELECTABLE_RANKS.len() - 1)
                                                                % SELECTABLE_RANKS.len();
                                                            d.rank = SELECTABLE_RANKS[next];
                                                            cx.notify();
                                                        }
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .text_color(t.text_primary)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(draft.rank.signature_block_display()),
                                            )
                                            .child(
                                                div()
                                                    .id("rank-next")
                                                    .px_2()
                                                    .text_color(t.text_muted)
                                                    .hover(move |s| s.text_color(t.text_primary))
                                                    .cursor_pointer()
                                                    .child("▶")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if let ModalMode::EditForm(d) = &mut this.mode {
                                                            let next = (rank_idx + 1) % SELECTABLE_RANKS.len();
                                                            d.rank = SELECTABLE_RANKS[next];
                                                            cx.notify();
                                                        }
                                                    })),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(150.0))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(div().text_xs().text_color(t.text_muted).child("Branch"))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .px_2()
                                            .py(px(5.0))
                                            .rounded_md()
                                            .bg(t.bg_input)
                                            .border_1()
                                            .border_color(t.border)
                                            .text_xs()
                                            .child(
                                                div()
                                                    .id("branch-prev")
                                                    .px_2()
                                                    .text_color(t.text_muted)
                                                    .hover(move |s| s.text_color(t.text_primary))
                                                    .cursor_pointer()
                                                    .child("◀")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if let ModalMode::EditForm(d) = &mut this.mode {
                                                            let next = (branch_idx + SELECTABLE_BRANCHES.len() - 1)
                                                                % SELECTABLE_BRANCHES.len();
                                                            d.branch = SELECTABLE_BRANCHES[next];
                                                            cx.notify();
                                                        }
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .text_color(t.text_primary)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(draft.branch.as_str()),
                                            )
                                            .child(
                                                div()
                                                    .id("branch-next")
                                                    .px_2()
                                                    .text_color(t.text_muted)
                                                    .hover(move |s| s.text_color(t.text_primary))
                                                    .cursor_pointer()
                                                    .child("▶")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if let ModalMode::EditForm(d) = &mut this.mode {
                                                            let next = (branch_idx + 1) % SELECTABLE_BRANCHES.len();
                                                            d.branch = SELECTABLE_BRANCHES[next];
                                                            cx.notify();
                                                        }
                                                    })),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .id("toggle-default-author")
                                    .px_3()
                                    .py(px(6.0))
                                    .rounded_md()
                                    .bg(if draft.is_default_author {
                                        t.success_soft()
                                    } else {
                                        t.bg_input
                                    })
                                    .border_1()
                                    .border_color(if draft.is_default_author {
                                        t.success_border()
                                    } else {
                                        t.border
                                    })
                                    .text_xs()
                                    .text_color(if draft.is_default_author {
                                        t.success
                                    } else {
                                        t.text_muted
                                    })
                                    .cursor_pointer()
                                    .child(if draft.is_default_author {
                                        "★ Default Author"
                                    } else {
                                        "☆ Set as Default"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let ModalMode::EditForm(d) = &mut this.mode {
                                            d.is_default_author = !d.is_default_author;
                                            cx.notify();
                                        }
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(self.render_form_field(draft, FormField::OrgSymbol, cx))
                            .child(self.render_form_field(draft, FormField::DutyTitle, cx)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(self.render_form_field(draft, FormField::OrgName, cx))
                            .child(
                                div()
                                    .w(px(140.0))
                                    .child(self.render_form_field(draft, FormField::Credentials, cx)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(self.render_form_field(draft, FormField::DsnPhone, cx))
                            .child(self.render_form_field(draft, FormField::CommPhone, cx))
                            .child(self.render_form_field(draft, FormField::Email, cx)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(self.render_form_field(draft, FormField::StreetAddress, cx))
                            .child(self.render_form_field(draft, FormField::CityStateZip, cx)),
                    ),
            )
            .child(
                div()
                    .px_4()
                    .py(px(9.0))
                    .border_t_1()
                    .border_color(t.border_subtle())
                    .bg(t.bg_panel)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(render_footer_hint("Tab", "Next Field", t))
                            .child(render_footer_hint(format_shortcut("Cmd/Ctrl+S"), "Save", t))
                            .child(render_footer_hint("Esc", "Back", t)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id("form-cancel-btn")
                                    .px_3()
                                    .py(px(5.0))
                                    .rounded_md()
                                    .bg(t.bg_elevated)
                                    .border_1()
                                    .border_color(t.border)
                                    .text_xs()
                                    .text_color(t.text_muted)
                                    .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
                                    .cursor_pointer()
                                    .child("Cancel")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.mode = ModalMode::Picker;
                                        this.status = None;
                                        let focus = this.search_input.focus_handle(cx);
                                        window.focus(&focus, cx);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("form-save-btn")
                                    .px_3()
                                    .py(px(5.0))
                                    .rounded_md()
                                    .bg(t.accent)
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.on_accent)
                                    .hover(|s| s.opacity(0.9))
                                    .cursor_pointer()
                                    .child("Save Person")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.save_active_draft(cx);
                                    })),
                            ),
                    ),
            )
    }

    fn render_form_field(
        &self,
        draft: &PersonDraft,
        field: FormField,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let is_active = self.active_field == field;
        let val = draft.field_value(field);

        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if is_active { t.accent } else { t.text_muted })
                    .child(field.label()),
            )
            .child(
                div()
                    .id(SharedString::from(format!("field-{field:?}")))
                    .px(px(9.0))
                    .py(px(5.0))
                    .rounded_md()
                    .bg(t.bg_input)
                    .border_1()
                    .border_color(if is_active { t.accent } else { t.border })
                    .text_xs()
                    .cursor_text()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.active_field = field;
                        cx.notify();
                    }))
                    .child(if val.is_empty() {
                        if is_active {
                            div().text_color(t.text_primary).child("│")
                        } else {
                            div().text_color(t.text_muted).child(field.placeholder())
                        }
                    } else if is_active {
                        div().text_color(t.text_primary).child(format!("{val}│"))
                    } else {
                        div().text_color(t.text_primary).child(val.to_string())
                    }),
            )
    }
}

impl Render for PeopleModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.last_synced_dark != self.theme.is_dark {
            self.last_synced_dark = self.theme.is_dark;
            let colors = Self::input_colors(self.theme);
            self.search_input
                .update(cx, |inp, cx| inp.set_colors(colors, cx));
        }
        if self.pending_focus_search && matches!(self.mode, ModalMode::Picker) {
            self.pending_focus_search = false;
            let focus = self.search_input.focus_handle(cx);
            window.focus(&focus, cx);
        }

        let t = self.theme;
        let body = match &self.mode {
            ModalMode::Picker => self.render_picker_body(cx).into_any_element(),
            ModalMode::EditForm(draft) => self.render_edit_form(draft, cx).into_any_element(),
        };

        div()
            .id("people-modal-backdrop")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .absolute()
            .inset_0()
            .p(px(20.0))
            .bg(t.backdrop())
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _, _, cx| {
                    cx.emit(PeopleModalEvent::Close);
                }),
            )
            .child(
                div()
                    .w(px(680.0))
                    .max_w_full()
                    .h(px(544.0))
                    .max_h_full()
                    .bg(t.bg_elevated)
                    .border_1()
                    .border_color(t.border_strong())
                    .rounded_lg()
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(self.render_header(cx))
                    .child(self.render_status_banner())
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use mfr_core::DocumentKind;

    fn sample_person(
        first: &str,
        last: &str,
        rank: Rank,
        office: &str,
        is_default: bool,
        use_count: u32,
        last_used_at: Option<DateTime<Utc>>,
    ) -> PersonRecord {
        PersonRecord {
            id: Uuid::new_v4(),
            first_name: first.into(),
            middle_initial: Some("D".into()),
            last_name: last.into(),
            suffix: None,
            rank,
            custom_rank: None,
            branch: Branch::USAF,
            credentials: None,
            duty_title: "Director of Operations".into(),
            org_symbol: office.into(),
            org_name: Some("79th Fighter Squadron".into()),
            street_address: Some("516 Shaw Dr".into()),
            city_state_zip: Some("Shaw AFB SC  29152-5000".into()),
            dsn_phone: Some("965-5555".into()),
            comm_phone: None,
            email: Some(format!("{}.{}@us.af.mil", first.to_lowercase(), last.to_lowercase())),
            is_default_author: is_default,
            use_count,
            last_used_at,
        }
    }

    #[test]
    fn fuzzy_search_and_frecency_ordering_finds_people_in_under_3_keystrokes() {
        let now = Utc::now();
        let default_author = sample_person(
            "Bestin",
            "Blue",
            Rank::Capt,
            "ACSC/CCS",
            true,
            1,
            Some(now - Duration::days(10)),
        );
        let frequent_col = sample_person(
            "Margarette",
            "Lewis",
            Rank::Col,
            "20 FW/CC",
            false,
            15,
            Some(now - Duration::hours(2)),
        );
        let rare_maj = sample_person(
            "Jordan",
            "Vance",
            Rank::Maj,
            "79 FS/DO",
            false,
            1,
            Some(now - Duration::days(45)),
        );
        let people = vec![rare_maj.clone(), frequent_col.clone(), default_author.clone()];

        // Empty query: default author first, then highest frecency, then lowest.
        let ordered = rank_and_filter_people(&people, "", now);
        assert_eq!(ordered[0].id, default_author.id);
        assert_eq!(ordered[1].id, frequent_col.id);
        assert_eq!(ordered[2].id, rare_maj.id);

        // 2-keystroke query ("bl") finds Blue immediately.
        let hit = rank_and_filter_people(&people, "bl", now);
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].id, default_author.id);

        // 2-keystroke office query ("79") ranks Vance ("79 FS/DO") #1.
        let office_hit = rank_and_filter_people(&people, "79", now);
        assert!(!office_hit.is_empty());
        assert_eq!(office_hit[0].id, rare_maj.id);

        // Specific office symbol query ("79 fs/do") narrows to Vance.
        let exact_office = rank_and_filter_people(&people, "79 fs/do", now);
        assert_eq!(exact_office.len(), 1);
        assert_eq!(exact_office[0].id, rare_maj.id);

        // Multi-token rank + last name ("col lew") finds Col Lewis.
        let rank_hit = rank_and_filter_people(&people, "col lew", now);
        assert_eq!(rank_hit.len(), 1);
        assert_eq!(rank_hit[0].id, frequent_col.id);
    }

    #[test]
    fn apply_person_handles_all_seven_document_targets() {
        let now = Utc::now();
        let capt = sample_person("Bestin", "Blue", Rank::Capt, "79 FS/DO", true, 2, Some(now));
        let col = sample_person("Margarette", "Lewis", Rank::Col, "20 FW/CC", false, 1, Some(now));
        let cached = vec![capt.clone(), col.clone()];

        let mut doc = MfrDocument::new_mfr("Target Insertion Test");

        // 1. Primary Signature (MFR 2-line)
        apply_person_to_document(&mut doc, &col, InsertTarget::Signature, &cached);
        assert_eq!(doc.signature.as_ref().unwrap().name_line, "MARGARETTE D. LEWIS");
        assert_eq!(doc.signature.as_ref().unwrap().title_or_office_line, "20 FW/CC");

        // 2. Dual Signature automatically puts junior (Capt) left and senior (Col) right
        apply_person_to_document(&mut doc, &capt, InsertTarget::DualSignature, &cached);
        assert_eq!(
            doc.dual_signature_left.as_ref().unwrap().name_line,
            "BESTIN D. BLUE"
        );
        assert_eq!(
            doc.signature.as_ref().unwrap().name_line,
            "MARGARETTE D. LEWIS"
        );

        // Switch to Official Memo and verify spelled-out Colonel on Signature
        doc.set_document_kind(DocumentKind::OfficialMemo, None);
        apply_person_to_document(&mut doc, &col, InsertTarget::Signature, &cached);
        assert_eq!(
            doc.signature.as_ref().unwrap().name_line,
            "MARGARETTE D. LEWIS, Colonel, USAF"
        );

        // 3. MEMORANDUM FOR replaces placeholder
        apply_person_to_document(&mut doc, &capt, InsertTarget::MemorandumFor, &cached);
        assert_eq!(doc.memorandum_for, vec!["79 FS/DO"]);

        // 4. ATTENTION:
        apply_person_to_document(&mut doc, &capt, InsertTarget::Attention, &cached);
        assert_eq!(doc.attention.as_deref(), Some("CAPT BLUE"));

        // 5. FROM:
        apply_person_to_document(&mut doc, &col, InsertTarget::From, &cached);
        assert_eq!(doc.from.as_ref().unwrap().org_symbol, "20 FW/CC");
        assert_eq!(
            doc.from.as_ref().unwrap().city_state_zip.as_deref(),
            Some("Shaw AFB SC  29152-5000")
        );

        // 6. cc:
        apply_person_to_document(&mut doc, &capt, InsertTarget::CourtesyCopy, &cached);
        assert_eq!(doc.courtesy_copies.len(), 1);
        assert_eq!(doc.courtesy_copies[0].recipient, "79 FS/DO");

        // 7. Contact Paragraph
        apply_person_to_document(&mut doc, &capt, InsertTarget::ContactParagraph, &cached);
        assert!(
            doc.paragraphs
                .last()
                .unwrap()
                .text
                .contains("Capt Bestin D. Blue")
        );
        assert!(doc.paragraphs.last().unwrap().text.contains("DSN 965-5555"));
        assert!(
            doc.paragraphs
                .last()
                .unwrap()
                .text
                .contains("bestin.blue@us.af.mil")
        );
    }

    #[test]
    fn unsaved_signature_detection_and_draft_extraction() {
        let now = Utc::now();
        let cached = vec![sample_person(
            "Bestin",
            "Blue",
            Rank::Capt,
            "79 FS/DO",
            true,
            1,
            Some(now),
        )];
        let mut doc = MfrDocument::new_mfr("Unsaved Sig Test");
        doc.signature = Some(cached[0].to_signature_block(doc.kind));
        assert!(!has_unsaved_signature_person(&doc, &cached));

        // Typing a new person into signature triggers "Save to People" pill
        doc.signature = Some(SignatureBlock {
            name_line: "JANE Q. PUBLIC, Colonel, USAF".into(),
            title_or_office_line: "Wing Commander".into(),
            organization_line: Some("20th Fighter Wing".into()),
            electronic_signed_stamp: false,
            person_id: None,
        });
        assert!(has_unsaved_signature_person(&doc, &cached));

        let draft = person_draft_from_signature(doc.signature.as_ref().unwrap(), None);
        assert_eq!(draft.first_name, "Jane");
        assert_eq!(draft.middle_initial, "Q");
        assert_eq!(draft.last_name, "Public");
        assert_eq!(draft.rank, Rank::Col);
        assert_eq!(draft.branch, Branch::USAF);
        assert_eq!(draft.duty_title, "Wing Commander");
        assert_eq!(draft.org_name, "20th Fighter Wing");
    }

    #[test]
    fn cac_certificate_populates_person_draft() {
        let now = Utc::now();
        let cert = SigningCertificate {
            id: "0123456789ABCDEF".into(),
            subject_cn: "BLUE.BESTIN.DAVID.1234567890".into(),
            issuer_cn: "DOD ID CA-70".into(),
            email: Some("bestin.blue@us.af.mil".into()),
            not_before: now - Duration::days(30),
            not_after: now + Duration::days(365),
            is_signing_cert: true,
            der_cert: vec![],
        };
        let draft = person_draft_from_cac_cert(&cert);
        assert_eq!(draft.first_name, "Bestin");
        assert_eq!(draft.middle_initial, "D");
        assert_eq!(draft.last_name, "Blue");
        assert_eq!(draft.email, "bestin.blue@us.af.mil");
    }

    #[test]
    fn indorsement_and_decision_targets_and_dual_swap() {
        let now = Utc::now();
        let capt = sample_person("Bestin", "Blue", Rank::Capt, "79 FS/DO", true, 2, Some(now));
        let col = sample_person("Margarette", "Lewis", Rank::Col, "20 FW/CC", false, 1, Some(now));
        let cached = vec![capt.clone(), col.clone()];

        let mut doc = MfrDocument::new_mfr("Multi-Sig Test");
        assert!(!swap_dual_signatures(&mut doc));

        apply_person_to_document(&mut doc, &col, InsertTarget::Signature, &cached);
        apply_person_to_document(&mut doc, &capt, InsertTarget::DualSignature, &cached);
        assert_eq!(doc.dual_signature_left.as_ref().unwrap().name_line, "BESTIN D. BLUE");
        assert_eq!(doc.signature.as_ref().unwrap().name_line, "MARGARETTE D. LEWIS");

        assert!(swap_dual_signatures(&mut doc));
        assert_eq!(doc.dual_signature_left.as_ref().unwrap().name_line, "MARGARETTE D. LEWIS");
        assert_eq!(doc.signature.as_ref().unwrap().name_line, "BESTIN D. BLUE");

        // Indorsement signature targeting
        let ind_id = Uuid::new_v4();
        doc.indorsements.push(mfr_core::IndorsementBlock {
            id: ind_id,
            number: 1,
            office_symbol: "20 FW/CC".into(),
            date: doc.date,
            memorandum_for: "9 AF/CC".into(),
            paragraphs: vec![Paragraph::new(0, "Concur.")],
            signature: None,
        });
        assert_eq!(InsertTarget::IndorsementSignature(0).display_label(), "1st Ind Sig");
        assert_eq!(InsertTarget::IndorsementSignature(1).display_label(), "2d Ind Sig");

        let msg = apply_person_to_document(&mut doc, &col, InsertTarget::IndorsementSignature(0), &cached);
        assert!(msg.contains("1st Ind"));
        assert_eq!(
            doc.indorsements[0].signature.as_ref().unwrap().name_line,
            "MARGARETTE D. LEWIS"
        );

        // DecisionSignature(id) targets matching slot gracefully
        let msg2 = apply_person_to_document(&mut doc, &capt, InsertTarget::DecisionSignature(ind_id), &cached);
        assert!(msg2.contains("1st Ind"));
        assert_eq!(
            doc.indorsements[0].signature.as_ref().unwrap().name_line,
            "BESTIN D. BLUE"
        );
    }

    #[test]
    fn has_unsaved_signature_person_checks_dual_and_indorsements() {
        let now = Utc::now();
        let cached = vec![sample_person("Bestin", "Blue", Rank::Capt, "79 FS/DO", true, 1, Some(now))];
        let mut doc = MfrDocument::new_mfr("Unsaved Multi-Sig");
        doc.signature = Some(cached[0].to_signature_block(doc.kind));
        assert!(!has_unsaved_signature_person(&doc, &cached));

        // Unsaved dual_signature_left triggers true
        doc.dual_signature_left = Some(SignatureBlock {
            name_line: "ALEX R. MERCER".into(),
            title_or_office_line: "79 FS/CC".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });
        assert!(has_unsaved_signature_person(&doc, &cached));

        // Clear dual_signature_left; unsaved indorsement signature triggers true
        doc.dual_signature_left = None;
        doc.indorsements.push(mfr_core::IndorsementBlock {
            id: Uuid::new_v4(),
            number: 1,
            office_symbol: "20 OG/CC".into(),
            date: doc.date,
            memorandum_for: "20 FW/CC".into(),
            paragraphs: vec![Paragraph::new(0, "Forwarded.")],
            signature: Some(SignatureBlock {
                name_line: "PATRICK J. STONE".into(),
                title_or_office_line: "20 OG/CC".into(),
                organization_line: None,
                electronic_signed_stamp: false,
                person_id: None,
            }),
        });
        assert!(has_unsaved_signature_person(&doc, &cached));
    }

    #[test]
    fn explicit_left_and_right_signature_targets_never_clobber_each_other() {
        let now = Utc::now();
        let capt = sample_person("Bestin", "Blue", Rank::Capt, "79 FS/DO", true, 2, Some(now));
        let col = sample_person("Margarette", "Lewis", Rank::Col, "20 FW/CC", false, 1, Some(now));
        let maj = sample_person("Jordan", "Vance", Rank::Maj, "20 CS/CC", false, 1, Some(now));
        let cached = vec![capt.clone(), col.clone(), maj.clone()];

        let mut doc = MfrDocument::new_mfr("Explicit Slot Assignment");
        doc.kind = mfr_core::DocumentKind::OfficialMemo;
        // Set Right first to Capt (junior)
        apply_person_to_document(&mut doc, &capt, InsertTarget::Signature, &cached);
        assert!(doc.signature.as_ref().unwrap().name_line.starts_with("BESTIN D. BLUE"));
        assert!(doc.dual_signature_left.is_none());

        // Set Left to Col (senior) — MUST NOT silently swap or clobber doc.signature!
        apply_person_to_document(&mut doc, &col, InsertTarget::DualSignature, &cached);
        assert!(doc.dual_signature_left.as_ref().unwrap().name_line.starts_with("MARGARETTE D. LEWIS"));
        assert!(doc.signature.as_ref().unwrap().name_line.starts_with("BESTIN D. BLUE"));

        // Update Right to Maj — MUST NOT touch doc.dual_signature_left!
        apply_person_to_document(&mut doc, &maj, InsertTarget::Signature, &cached);
        assert!(doc.signature.as_ref().unwrap().name_line.starts_with("JORDAN D. VANCE"));
        assert!(doc.dual_signature_left.as_ref().unwrap().name_line.starts_with("MARGARETTE D. LEWIS"));

        // Set Left when Right is None — MUST NOT write into doc.signature!
        doc.signature = None;
        doc.dual_signature_left = None;
        apply_person_to_document(&mut doc, &capt, InsertTarget::DualSignature, &cached);
        assert!(doc.dual_signature_left.as_ref().unwrap().name_line.starts_with("BESTIN D. BLUE"));
        assert!(doc.signature.is_none());
    }
}
