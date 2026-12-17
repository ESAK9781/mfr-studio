//! End-to-end JSON-RPC round trips over the stdio framing, covering every tool.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use mfr_mcp::McpServer;
use mfr_sign::mock::{MOCK_EMAIL, MockSmartCardProvider};
use mfr_store::LocalStore;
use serde_json::{Value, json};

/// Drives an in-memory server through serialized JSON-RPC lines, exactly as stdio would.
struct Client {
    server: McpServer,
    next_id: i64,
}

impl Client {
    fn new() -> Self {
        Self::with_provider(MockSmartCardProvider::new())
    }

    fn with_provider(provider: MockSmartCardProvider) -> Self {
        let server = McpServer::new(LocalStore::open_in_memory().unwrap(), Box::new(provider));
        let mut c = Self { server, next_id: 0 };
        let init = c.request(
            "initialize",
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "roundtrip-test", "version": "1.0" },
            }),
        );
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert!(
            c.server
                .handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .is_none()
        );
        c
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let line = json!({ "jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params })
            .to_string();
        let out = self.server.handle_line(&line).expect("request gets a response");
        assert!(!out.contains('\n'), "responses must be single-line");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["jsonrpc"], "2.0");
        assert_eq!(v["id"], self.next_id);
        v
    }

    fn raw_call(&mut self, tool: &str, args: Value) -> Value {
        let resp = self.request("tools/call", json!({ "name": tool, "arguments": args }));
        assert!(resp.get("error").is_none(), "{tool}: protocol error {resp}");
        resp["result"].clone()
    }

    /// Calls a tool that must succeed; returns its parsed JSON payload.
    fn call(&mut self, tool: &str, args: Value) -> Value {
        let result = self.raw_call(tool, args);
        let text = result["content"][0]["text"].as_str().unwrap().to_string();
        assert_eq!(result["isError"], false, "{tool} failed: {text}");
        assert_eq!(result["content"][0]["type"], "text");
        serde_json::from_str(&text).unwrap()
    }

    /// Calls a tool that must fail; returns the error text.
    fn call_err(&mut self, tool: &str, args: Value) -> String {
        let result = self.raw_call(tool, args);
        assert_eq!(result["isError"], true, "{tool} unexpectedly succeeded: {result}");
        result["content"][0]["text"].as_str().unwrap().to_string()
    }

    fn create_person(&mut self, first: &str, last: &str, rank: &str) -> String {
        let r = self.call(
            "upsert_person",
            json!({
                "first_name": first,
                "middle_initial": "Q",
                "last_name": last,
                "rank": rank,
                "duty_title": "Director of Operations",
                "org_symbol": "79 fs/do",
                "org_name": "79th Fighter Squadron",
                "dsn_phone": "555-1234",
                "email": format!("{}.{}@us.af.mil", first.to_lowercase(), last.to_lowercase()),
            }),
        );
        assert_eq!(r["created"], true);
        r["person"]["id"].as_str().unwrap().to_string()
    }

    fn create_doc(&mut self, args: Value) -> String {
        let r = self.call("create_document", args);
        r["document"]["id"].as_str().unwrap().to_string()
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "mfr-mcp-test-{tag}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn outline_texts(state: &Value) -> Vec<(String, u64, String)> {
    state["outline"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["text"].as_str().unwrap().to_string(),
                p["depth"].as_u64().unwrap(),
                p["label"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn tools_list_exposes_full_suite_with_schemas_and_annotations() {
    let mut c = Client::new();
    let r = c.request("tools/list", json!({}));
    let tools = r["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 27);
    for t in tools {
        assert!(t["name"].is_string());
        assert!(t["description"].is_string());
        assert_eq!(t["inputSchema"]["type"], "object");
        assert!(t["annotations"]["readOnlyHint"].is_boolean());
    }
    let delete = tools.iter().find(|t| t["name"] == "delete_document").unwrap();
    assert_eq!(delete["annotations"]["destructiveHint"], true);
}

#[test]
fn document_lifecycle_list_search_get_update_delete() {
    let mut c = Client::new();
    let author = c.create_person("Bestin", "Blue", "Capt");
    let r = c.call("set_default_author", json!({ "person_id": author }));
    assert_eq!(r["default_author"]["is_default_author"], true);

    // Created from a template with the default author's 2-line MFR signature.
    let r = c.call(
        "create_document",
        json!({ "template_id": "mfr-meeting", "subject": "Fuel Policy Review", "tags": ["ops"], "date": "2026-10-15" }),
    );
    assert_eq!(r["default_author_applied"], true);
    assert_eq!(r["document"]["signature"]["name_line"], "BESTIN Q. BLUE");
    assert_eq!(r["document"]["signature"]["title_or_office_line"], "79 FS/DO");
    assert_eq!(r["formatted_date"], "15 October 2026");
    assert!(r["layout"]["page_count"].as_u64().unwrap() >= 1);
    assert!(r["diagnostics"].is_array());
    let id = r["document"]["id"].as_str().unwrap().to_string();
    assert_eq!(r["outline"][0]["label"], "1.");

    // Without a default author.
    let other = c.create_doc(json!({ "apply_default_author": false, "subject": "Range Safety Brief", "kind": "OfficialMemo" }));

    let r = c.call("list_documents", json!({}));
    assert_eq!(r["total"], 2);
    let r = c.call("list_documents", json!({ "kind": "OfficialMemo" }));
    assert_eq!(r["total"], 1);
    assert_eq!(r["documents"][0]["id"], other);
    let r = c.call("list_documents", json!({ "tag": "OPS", "limit": 1 }));
    assert_eq!(r["total"], 1);
    assert_eq!(r["documents"][0]["id"], id);

    let r = c.call("search_documents", json!({ "query": "fuel pol" }));
    assert_eq!(r["total"], 1);
    assert_eq!(r["documents"][0]["id"], id);
    let r = c.call("search_documents", json!({ "query": "nonexistentword" }));
    assert_eq!(r["total"], 0);

    let r = c.call("get_document", json!({ "document_id": id, "include_plaintext": true }));
    assert!(r["plaintext"].as_str().unwrap().contains("MEMORANDUM FOR  RECORD"));
    assert!(r["layout"]["margins"]["left_in"].as_f64().unwrap() >= 1.0);

    let r = c.call(
        "update_document",
        json!({
            "document_id": id,
            "subject": "Revised Fuel Policy Review",
            "date_format": "MilitaryShort",
            "references": ["AFI 11-202, Volume 3", { "citation": "AFMAN 33-326", "notal": true }],
            "attachments": ["Meeting Slides", { "description": "Roster", "copies": 2 }],
            "courtesy_copies": [{ "recipient": "79 FS/CC", "note": "wo/Atch" }],
            "letterhead": { "organization_line": "79th Fighter Squadron" },
            "attention": "Maj Jones",
        }),
    );
    assert_eq!(r["document"]["subject"], "Revised Fuel Policy Review");
    assert_eq!(r["document"]["references"][1]["notal"], true);
    assert_eq!(r["document"]["attachments"][1]["copies"], 2);
    assert_eq!(r["document"]["letterhead"]["organization_line"], "79TH FIGHTER SQUADRON");
    assert_eq!(r["formatted_date"], "15 Oct 26");
    assert!(r["updated_fields"].as_array().unwrap().len() >= 6);

    // Null clears optional fields.
    let r = c.call("update_document", json!({ "document_id": id, "attention": null }));
    assert!(r["document"]["attention"].is_null());

    // Kind change restructures FROM: and the signature.
    let r = c.call("update_document", json!({ "document_id": id, "kind": "OfficialMemo" }));
    assert_eq!(r["document"]["from"]["org_symbol"], "79 FS/DO");
    assert_eq!(r["document"]["signature"]["name_line"], "BESTIN Q. BLUE, Capt, USAF");

    assert!(c.call_err("update_document", json!({ "document_id": id })).contains("no fields"));
    assert!(c.call_err("update_document", json!({ "document_id": id, "date": "15 Oct 26" })).contains("YYYY-MM-DD"));

    let r = c.call("delete_document", json!({ "document_id": id }));
    assert_eq!(r["deleted"], true);
    assert!(c.call_err("get_document", json!({ "document_id": id })).contains("not found"));
    assert!(c.call_err("get_document", json!({ "document_id": "nope" })).contains("UUID"));
    assert_eq!(c.call("list_documents", json!({}))["total"], 1);
}

#[test]
fn outline_tools_manipulate_the_paragraph_tree() {
    let mut c = Client::new();
    let id = c.create_doc(json!({ "subject": "Outline Test" }));

    // Inserting into a fresh document replaces its empty placeholder paragraph.
    let r = c.call("insert_paragraph", json!({ "document_id": id, "text": "Alpha" }));
    assert_eq!(r["inserted_index"], 0);
    assert_eq!(outline_texts(&r), vec![("Alpha".into(), 0, String::new())]);

    let r = c.call(
        "set_paragraphs",
        json!({ "document_id": id, "paragraphs": [
            "Purpose.",
            { "text": "Background.", "depth": 0 },
            { "text": "Detail one.", "depth": 3 },
            { "text": "Detail two.", "depth": 1 },
        ] }),
    );
    let o = outline_texts(&r);
    assert_eq!(o[2], ("Detail one.".into(), 1, "a.".into()), "depth normalized to prev+1");
    assert_eq!(o[3].2, "b.");
    let detail_two = r["outline"][3]["id"].as_str().unwrap().to_string();

    let r = c.call("insert_paragraph", json!({ "document_id": id, "text": "First!", "position": 0 }));
    assert_eq!(r["outline"][0]["text"], "First!");
    assert_eq!(r["outline"][0]["label"], "1.");

    let r = c.call(
        "insert_paragraph",
        json!({ "document_id": id, "text": "Detail three.", "after_paragraph_id": detail_two }),
    );
    assert_eq!(r["inserted_index"], 5);
    assert_eq!(r["outline"][5]["depth"], 1, "inherits previous depth");
    let r = c.call("insert_paragraph", json!({ "document_id": id, "text": "Closing.", "depth": 0 }));
    assert_eq!(r["inserted_index"], 6);
    assert!(
        c.call_err(
            "insert_paragraph",
            json!({ "document_id": id, "text": "x", "position": 1, "after_paragraph_id": detail_two })
        )
        .contains("not both")
    );

    let r = c.call("update_paragraph", json!({ "document_id": id, "paragraph_id": detail_two, "text": "Detail 2 (edited).", "depth": 2 }));
    assert_eq!(r["depth"], 2);
    assert_eq!(r["outline"][4]["label"], "(1)");
    assert!(c.call_err("update_paragraph", json!({ "document_id": id, "index": 1 })).contains("text"));
    assert!(c.call_err("update_paragraph", json!({ "document_id": id, "index": 99, "text": "x" })).contains("out of range"));

    let r = c.call("outdent_paragraph", json!({ "document_id": id, "paragraph_id": detail_two }));
    assert_eq!(r["changed"], true);
    assert_eq!(r["depth"], 1);
    let r = c.call("indent_paragraph", json!({ "document_id": id, "paragraph_id": detail_two }));
    assert_eq!(r["changed"], true);
    assert_eq!(r["depth"], 2);
    let r = c.call("indent_paragraph", json!({ "document_id": id, "index": 0 }));
    assert_eq!(r["changed"], false);
    assert!(r["note"].is_string());
    let r = c.call("outdent_paragraph", json!({ "document_id": id, "index": 0 }));
    assert_eq!(r["changed"], false);

    let r = c.call("move_paragraph", json!({ "document_id": id, "index": 6, "direction": "up" }));
    assert_eq!(r["to_index"], 5);
    assert_eq!(r["outline"][5]["text"], "Closing.");
    let r = c.call("move_paragraph", json!({ "document_id": id, "index": 5, "direction": "down" }));
    assert_eq!(r["outline"][6]["text"], "Closing.");
    let r = c.call("move_paragraph", json!({ "document_id": id, "index": 6, "to_index": 0 }));
    assert_eq!(r["outline"][0]["text"], "Closing.");
    assert_eq!(r["outline"][1]["text"], "First!");
    assert!(c.call_err("move_paragraph", json!({ "document_id": id, "index": 1 })).contains("exactly one"));
    assert!(c.call_err("move_paragraph", json!({ "document_id": id, "index": 1, "direction": "sideways" })).contains("must be one of"));

    let r = c.call("delete_paragraph", json!({ "document_id": id, "index": 0 }));
    assert_eq!(r["deleted_text"], "Closing.");
    assert_eq!(r["outline"].as_array().unwrap().len(), 6);

    let r = c.call("set_paragraphs", json!({ "document_id": id, "paragraphs": ["Only paragraph."] }));
    assert_eq!(r["outline"][0]["label"], "", "single paragraph is unnumbered");
    assert!(c.call_err("delete_paragraph", json!({ "document_id": id, "index": 0 })).contains("only paragraph"));
    assert!(c.call_err("delete_paragraph", json!({ "document_id": id })).contains("paragraph_id"));

    // Persisted, not just returned.
    let r = c.call("get_document", json!({ "document_id": id }));
    assert_eq!(r["document"]["paragraphs"][0]["text"], "Only paragraph.");
}

#[test]
fn lint_apply_fixes_and_layout_metrics() {
    let mut c = Client::new();
    let id = c.create_doc(json!({
        "subject": "summary of the fuel policy meeting",
        "from": { "org_symbol": "79 FS/DO" },
        "paragraphs": ["We met.", "We decided."],
    }));

    let r = c.call("lint_document", json!({ "document_id": id }));
    let rules: Vec<&str> = r["diagnostics"].as_array().unwrap().iter().map(|d| d["rule_id"].as_str().unwrap()).collect();
    assert!(rules.contains(&"TNQ-HDR-001"), "{rules:?}");
    assert!(rules.contains(&"TNQ-HDR-002"), "{rules:?}");
    assert!(r["lint_summary"]["errors"].as_u64().unwrap() >= 2);
    assert_eq!(r["lint_summary"]["export_ready"], false);
    let hdr2 = r["diagnostics"].as_array().unwrap().iter().find(|d| d["rule_id"] == "TNQ-HDR-002").unwrap();
    assert_eq!(hdr2["fix"], "TitleCaseSubject");
    assert_eq!(hdr2["fix_is_safe"], true);

    let r = c.call("lint_document", json!({ "document_id": id, "min_severity": "error" }));
    assert!(r["diagnostics"].as_array().unwrap().iter().all(|d| d["severity"] == "error"));

    // Targeted fix by rule id.
    let r = c.call("apply_fixes", json!({ "document_id": id, "rule_ids": ["TNQ-HDR-002"] }));
    assert_eq!(r["applied"][0]["fix"], "TitleCaseSubject");
    assert_eq!(r["applied"][0]["changed"], true);
    let doc = c.call("get_document", json!({ "document_id": id }));
    assert_eq!(doc["document"]["subject"], "Summary of the Fuel Policy Meeting");
    assert!(!doc["document"]["from"].is_null());

    // Explicit fix by name.
    let r = c.call("apply_fixes", json!({ "document_id": id, "fixes": ["RemoveFromField"] }));
    assert_eq!(r["applied"][0]["changed"], true);
    assert!(
        !r["remaining_diagnostics"].as_array().unwrap().iter().any(|d| d["rule_id"] == "TNQ-HDR-001")
    );

    // All safe fixes (nothing left to do is fine).
    c.call("update_document", json!({ "document_id": id, "subject": "another lowercase subject" }));
    let r = c.call("apply_fixes", json!({ "document_id": id }));
    assert_eq!(r["applied"][0]["mode"], "all_safe");
    let doc = c.call("get_document", json!({ "document_id": id }));
    assert_eq!(doc["document"]["subject"], "Another Lowercase Subject");
    assert!(c.call_err("apply_fixes", json!({ "document_id": id, "fixes": ["MakeItGood"] })).contains("must be one of"));

    let r = c.call("get_layout_metrics", json!({ "document_id": id }));
    assert_eq!(r["page_count"], 1);
    assert_eq!(r["font_size_pt"], 12.0);
    assert_eq!(r["signature_orphaned"], false);
    assert!(r["margins"]["left_in"].as_f64().unwrap() >= 1.0);
    assert!(r.get("pages").is_none());
    let r = c.call("get_layout_metrics", json!({ "document_id": id, "include_pages": true }));
    assert!(!r["pages"][0]["elements"].as_array().unwrap().is_empty());
}

#[test]
fn personnel_cache_and_signature_blocks() {
    let mut c = Client::new();
    let capt = c.create_person("Bestin", "Blue", "Capt");
    let col = c.create_person("Margarette", "Lewis", "Colonel");

    let r = c.call("search_personnel", json!({}));
    assert_eq!(r["total"], 2);
    let r = c.call("search_personnel", json!({ "query": "lew" }));
    assert_eq!(r["people"][0]["id"], col);
    assert_eq!(r["people"][0]["rank"], "Col");
    assert_eq!(r["people"][0]["display_name"], "Col Margarette Q. Lewis");
    assert_eq!(r["people"][0]["org_symbol"], "79 FS/DO");

    // Partial update keeps other fields; null clears.
    let r = c.call("upsert_person", json!({ "id": capt, "rank": "Maj", "dsn_phone": null }));
    assert_eq!(r["created"], false);
    assert_eq!(r["person"]["rank"], "Maj");
    assert_eq!(r["person"]["first_name"], "Bestin");
    assert!(r["person"]["dsn_phone"].is_null());
    assert!(c.call_err("upsert_person", json!({ "first_name": "No", "last_name": "Rank" })).contains("rank"));
    assert!(c.call_err("upsert_person", json!({ "first_name": "A", "last_name": "B", "rank": "Admiral" })).contains("unknown rank"));
    assert!(c.call_err("upsert_person", json!({ "first_name": "A", "last_name": "B", "rank": "Capt", "branch": "RAF" })).contains("must be one of"));

    let gs = c.call("upsert_person", json!({ "first_name": "Ann", "last_name": "Civ", "rank": "GS-13", "branch": "DAF", "is_default_author": true }));
    assert_eq!(gs["person"]["rank"], "GS-13");
    assert_eq!(gs["person"]["is_default_author"], true);
    let gs_id = gs["person"]["id"].as_str().unwrap().to_string();

    // Single signer on an official memo: Colonel spelled out.
    let id = c.create_doc(json!({ "kind": "OfficialMemo", "subject": "Dual Signature Test", "apply_default_author": false }));
    let r = c.call("apply_signature_from_person", json!({ "document_id": id, "person_id": col, "set_from": true }));
    assert_eq!(r["signature"]["name_line"], "MARGARETTE Q. LEWIS, Colonel, USAF");
    assert!(r["dual_signature_left"].is_null());
    let doc = c.call("get_document", json!({ "document_id": id }));
    assert_eq!(doc["document"]["from"]["org_symbol"], "79 FS/DO");

    // Dual: junior (Maj) left, senior (Col) right, regardless of argument order.
    let r = c.call(
        "apply_signature_from_person",
        json!({ "document_id": id, "person_id": capt, "second_person_id": col, "electronic_signed_stamp": true }),
    );
    assert_eq!(r["senior_person_id"], col);
    assert_eq!(r["junior_person_id"], capt);
    assert_eq!(r["signature"]["name_line"], "MARGARETTE Q. LEWIS, Colonel, USAF");
    assert_eq!(r["dual_signature_left"]["name_line"], "BESTIN Q. BLUE, Maj, USAF");
    assert_eq!(r["dual_signature_left"]["electronic_signed_stamp"], true);
    let layout = c.call("get_layout_metrics", json!({ "document_id": id }));
    assert_eq!(layout["signature_rects"].as_array().unwrap().len(), 2);
    assert!(
        c.call_err("apply_signature_from_person", json!({ "document_id": id, "person_id": col, "second_person_id": col }))
            .contains("two different")
    );

    // Frecency bookkeeping recorded the uses.
    let r = c.call("search_personnel", json!({ "query": "lewis" }));
    assert!(r["people"][0]["use_count"].as_u64().unwrap() >= 2);

    let r = c.call("set_default_author", json!({ "person_id": capt }));
    assert_eq!(r["default_author"]["id"], capt);
    let r = c.call("search_personnel", json!({ "query": "civ" }));
    assert_eq!(r["people"][0]["is_default_author"], false);

    let r = c.call("delete_person", json!({ "person_id": gs_id }));
    assert_eq!(r["deleted"], true);
    assert!(c.call_err("delete_person", json!({ "person_id": gs_id })).contains("not found"));
    assert!(c.call_err("set_default_author", json!({ "person_id": gs_id })).contains("not found"));
    assert_eq!(c.call("search_personnel", json!({ "limit": 1 }))["people"].as_array().unwrap().len(), 1);
}

#[test]
fn cac_certificate_listing_and_person_import() {
    let mut c = Client::new();
    let r = c.call("list_cac_certificates", json!({}));
    assert_eq!(r["status"], "ok");
    let certs = r["certificates"].as_array().unwrap();
    assert_eq!(certs.len(), 1, "only the valid signing certificate is listed");
    assert_eq!(certs[0]["identity"]["last_name"], "Blue");
    let cert_id = certs[0]["id"].as_str().unwrap().to_string();

    let r = c.call("import_person_from_cac", json!({ "cert_id": cert_id, "rank": "Capt", "org_symbol": "79 FS/DO" }));
    assert_eq!(r["saved"], true);
    assert_eq!(r["merged_with_existing"], false);
    assert_eq!(r["edipi"], "1234567890");
    assert_eq!(r["person"]["first_name"], "Bestin");
    assert_eq!(r["person"]["last_name"], "Blue");
    assert_eq!(r["person"]["middle_initial"], "D");
    assert_eq!(r["person"]["email"], MOCK_EMAIL);
    assert_eq!(r["person"]["rank"], "Capt");
    let person_id = r["person"]["id"].as_str().unwrap().to_string();

    // Re-importing merges into the same record and keeps fields not on the card.
    let r = c.call("import_person_from_cac", json!({ "is_default_author": true }));
    assert_eq!(r["merged_with_existing"], true);
    assert_eq!(r["person"]["id"], person_id);
    assert_eq!(r["person"]["rank"], "Capt");
    assert_eq!(r["person"]["is_default_author"], true);

    // Explicit CN, preview only.
    let r = c.call("import_person_from_cac", json!({ "subject_cn": "DOE.JANE.Q.9999999999", "save": false }));
    assert_eq!(r["saved"], false);
    assert_eq!(r["person"]["first_name"], "Jane");
    assert_eq!(c.call("search_personnel", json!({}))["total"], 1);

    assert!(c.call_err("import_person_from_cac", json!({ "subject_cn": "NODOTS" })).contains("DoD"));
    assert!(c.call_err("import_person_from_cac", json!({ "cert_id": "0000000000000000" })).contains("not found"));

    let mut empty = Client::with_provider(MockSmartCardProvider::without_card());
    let r = empty.call("list_cac_certificates", json!({}));
    assert_eq!(r["certificates"], json!([]));
    assert_ne!(r["status"], "ok");
    assert!(empty.call_err("import_person_from_cac", json!({})).contains("no smart card"));
}

#[test]
fn templates_builtin_and_custom() {
    let mut c = Client::new();
    let r = c.call("list_templates", json!({}));
    let templates = r["templates"].as_array().unwrap();
    assert!(templates.iter().any(|t| t["id"] == "mfr-blank" && t["source"] == "builtin"));
    assert!(templates.iter().any(|t| t["id"] == "official-memo"));

    let author = c.create_person("Bestin", "Blue", "Capt");
    c.call("set_default_author", json!({ "person_id": author }));
    let id = c.create_doc(json!({
        "subject": "Weekly Status for {{AUTHOR_ORG}}",
        "paragraphs": ["Contact {{AUTHOR_NAME}} at DSN {{AUTHOR_DSN}}."],
        "apply_default_author": false,
    }));
    let r = c.call("save_custom_template", json!({ "document_id": id, "name": "Weekly Status", "description": "Status MFR" }));
    assert_eq!(r["source"], "custom");
    let template_id = r["id"].as_str().unwrap().to_string();
    assert!(c.call_err("save_custom_template", json!({ "document_id": id, "name": "  " })).contains("blank"));

    let r = c.call("list_templates", json!({}));
    assert!(r["templates"].as_array().unwrap().iter().any(|t| t["id"] == template_id));

    // By name: placeholders expanded from the default author.
    let r = c.call("create_document", json!({ "template_id": "weekly status" }));
    assert_eq!(r["document"]["paragraphs"][0]["text"], "Contact Capt Bestin Q. Blue at DSN 555-1234.");
    assert_eq!(r["document"]["signature"]["name_line"], "BESTIN Q. BLUE");
    assert_ne!(r["document"]["id"], id);
    // By id.
    let r = c.call("create_document", json!({ "template_id": template_id, "apply_default_author": false }));
    // By id without an author: placeholders become fill-in-the-blank text, never raw `{{...}}`.
    assert_eq!(r["document"]["paragraphs"][0]["text"], "Contact [Rank Name] at DSN XXX-XXXX.");

    // Built-in official memo: placeholder FROM: replaced by the author.
    let r = c.call("create_document", json!({ "template_id": "official-memo" }));
    assert_eq!(r["document"]["kind"], "OfficialMemo");
    assert_eq!(r["document"]["signature"]["name_line"], "BESTIN Q. BLUE, Capt, USAF");

    assert!(c.call_err("create_document", json!({ "template_id": "no-such-template" })).contains("list_templates"));
}

#[test]
fn export_formats_and_lint_guardrail() {
    let mut c = Client::new();
    let author = c.create_person("Bestin", "Blue", "Capt");
    c.call("set_default_author", json!({ "person_id": author }));
    let id = c.create_doc(json!({
        "subject": "Fuel Policy Review",
        "paragraphs": ["The squadron reviewed the fuel policy.", "No changes are required."],
    }));
    let lint = c.call("lint_document", json!({ "document_id": id }));
    assert_eq!(lint["lint_summary"]["errors"], 0, "{lint}");

    let r = c.call("export_document", json!({ "document_id": id, "format": "plaintext" }));
    assert_eq!(r["encoding"], "utf-8");
    assert!(r["content"].as_str().unwrap().contains("SUBJECT:  Fuel Policy Review"));
    let r = c.call("export_document", json!({ "document_id": id, "format": "markdown" }));
    assert_eq!(r["mime_type"], "text/markdown");
    assert!(r["content"].as_str().unwrap().contains("Fuel Policy Review"));
    let r = c.call("export_document", json!({ "document_id": id, "format": "mfr_json" }));
    let envelope: Value = serde_json::from_str(r["content"].as_str().unwrap()).unwrap();
    assert_eq!(envelope["schema_version"], 1);
    assert_eq!(envelope["document"]["id"], id);
    let r = c.call("export_document", json!({ "document_id": id, "format": "pdf" }));
    assert_eq!(r["encoding"], "base64");
    assert!(r["content"].as_str().unwrap().starts_with("JVBER"), "%PDF magic");
    let r = c.call("export_document", json!({ "document_id": id, "format": "docx" }));
    assert!(r["content"].as_str().unwrap().starts_with("UEsD"), "PK zip magic");

    let dir = temp_dir("export");
    let path = dir.join("memo.pdf");
    let r = c.call(
        "export_document",
        json!({ "document_id": id, "format": "pdf", "output_path": path.to_str().unwrap(), "reserve_signature_field": true }),
    );
    assert_eq!(r["output_path"], path.to_str().unwrap());
    assert!(r.get("content").is_none());
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.starts_with(b"%PDF"));
    assert_eq!(r["bytes"], bytes.len());
    assert!(String::from_utf8_lossy(&bytes).contains("/FT /Sig"));
    assert!(c.call_err("export_document", json!({ "document_id": id, "format": "docx", "reserve_signature_field": true })).contains("pdf"));
    assert!(c.call_err("export_document", json!({ "document_id": id, "format": "pdf", "output_path": "relative.pdf" })).contains("absolute"));
    assert!(c.call_err("export_document", json!({ "document_id": id, "format": "rtf" })).contains("must be one of"));

    // Guardrail: an MFR with a FROM: line is a Tongue & Quill error.
    c.call("update_document", json!({ "document_id": id, "from": { "org_symbol": "79 FS/DO" } }));
    let err = c.call_err("export_document", json!({ "document_id": id, "format": "pdf" }));
    assert!(err.contains("Export blocked") && err.contains("TNQ-HDR-001"), "{err}");
    let r = c.call("export_document", json!({ "document_id": id, "format": "plaintext", "fail_on_lint_errors": false }));
    assert!(r["lint_summary"]["errors"].as_u64().unwrap() >= 1);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn prepare_cac_sign_pdf_reserves_signature_fields() {
    let mut c = Client::new();
    let id = c.create_doc(json!({ "subject": "Signature Prep", "paragraphs": ["Text one.", "Text two."] }));
    assert!(c.call_err("prepare_cac_sign_pdf", json!({ "document_id": id })).contains("apply_signature_from_person"));

    let junior = c.create_person("Bestin", "Blue", "Capt");
    let senior = c.create_person("Margarette", "Lewis", "Col");
    c.call("apply_signature_from_person", json!({ "document_id": id, "person_id": senior, "second_person_id": junior }));

    let r = c.call("prepare_cac_sign_pdf", json!({ "document_id": id }));
    let fields = r["signature_fields"].as_array().unwrap();
    assert_eq!(fields.len(), 2);
    assert!(fields.iter().any(|f| f["role"] == "Primary"));
    assert!(fields.iter().any(|f| f["role"] == "Junior"));
    let rect = fields[0]["pdf_rect"].as_array().unwrap();
    assert_eq!(rect.len(), 4);
    assert!(rect[2].as_f64().unwrap() > rect[0].as_f64().unwrap());
    assert_eq!(r["signers"].as_array().unwrap().len(), 2);
    assert!(r["next_steps"].as_str().unwrap().contains("PIN"));
    assert_eq!(r["encoding"], "base64");

    let dir = temp_dir("sign");
    let path = dir.join("to-sign.pdf");
    let r = c.call("prepare_cac_sign_pdf", json!({ "document_id": id, "output_path": path.to_str().unwrap() }));
    assert_eq!(r["output_path"], path.to_str().unwrap());
    let pdf = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).to_string();
    assert_eq!(pdf.matches("/FT /Sig").count(), 2);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn pins_and_unknown_arguments_are_rejected_without_echo() {
    let mut c = Client::new();
    let id = c.create_doc(json!({ "subject": "Security Test" }));
    let secret = "77777777";
    for args in [
        json!({ "document_id": id, "pin": secret }),
        json!({ "document_id": id, "smart_card_PIN": secret }),
        json!({ "document_id": id, "paragraphs": [{ "text": "x", "password": secret }] }),
    ] {
        for tool in ["prepare_cac_sign_pdf", "set_paragraphs", "export_document"] {
            let resp = c.request("tools/call", json!({ "name": tool, "arguments": args.clone() }));
            let raw = resp.to_string();
            assert!(!raw.contains(secret), "PIN value echoed back: {raw}");
            assert_eq!(resp["result"]["isError"], true);
            assert!(resp["result"]["content"][0]["text"].as_str().unwrap().contains("never accepted over MCP"));
        }
    }

    let err = c.call_err("get_document", json!({ "document_id": id, "bogus": 1 }));
    assert!(err.contains("unknown argument `bogus`"));
    let err = c.call_err("get_document", json!({}));
    assert!(err.contains("missing required argument `document_id`"));
    let err = c.call_err("get_document", json!({ "document_id": 5 }));
    assert!(err.contains("must be of type string"));

    let resp = c.request("tools/call", json!({ "name": "sign_with_pin_now", "arguments": {} }));
    assert_eq!(resp["error"]["code"], mfr_mcp::jsonrpc::INVALID_PARAMS);
    let resp = c.request("tools/call", json!({ "arguments": {} }));
    assert_eq!(resp["error"]["code"], mfr_mcp::jsonrpc::INVALID_PARAMS);
    let resp = c.request("tools/call", json!({ "name": "list_templates", "arguments": [] }));
    assert_eq!(resp["error"]["code"], mfr_mcp::jsonrpc::INVALID_PARAMS);
}

#[test]
fn run_loop_serves_a_scripted_stdio_session() {
    let server = McpServer::new(LocalStore::open_in_memory().unwrap(), Box::new(MockSmartCardProvider::new()));
    let mut server = server;
    let script = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": { "name": "x", "version": "1" } } }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "create_document", "arguments": { "subject": "Scripted Session" } } }),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "list_documents" } }),
    ];
    let input: String = script.iter().map(|v| format!("{v}\n")).collect();
    let mut output = Vec::new();
    server.run(input.as_bytes(), &mut output).unwrap();
    let lines: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(lines[1]["result"]["isError"], false);
    let listed: Value = serde_json::from_str(lines[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(listed["documents"][0]["subject"], "Scripted Session");
}

#[test]
fn binary_speaks_stdio_and_honors_db_override() {
    let dir = temp_dir("bin");
    let db = dir.join("agent.db");
    let mut child = Command::new(env!("CARGO_BIN_EXE_mfr-mcp"))
        .arg("--db")
        .arg(&db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn mfr-mcp");
    {
        let mut stdin = child.stdin.take().unwrap();
        let msgs = [
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "bin-test", "version": "1" } } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "create_document", "arguments": { "subject": "Created Over Stdio" } } }),
        ];
        for m in msgs {
            writeln!(stdin, "{m}").unwrap();
        }
    }
    let stdout = BufReader::new(child.stdout.take().unwrap());
    let lines: Vec<Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
        .collect();
    assert!(child.wait().unwrap().success());
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "mfr-studio");
    assert_eq!(lines[1], json!({ "jsonrpc": "2.0", "id": 2, "result": {} }));
    assert_eq!(lines[2]["result"]["isError"], false);

    // The document landed in the overridden database (shared WAL store with the app).
    let store = LocalStore::open_path(&db).unwrap();
    let docs = store.list_documents().unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].subject, "Created Over Stdio");
    drop(store);

    let out = Command::new(env!("CARGO_BIN_EXE_mfr-mcp")).arg("--bogus").output().unwrap();
    assert!(!out.status.success());
    let out = Command::new(env!("CARGO_BIN_EXE_mfr-mcp")).arg("--version").output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("mfr-mcp "));
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn resources_roundtrip_covers_rules_templates_personnel_and_documents() {
    let mut c = Client::new();

    // 1. Capabilities advertised in initialize include tools, resources, and prompts.
    let init = c.request(
        "initialize",
        json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "res-test", "version": "1.0" },
        }),
    );
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert!(init["result"]["capabilities"]["resources"].is_object());
    assert!(init["result"]["capabilities"]["prompts"].is_object());

    // 2. Seed a person (default author), a document, and a custom template.
    let pid = c.create_person("Jane", "Doe", "Maj");
    c.call("set_default_author", json!({ "person_id": pid }));
    let doc_id = c.create_doc(json!({
        "template_id": "mfr-blank",
        "subject": "Weekly Operations Synchronization",
        "paragraphs": [
            { "depth": 0, "text": "This memorandum records the weekly operations synchronization." },
            { "depth": 0, "text": "Flight commanders will submit updated schedules by Friday." },
        ],
    }));
    c.call(
        "save_custom_template",
        json!({ "document_id": doc_id, "name": "Ops Sync", "description": "Weekly ops sync" }),
    );

    // 3. resources/list contains static resources + the stored document.
    let listed = c.request("resources/list", json!({}));
    let resources = listed["result"]["resources"].as_array().unwrap();
    let uris: Vec<&str> = resources
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect();
    assert!(uris.contains(&"mfr://rules/afh33-337"));
    assert!(uris.contains(&"mfr://templates"));
    assert!(uris.contains(&"mfr://personnel"));
    assert!(uris.contains(&format!("mfr://documents/{doc_id}").as_str()));

    // 4. resources/templates/list exposes both document URI templates.
    let tmpls = c.request("resources/templates/list", json!({}));
    let tmpl_uris: Vec<&str> = tmpls["result"]["resourceTemplates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["uriTemplate"].as_str().unwrap())
        .collect();
    assert_eq!(
        tmpl_uris,
        vec!["mfr://documents/{id}", "mfr://documents/{id}/text"]
    );

    // 5. Read mfr://rules/afh33-337.
    let rules = c.request("resources/read", json!({ "uri": "mfr://rules/afh33-337" }));
    assert_eq!(rules["result"]["contents"][0]["mimeType"], "text/markdown");
    let rules_text = rules["result"]["contents"][0]["text"].as_str().unwrap();
    assert!(rules_text.contains("AFH 33-337"));
    assert!(rules_text.contains("MEMORANDUM FOR  RECORD"));
    assert!(rules_text.contains("TNQ-HDR-001"));

    // 6. Read mfr://templates (built-in + custom).
    let templates = c.request("resources/read", json!({ "uri": "mfr://templates" }));
    assert_eq!(templates["result"]["contents"][0]["mimeType"], "application/json");
    let tpl_json: Value =
        serde_json::from_str(templates["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    let tpl_arr = tpl_json["templates"].as_array().unwrap();
    assert!(tpl_arr.iter().any(|t| t["id"] == "mfr-blank" && t["source"] == "builtin"));
    assert!(tpl_arr.iter().any(|t| t["name"] == "Ops Sync" && t["source"] == "custom"));

    // 7. Read mfr://personnel.
    let personnel = c.request("resources/read", json!({ "uri": "mfr://personnel" }));
    assert_eq!(personnel["result"]["contents"][0]["mimeType"], "application/json");
    let ppl_json: Value =
        serde_json::from_str(personnel["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(ppl_json["count"], 1);
    assert_eq!(ppl_json["default_author_id"], pid);
    assert_eq!(ppl_json["personnel"][0]["last_name"], "Doe");

    // 8. Read mfr://documents/{id} (JSON) and mfr://documents/{id}/text (Plain Text).
    let doc_res = c.request(
        "resources/read",
        json!({ "uri": format!("mfr://documents/{doc_id}") }),
    );
    assert_eq!(doc_res["result"]["contents"][0]["mimeType"], "application/json");
    let doc_json: Value =
        serde_json::from_str(doc_res["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(doc_json["document"]["id"], doc_id);
    assert_eq!(doc_json["outline"][0]["label"], "1.");
    assert_eq!(doc_json["lint_summary"]["errors"], 0);

    let text_res = c.request(
        "resources/read",
        json!({ "uri": format!("mfr://documents/{doc_id}/text") }),
    );
    assert_eq!(text_res["result"]["contents"][0]["mimeType"], "text/plain");
    let plain = text_res["result"]["contents"][0]["text"].as_str().unwrap();
    assert!(plain.contains("MEMORANDUM FOR  RECORD"));
    assert!(plain.contains("SUBJECT:  Weekly Operations Synchronization"));
    assert!(plain.contains("1.  This memorandum records the weekly operations synchronization."));

    // 9. Unknown resource URI returns MCP RESOURCE_NOT_FOUND (-32002).
    let missing = c.request("resources/read", json!({ "uri": "mfr://documents/does-not-exist" }));
    assert_eq!(missing["error"]["code"], mfr_mcp::jsonrpc::RESOURCE_NOT_FOUND);
}

#[test]
fn prompts_roundtrip_covers_draft_review_and_convert_notes() {
    let mut c = Client::new();

    // 1. prompts/list returns all three guided prompts.
    let listed = c.request("prompts/list", json!({}));
    let prompts = listed["result"]["prompts"].as_array().unwrap();
    let names: Vec<&str> = prompts
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["draft_mfr", "review_mfr", "convert_notes_to_mfr"]);

    // 2. prompts/get draft_mfr.
    let draft = c.request(
        "prompts/get",
        json!({
            "name": "draft_mfr",
            "arguments": {
                "topic": "Annual Training Waiver",
                "document_kind": "MfrSeparatePage",
                "template_id": "mfr-policy",
                "export_format": "pdf",
            }
        }),
    );
    assert!(draft.get("error").is_none());
    let draft_text = draft["result"]["messages"][0]["content"]["text"].as_str().unwrap();
    assert!(draft_text.contains("Annual Training Waiver"));
    assert!(draft_text.contains("lint_document"));
    assert!(draft_text.contains("apply_fixes"));

    // 3. prompts/get review_mfr on a real stored document.
    let doc_id = c.create_doc(json!({ "subject": "bad lowercase subject" }));
    let review = c.request(
        "prompts/get",
        json!({
            "name": "review_mfr",
            "arguments": { "document_id": doc_id, "auto_fix": "true" }
        }),
    );
    assert!(review.get("error").is_none());
    let review_text = review["result"]["messages"][0]["content"]["text"].as_str().unwrap();
    assert!(review_text.contains(&doc_id));
    assert!(review_text.contains("bad lowercase subject"));
    assert!(review_text.contains("lint_document"));

    // 4. prompts/get convert_notes_to_mfr.
    let convert = c.request(
        "prompts/get",
        json!({
            "name": "convert_notes_to_mfr",
            "arguments": {
                "notes": "Spoke with 79 OSS/DO on 14 Oct. Approved simulator reallocation for Q1.",
                "subject": "Simulator Reallocation Approval",
            }
        }),
    );
    assert!(convert.get("error").is_none());
    let convert_text = convert["result"]["messages"][0]["content"]["text"].as_str().unwrap();
    assert!(convert_text.contains("Spoke with 79 OSS/DO"));
    assert!(convert_text.contains("MfrSeparatePage"));
    assert!(convert_text.contains("Simulator Reallocation Approval"));

    // 5. Missing required argument or unknown prompt returns INVALID_PARAMS (-32602).
    let bad = c.request("prompts/get", json!({ "name": "draft_mfr", "arguments": {} }));
    assert_eq!(bad["error"]["code"], mfr_mcp::jsonrpc::INVALID_PARAMS);

    let unknown = c.request("prompts/get", json!({ "name": "nope" }));
    assert_eq!(unknown["error"]["code"], mfr_mcp::jsonrpc::INVALID_PARAMS);
}
