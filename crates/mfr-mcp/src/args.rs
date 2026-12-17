//! Tool argument access, strict JSON-Schema validation, and domain value parsing.

use chrono::{NaiveDate, Utc};
use mfr_core::{Branch, DateFormat, DocumentKind, LetterheadMode, Rank};
use serde_json::{Map, Value};
use uuid::Uuid;

/// A tool execution failure, reported to the client as `isError: true` tool output so the
/// agent can read the message and self-correct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError(pub String);

impl ToolError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ToolError {}

macro_rules! tool_error_from {
    ($($t:ty),* $(,)?) => {
        $(impl From<$t> for ToolError {
            fn from(e: $t) -> Self {
                Self(e.to_string())
            }
        })*
    };
}

tool_error_from!(
    mfr_store::StoreError,
    mfr_export::ExportError,
    mfr_sign::SignError,
    mfr_core::MfrFileError,
    serde_json::Error,
    std::io::Error,
);

pub type ToolResult<T> = Result<T, ToolError>;

/// Argument keys that would carry smart card secrets. Any key containing one of these
/// fragments is rejected before a tool handler runs; the value is never echoed or logged.
const FORBIDDEN_SECRET_KEY_FRAGMENTS: [&str; 4] = ["pin", "password", "passcode", "passphrase"];

/// Recursively checks `value` for PIN-like keys. Returns the offending key name.
pub fn find_secret_key(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => map.iter().find_map(|(k, v)| {
            let lower = k.to_ascii_lowercase();
            if FORBIDDEN_SECRET_KEY_FRAGMENTS
                .iter()
                .any(|frag| lower.contains(frag))
            {
                Some(k.clone())
            } else {
                find_secret_key(v)
            }
        }),
        Value::Array(items) => items.iter().find_map(find_secret_key),
        _ => None,
    }
}

