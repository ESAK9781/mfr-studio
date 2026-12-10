use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::document::{DocumentKind, SignatureBlock};

/// Military and civilian grades with AFH 33-337 signature-block rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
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
            | DocumentKind::IndorsementMemo => {
                let mut name_line = format!(
                    "{}, {}, {}",
                    self.uppercase_full_name(),
                    self.rank.signature_block_display(),
                    self.branch.as_str()
                );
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_colonel() -> PersonRecord {
        PersonRecord {
            id: Uuid::new_v4(),
            first_name: "Margarette".into(),
            middle_initial: Some("S".into()),
            last_name: "Lewis".into(),
            suffix: None,
            rank: Rank::Col,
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
}
