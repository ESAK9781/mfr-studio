//! Personnel cache, default author, signature blocks, and CAC identity import.

use mfr_core::{Branch, DocumentKind, PersonRecord, Rank, order_dual_signatures};
use mfr_sign::{SigningCertificate, parse_dod_cn};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{
    ToolDef, document_id_prop, document_state, load_document, new_id, object_schema, props,
    save_document,
};
use crate::McpServer;
use crate::args::{Args, BRANCH_NAMES, RANK_HELP, ToolError, ToolResult, parse_branch, parse_rank};

/// JSON view of a person with the rank rendered as its AFH 33-337 abbreviation
/// (the same spelling `upsert_person` accepts).
pub(crate) fn person_json(p: &PersonRecord) -> Value {
    let mut v = serde_json::to_value(p).unwrap_or(Value::Null);
    v["rank"] = json!(p.rank.abbreviation());
    v["display_name"] = json!(p.display_rank_and_name());
    v["mfr_signature_preview"] = json!(p.to_signature_block(DocumentKind::MfrSeparatePage));
    v["memo_signature_preview"] = json!(p.to_signature_block(DocumentKind::OfficialMemo));
    v
}

fn person_field_props() -> Vec<(&'static str, Value)> {
    let s = |desc: &str| json!({ "type": ["string", "null"], "description": desc });
    vec![
        ("first_name", json!({ "type": "string" })),
        ("middle_initial", s("Middle initial (no period needed).")),
        ("last_name", json!({ "type": "string" })),
        ("suffix", s("e.g. Jr, III.")),
        ("rank", json!({ "type": "string", "description": RANK_HELP })),
        ("branch", json!({ "type": "string", "enum": BRANCH_NAMES, "description": "Service component (default USAF)." })),
        ("credentials", s("Allowed corps designator: MSC, DC, NC, BSC, MC, Ch.")),
        ("duty_title", json!({ "type": "string", "description": "e.g. 'Director of Operations'." })),
        ("org_symbol", json!({ "type": "string", "description": "e.g. '79 FS/DO'." })),
        ("org_name", s("e.g. '79th Fighter Squadron'.")),
        ("street_address", s("Street address (Title Case).")),
        ("city_state_zip", s("'City ST  ZIP+4' (no comma, two spaces before ZIP).")),
        ("dsn_phone", s("DSN phone.")),
        ("comm_phone", s("Commercial phone.")),
        ("email", s("Email.")),
    ]
}