/// Validates `args` against a tool input schema: required keys, unknown keys
/// (`additionalProperties: false`), JSON types, enums, and integer minimums — recursively
/// for nested objects and array items.
pub fn validate(schema: &Value, value: &Value, path: &str) -> ToolResult<()> {
    if let Some(types) = schema.get("type") {
        let allowed: Vec<&str> = match types {
            Value::String(s) => vec![s.as_str()],
            Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        if !allowed.is_empty() && !allowed.iter().any(|t| type_matches(t, value)) {
            return Err(ToolError::new(format!(
                "`{path}` must be of type {}",
                allowed.join(" or ")
            )));
        }
    }
    if let Some(any_of) = schema.get("anyOf").and_then(Value::as_array)
        && !any_of.iter().any(|s| validate(s, value, path).is_ok())
    {
        // Report the first branch's error for a concrete hint.
        if let Some(first) = any_of.first() {
            validate(first, value, path)?;
        }
        return Err(ToolError::new(format!("`{path}` has an invalid shape")));
    }
    if let Some(choices) = schema.get("enum").and_then(Value::as_array)
        && !value.is_null()
        && !choices.contains(value)
    {
        let names: Vec<String> = choices.iter().map(Value::to_string).collect();
        return Err(ToolError::new(format!(
            "`{path}` must be one of {}",
            names.join(", ")
        )));
    }
    if let (Some(min), Some(n)) = (
        schema.get("minimum").and_then(Value::as_i64),
        value.as_i64(),
    ) && n < min
    {
        return Err(ToolError::new(format!("`{path}` must be >= {min}")));
    }
    match value {
        Value::Object(map) => {
            let props = schema.get("properties").and_then(Value::as_object);
            if let Some(required) = schema.get("required").and_then(Value::as_array) {
                for key in required.iter().filter_map(Value::as_str) {
                    if !map.contains_key(key) {
                        return Err(ToolError::new(format!(
                            "missing required argument `{}`",
                            join_path(path, key)
                        )));
                    }
                }
            }
            let strict = schema.get("additionalProperties") == Some(&Value::Bool(false));
            for (key, v) in map {
                match props.and_then(|p| p.get(key)) {
                    Some(sub) => validate(sub, v, &join_path(path, key))?,
                    None if strict => {
                        let known: Vec<&str> = props
                            .map(|p| p.keys().map(String::as_str).collect())
                            .unwrap_or_default();
                        return Err(ToolError::new(format!(
                            "unknown argument `{}` (allowed: {})",
                            join_path(path, key),
                            known.join(", ")
                        )));
                    }
                    None => {}
                }
            }
        }
        Value::Array(items) => {
            if let Some(item_schema) = schema.get("items") {
                for (i, item) in items.iter().enumerate() {
                    validate(item_schema, item, &format!("{path}[{i}]"))?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn join_path(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

fn type_matches(ty: &str, value: &Value) -> bool {
    match ty {
        "null" => value.is_null(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => true,
    }
}

/// Typed accessor over a validated tool-arguments object.
#[derive(Debug, Clone, Copy)]
pub struct Args<'a> {
    map: &'a Map<String, Value>,
}

static EMPTY: std::sync::LazyLock<Map<String, Value>> = std::sync::LazyLock::new(Map::new);

impl<'a> Args<'a> {
    pub fn new(value: &'a Value) -> Self {
        match value {
            Value::Object(map) => Self { map },
            _ => Self { map: &EMPTY },
        }
    }

    pub fn has(&self, key: &str) -> bool {
        self.map.contains_key(key)
    }

    pub fn get(&self, key: &str) -> Option<&'a Value> {
        self.map.get(key)
    }

    /// Optional string (null treated as absent).
    pub fn str(&self, key: &str) -> ToolResult<Option<&'a str>> {
        match self.map.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.as_str())),
            Some(_) => Err(ToolError::new(format!("`{key}` must be a string"))),
        }
    }

    pub fn req_str(&self, key: &str) -> ToolResult<&'a str> {
        self.str(key)?
            .ok_or_else(|| ToolError::new(format!("missing required argument `{key}`")))
    }

    /// `None` if absent, `Some(None)` if explicitly `null` or blank, `Some(Some(s))` otherwise.
    pub fn nullable_str(&self, key: &str) -> ToolResult<Option<Option<String>>> {
        match self.map.get(key) {
            None => Ok(None),
            Some(Value::Null) => Ok(Some(None)),
            Some(Value::String(s)) => {
                let t = s.trim();
                Ok(Some((!t.is_empty()).then(|| t.to_string())))
            }
            Some(_) => Err(ToolError::new(format!("`{key}` must be a string or null"))),
        }
    }

    pub fn bool_or(&self, key: &str, default: bool) -> ToolResult<bool> {
        match self.map.get(key) {
            None | Some(Value::Null) => Ok(default),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(ToolError::new(format!("`{key}` must be a boolean"))),
        }
    }

    pub fn opt_bool(&self, key: &str) -> ToolResult<Option<bool>> {
        match self.map.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Bool(b)) => Ok(Some(*b)),
            Some(_) => Err(ToolError::new(format!("`{key}` must be a boolean"))),
        }
    }

    pub fn usize(&self, key: &str) -> ToolResult<Option<usize>> {
        match self.map.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .map(Some)
                .ok_or_else(|| ToolError::new(format!("`{key}` must be a non-negative integer"))),
        }
    }

    pub fn uuid(&self, key: &str) -> ToolResult<Option<Uuid>> {
        self.str(key)?.map(|s| parse_uuid(key, s)).transpose()
    }

    pub fn req_uuid(&self, key: &str) -> ToolResult<Uuid> {
        parse_uuid(key, self.req_str(key)?)
    }

    /// Optional array of strings (each trimmed; blanks dropped).
    pub fn string_list(&self, key: &str) -> ToolResult<Option<Vec<String>>> {
        match self.map.get(key) {
            None => Ok(None),
            Some(Value::Null) => Ok(Some(Vec::new())),
            Some(Value::Array(items)) => items
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(|s| s.trim().to_string())
                        .ok_or_else(|| ToolError::new(format!("`{key}` must be an array of strings")))
                })
                .filter(|r| r.as_ref().map_or(true, |s| !s.is_empty()))
                .collect::<ToolResult<Vec<_>>>()
                .map(Some),
            Some(_) => Err(ToolError::new(format!("`{key}` must be an array of strings"))),
        }
    }

    pub fn array(&self, key: &str) -> ToolResult<Option<&'a Vec<Value>>> {
        match self.map.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Array(items)) => Ok(Some(items)),
            Some(_) => Err(ToolError::new(format!("`{key}` must be an array"))),
        }
    }
}

pub fn parse_uuid(key: &str, raw: &str) -> ToolResult<Uuid> {
    Uuid::parse_str(raw.trim())
        .map_err(|_| ToolError::new(format!("`{key}` is not a valid UUID: {raw:?}")))
}

/// Parses `YYYY-MM-DD` or `today`.
pub fn parse_date(raw: &str) -> ToolResult<NaiveDate> {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("today") {
        return Ok(Utc::now().date_naive());
    }
    NaiveDate::parse_from_str(t, "%Y-%m-%d")
        .map_err(|_| ToolError::new(format!("invalid date {raw:?}; expected YYYY-MM-DD or \"today\"")))
}

pub const DOCUMENT_KIND_NAMES: [&str; 7] = [
    "MfrSeparatePage",
    "MfrExplanatoryNote",
    "MfrCompactNote",
    "OfficialMemo",
    "InTurnMemo",
    "IndorsementMemo",
    "DecisionMemo",
];

