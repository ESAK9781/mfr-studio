//! U.S. Air Force Academy cadet presets: the 40 Cadet Wing squadrons (number, nickname, and
//! squadron patch), cadet class year -> cadet grade, and a ready-made cadet profile.
//!
//! Squadron patches are the official images published at
//! <https://www.usafa.edu/military/squadrons/>, downscaled to 300×300 px (1" at 300 dpi) and
//! packaged in `assets/usafa_squadrons/`. They are referenced from
//! `LetterheadConfig::unit_seal_path` by a built-in key (`builtin:usafa/cs04`) that
//! [`crate::SealImage::load`] resolves without touching the filesystem, so they also work in
//! the browser build.

use chrono::{Datelike, NaiveDate, Utc};
use uuid::Uuid;

use crate::person::{Branch, PersonRecord, Rank};

/// Second letterhead line for USAF Academy correspondence.
pub const USAFA_ORGANIZATION_LINE: &str = "UNITED STATES AIR FORCE ACADEMY";
/// `FROM:` city line for USAF Academy correspondence (AFH 33-337 p. 166: no comma, two spaces
/// before the ZIP code).
pub const USAFA_CITY_STATE_ZIP: &str = "USAF Academy CO  80840";

/// Prefix of built-in seal keys stored in `LetterheadConfig::unit_seal_path`.
const SEAL_KEY_PREFIX: &str = "builtin:usafa/cs";

/// One of the 40 cadet squadrons of the USAFA Cadet Wing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CadetSquadron {
    pub number: u8,
    pub nickname: &'static str,
}

/// All 40 cadet squadrons, in order (`CADET_SQUADRONS[n - 1]` is squadron `n`).
pub const CADET_SQUADRONS: [CadetSquadron; 40] = [
    CadetSquadron { number: 1, nickname: "Mighty Mach One" },
    CadetSquadron { number: 2, nickname: "Deuce" },
    CadetSquadron { number: 3, nickname: "Dogs of War" },
    CadetSquadron { number: 4, nickname: "Fightin' Fourth" },
    CadetSquadron { number: 5, nickname: "Wolfpack" },
    CadetSquadron { number: 6, nickname: "Bull Six" },
    CadetSquadron { number: 7, nickname: "Shadow Seven" },
    CadetSquadron { number: 8, nickname: "Eagle Eight" },
    CadetSquadron { number: 9, nickname: "Viking Nine" },
    CadetSquadron { number: 10, nickname: "Tiger Ten" },
    CadetSquadron { number: 11, nickname: "Rebeleven" },
    CadetSquadron { number: 12, nickname: "Dirty Dozen" },
    CadetSquadron { number: 13, nickname: "Bulldawgs" },
    CadetSquadron { number: 14, nickname: "Cobras" },
    CadetSquadron { number: 15, nickname: "War Eagles" },
    CadetSquadron { number: 16, nickname: "Chicken Hawks" },
    CadetSquadron { number: 17, nickname: "Stalag 17" },
    CadetSquadron { number: 18, nickname: "Nightriders" },
    CadetSquadron { number: 19, nickname: "Starship 19" },
    CadetSquadron { number: 20, nickname: "Red Tails" },
    CadetSquadron { number: 21, nickname: "Blackjacks" },
    CadetSquadron { number: 22, nickname: "Raptors" },
    CadetSquadron { number: 23, nickname: "Barnstormers" },
    CadetSquadron { number: 24, nickname: "Phantoms" },
    CadetSquadron { number: 25, nickname: "Redeye" },
    CadetSquadron { number: 26, nickname: "Barons" },
    CadetSquadron { number: 27, nickname: "Thunderbirds" },
    CadetSquadron { number: 28, nickname: "Blackbirds" },
    CadetSquadron { number: 29, nickname: "Black Panthers" },
    CadetSquadron { number: 30, nickname: "Knights of Thirty" },
    CadetSquadron { number: 31, nickname: "Grim Reapers" },
    CadetSquadron { number: 32, nickname: "Road Runners" },
    CadetSquadron { number: 33, nickname: "King Ratz" },
    CadetSquadron { number: 34, nickname: "Loose Hawgs" },
    CadetSquadron { number: 35, nickname: "Wild Weasels" },
    CadetSquadron { number: 36, nickname: "Pink Panthers" },
    CadetSquadron { number: 37, nickname: "Animalistic Skyraiders" },
    CadetSquadron { number: 38, nickname: "All-Stars" },
    CadetSquadron { number: 39, nickname: "Jedi Knights" },
    CadetSquadron { number: 40, nickname: "Warhawks" },
];

