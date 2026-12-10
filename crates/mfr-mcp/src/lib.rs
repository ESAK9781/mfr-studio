//! # `mfr-mcp` — MFR Studio Model Context Protocol server
//!
//! A pure-Rust, fully synchronous [MCP](https://modelcontextprotocol.io) server speaking
//! newline-delimited JSON-RPC 2.0 over `stdin`/`stdout`. It gives AI agents the same
//! authoring, outline, Tongue & Quill linting, personnel-cache, template, and export
//! capabilities a human has in the GPUI desktop app — with zero async runtime and zero
//! HTTP stack (only `std::io` + `serde_json` + the internal workspace crates).
//!
//! * Supported protocol revisions: `2025-03-26` (preferred) and `2024-11-05`.
//! * Methods: `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call`,
//!   plus `resources/*` and `prompts/*` extension hooks (see [`McpServer::resources_list`]).
//! * The server shares the desktop app's SQLite WAL database ([`LocalStore::open_default`]),
//!   so documents created by an agent appear live in the open window.
//!
//! ## Security
//!
//! Smart card PINs are **never** accepted, stored, or logged over MCP. Every `tools/call`
//! whose arguments contain a PIN-like key (`pin`, `password`, `passcode`, …) is rejected
//! before any handler runs, and the offending value is never echoed back. CAC signing is
//! prepared with `prepare_cac_sign_pdf`, which reserves an unsigned AcroForm `/Sig` field
//! that a human signs locally in MFR Studio or Adobe Acrobat.

pub mod args;
pub mod jsonrpc;
pub mod tools;

use std::io::{self, BufRead, Write};

use mfr_sign::SmartCardProvider;
use mfr_store::LocalStore;
use serde_json::{Map, Value, json};

use crate::jsonrpc::RpcError;

/// Protocol revisions this server speaks, newest first.
pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 2] = ["2025-03-26", "2024-11-05"];
/// Protocol revision offered when the client requests an unknown one.
pub const LATEST_PROTOCOL_VERSION: &str = SUPPORTED_PROTOCOL_VERSIONS[0];
/// Server name reported in `initialize`.
pub const SERVER_NAME: &str = "mfr-studio";
/// Server version reported in `initialize`.
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

const SERVER_INSTRUCTIONS: &str = "MFR Studio authors Air Force Memorandums for Record and Official \
Memorandums that comply with AFH 33-337 (The Tongue and Quill). Workflow: create_document from a \
template -> set_paragraphs / update_document -> lint_document -> apply_fixes -> repeat until 0 \
errors -> export_document. Paragraph numbering, margins, spacing, and signature placement are \
automatic: never type '1.', 'a.' or '(1)' labels into paragraph text; set depth instead. Smart \
card PINs are never accepted over MCP; use prepare_cac_sign_pdf and let a human sign locally.";

/// The MCP server state: the document store plus the smart card backend used for
/// certificate discovery (never for PIN entry).
pub struct McpServer {
    store: LocalStore,
    provider: Box<dyn SmartCardProvider>,
    negotiated_version: Option<String>,
    client_initialized: bool,
}

impl McpServer {
    /// Creates a server over an open store and a smart card provider.
    pub fn new(store: LocalStore, provider: Box<dyn SmartCardProvider>) -> Self {
        Self {
            store,
            provider,
            negotiated_version: None,
            client_initialized: false,
        }
    }

    /// The backing document/personnel store.
    pub fn store(&self) -> &LocalStore {
        &self.store
    }

    /// The smart card backend (certificate discovery only).
    pub fn provider(&self) -> &dyn SmartCardProvider {
        self.provider.as_ref()
    }

    /// Protocol revision agreed during `initialize`, if any.
    pub fn negotiated_version(&self) -> Option<&str> {
        self.negotiated_version.as_deref()
    }

    /// Whether the client sent `notifications/initialized`.
    pub fn client_initialized(&self) -> bool {
        self.client_initialized
    }

