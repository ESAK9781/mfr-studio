use std::cmp::Ordering;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::document::{DocumentKind, OriginAddress, SignatureBlock};

/// Military and civilian grades with AFH 33-337 signature-block rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Rank {
    // Enlisted (E-1 to E-9)
    AB,
    Amn,
    A1C,
    SrA,
    SSgt,
    TSgt,
    MSgt,
    SMSgt,
    CMSgt,
    // USAF Academy cadets (Cadet Fourth Class = freshman .. Cadet First Class = senior)
    C4C,
    C3C,
    C2C,
    C1C,
    // Officer (O-1 to O-10)
    SecondLt,
    FirstLt,
    Capt,
    Maj,
    LtCol,
    Col,
    BrigGen,
    MajGen,
    LtGen,
    Gen,
    // Civilian
    Gs(u8),
    Ses,
    Civilian,
}

impl Rank {
    /// Standard abbreviated rank (used in text, `ATTENTION:`, and below-O6 signature blocks).
    pub fn abbreviation(&self) -> String {
        match self {
            Self::AB => "AB".into(),
            Self::Amn => "Amn".into(),
            Self::A1C => "A1C".into(),
            Self::SrA => "SrA".into(),
            Self::SSgt => "SSgt".into(),
            Self::TSgt => "TSgt".into(),
            Self::MSgt => "MSgt".into(),
            Self::SMSgt => "SMSgt".into(),
            Self::CMSgt => "CMSgt".into(),
            Self::C4C => "C4C".into(),
            Self::C3C => "C3C".into(),
            Self::C2C => "C2C".into(),
            Self::C1C => "C1C".into(),
            Self::SecondLt => "2d Lt".into(),
            Self::FirstLt => "1st Lt".into(),
            Self::Capt => "Capt".into(),
            Self::Maj => "Maj".into(),
            Self::LtCol => "Lt Col".into(),
            Self::Col => "Col".into(),
            Self::BrigGen => "Brig Gen".into(),
            Self::MajGen => "Maj Gen".into(),
            Self::LtGen => "Lt Gen".into(),
            Self::Gen => "Gen".into(),
            Self::Gs(grade) => format!("GS-{grade:02}"),
            Self::Ses => "SES".into(),
            Self::Civilian => "Civ".into(),
        }
    }

    /// Rank formatted for Official Memorandum signature blocks per AFH 33-337 p. 170:
    /// Colonels and General Officers are NEVER abbreviated.
    pub fn signature_block_display(&self) -> String {
        match self {
            Self::Col => "Colonel".into(),
            Self::BrigGen => "Brigadier General".into(),
            Self::MajGen => "Major General".into(),
            Self::LtGen => "Lieutenant General".into(),
            Self::Gen => "General".into(),
            other => other.abbreviation(),
        }
    }

    pub fn must_spell_out_in_signature(&self) -> bool {
        matches!(
            self,
            Self::Col | Self::BrigGen | Self::MajGen | Self::LtGen | Self::Gen
        )
    }