pub(super) fn tools() -> Vec<ToolDef> {
    let mut upsert = vec![(
        "id",
        json!({ "type": "string", "description": "Existing person UUID to update (fields not provided are kept). Omit to create." }),
    )];
    upsert.extend(person_field_props());
    upsert.push((
        "is_default_author",
        json!({ "type": "boolean", "description": "Make this person the default author (clears any other default)." }),
    ));

    vec![
        ToolDef {
            name: "search_personnel",
            title: "Search personnel",
            description: "Fuzzy-search the cached personnel directory by name, rank, office symbol, or duty title (frecency-ranked). An empty query lists everyone.",
            input_schema: object_schema(
                props(vec![
                    ("query", json!({ "type": "string", "description": "Search text (default empty = all)." })),
                    ("limit", json!({ "type": "integer", "minimum": 1, "description": "Maximum results (default 25)." })),
                ]),
                &[],
            ),
            read_only: true,
            destructive: false,
            handler: search_personnel,
        },
        ToolDef {
            name: "upsert_person",
            title: "Create or update person",
            description: "Create a cached person (first_name, last_name, rank required) or update an existing one by `id` (partial). Pass null to clear optional fields.",
            input_schema: object_schema(props(upsert), &[]),
            read_only: false,
            destructive: false,
            handler: upsert_person,
        },
        ToolDef {
            name: "delete_person",
            title: "Delete person",
            description: "Remove a person from the personnel cache. Existing documents keep their signature text.",
            input_schema: object_schema(
                props(vec![("person_id", json!({ "type": "string" }))]),
                &["person_id"],
            ),
            read_only: false,
            destructive: true,
            handler: delete_person,
        },
        ToolDef {
            name: "set_default_author",
            title: "Set default author",
            description: "Make a cached person the single default author; new documents are pre-filled with their signature block and {{AUTHOR_*}} values.",
            input_schema: object_schema(
                props(vec![("person_id", json!({ "type": "string" }))]),
                &["person_id"],
            ),
            read_only: false,
            destructive: false,
            handler: set_default_author,
        },
        ToolDef {
            name: "apply_signature_from_person",
            title: "Apply signature block",
            description: "Insert an AFH 33-337 signature block built from a cached person (2-line 'NAME / ORG/SYMBOL' for MFRs, 'NAME, Rank, Service / Duty Title' for official memos, Colonel and above spelled out). With `second_person_id`, creates a dual signature ordered by paygrade: junior at the left margin, senior at 4.5\". A single signer clears any dual signature.",
            input_schema: object_schema(
                props(vec![
                    document_id_prop(),
                    ("person_id", json!({ "type": "string", "description": "Signer UUID." })),
                    ("second_person_id", json!({ "type": "string", "description": "Optional second signer UUID for a dual signature." })),
                    ("electronic_signed_stamp", json!({ "type": "boolean", "description": "Show //SIGNED// stamp (default: keep current setting)." })),
                    ("set_from", json!({ "type": "boolean", "description": "Official memos: also set FROM: from the senior signer (default false)." })),
                ]),
                &["document_id", "person_id"],
            ),
            read_only: false,
            destructive: false,
            handler: apply_signature_from_person,
        },
        ToolDef {
            name: "import_person_from_cac",
            title: "Import person from CAC",
            description: "Create (or update the matching) cached person from a DoD CAC/PIV signing certificate: parses the Subject CN 'LAST.FIRST.MIDDLE.EDIPI' and SAN email. Uses `cert_id` from list_cac_certificates (default: the first valid signing certificate) or an explicit `subject_cn`. Rank is not on the certificate: pass `rank` (default Civ). Never requires a PIN.",
            input_schema: object_schema(
                props(vec![
                    ("cert_id", json!({ "type": "string", "description": "Certificate id from list_cac_certificates." })),
                    ("subject_cn", json!({ "type": "string", "description": "Subject CN to parse instead of reading the card, e.g. 'BLUE.BESTIN.D.1234567890'." })),
                    ("email", json!({ "type": "string", "description": "Email override (default: certificate SAN email)." })),
                    ("rank", json!({ "type": "string", "description": RANK_HELP })),
                    ("branch", json!({ "type": "string", "enum": BRANCH_NAMES })),
                    ("duty_title", json!({ "type": "string" })),
                    ("org_symbol", json!({ "type": "string" })),
                    ("org_name", json!({ "type": "string" })),
                    ("dsn_phone", json!({ "type": "string" })),
                    ("is_default_author", json!({ "type": "boolean", "description": "Also make this person the default author (default false)." })),
                    ("save", json!({ "type": "boolean", "description": "Persist to the personnel cache (default true); false returns a preview only." })),
                ]),
                &[],
            ),
            read_only: false,
            destructive: false,
            handler: import_person_from_cac,
        },
    ]
}

fn search_personnel(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let query = args.str("query")?.unwrap_or_default();
    let limit = args.usize("limit")?.unwrap_or(25);
    let people = if query.trim().is_empty() {
        server.store().list_personnel()?
    } else {
        server.store().search_personnel(query)?
    };
    let total = people.len();
    let items: Vec<Value> = people.iter().take(limit).map(person_json).collect();
    Ok(json!({ "query": query, "total": total, "people": items }))
}

fn get_person(server: &McpServer, id: Uuid) -> ToolResult<PersonRecord> {
    server
        .store()
        .get_person(id)?
        .ok_or_else(|| ToolError::new(format!("person {id} not found")))
}

