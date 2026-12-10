//! End-to-end MCP agent workflow over real stdio (Tasker 17).
//!
//! Spawns the actual `mfr-mcp` binary with a throwaway `--db`, then plays an AI agent:
//! `initialize` -> `create_document` -> `update_document` -> `set_paragraphs` -> `lint_document`
//! -> `apply_fixes` -> `export_document` (PDF / DOCX / Markdown / plain text), asserting the
//! lint guardrail, zero AFH 33-337 errors after fixing, and byte-valid exports.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use common::fixtures;
use common::*;
use mfr_core::MfrDocument;
use mfr_export::{ExportFormat, export_document, layout_for_export};
use mfr_layout::{SignatureRole, layout_document};
use mfr_sign::mock::{MockCertKind, MockSmartCardProvider};
use mfr_store::LocalStore;
use serde_json::{Value, json};

/// A live `mfr-mcp` child process speaking newline-delimited JSON-RPC 2.0.
struct Agent {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
    db: PathBuf,
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mfr-e2e-{tag}-{}-{}", std::process::id(), uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

impl Agent {
    fn spawn(db: PathBuf) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_mfr-mcp"))
            .arg("--db")
            .arg(&db)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn mfr-mcp");
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self { child, stdin, stdout, next_id: 0, db }
    }

    fn send(&mut self, msg: &Value) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line).expect("read response");
        assert!(n > 0, "server closed stdout before answering {method}");
        let v: Value = serde_json::from_str(line.trim_end()).expect("response is one JSON object per line");
        assert_eq!(v["jsonrpc"], "2.0");
        assert_eq!(v["id"], id, "response id must echo the request id");
        v
    }

    fn initialize(&mut self) -> Value {
        let init = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "golden-qa-agent", "version": "1.0" },
            }),
        );
        self.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        init
    }

    fn raw(&mut self, tool: &str, args: Value) -> Value {
        let resp = self.request("tools/call", json!({ "name": tool, "arguments": args }));
        assert!(resp.get("error").is_none(), "{tool}: protocol error {resp}");
        resp["result"].clone()
    }

    fn call(&mut self, tool: &str, args: Value) -> Value {
        let r = self.raw(tool, args);
        let text = r["content"][0]["text"].as_str().unwrap();
        assert_eq!(r["isError"], false, "{tool} failed: {text}");
        serde_json::from_str(text).unwrap()
    }

    fn call_err(&mut self, tool: &str, args: Value) -> String {
        let r = self.raw(tool, args);
        assert_eq!(r["isError"], true, "{tool} unexpectedly succeeded: {r}");
        r["content"][0]["text"].as_str().unwrap().to_string()
    }

    /// Closes stdin and waits for a clean exit (EOF is a normal shutdown).
    fn shutdown(mut self) -> PathBuf {
        drop(self.stdin.take());
        let mut rest = String::new();
        self.stdout.read_line(&mut rest).unwrap();
        assert!(rest.is_empty(), "unexpected trailing output: {rest}");
        assert!(self.child.wait().unwrap().success(), "mfr-mcp must exit 0 on stdin EOF");
        self.db
    }
}

// --- tiny std-only base64 decoder ---------------------------------------------------------

fn b64_decode(input: &str) -> Vec<u8> {
    let val = |c: u8| -> u32 {
        match c {
            b'A'..=b'Z' => u32::from(c - b'A'),
            b'a'..=b'z' => u32::from(c - b'a') + 26,
            b'0'..=b'9' => u32::from(c - b'0') + 52,
            b'+' => 62,
            b'/' => 63,
            other => panic!("invalid base64 byte {other}"),
        }
    };
    let bytes: Vec<u8> = input.bytes().filter(|&b| b != b'=' && !b.is_ascii_whitespace()).collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut acc = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            acc |= val(c) << (18 - 6 * i);
        }
        out.push((acc >> 16) as u8);
        if chunk.len() > 2 {
            out.push((acc >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(acc as u8);
        }
    }
    out
}

#[test]
fn b64_decoder_matches_known_vectors() {
    assert_eq!(b64_decode("TWFu"), b"Man");
    assert_eq!(b64_decode("TWE="), b"Ma");
    assert_eq!(b64_decode("TQ=="), b"M");
    assert_eq!(b64_decode("JVBERi0="), b"%PDF-");
}