    /// Parses a free-form rank string (abbreviation, full title, or paygrade) into a known [`Rank`].
    pub fn parse(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        let normalized: String = trimmed
            .to_lowercase()
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '.' && *c != '-')
            .collect();
        match normalized.as_str() {
            "ab" | "airmanbasic" | "e1" => Some(Self::AB),
            "amn" | "airman" | "e2" => Some(Self::Amn),
            "a1c" | "airmanfirstclass" | "e3" => Some(Self::A1C),
            "sra" | "seniorairman" | "e4" => Some(Self::SrA),
            "ssgt" | "staffsergeant" | "e5" => Some(Self::SSgt),
            "tsgt" | "technicalsergeant" | "e6" => Some(Self::TSgt),
            "msgt" | "mastersergeant" | "e7" => Some(Self::MSgt),
            "smsgt" | "seniormastersergeant" | "e8" => Some(Self::SMSgt),
            "cmsgt" | "chiefmastersergeant" | "e9" => Some(Self::CMSgt),
            "c4c" | "cadetfourthclass" | "fourthclasscadet" | "doolie" => Some(Self::C4C),
            "c3c" | "cadetthirdclass" | "thirdclasscadet" => Some(Self::C3C),
            "c2c" | "cadetsecondclass" | "secondclasscadet" => Some(Self::C2C),
            "c1c" | "cadetfirstclass" | "firstclasscadet" | "firstie" => Some(Self::C1C),
            "2dlt" | "2ndlt" | "2lt" | "secondlieutenant" | "o1" => Some(Self::SecondLt),
            "1stlt" | "1lt" | "firstlieutenant" | "o2" => Some(Self::FirstLt),
            "capt" | "cpt" | "captain" | "o3" => Some(Self::Capt),
            "maj" | "major" | "o4" => Some(Self::Maj),
            "ltcol" | "ltc" | "lieutenantcolonel" | "o5" => Some(Self::LtCol),
            "col" | "colonel" | "o6" => Some(Self::Col),
            "briggen" | "bg" | "brigadiergeneral" | "o7" => Some(Self::BrigGen),
            "majgen" | "mg" | "majorgeneral" | "o8" => Some(Self::MajGen),
            "ltgen" | "ltg" | "lieutenantgeneral" | "o9" => Some(Self::LtGen),
            "gen" | "general" | "o10" => Some(Self::Gen),
            "ses" | "seniorexecutiveservice" => Some(Self::Ses),
            "civ" | "civilian" | "daf" => Some(Self::Civilian),
            other => {
                if let Some(num) = other.strip_prefix("gs")
                    && let Ok(grade) = num.parse::<u8>()
                    && (1..=15).contains(&grade)
                {
                    return Some(Self::Gs(grade));
                }
                None
            }
        }
    }

    /// Protocol/paygrade precedence score aligned with DoD/USAF equivalency
    /// (AFI 34-1201 / AFH 33-337 p. 170 dual-signature ordering).
    ///
    /// Higher values indicate senior precedence.
    pub fn paygrade_precedence(&self) -> u16 {
        match self {
            Self::Civilian => 0,
            Self::AB => 10,
            Self::Amn => 20,
            Self::A1C => 30,
            Self::SrA => 40,
            Self::SSgt => 50,
            Self::TSgt => 60,
            Self::MSgt => 70,
            Self::SMSgt => 80,
            Self::CMSgt => 90,
            // Cadets rank below second lieutenants and above enlisted members.
            Self::C4C => 91,
            Self::C3C => 92,
            Self::C2C => 93,
            Self::C1C => 94,
            Self::SecondLt => 100,
            Self::FirstLt => 110,
            Self::Capt => 120,
            Self::Maj => 130,
            Self::LtCol => 140,
            Self::Col => 150,
            Self::BrigGen => 160,
            Self::MajGen => 170,
            Self::LtGen => 180,
            Self::Gen => 190,
            Self::Gs(grade) => match *grade {
                0 => 0,
                1 => 10,
                2 => 20,
                3 => 30,
                4 => 40,
                5 => 50,
                6 => 60,
                7 => 70,
                8 => 80,
                9 => 100,
                10 => 105,
                11 => 110,
                12 => 120,
                13 => 130,
                14 => 140,
                15 => 150,
                other => 150 + u16::from((other - 15).min(9)),
            },
            Self::Ses => 160,
        }
    }

    /// Deterministic tiebreaker key so `Ord` strictly agrees with `Eq`.
    fn variant_sort_key(&self) -> (u8, u8) {
        match self {
            Self::Civilian => (0, 0),
            Self::Gs(g) => (1, *g),
            Self::Ses => (2, 0),
            Self::AB => (10, 1),
            Self::Amn => (10, 2),
            Self::A1C => (10, 3),
            Self::SrA => (10, 4),
            Self::SSgt => (10, 5),
            Self::TSgt => (10, 6),
            Self::MSgt => (10, 7),
            Self::SMSgt => (10, 8),
            Self::CMSgt => (10, 9),
            Self::C4C => (15, 1),
            Self::C3C => (15, 2),
            Self::C2C => (15, 3),
            Self::C1C => (15, 4),
            Self::SecondLt => (20, 1),
            Self::FirstLt => (20, 2),
            Self::Capt => (20, 3),
            Self::Maj => (20, 4),
            Self::LtCol => (20, 5),
            Self::Col => (20, 6),
            Self::BrigGen => (20, 7),
            Self::MajGen => (20, 8),
            Self::LtGen => (20, 9),
            Self::Gen => (20, 10),
        }
    }
}