/// Applies the provided person fields (from `upsert_person` / CAC import overrides).
fn apply_person_fields(p: &mut PersonRecord, fields: &Map<String, Value>) -> ToolResult<()> {
    let args_value = Value::Object(fields.clone());
    let args = Args::new(&args_value);
    let req = |k: &str| -> ToolResult<Option<String>> {
        Ok(args.str(k)?.map(|s| s.trim().to_string()))
    };
    if let Some(v) = req("first_name")? {
        p.first_name = v;
    }
    if let Some(v) = req("last_name")? {
        p.last_name = v;
    }
    if let Some(v) = req("duty_title")? {
        p.duty_title = v;
    }
    if let Some(v) = req("org_symbol")? {
        p.org_symbol = v.to_uppercase();
    }
    if let Some(v) = args.str("rank")? {
        p.rank = parse_rank(v)?;
    }
    if let Some(v) = args.str("branch")? {
        p.branch = parse_branch(v)?;
    }
    let optional: [(&str, &mut Option<String>); 9] = [
        ("middle_initial", &mut p.middle_initial),
        ("suffix", &mut p.suffix),
        ("credentials", &mut p.credentials),
        ("org_name", &mut p.org_name),
        ("street_address", &mut p.street_address),
        ("city_state_zip", &mut p.city_state_zip),
        ("dsn_phone", &mut p.dsn_phone),
        ("comm_phone", &mut p.comm_phone),
        ("email", &mut p.email),
    ];
    for (key, slot) in optional {
        if let Some(v) = args.nullable_str(key)? {
            *slot = v;
        }
    }
    if let Some(mi) = &mut p.middle_initial {
        *mi = mi.trim_end_matches('.').to_uppercase();
    }
    if let Some(b) = args.opt_bool("is_default_author")? {
        p.is_default_author = b;
    }
    Ok(())
}