    /// Serves newline-delimited JSON-RPC from `input` until EOF, writing one response
    /// line per request (notifications produce no output).
    pub fn run<R: BufRead, W: Write>(&mut self, input: R, mut output: W) -> io::Result<()> {
        for line in input.lines() {
            let line = line?;
            if let Some(response) = self.handle_line(&line) {
                output.write_all(response.as_bytes())?;
                output.write_all(b"\n")?;
                output.flush()?;
            }
        }
        Ok(())
    }

    /// Handles one raw line of input. Returns the serialized response line, or `None` for
    /// notifications, blank lines, and batches made only of notifications.
    pub fn handle_line(&mut self, line: &str) -> Option<String> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        let message: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = RpcError::parse_error(format!("invalid JSON: {e}"));
                return Some(jsonrpc::error_response(Value::Null, &err).to_string());
            }
        };
        self.handle_message(message).map(|v| v.to_string())
    }

    /// Handles a parsed JSON-RPC message (single request/notification or a batch array).
    pub fn handle_message(&mut self, message: Value) -> Option<Value> {
        match message {
            Value::Array(items) => {
                if items.is_empty() {
                    let err = RpcError::invalid_request("empty batch");
                    return Some(jsonrpc::error_response(Value::Null, &err));
                }
                let responses: Vec<Value> = items
                    .into_iter()
                    .filter_map(|item| self.handle_single(item))
                    .collect();
                (!responses.is_empty()).then_some(Value::Array(responses))
            }
            other => self.handle_single(other),
        }
    }

    fn handle_single(&mut self, message: Value) -> Option<Value> {
        let Value::Object(obj) = message else {
            let err = RpcError::invalid_request("message must be a JSON object");
            return Some(jsonrpc::error_response(Value::Null, &err));
        };
        let id = obj.get("id").cloned();
        let is_notification = id.is_none();
        let id = id.unwrap_or(Value::Null);

        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            let err = RpcError::invalid_request("missing or invalid \"jsonrpc\": \"2.0\"");
            return (!is_notification).then(|| jsonrpc::error_response(id, &err));
        }
        if !matches!(id, Value::Null | Value::String(_) | Value::Number(_)) {
            let err = RpcError::invalid_request("\"id\" must be a string or number");
            return Some(jsonrpc::error_response(Value::Null, &err));
        }
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            // A response from the client (we never send requests) or a malformed message.
            if obj.contains_key("result") || obj.contains_key("error") {
                return None;
            }
            let err = RpcError::invalid_request("missing \"method\"");
            return (!is_notification).then(|| jsonrpc::error_response(id, &err));
        };
        let params = match obj.get("params") {
            None | Some(Value::Null) => Value::Object(Map::new()),
            Some(p @ Value::Object(_)) => p.clone(),
            Some(_) => {
                let err = RpcError::invalid_params("\"params\" must be an object");
                return (!is_notification).then(|| jsonrpc::error_response(id, &err));
            }
        };

        if is_notification {
            self.handle_notification(method, &params);
            return None;
        }
        Some(match self.dispatch(method, &params) {
            Ok(result) => jsonrpc::success_response(id, result),
            Err(err) => jsonrpc::error_response(id, &err),
        })
    }

    fn handle_notification(&mut self, method: &str, _params: &Value) {
        match method {
            "notifications/initialized" | "initialized" => self.client_initialized = true,
            // `notifications/cancelled`, `notifications/roots/list_changed`, etc.: every
            // request is handled synchronously, so there is nothing to cancel or refresh.
            _ => {}
        }
    }

    /// Routes a request to its handler.
    pub fn dispatch(&mut self, method: &str, params: &Value) -> Result<Value, RpcError> {
        match method {
            "initialize" => Ok(self.initialize(params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(tools::list_tools()),
            "tools/call" => tools::call_tool(self, params),
            // --- Extension hooks (Tasker 19: resources.rs / prompts.rs) -------------------
            "resources/list" => self.resources_list(params),
            "resources/templates/list" => self.resource_templates_list(params),
            "resources/read" => self.resources_read(params),
            "prompts/list" => self.prompts_list(params),
            "prompts/get" => self.prompts_get(params),
            // Clients may probe logging; accept and ignore (we never log user content).
            "logging/setLevel" => Ok(json!({})),
            other => Err(RpcError::method_not_found(other)),
        }
    }

    fn initialize(&mut self, params: &Value) -> Value {
        let requested = params.get("protocolVersion").and_then(Value::as_str);
        let version = requested
            .filter(|v| SUPPORTED_PROTOCOL_VERSIONS.contains(v))
            .unwrap_or(LATEST_PROTOCOL_VERSION)
            .to_string();
        self.negotiated_version = Some(version.clone());
        json!({
            "protocolVersion": version,
            "capabilities": self.capabilities(),
            "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION },
            "instructions": SERVER_INSTRUCTIONS,
        })
    }

    /// Capabilities advertised in `initialize`.
    ///
    /// Tasker 19 extension hook: add `"resources": {}` and `"prompts": {}` here once
    /// the corresponding handlers below are implemented.
    pub fn capabilities(&self) -> Value {
        json!({ "tools": { "listChanged": false } })
    }

    // -----------------------------------------------------------------------------------------
    // Extension hooks for Tasker 19 (MCP resources & prompts).
    //
    // Each hook currently returns an empty, protocol-valid result so generic MCP clients
    // that probe these methods do not error. Tasker 19 replaces the bodies with calls into
    // `resources.rs` / `prompts.rs` (e.g. `resources::list(self)`), using `self.store()`
    // for templates, personnel, and documents.
    // -----------------------------------------------------------------------------------------

    /// `resources/list` hook.
    pub fn resources_list(&mut self, _params: &Value) -> Result<Value, RpcError> {
        Ok(json!({ "resources": [] }))
    }

    /// `resources/templates/list` hook.
    pub fn resource_templates_list(&mut self, _params: &Value) -> Result<Value, RpcError> {
        Ok(json!({ "resourceTemplates": [] }))
    }

    /// `resources/read` hook.
    pub fn resources_read(&mut self, params: &Value) -> Result<Value, RpcError> {
        let uri = params.get("uri").and_then(Value::as_str).unwrap_or_default();
        Err(RpcError::new(
            jsonrpc::RESOURCE_NOT_FOUND,
            format!("resource not found: {uri}"),
        ))
    }

    /// `prompts/list` hook.
    pub fn prompts_list(&mut self, _params: &Value) -> Result<Value, RpcError> {
        Ok(json!({ "prompts": [] }))
    }

    /// `prompts/get` hook.
    pub fn prompts_get(&mut self, params: &Value) -> Result<Value, RpcError> {
        let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
        Err(RpcError::invalid_params(format!("unknown prompt: {name}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mfr_sign::mock::MockSmartCardProvider;

    fn server() -> McpServer {
        McpServer::new(
            LocalStore::open_in_memory().unwrap(),
            Box::new(MockSmartCardProvider::new()),
        )
    }

    fn call(server: &mut McpServer, line: &str) -> Value {
        serde_json::from_str(&server.handle_line(line).expect("response")).unwrap()
    }

    #[test]
    fn initialize_negotiates_supported_versions() {
        let mut s = server();
        let r = call(
            &mut s,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
        );
        assert_eq!(r["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(r["result"]["serverInfo"]["name"], SERVER_NAME);
        assert!(r["result"]["capabilities"]["tools"].is_object());

        let r = call(
            &mut s,
            r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#,
        );
        assert_eq!(r["result"]["protocolVersion"], LATEST_PROTOCOL_VERSION);
        assert_eq!(s.negotiated_version(), Some(LATEST_PROTOCOL_VERSION));
    }

    #[test]
    fn notifications_produce_no_output() {
        let mut s = server();
        assert!(
            s.handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .is_none()
        );
        assert!(s.client_initialized());
        assert!(s.handle_line("   ").is_none());
        assert!(
            s.handle_line(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}"#)
                .is_none()
        );
    }

    #[test]
    fn protocol_errors_use_standard_codes() {
        let mut s = server();
        let r = call(&mut s, "{not json");
        assert_eq!(r["error"]["code"], jsonrpc::PARSE_ERROR);
        assert!(r["id"].is_null());

        let r = call(&mut s, r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#);
        assert_eq!(r["error"]["code"], jsonrpc::INVALID_REQUEST);

        let r = call(&mut s, r#"{"jsonrpc":"2.0","id":"a","method":"nope"}"#);
        assert_eq!(r["error"]["code"], jsonrpc::METHOD_NOT_FOUND);
        assert_eq!(r["id"], "a");

        let r = call(&mut s, r#"{"jsonrpc":"2.0","id":3,"method":"ping","params":[1]}"#);
        assert_eq!(r["error"]["code"], jsonrpc::INVALID_PARAMS);

        let r = call(&mut s, r#"{"jsonrpc":"2.0","id":{"x":1},"method":"ping"}"#);
        assert_eq!(r["error"]["code"], jsonrpc::INVALID_REQUEST);

        let r = call(&mut s, "[]");
        assert_eq!(r["error"]["code"], jsonrpc::INVALID_REQUEST);

        let r = call(&mut s, "42");
        assert_eq!(r["error"]["code"], jsonrpc::INVALID_REQUEST);
    }

    #[test]
    fn ping_and_batches() {
        let mut s = server();
        let r = call(&mut s, r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#);
        assert_eq!(r, json!({"jsonrpc":"2.0","id":7,"result":{}}));

        let r = call(
            &mut s,
            r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","method":"notifications/initialized"},{"jsonrpc":"2.0","id":2,"method":"tools/list"}]"#,
        );
        let arr = r.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["id"], 1);
        assert!(arr[1]["result"]["tools"].is_array());

        assert!(
            s.handle_line(r#"[{"jsonrpc":"2.0","method":"notifications/initialized"}]"#)
                .is_none()
        );
    }

    #[test]
    fn extension_hooks_return_valid_empty_results() {
        let mut s = server();
        let r = call(&mut s, r#"{"jsonrpc":"2.0","id":1,"method":"resources/list"}"#);
        assert_eq!(r["result"]["resources"], json!([]));
        let r = call(&mut s, r#"{"jsonrpc":"2.0","id":2,"method":"resources/templates/list"}"#);
        assert_eq!(r["result"]["resourceTemplates"], json!([]));
        let r = call(&mut s, r#"{"jsonrpc":"2.0","id":3,"method":"prompts/list"}"#);
        assert_eq!(r["result"]["prompts"], json!([]));
        let r = call(
            &mut s,
            r#"{"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":"mfr://x"}}"#,
        );
        assert_eq!(r["error"]["code"], jsonrpc::RESOURCE_NOT_FOUND);
        let r = call(
            &mut s,
            r#"{"jsonrpc":"2.0","id":5,"method":"prompts/get","params":{"name":"x"}}"#,
        );
        assert_eq!(r["error"]["code"], jsonrpc::INVALID_PARAMS);
    }

    #[test]
    fn client_responses_are_ignored() {
        let mut s = server();
        assert!(s.handle_line(r#"{"jsonrpc":"2.0","id":9,"result":{}}"#).is_none());
    }

    #[test]
    fn run_loop_writes_one_line_per_request() {
        let mut s = server();
        let input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n\n{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n";
        let mut out = Vec::new();
        s.run(&input[..], &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|l| !l.contains('\n')));
    }
}