impl Rank {
    /// `true` for USAF Academy cadet grades (`C4C` .. `C1C`).
    pub fn is_cadet(&self) -> bool {
        matches!(self, Self::C4C | Self::C3C | Self::C2C | Self::C1C)
    }
}

impl Ord for Rank {
    fn cmp(&self, other: &Self) -> Ordering {
        self.paygrade_precedence()
            .cmp(&other.paygrade_precedence())
            .then_with(|| self.variant_sort_key().cmp(&other.variant_sort_key()))
    }
}

impl PartialOrd for Rank {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Branch {
    USAF,
    USSF,
    USAFR,
    ANG,
    DAF,
    USA,
    USN,
    USMC,
    USCG,
}

impl Branch {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::USAF => "USAF",
            Self::USSF => "USSF",
            Self::USAFR => "USAFR",
            Self::ANG => "ANG",
            Self::DAF => "DAF",
            Self::USA => "USA",
            Self::USN => "USN",
            Self::USMC => "USMC",
            Self::USCG => "USCG",
        }
    }
}

/// Cached personnel entry for instant insertion of signature blocks, headers, and contact info.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonRecord {
    pub id: Uuid,
    pub first_name: String,
    pub middle_initial: Option<String>,
    pub last_name: String,
    pub suffix: Option<String>,
    pub rank: Rank,
    /// Optional free-form rank string when the user enters a custom rank outside [`Rank`]
    /// (e.g., `Spc4`, `NH-03`, `CW3`, `LCDR`, `CTR`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_rank: Option<String>,
    pub branch: Branch,
    /// Permitted medical/chaplain corps designators (e.g., `MSC`, `DC`, `NC`, `MC`).
    pub credentials: Option<String>,
    pub duty_title: String,
    pub org_symbol: String,
    pub org_name: Option<String>,
    pub street_address: Option<String>,
    pub city_state_zip: Option<String>,
    pub dsn_phone: Option<String>,
    pub comm_phone: Option<String>,
    pub email: Option<String>,
    pub is_default_author: bool,
    pub use_count: u32,
    pub last_used_at: Option<DateTime<Utc>>,
}