pub fn parse_document_kind(raw: &str) -> ToolResult<DocumentKind> {
    Ok(match raw {
        "MfrSeparatePage" => DocumentKind::MfrSeparatePage,
        "MfrExplanatoryNote" => DocumentKind::MfrExplanatoryNote,
        "MfrCompactNote" => DocumentKind::MfrCompactNote,
        "OfficialMemo" => DocumentKind::OfficialMemo,
        "InTurnMemo" => DocumentKind::InTurnMemo,
        "IndorsementMemo" => DocumentKind::IndorsementMemo,
        "DecisionMemo" => DocumentKind::DecisionMemo,
        other => return Err(ToolError::new(format!("unknown document kind {other:?}"))),
    })
}

pub const DATE_FORMAT_NAMES: [&str; 3] = ["MilitaryLong", "MilitaryShort", "Civilian"];

pub fn parse_date_format(raw: &str) -> ToolResult<DateFormat> {
    Ok(match raw {
        "MilitaryLong" => DateFormat::MilitaryLong,
        "MilitaryShort" => DateFormat::MilitaryShort,
        "Civilian" => DateFormat::Civilian,
        other => return Err(ToolError::new(format!("unknown date format {other:?}"))),
    })
}

pub const LETTERHEAD_MODE_NAMES: [&str; 3] = ["ComputerGenerated", "PrePrintedReserve", "PlainBond"];

pub fn parse_letterhead_mode(raw: &str) -> ToolResult<LetterheadMode> {
    Ok(match raw {
        "ComputerGenerated" => LetterheadMode::ComputerGenerated,
        "PrePrintedReserve" => LetterheadMode::PrePrintedReserve,
        "PlainBond" => LetterheadMode::PlainBond,
        other => return Err(ToolError::new(format!("unknown letterhead mode {other:?}"))),
    })
}

pub const BRANCH_NAMES: [&str; 9] = [
    "USAF", "USSF", "USAFR", "ANG", "DAF", "USA", "USN", "USMC", "USCG",
];