static PATCHES: [&[u8]; 40] = [
    include_bytes!("../../../assets/usafa_squadrons/cs01.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs02.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs03.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs04.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs05.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs06.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs07.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs08.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs09.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs10.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs11.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs12.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs13.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs14.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs15.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs16.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs17.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs18.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs19.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs20.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs21.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs22.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs23.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs24.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs25.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs26.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs27.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs28.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs29.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs30.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs31.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs32.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs33.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs34.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs35.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs36.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs37.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs38.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs39.jpg"),
    include_bytes!("../../../assets/usafa_squadrons/cs40.jpg"),
];

impl CadetSquadron {
    /// Squadron `number` (1..=40).
    pub fn get(number: u8) -> Option<&'static CadetSquadron> {
        CADET_SQUADRONS.get(usize::from(number).checked_sub(1)?)
    }

    /// Finds a squadron from user input: `4`, `04`, `CS-04`, `CS4`, or a nickname (`Wolfpack`).
    pub fn find(query: &str) -> Option<&'static CadetSquadron> {
        let q = query.trim();
        let digits = q
            .trim_start_matches(|c: char| c.is_ascii_alphabetic() || c == '-' || c == ' ')
            .trim();
        if let Ok(n) = digits.parse::<u8>() {
            return Self::get(n);
        }
        let squash = |s: &str| {
            s.chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_lowercase()
        };
        let q = squash(q);
        if q.is_empty() {
            return None;
        }
        CADET_SQUADRONS.iter().find(|s| squash(s.nickname) == q)
    }

    /// Office symbol, e.g. `CS-04`.
    pub fn office_symbol(&self) -> String {
        format!("CS-{:02}", self.number)
    }

    /// Organization name, e.g. `Cadet Squadron 04`.
    pub fn name(&self) -> String {
        format!("Cadet Squadron {:02}", self.number)
    }

    /// Built-in seal key for `LetterheadConfig::unit_seal_path`, e.g. `builtin:usafa/cs04`.
    pub fn seal_key(&self) -> String {
        format!("{SEAL_KEY_PREFIX}{:02}", self.number)
    }

    /// The squadron patch (300×300 JPEG).
    pub fn patch_jpeg(&self) -> &'static [u8] {
        PATCHES[usize::from(self.number - 1)]
    }

    /// The squadron a built-in seal key refers to.
    pub fn from_seal_key(key: &str) -> Option<&'static CadetSquadron> {
        let n = key.trim().strip_prefix(SEAL_KEY_PREFIX)?.parse::<u8>().ok()?;
        Self::get(n)
    }
}

/// Encoded bytes of a built-in seal key (`builtin:usafa/cs04`), if `key` is one.
pub fn builtin_seal_bytes(key: &str) -> Option<&'static [u8]> {
    CadetSquadron::from_seal_key(key).map(CadetSquadron::patch_jpeg)
}

/// Human-readable label for a built-in seal key (`CS-04 Fightin' Fourth patch`).
pub fn builtin_seal_label(key: &str) -> Option<String> {
    CadetSquadron::from_seal_key(key)
        .map(|s| format!("{} {} patch", s.office_symbol(), s.nickname))
}

/// Graduation year of the academic year containing `today` (USAFA graduates in late May, so
/// June starts the next academic year).
fn graduating_class(today: NaiveDate) -> i32 {
    if today.month() >= 6 { today.year() + 1 } else { today.year() }
}

/// Cadet grade of the class graduating in `class_year` on `today`: the graduating class is
/// `C1C` (firsties), then `C2C`, `C3C`, and `C4C` (fourth-class cadets). `None` for a class
/// that has already graduated or has not yet entered.
pub fn cadet_grade(class_year: i32, today: NaiveDate) -> Option<Rank> {
    match class_year - graduating_class(today) {
        0 => Some(Rank::C1C),
        1 => Some(Rank::C2C),
        2 => Some(Rank::C3C),
        3 => Some(Rank::C4C),
        _ => None,
    }
}

/// The four classes currently at the Academy on `today`, senior first: `[(2027, C1C), ...]`.
pub fn current_cadet_classes(today: NaiveDate) -> [(i32, Rank); 4] {
    let senior = graduating_class(today);
    [
        (senior, Rank::C1C),
        (senior + 1, Rank::C2C),
        (senior + 2, Rank::C3C),
        (senior + 3, Rank::C4C),
    ]
}

/// What a cadet enters in the setup wizard; everything else is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CadetProfile {
    pub first_name: String,
    pub middle_initial: Option<String>,
    pub last_name: String,
    /// Graduation year (`2028`); determines the cadet grade.
    pub class_year: i32,
    /// Squadron number (1..=40).
    pub squadron: u8,
    pub email: Option<String>,
    pub phone: Option<String>,
}