impl PersonRecord {
    /// Uppercase signature name, e.g., `MARGARETTE S. LEWIS` or `MARTEL R. WESTHALLER III`.
    pub fn uppercase_full_name(&self) -> String {
        let mut parts = vec![self.first_name.trim().to_uppercase()];
        if let Some(mi) = &self.middle_initial {
            let trimmed = mi.trim().trim_end_matches('.');
            if !trimmed.is_empty() {
                parts.push(format!("{}.", trimmed.to_uppercase()));
            }
        }
        parts.push(self.last_name.trim().to_uppercase());
        if let Some(suffix) = &self.suffix {
            let trimmed = suffix.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_uppercase());
            }
        }
        parts.join(" ")
    }

    /// Standard mixed-case full name for body text and contact paragraphs,
    /// e.g., `Margarette S. Lewis` or `Martel R. Westhaller III`.
    pub fn display_full_name(&self) -> String {
        let mut parts = Vec::new();
        let first = self.first_name.trim();
        if !first.is_empty() {
            parts.push(first.to_string());
        }
        if let Some(mi) = &self.middle_initial {
            let trimmed = mi.trim().trim_end_matches('.');
            if !trimmed.is_empty() {
                parts.push(format!("{}.", trimmed.to_uppercase()));
            }
        }
        let last = self.last_name.trim();
        if !last.is_empty() {
            parts.push(last.to_string());
        }
        if let Some(suffix) = &self.suffix {
            let trimmed = suffix.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
        }
        parts.join(" ")
    }

    /// Returns the display rank string (custom free-form rank if set, otherwise standard abbreviation).
    pub fn rank_abbreviation(&self) -> String {
        if let Some(custom) = self.custom_rank.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return custom.to_string();
        }
        self.rank.abbreviation()
    }

    /// Returns the rank formatted for Official Memorandum signature blocks (custom free-form rank
    /// if set, otherwise AFH 33-337 signature display with Colonels/Generals spelled out).
    pub fn rank_signature_display(&self) -> String {
        if let Some(custom) = self.custom_rank.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return custom.to_string();
        }
        self.rank.signature_block_display()
    }

    /// Abbreviated rank plus full name for prose/contact references,
    /// e.g., `Col Margarette S. Lewis` or `Capt Bestin D. Blue`.
    pub fn display_rank_and_name(&self) -> String {
        let name = self.display_full_name();
        if name.is_empty() {
            return String::new();
        }
        if let Some(custom) = self.custom_rank.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return format!("{custom} {name}");
        }
        match self.rank {
            Rank::Civilian => name,
            rank => format!("{} {name}", rank.abbreviation()),
        }
    }

    /// Builds a `FROM:` [`OriginAddress`] from this person's organizational details.
    pub fn to_origin_address(&self) -> OriginAddress {
        let org_symbol = {
            let trimmed = self.org_symbol.trim();
            if trimmed.is_empty() {
                "ORG/SYMBOL".to_string()
            } else {
                trimmed.to_uppercase()
            }
        };
        OriginAddress {
            org_symbol,
            street_address: self
                .street_address
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            city_state_zip: self
                .city_state_zip
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        }
    }

    /// Generates an AFH 33-337 compliant [`SignatureBlock`] tailored to the target [`DocumentKind`].
    pub fn to_signature_block(&self, kind: DocumentKind) -> SignatureBlock {
        match kind {
            DocumentKind::MfrSeparatePage
            | DocumentKind::MfrExplanatoryNote
            | DocumentKind::MfrCompactNote => SignatureBlock {
                name_line: self.uppercase_full_name(),
                title_or_office_line: self.org_symbol.to_uppercase(),
                organization_line: None,
                electronic_signed_stamp: false,
                person_id: Some(self.id),
            },
            DocumentKind::OfficialMemo
            | DocumentKind::InTurnMemo
            | DocumentKind::IndorsementMemo
            | DocumentKind::DecisionMemo => {
                // Civilians sign with grade and "DAF" (AFH 33-337 p. 170): `GS-15, DAF`.
                let civilian = matches!(self.rank, Rank::Gs(_) | Rank::Ses | Rank::Civilian);
                let air_force = matches!(
                    self.branch,
                    Branch::USAF | Branch::USSF | Branch::USAFR | Branch::ANG | Branch::DAF
                );
                let service = if civilian && air_force {
                    Branch::DAF.as_str()
                } else {
                    self.branch.as_str()
                };
                let mut name_line = if let Some(custom) = self
                    .custom_rank
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    format!("{}, {custom}, {service}", self.uppercase_full_name())
                } else {
                    match self.rank {
                        // An ungraded civilian has no grade to show: `JANE A. DOE, DAF`.
                        Rank::Civilian => format!("{}, {service}", self.uppercase_full_name()),
                        rank => format!(
                            "{}, {}, {service}",
                            self.uppercase_full_name(),
                            rank.signature_block_display()
                        ),
                    }
                };
                if let Some(cred) = &self.credentials {
                    let trimmed = cred.trim();
                    if !trimmed.is_empty() {
                        name_line.push_str(", ");
                        name_line.push_str(&trimmed.to_uppercase());
                    }
                }
                SignatureBlock {
                    name_line,
                    title_or_office_line: self.duty_title.clone(),
                    organization_line: self.org_name.clone(),
                    electronic_signed_stamp: false,
                    person_id: Some(self.id),
                }
            }
        }
    }
}