pub fn parse_branch(raw: &str) -> ToolResult<Branch> {
    let all = [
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
    let norm = raw.trim().to_ascii_uppercase();
    all.into_iter()
        .find(|b| b.as_str() == norm)
        .ok_or_else(|| ToolError::new(format!("unknown branch {raw:?}; expected one of {}", BRANCH_NAMES.join(", "))))
}

const NAMED_RANKS: [Rank; 25] = [
    Rank::AB,
    Rank::Amn,
    Rank::A1C,
    Rank::SrA,
    Rank::SSgt,
    Rank::TSgt,
    Rank::MSgt,
    Rank::SMSgt,
    Rank::CMSgt,
    Rank::C4C,
    Rank::C3C,
    Rank::C2C,
    Rank::C1C,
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
    Rank::Ses,
    Rank::Civilian,
];

/// Human-readable rank help for schemas.
pub const RANK_HELP: &str = "Rank abbreviation per AFH 33-337: AB, Amn, A1C, SrA, SSgt, TSgt, \
MSgt, SMSgt, CMSgt, C4C, C3C, C2C, C1C (USAF Academy cadets), 2d Lt, 1st Lt, Capt, Maj, Lt Col, Col, Brig Gen, Maj Gen, Lt Gen, Gen, \
GS-01..GS-15, SES, Civ. Full spellings (\"Colonel\") are also accepted.";

/// Parses a rank from its abbreviation (`Lt Col`), full spelling (`Lieutenant General`),
/// enum name (`LtCol`), or civilian grade (`GS-12`, `GS12`).
pub fn parse_rank(raw: &str) -> ToolResult<Rank> {
    let squash = |s: &str| {
        s.chars()
            .filter(|c| !c.is_whitespace() && *c != '-' && *c != '.')
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let norm = squash(raw);
    if let Some(grade) = norm.strip_prefix("gs")
        && let Ok(n) = grade.parse::<u8>()
        && (1..=15).contains(&n)
    {
        return Ok(Rank::Gs(n));
    }
    let aliases: [(&str, Rank); 6] = [
        ("civilian", Rank::Civilian),
        ("secondlt", Rank::SecondLt),
        ("2ndlt", Rank::SecondLt),
        ("firstlt", Rank::FirstLt),
        ("ltcol", Rank::LtCol),
        ("lieutenantcolonel", Rank::LtCol),
    ];
    if let Some((_, r)) = aliases.iter().find(|(a, _)| *a == norm) {
        return Ok(*r);
    }
    NAMED_RANKS
        .iter()
        .copied()
        .find(|r| squash(&r.abbreviation()) == norm || squash(&r.signature_block_display()) == norm)
        .ok_or_else(|| ToolError::new(format!("unknown rank {raw:?}. {RANK_HELP}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rank_parsing_accepts_common_spellings() {
        assert_eq!(parse_rank("Capt").unwrap(), Rank::Capt);
        assert_eq!(parse_rank("lt col").unwrap(), Rank::LtCol);
        assert_eq!(parse_rank("LtCol").unwrap(), Rank::LtCol);
        assert_eq!(parse_rank("Colonel").unwrap(), Rank::Col);
        assert_eq!(parse_rank("Brigadier General").unwrap(), Rank::BrigGen);
        assert_eq!(parse_rank("2d Lt").unwrap(), Rank::SecondLt);
        assert_eq!(parse_rank("GS-12").unwrap(), Rank::Gs(12));
        assert_eq!(parse_rank("gs9").unwrap(), Rank::Gs(9));
        assert_eq!(parse_rank("Civ").unwrap(), Rank::Civilian);
        assert_eq!(parse_rank("SES").unwrap(), Rank::Ses);
        assert!(parse_rank("GS-16").is_err());
        assert!(parse_rank("Admiral").is_err());
    }

    #[test]
    fn branch_and_enums_parse() {
        assert_eq!(parse_branch("usaf").unwrap(), Branch::USAF);
        assert!(parse_branch("RAF").is_err());
        assert_eq!(parse_document_kind("OfficialMemo").unwrap(), DocumentKind::OfficialMemo);
        assert_eq!(parse_date_format("Civilian").unwrap(), DateFormat::Civilian);
        assert_eq!(
            parse_letterhead_mode("PlainBond").unwrap(),
            LetterheadMode::PlainBond
        );
        assert_eq!(
            parse_date("2026-10-15").unwrap(),
            NaiveDate::from_ymd_opt(2026, 10, 15).unwrap()
        );
        assert!(parse_date("15 Oct 26").is_err());
        assert!(parse_date("today").is_ok());
    }

    #[test]
    fn secret_keys_are_detected_recursively() {
        assert_eq!(find_secret_key(&json!({"document_id": "x"})), None);
        assert_eq!(find_secret_key(&json!({"pin": "1234"})).as_deref(), Some("pin"));
        assert_eq!(
            find_secret_key(&json!({"a": [{"smart_card_PIN": "1"}]})).as_deref(),
            Some("smart_card_PIN")
        );
        assert!(find_secret_key(&json!({"password": "x"})).is_some());
    }

    #[test]
    fn schema_validation_is_strict() {
        let schema = json!({
            "type": "object",
            "properties": {
                "a": {"type": "string"},
                "n": {"type": "integer", "minimum": 0},
                "e": {"type": "string", "enum": ["x", "y"]},
                "o": {"type": "object", "properties": {"k": {"type": "boolean"}}, "additionalProperties": false},
                "l": {"type": "array", "items": {"type": "string"}},
                "u": {"anyOf": [{"type": "string"}, {"type": "object"}]}
            },
            "required": ["a"],
            "additionalProperties": false
        });
        assert!(validate(&schema, &json!({"a": "1"}), "").is_ok());
        assert!(validate(&schema, &json!({}), "").is_err());
        assert!(validate(&schema, &json!({"a": 1}), "").is_err());
        assert!(validate(&schema, &json!({"a": "1", "zzz": 1}), "").is_err());
        assert!(validate(&schema, &json!({"a": "1", "n": -1}), "").is_err());
        assert!(validate(&schema, &json!({"a": "1", "e": "z"}), "").is_err());
        assert!(validate(&schema, &json!({"a": "1", "o": {"k": 1}}), "").is_err());
        assert!(validate(&schema, &json!({"a": "1", "o": {"q": true}}), "").is_err());
        assert!(validate(&schema, &json!({"a": "1", "l": ["x", 2]}), "").is_err());
        assert!(validate(&schema, &json!({"a": "1", "u": 5}), "").is_err());
        assert!(validate(&schema, &json!({"a": "1", "u": {}}), "").is_ok());
    }

    #[test]
    fn args_accessors() {
        let v = json!({"s": " hi ", "b": true, "n": 3, "l": ["a", " ", "b"], "z": null});
        let a = Args::new(&v);
        assert_eq!(a.str("s").unwrap(), Some(" hi "));
        assert_eq!(a.nullable_str("s").unwrap(), Some(Some("hi".into())));
        assert_eq!(a.nullable_str("z").unwrap(), Some(None));
        assert_eq!(a.nullable_str("missing").unwrap(), None);
        assert!(a.bool_or("b", false).unwrap());
        assert!(!a.bool_or("missing", false).unwrap());
        assert_eq!(a.usize("n").unwrap(), Some(3));
        assert_eq!(a.string_list("l").unwrap(), Some(vec!["a".into(), "b".into()]));
        assert!(a.req_str("missing").is_err());
        assert!(a.req_uuid("s").is_err());
    }
}