/// Decoded bytes of an `export_document` result, whatever its encoding.
fn exported_bytes(r: &Value) -> Vec<u8> {
    let content = r["content"].as_str().expect("inline content");
    match r["encoding"].as_str().unwrap() {
        "base64" => b64_decode(content),
        "utf-8" => content.as_bytes().to_vec(),
        other => panic!("unknown encoding {other}"),
    }
}

fn error_rules(lint: &Value, severity: &str) -> Vec<String> {
    lint["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["severity"] == severity)
        .map(|d| d["rule_id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn agent_workflow_create_edit_lint_fix_export_all_formats() {
    let dir = temp_dir("workflow");
    let mut agent = Agent::spawn(dir.join("agent.db"));

    // initialize -------------------------------------------------------------------------
    let init = agent.initialize();
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(init["result"]["serverInfo"]["name"], "mfr-studio");
    assert!(init["result"]["capabilities"]["tools"].is_object());

    let listed = agent.request("tools/list", json!({}));
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for needed in [
        "create_document", "update_document", "set_paragraphs", "lint_document", "apply_fixes",
        "export_document", "get_layout_metrics", "prepare_cac_sign_pdf",
    ] {
        assert!(names.contains(&needed), "tools/list is missing {needed}");
    }

    // create_document: deliberately sloppy, as an agent's first draft often is -----------
    let created = agent.call(
        "create_document",
        json!({
            "template_id": "mfr-blank",
            "apply_default_author": false,
            "subject": "summary of the annual fuel policy review",
            "date": "2026-10-15",
        }),
    );
    let id = created["document"]["id"].as_str().unwrap().to_string();
    assert_eq!(created["document"]["kind"], "MfrSeparatePage");

    // update_document: introduce a FROM: line (illegal on a separate-page MFR) and a signer.
    agent.call(
        "update_document",
        json!({
            "document_id": id,
            "from": { "org_symbol": "79 FS/DO" },
            "signature": { "name_line": "BESTIN D. BLUE", "title_or_office_line": "79 FS/DO" },
        }),
    );

    // set_paragraphs: three top-level paragraphs with a lettered pair under the second.
    let state = agent.call(
        "set_paragraphs",
        json!({
            "document_id": id,
            "paragraphs": [
                "On 14 October 2026, the squadron reviewed the annual fuel policy with the logistics readiness squadron.",
                { "text": "The review produced two decisions:", "depth": 0 },
                { "text": "Retain the current fuel-ordering schedule through fiscal year 2027.", "depth": 1 },
                { "text": "Brief the results to the operations group commander by 30 November 2026.", "depth": 1 },
                "I will track both decisions to completion and record the results.",
            ],
        }),
    );
    let labels: Vec<&str> = state["outline"].as_array().unwrap().iter().map(|p| p["label"].as_str().unwrap()).collect();
    assert_eq!(labels, ["1.", "2.", "a.", "b.", "3."], "automatic AFH 33-337 numbering");

    // lint_document: the draft has real Tongue & Quill errors ----------------------------
    let lint = agent.call("lint_document", json!({ "document_id": id }));
    let errs = error_rules(&lint, "error");
    assert!(errs.contains(&"TNQ-HDR-001".to_string()), "{errs:?}");
    assert!(errs.contains(&"TNQ-HDR-002".to_string()), "{errs:?}");
    assert_eq!(lint["lint_summary"]["export_ready"], false);

    // The export guardrail refuses every format until the errors are fixed.
    for format in ["pdf", "docx", "markdown", "plaintext"] {
        let err = agent.call_err("export_document", json!({ "document_id": id, "format": format }));
        assert!(err.contains("Export blocked") && err.contains("TNQ-HDR-001"), "{format}: {err}");
    }

    // apply_fixes: all safe fixes clear every error --------------------------------------
    let fixed = agent.call("apply_fixes", json!({ "document_id": id }));
    assert_eq!(fixed["applied"][0]["mode"], "all_safe");
    let relint = agent.call("lint_document", json!({ "document_id": id }));
    assert_eq!(relint["lint_summary"]["errors"], 0, "{relint}");
    assert_eq!(relint["lint_summary"]["export_ready"], true);
    let doc = agent.call("get_document", json!({ "document_id": id }));
    assert_eq!(doc["document"]["subject"], "Summary of the Annual Fuel Policy Review");
    assert!(doc["document"]["from"].is_null(), "FROM: removed from the MFR");

    let metrics = agent.call("get_layout_metrics", json!({ "document_id": id }));
    assert_eq!(metrics["page_count"], 1);
    assert_eq!(metrics["signature_orphaned"], false);

    // export_document: all four formats, valid bytes -------------------------------------
    let pdf = agent.call("export_document", json!({ "document_id": id, "format": "pdf" }));
    assert_eq!(pdf["mime_type"], "application/pdf");
    assert_eq!(pdf["lint_summary"]["errors"], 0);
    let pdf_bytes = exported_bytes(&pdf);
    assert_eq!(pdf_bytes.len() as u64, pdf["bytes"].as_u64().unwrap());
    assert_valid_pdf("mcp pdf", &pdf_bytes, 1);

    let docx = agent.call("export_document", json!({ "document_id": id, "format": "docx" }));
    let docx_xml = assert_valid_docx("mcp docx", &exported_bytes(&docx));
    assert!(docx_xml.contains("Summary of the Annual Fuel Policy Review"));

    let md = agent.call("export_document", json!({ "document_id": id, "format": "markdown" }));
    assert_eq!(md["mime_type"], "text/markdown");
    let md_text = String::from_utf8(exported_bytes(&md)).unwrap();
    assert!(md_text.contains("Summary of the Annual Fuel Policy Review"));
    assert!(md_text.contains("The review produced two decisions"));

    let txt = agent.call("export_document", json!({ "document_id": id, "format": "plaintext" }));
    let txt_text = String::from_utf8(exported_bytes(&txt)).unwrap();
    assert!(txt_text.contains("MEMORANDUM FOR  RECORD"), "{txt_text}");
    assert!(txt_text.contains("SUBJECT:  Summary of the Annual Fuel Policy Review"));
    assert!(!txt_text.contains("FROM:"));
    assert!(txt_text.contains("2.  The review produced two decisions:"));
    assert!(txt_text.contains("    a.  Retain the current fuel-ordering schedule"));
    assert!(txt_text.contains("BESTIN D. BLUE"));

    // Bytes returned over MCP are exactly what the library produces for the stored document.
    let db = agent.shutdown();
    let store = LocalStore::open_path(&db).unwrap();
    let stored: MfrDocument = store.list_documents().unwrap().into_iter().next().expect("document persisted");
    assert_eq!(stored.id.to_string(), id);
    assert_no_lint_errors("persisted document", &stored);
    assert_eq!(export_document(&stored, ExportFormat::PlainText).unwrap(), txt_text.as_bytes());
    assert_eq!(export_document(&stored, ExportFormat::Markdown).unwrap(), md_text.as_bytes());
    assert_eq!(export_document(&stored, ExportFormat::Pdf).unwrap(), pdf_bytes);
    assert_eq!(export_document(&stored, ExportFormat::Docx).unwrap(), exported_bytes(&docx));
    drop(store);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn agent_prepares_a_cac_pdf_that_a_human_then_signs() {
    let dir = temp_dir("sign");
    let mut agent = Agent::spawn(dir.join("agent.db"));
    agent.initialize();

    let junior = agent.call(
        "upsert_person",
        json!({ "first_name": "Bestin", "middle_initial": "D", "last_name": "Blue", "rank": "Capt", "duty_title": "Flight Commander", "org_symbol": "79 fs/do", "org_name": "79th Fighter Squadron" }),
    );
    let senior = agent.call(
        "upsert_person",
        json!({ "first_name": "Margarette", "middle_initial": "S", "last_name": "Lewis", "rank": "Colonel", "duty_title": "Commander", "org_symbol": "79 fs/cc", "org_name": "79th Fighter Squadron" }),
    );
    let junior_id = junior["person"]["id"].as_str().unwrap();
    let senior_id = senior["person"]["id"].as_str().unwrap();

    let created = agent.call(
        "create_document",
        json!({ "apply_default_author": false, "subject": "Joint Coordination Record", "paragraphs": ["We coordinated the plan.", "Both commanders concur."] }),
    );
    let id = created["document"]["id"].as_str().unwrap().to_string();
    // No signer yet: preparing for CAC is refused with guidance.
    assert!(agent.call_err("prepare_cac_sign_pdf", json!({ "document_id": id })).contains("apply_signature_from_person"));
    // Argument order is irrelevant: the junior signer lands at the left margin.
    agent.call("apply_signature_from_person", json!({ "document_id": id, "person_id": senior_id, "second_person_id": junior_id }));
    assert_eq!(agent.call("lint_document", json!({ "document_id": id }))["lint_summary"]["errors"], 0);

    let prep = agent.call("prepare_cac_sign_pdf", json!({ "document_id": id }));
    assert_eq!(prep["signature_fields"].as_array().unwrap().len(), 2);
    let reserved = b64_decode(prep["content"].as_str().unwrap());
    assert_valid_pdf("reserved", &reserved, 1);
    assert!(prep["next_steps"].as_str().unwrap().contains("PIN"));

    // PINs are never accepted over MCP, and are never echoed back.
    let leak = agent.raw("prepare_cac_sign_pdf", json!({ "document_id": id, "pin": "77777777" }));
    assert_eq!(leak["isError"], true);
    assert!(!leak.to_string().contains("77777777"));

    let db = agent.shutdown();
    let stored = LocalStore::open_path(&db).unwrap().list_documents().unwrap().remove(0);
    assert!(stored.dual_signature_left.as_ref().unwrap().name_line.contains("BESTIN"));
    assert!(stored.signature.as_ref().unwrap().name_line.contains("LEWIS"));

    // The human side: sign the prepared PDF with the CAC (mock) — junior then senior.
    let card = MockSmartCardProvider::new();
    let signed = sign_dual("e2e", &stored, &reserved, &card);
    assert_valid_signed_pdf("e2e", &signed, 2, &card.certificate(MockCertKind::Signature).der_cert);
    let r = layout_document(&stored);
    assert_eq!(r.signatures.len(), 2);
    assert!(r.signatures.iter().any(|s| s.role == SignatureRole::Junior));
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn every_golden_fixture_lints_and_exports_identically_through_mcp() {
    let dir = temp_dir("golden");
    let db = dir.join("golden.db");
    // Fixture ids are random per construction: build the set once and reuse it.
    let goldens = fixtures::all();
    {
        let store = LocalStore::open_path(&db).unwrap();
        for g in &goldens {
            store.save_document(&g.doc).unwrap();
        }
    }

    let mut agent = Agent::spawn(db);
    agent.initialize();
    for g in &goldens {
        let id = g.doc.id.to_string();
        let lint = agent.call("lint_document", json!({ "document_id": id }));
        assert_eq!(lint["lint_summary"]["errors"], 0, "{}: {lint}", g.name);

        let pages = layout_document(&g.doc).pages.len();
        // The PDF also carries indorsement pages that `layout_document` does not model.
        let pdf_pages = layout_for_export(&g.doc, None).pages.len();
        let metrics = agent.call("get_layout_metrics", json!({ "document_id": id }));
        assert_eq!(metrics["page_count"], pages, "{}", g.name);
        assert_eq!(metrics["signature_orphaned"], false, "{}", g.name);

        for (format, kind) in [
            ("pdf", ExportFormat::Pdf),
            ("docx", ExportFormat::Docx),
            ("markdown", ExportFormat::Markdown),
            ("plaintext", ExportFormat::PlainText),
        ] {
            let r = agent.call("export_document", json!({ "document_id": id, "format": format }));
            assert_eq!(r["lint_summary"]["errors"], 0, "{} {format}", g.name);
            let bytes = exported_bytes(&r);
            let lib = export_document(&g.doc, kind).unwrap();
            match kind {
                ExportFormat::Pdf => assert_valid_pdf(g.name, &bytes, pdf_pages),
                ExportFormat::Docx => {
                    assert_valid_docx(g.name, &bytes);
                }
                _ => assert!(!bytes.is_empty()),
            }
            assert_eq!(bytes.len(), lib.len(), "{} {format}: MCP and library output differ", g.name);
            if matches!(kind, ExportFormat::Markdown | ExportFormat::PlainText) {
                assert_eq!(bytes, lib, "{} {format}", g.name);
            }
        }
    }
    agent.shutdown();
    std::fs::remove_dir_all(dir).ok();
}