/// Orders two signers for a dual-signature block per AFH 33-337 p. 170:
/// junior ranking official on the left margin, senior ranking official on the right (`4.5"`).
///
/// When both signers hold equal protocol precedence, preserves the input order `(a, b)`.
pub fn order_dual_signatures<'a>(
    a: &'a PersonRecord,
    b: &'a PersonRecord,
) -> (&'a PersonRecord, &'a PersonRecord) {
    if a.rank.paygrade_precedence() <= b.rank.paygrade_precedence() {
        (a, b)
    } else {
        (b, a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person_with_rank(first: &str, last: &str, rank: Rank) -> PersonRecord {
        PersonRecord {
            id: Uuid::new_v4(),
            first_name: first.into(),
            middle_initial: Some("S".into()),
            last_name: last.into(),
            suffix: None,
            rank,
            custom_rank: None,
            branch: Branch::USAF,
            credentials: None,
            duty_title: "Commander".into(),
            org_symbol: "20 FW/CC".into(),
            org_name: None,
            street_address: None,
            city_state_zip: None,
            dsn_phone: None,
            comm_phone: None,
            email: None,
            is_default_author: false,
            use_count: 0,
            last_used_at: None,
        }
    }

    fn sample_colonel() -> PersonRecord {
        person_with_rank("Margarette", "Lewis", Rank::Col)
    }

    #[test]
    fn civilian_signature_uses_grade_and_daf() {
        // AFH 33-337 p. 171 example: `ELLEN C. CAMPANA, GS-15, DAF`.
        let mut civ = person_with_rank("Ellen", "Campana", Rank::Gs(15));
        civ.middle_initial = Some("C".into());
        let sig = civ.to_signature_block(DocumentKind::OfficialMemo);
        assert_eq!(sig.name_line, "ELLEN C. CAMPANA, GS-15, DAF");

        civ.rank = Rank::Civilian;
        let sig = civ.to_signature_block(DocumentKind::OfficialMemo);
        assert_eq!(sig.name_line, "ELLEN C. CAMPANA, DAF");

        // Other services' civilians keep their own department.
        civ.rank = Rank::Gs(13);
        civ.branch = Branch::USA;
        let sig = civ.to_signature_block(DocumentKind::OfficialMemo);
        assert_eq!(sig.name_line, "ELLEN C. CAMPANA, GS-13, USA");
    }

    #[test]
    fn official_memo_spells_out_colonel() {
        let sig = sample_colonel().to_signature_block(DocumentKind::OfficialMemo);
        assert_eq!(sig.name_line, "MARGARETTE S. LEWIS, Colonel, USAF");
        assert_eq!(sig.title_or_office_line, "Commander");
    }

    #[test]
    fn mfr_uses_modified_two_line_signature_block() {
        let sig = sample_colonel().to_signature_block(DocumentKind::MfrSeparatePage);
        assert_eq!(sig.name_line, "MARGARETTE S. LEWIS");
        assert_eq!(sig.title_or_office_line, "20 FW/CC");
    }

    #[test]
    fn dual_signature_orders_junior_left_senior_right() {
        let col = person_with_rank("Margarette", "Lewis", Rank::Col);
        let capt = person_with_rank("Bestin", "Blue", Rank::Capt);

        let (left, right) = order_dual_signatures(&col, &capt);
        assert_eq!(left.id, capt.id);
        assert_eq!(right.id, col.id);

        let (left2, right2) = order_dual_signatures(&capt, &col);
        assert_eq!(left2.id, capt.id);
        assert_eq!(right2.id, col.id);
    }

    #[test]
    fn dual_signature_handles_enlisted_officer_and_civilian_equivalents() {
        let cmsgt = person_with_rank("Alex", "Chief", Rank::CMSgt);
        let col = person_with_rank("Margarette", "Lewis", Rank::Col);
        let (left, right) = order_dual_signatures(&col, &cmsgt);
        assert_eq!(left.id, cmsgt.id);
        assert_eq!(right.id, col.id);

        let gs12 = person_with_rank("Jordan", "Smith", Rank::Gs(12));
        let ltcol = person_with_rank("Pat", "Taylor", Rank::LtCol);
        let (left, right) = order_dual_signatures(&ltcol, &gs12);
        assert_eq!(left.id, gs12.id);
        assert_eq!(right.id, ltcol.id);

        let ses = person_with_rank("Morgan", "Director", Rank::Ses);
        let (left, right) = order_dual_signatures(&ses, &col);
        assert_eq!(left.id, col.id);
        assert_eq!(right.id, ses.id);

        let civ = person_with_rank("Casey", "Analyst", Rank::Civilian);
        let (left, right) = order_dual_signatures(&col, &civ);
        assert_eq!(left.id, civ.id);
        assert_eq!(right.id, col.id);
    }

    #[test]
    fn dual_signature_preserves_order_on_equal_precedence() {
        let col_a = person_with_rank("Alice", "Alpha", Rank::Col);
        let col_b = person_with_rank("Bob", "Bravo", Rank::Col);

        let (left, right) = order_dual_signatures(&col_a, &col_b);
        assert_eq!(left.id, col_a.id);
        assert_eq!(right.id, col_b.id);
    }

    #[test]
    fn rank_ord_agrees_with_paygrade_precedence() {
        assert!(Rank::Civilian < Rank::AB);
        assert!(Rank::AB < Rank::CMSgt);
        assert!(Rank::CMSgt < Rank::SecondLt);
        assert!(Rank::Capt < Rank::Col);
        assert!(Rank::Gs(12) < Rank::LtCol);
        assert!(Rank::Col < Rank::Ses);
        assert!(Rank::Ses < Rank::MajGen);
        assert!(Rank::BrigGen < Rank::Gen);
    }

    #[test]
    fn parse_rank_handles_abbreviations_full_titles_and_gs() {
        assert_eq!(Rank::parse("Capt"), Some(Rank::Capt));
        assert_eq!(Rank::parse("lt col"), Some(Rank::LtCol));
        assert_eq!(Rank::parse("Colonel"), Some(Rank::Col));
        assert_eq!(Rank::parse("Brig Gen"), Some(Rank::BrigGen));
        assert_eq!(Rank::parse("2d Lt"), Some(Rank::SecondLt));
        assert_eq!(Rank::parse("2nd Lt"), Some(Rank::SecondLt));
        assert_eq!(Rank::parse("GS-13"), Some(Rank::Gs(13)));
        assert_eq!(Rank::parse("gs15"), Some(Rank::Gs(15)));
        assert_eq!(Rank::parse("MSgt"), Some(Rank::MSgt));
        assert_eq!(Rank::parse("SES"), Some(Rank::Ses));
        assert_eq!(Rank::parse("NH-03"), None);
        assert_eq!(Rank::parse(""), None);
    }

    #[test]
    fn custom_rank_renders_in_signature_and_display() {
        let mut p = person_with_rank("Alex", "Rivera", Rank::Civilian);
        p.custom_rank = Some("NH-03".into());
        assert_eq!(p.rank_abbreviation(), "NH-03");
        assert_eq!(p.rank_signature_display(), "NH-03");
        assert_eq!(p.display_rank_and_name(), "NH-03 Alex S. Rivera");
        let sig = p.to_signature_block(DocumentKind::OfficialMemo);
        // AFH 33-337 p. 170: Air Force civilians sign with `DAF`, even with a custom grade.
        assert_eq!(sig.name_line, "ALEX S. RIVERA, NH-03, DAF");

        // A military member with a custom rank keeps their own service.
        let mut m = person_with_rank("Sam", "Lee", Rank::Capt);
        m.custom_rank = Some("Capt (sel)".into());
        let sig = m.to_signature_block(DocumentKind::OfficialMemo);
        assert_eq!(sig.name_line, "SAM S. LEE, Capt (sel), USAF");
    }
}