fn blank_person() -> PersonRecord {
    PersonRecord {
        id: new_id(),
        first_name: String::new(),
        middle_initial: None,
        last_name: String::new(),
        suffix: None,
        rank: Rank::Civilian,
        custom_rank: None,
        branch: Branch::USAF,
        credentials: None,
        duty_title: String::new(),
        org_symbol: String::new(),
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

fn upsert_person(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let fields = person_fields(args);
    let (mut person, created) = match args.uuid("id")? {
        Some(id) => (get_person(server, id)?, false),
        None => {
            for key in ["first_name", "last_name", "rank"] {
                if args.str(key)?.is_none_or(|s| s.trim().is_empty()) {
                    return Err(ToolError::new(format!(
                        "`{key}` is required when creating a person (omit only when updating by `id`)"
                    )));
                }
            }
            (blank_person(), true)
        }
    };
    apply_person_fields(&mut person, &fields)?;
    if person.first_name.trim().is_empty() || person.last_name.trim().is_empty() {
        return Err(ToolError::new("first_name and last_name must not be blank"));
    }
    server.store().upsert_person(&person)?;
    let saved = get_person(server, person.id)?;
    Ok(json!({ "created": created, "person": person_json(&saved) }))
}

/// The person-field subset of `args`.
fn person_fields(args: Args<'_>) -> Map<String, Value> {
    let mut map = Map::new();
    for key in [
        "first_name",
        "middle_initial",
        "last_name",
        "suffix",
        "rank",
        "branch",
        "credentials",
        "duty_title",
        "org_symbol",
        "org_name",
        "street_address",
        "city_state_zip",
        "dsn_phone",
        "comm_phone",
        "email",
        "is_default_author",
    ] {
        if let Some(v) = args.get(key) {
            map.insert(key.to_string(), v.clone());
        }
    }
    map
}

fn delete_person(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let id = args.req_uuid("person_id")?;
    let deleted = server.store().delete_person(id)?;
    if !deleted {
        return Err(ToolError::new(format!("person {id} not found")));
    }
    Ok(json!({ "deleted": true, "person_id": id }))
}

fn set_default_author(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let id = args.req_uuid("person_id")?;
    server.store().set_default_author(id)?;
    let p = get_person(server, id)?;
    Ok(json!({ "default_author": person_json(&p) }))
}

fn apply_signature_from_person(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let mut doc = load_document(server, args)?;
    let first = get_person(server, args.req_uuid("person_id")?)?;
    let second = args
        .uuid("second_person_id")?
        .map(|id| get_person(server, id))
        .transpose()?;
    let stamp = args.opt_bool("electronic_signed_stamp")?.unwrap_or_else(|| {
        doc.signature
            .as_ref()
            .is_some_and(|s| s.electronic_signed_stamp)
    });

    let (senior, junior) = match &second {
        Some(b) => {
            if b.id == first.id {
                return Err(ToolError::new("dual signature requires two different people"));
            }
            let (junior, senior) = order_dual_signatures(&first, b);
            (senior, Some(junior))
        }
        None => (&first, None),
    };

    let mut primary = senior.to_signature_block(doc.kind);
    primary.electronic_signed_stamp = stamp;
    doc.signature = Some(primary);
    doc.dual_signature_left = junior.map(|j| {
        let mut sig = j.to_signature_block(doc.kind);
        sig.electronic_signed_stamp = stamp;
        sig
    });
    if args.bool_or("set_from", false)? && !doc.kind.omits_from_line() {
        doc.from = Some(senior.to_origin_address());
    }

    let senior_id = senior.id;
    let junior_id = junior.map(|j| j.id);
    server.store().record_person_use(senior_id)?;
    if let Some(id) = junior_id {
        server.store().record_person_use(id)?;
    }
    save_document(server, &mut doc)?;

    let mut state = document_state(&doc);
    state["signature"] = json!(doc.signature);
    state["dual_signature_left"] = json!(doc.dual_signature_left);
    state["senior_person_id"] = json!(senior_id);
    state["junior_person_id"] = json!(junior_id);
    Ok(state)
}

fn certificate_json(c: &SigningCertificate) -> Value {
    let identity = c.cac_identity().map(|i| {
        json!({
            "last_name": i.last_name,
            "first_name": i.first_name,
            "middle_initial": i.middle_initial,
            "edipi": i.edipi,
        })
    });
    json!({
        "id": c.id,
        "subject_cn": c.subject_cn,
        "issuer_cn": c.issuer_cn,
        "email": c.email,
        "not_before": c.not_before,
        "not_after": c.not_after,
        "key_algorithm": c.key_algorithm(),
        "is_signing_cert": c.is_signing_cert,
        "identity": identity,
    })
}

pub(super) fn certificates_json(certs: &[SigningCertificate]) -> Value {
    Value::Array(certs.iter().map(certificate_json).collect())
}

fn import_person_from_cac(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let (subject_cn, cert_email, cert_id) = match args.str("subject_cn")? {
        Some(cn) => (cn.trim().to_string(), None, None),
        None => {
            let certs = server.provider().list_signing_certificates()?;
            let wanted = args.str("cert_id")?;
            let cert = match wanted {
                Some(id) => certs.iter().find(|c| c.id.eq_ignore_ascii_case(id.trim())),
                None => certs.first(),
            }
            .ok_or_else(|| match wanted {
                Some(id) => ToolError::new(format!(
                    "certificate {id} not found; call list_cac_certificates"
                )),
                None => ToolError::new("no valid CAC/PIV signing certificate found"),
            })?;
            (cert.subject_cn.clone(), cert.email.clone(), Some(cert.id.clone()))
        }
    };
    let identity = parse_dod_cn(&subject_cn).ok_or_else(|| {
        ToolError::new(format!(
            "subject CN {subject_cn:?} is not a DoD 'LAST.FIRST.MIDDLE.EDIPI' name"
        ))
    })?;
    let email = args
        .str("email")?
        .map(|s| s.trim().to_string())
        .or(cert_email)
        .filter(|s| !s.is_empty());

    // Merge into an existing record with the same email or the same first+last name.
    let existing = server.store().list_personnel()?.into_iter().find(|p| {
        let same_email = matches!((&p.email, &email), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b));
        let same_name = p.first_name.eq_ignore_ascii_case(&identity.first_name)
            && p.last_name.eq_ignore_ascii_case(&identity.last_name);
        same_email || same_name
    });
    let merged = existing.is_some();
    let mut person = existing.unwrap_or_else(blank_person);
    person.first_name = identity.first_name.clone();
    person.last_name = identity.last_name.clone();
    if identity.middle_initial.is_some() {
        person.middle_initial = identity.middle_initial.clone();
    }
    if email.is_some() {
        person.email = email;
    }

    let mut overrides = person_fields(args);
    overrides.remove("email");
    apply_person_fields(&mut person, &overrides)?;

    let save = args.bool_or("save", true)?;
    if save {
        server.store().upsert_person(&person)?;
        person = get_person(server, person.id)?;
    }
    Ok(json!({
        "saved": save,
        "merged_with_existing": merged,
        "cert_id": cert_id,
        "edipi": identity.edipi,
        "person": person_json(&person),
        "note": "Rank, duty title, and office symbol are not stored on the CAC; verify them with upsert_person.",
    }))
}