impl CadetProfile {
    /// The cadet's default-author record: cadet grade from the class year, USAF, duty title
    /// `Cadet`, office symbol `CS-NN`, organization `Cadet Squadron NN`, and the USAF Academy
    /// city line. `None` when the class or squadron is not valid on `today`.
    pub fn to_person(&self, today: NaiveDate) -> Option<PersonRecord> {
        let rank = cadet_grade(self.class_year, today)?;
        let squadron = CadetSquadron::get(self.squadron)?;
        let opt = |v: &Option<String>| {
            v.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
        };
        Some(PersonRecord {
            id: Uuid::new_v4(),
            first_name: self.first_name.trim().to_string(),
            middle_initial: opt(&self.middle_initial),
            last_name: self.last_name.trim().to_string(),
            suffix: None,
            rank,
            custom_rank: None,
            branch: Branch::USAF,
            credentials: None,
            duty_title: "Cadet".to_string(),
            org_symbol: squadron.office_symbol(),
            org_name: Some(squadron.name()),
            street_address: None,
            city_state_zip: Some(USAFA_CITY_STATE_ZIP.to_string()),
            dsn_phone: None,
            comm_phone: opt(&self.phone),
            email: opt(&self.email),
            is_default_author: true,
            use_count: 0,
            last_used_at: Some(Utc::now()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DocumentKind, SealFormat, SealImage};

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn forty_squadrons_with_valid_patches() {
        for (i, sq) in CADET_SQUADRONS.iter().enumerate() {
            assert_eq!(usize::from(sq.number), i + 1);
            let img = SealImage::load(&sq.seal_key()).expect("patch loads");
            assert_eq!(img.format, SealFormat::Jpeg);
            assert_eq!((img.width, img.height), (300, 300));
        }
        assert_eq!(CadetSquadron::get(4).unwrap().nickname, "Fightin' Fourth");
        assert!(CadetSquadron::get(0).is_none() && CadetSquadron::get(41).is_none());
    }

    #[test]
    fn squadron_lookup_and_keys() {
        for q in ["4", "04", "CS-04", "cs4", "CS 04", "fightin fourth"] {
            assert_eq!(CadetSquadron::find(q).map(|s| s.number), Some(4), "{q}");
        }
        assert_eq!(CadetSquadron::find("wolfpack").map(|s| s.number), Some(5));
        assert!(CadetSquadron::find("41").is_none() && CadetSquadron::find("").is_none());
        let sq = CadetSquadron::get(21).unwrap();
        assert_eq!(sq.office_symbol(), "CS-21");
        assert_eq!(sq.name(), "Cadet Squadron 21");
        assert_eq!(sq.seal_key(), "builtin:usafa/cs21");
        assert_eq!(CadetSquadron::from_seal_key("builtin:usafa/cs21"), Some(sq));
        assert_eq!(builtin_seal_label("builtin:usafa/cs21").unwrap(), "CS-21 Blackjacks patch");
        assert!(builtin_seal_bytes("/tmp/seal.png").is_none());
    }

    #[test]
    fn class_year_maps_to_cadet_grade() {
        // Fall 2026: Class of 2027 are firsties.
        let fall = d("2026-12-17");
        assert_eq!(cadet_grade(2027, fall), Some(Rank::C1C));
        assert_eq!(cadet_grade(2028, fall), Some(Rank::C2C));
        assert_eq!(cadet_grade(2029, fall), Some(Rank::C3C));
        assert_eq!(cadet_grade(2030, fall), Some(Rank::C4C));
        assert_eq!(cadet_grade(2026, fall), None);
        assert_eq!(cadet_grade(2031, fall), None);
        // Before graduation in May the same class is still C1C; in June everyone moves up.
        assert_eq!(cadet_grade(2027, d("2027-05-20")), Some(Rank::C1C));
        assert_eq!(cadet_grade(2028, d("2027-06-15")), Some(Rank::C1C));
        assert_eq!(current_cadet_classes(fall)[3], (2030, Rank::C4C));
    }

    #[test]
    fn cadet_profile_builds_signature_blocks() {
        let profile = CadetProfile {
            first_name: "Jane".into(),
            middle_initial: Some("A".into()),
            last_name: "Doe".into(),
            class_year: 2029,
            squadron: 4,
            email: Some(" ".into()),
            phone: None,
        };
        let p = profile.to_person(d("2026-12-17")).unwrap();
        assert_eq!(p.rank, Rank::C3C);
        assert_eq!(p.org_symbol, "CS-04");
        assert!(p.email.is_none());
        assert_eq!(p.display_rank_and_name(), "C3C Jane A. Doe");
        let memo = p.to_signature_block(DocumentKind::OfficialMemo);
        assert_eq!(memo.name_line, "JANE A. DOE, C3C, USAF");
        assert_eq!(memo.title_or_office_line, "Cadet");
        assert_eq!(memo.organization_line.as_deref(), Some("Cadet Squadron 04"));
        let mfr = p.to_signature_block(DocumentKind::MfrSeparatePage);
        assert_eq!((mfr.name_line.as_str(), mfr.title_or_office_line.as_str()), ("JANE A. DOE", "CS-04"));
        assert!(CadetProfile { class_year: 2035, ..profile }.to_person(d("2026-12-17")).is_none());
    }
}
