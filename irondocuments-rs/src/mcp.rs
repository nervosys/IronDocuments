// SPDX-License-Identifier: AGPL-3.0-or-later
//! Model Context Protocol (MCP) stdio server.
//!
//! A hand-rolled, zero-extra-dependency JSON-RPC 2.0 server over newline-
//! delimited stdin/stdout (the MCP stdio transport). It exposes the crate's
//! PDF capabilities as MCP tools so an agent (Claude Desktop, etc.) can call
//! them directly. Run with `irondoc mcp`.

use crate::document::Document;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

const PROTOCOL_VERSION: &str = "2025-06-18";

/// Host-level OCR policy for the MCP server (`ocr` tool when built with
/// `--features ocr`). Controls which backends an MCP agent may invoke and
/// prevents untrusted prompts from triggering arbitrary outbound SSRF requests.
#[derive(Debug, Clone, Default)]
pub struct OcrServerConfig {
    /// Default backend when the client omits `backend` (`"tesseract"`, `"http"`, or `"vlm"`).
    pub default_backend: Option<String>,
    /// Host-pinned HTTP `/ocr` server URL (e.g. `IRONDOC_OCR_HTTP_URL`).
    pub http_endpoint: Option<String>,
    /// Host-pinned OpenAI-compatible VLM `/v1/chat/completions` URL (`IRONDOC_OCR_VLM_URL`).
    pub vlm_endpoint: Option<String>,
    /// Default VLM model name (`IRONDOC_OCR_VLM_MODEL`, default `"PaddleOCR-VL-1.6"`).
    pub vlm_model: Option<String>,
    /// Optional bearer token for the VLM endpoint (`IRONDOC_OCR_API_KEY`).
    pub vlm_api_key: Option<String>,
    /// Whether an MCP client may supply its own `server` or `vlm` URL.
    /// Defaults to `false` so untrusted agents/prompts cannot trigger SSRF.
    pub allow_client_urls: bool,
}

impl OcrServerConfig {
    /// Read host OCR settings from environment variables:
    /// - `IRONDOC_OCR_BACKEND` (`tesseract` | `http` | `vlm`)
    /// - `IRONDOC_OCR_HTTP_URL`
    /// - `IRONDOC_OCR_VLM_URL`
    /// - `IRONDOC_OCR_VLM_MODEL`
    /// - `IRONDOC_OCR_API_KEY`
    /// - `IRONDOC_OCR_ALLOW_CLIENT_URLS` (`1` or `true` to opt in)
    pub fn from_env() -> Self {
        let non_empty = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let allow_client_urls = non_empty("IRONDOC_OCR_ALLOW_CLIENT_URLS")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        Self {
            default_backend: non_empty("IRONDOC_OCR_BACKEND"),
            http_endpoint: non_empty("IRONDOC_OCR_HTTP_URL"),
            vlm_endpoint: non_empty("IRONDOC_OCR_VLM_URL"),
            vlm_model: non_empty("IRONDOC_OCR_VLM_MODEL"),
            vlm_api_key: non_empty("IRONDOC_OCR_API_KEY"),
            allow_client_urls,
        }
    }
}

/// Host-enforced defaults and ceilings for an MCP server instance.
#[derive(Debug, Clone, Default)]
pub struct ServerConfig {
    /// Maximum resource limits a client may use; per-call `limits` arguments
    /// are clamped to this ceiling via [`crate::limits::ResourceLimits::clamp_to`].
    pub limits: crate::limits::ResourceLimits,
    /// Optional host-level prompt-injection policy floor. When set, every
    /// extraction/scan tool enforces at least this policy even if a client
    /// omits `injection_policy` or requests a looser one.
    pub injection_policy: Option<crate::sanitize::InjectionPolicy>,
    /// Host-level OCR backend configuration and SSRF policy (used by the
    /// `ocr` tool when built with `--features ocr`).
    pub ocr: OcrServerConfig,
}

/// Run the MCP server loop until stdin closes.
pub fn serve() -> io::Result<()> {
    serve_observed(&mut |_| {})
}

/// Run the MCP server loop with explicit host-enforced resource limits and
/// optional prompt-injection policy floor.
pub fn serve_with_config(config: ServerConfig) -> io::Result<()> {
    serve_observed_with_config(config, &mut |_| {})
}

/// One `tools/call`, as [`serve_observed`] reports it after answering.
pub struct ToolCall<'a> {
    /// The tool's name as the client sent it.
    pub name: &'a str,
    /// Whether `name` is one of [`tool_defs`]. A client may send anything as a
    /// name, so an observer that keeps names should keep only known ones.
    pub known: bool,
    pub arguments: &'a Value,
    /// Whether the call succeeded (no `isError`).
    pub ok: bool,
    pub started: std::time::SystemTime,
    pub finished: std::time::SystemTime,
}

/// [`serve`], calling `observe` after each tool call. The `irondoc mcp`
/// binary uses this for usage telemetry; the library itself observes nothing.
pub fn serve_observed(observe: &mut dyn FnMut(&ToolCall<'_>)) -> io::Result<()> {
    serve_observed_with_config(ServerConfig::default(), observe)
}

/// [`serve_with_config`], calling `observe` after each tool call.
pub fn serve_observed_with_config(
    config: ServerConfig,
    observe: &mut dyn FnMut(&ToolCall<'_>),
) -> io::Result<()> {
    let known: std::collections::HashSet<String> = tool_defs()
        .iter()
        .filter_map(|tool| tool.get("name")?.as_str().map(str::to_string))
        .collect();
    let sandbox = crate::sandbox::Sandbox::from_env();
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let lines = stdin.lock().lines();
    for line in lines {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => continue, // ignore malformed lines
        };
        let started = std::time::SystemTime::now();
        if let Some(resp) = handle_request(&req, &sandbox, &config) {
            writeln!(out, "{}", resp)?;
            out.flush()?;
            if req.get("method").and_then(Value::as_str) == Some("tools/call") {
                let params = req.get("params");
                let name = params
                    .and_then(|p| p.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let empty = json!({});
                observe(&ToolCall {
                    name,
                    known: known.contains(name),
                    arguments: params.and_then(|p| p.get("arguments")).unwrap_or(&empty),
                    ok: resp.pointer("/result/isError").and_then(Value::as_bool) != Some(true),
                    started,
                    finished: std::time::SystemTime::now(),
                });
            }
        }
    }
    Ok(())
}

/// Handle a single JSON-RPC 2.0 MCP request against an explicit [`crate::sandbox::Sandbox`]
/// and [`ServerConfig`]. Returns `None` for notifications (requests with no `id`).
pub fn handle_request(
    req: &Value,
    sandbox: &crate::sandbox::Sandbox,
    config: &ServerConfig,
) -> Option<Value> {
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let id = req.get("id").cloned();

    // Notifications carry no id and expect no response.
    id.as_ref()?;
    let id = id.unwrap();

    match method {
        "initialize" => {
            let pv = req
                .get("params")
                .and_then(|p| p.get("protocolVersion"))
                .and_then(|v| v.as_str())
                .unwrap_or(PROTOCOL_VERSION)
                .to_string();
            Some(ok(
                &id,
                json!({
                    "protocolVersion": pv,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "irondocuments", "version": env!("CARGO_PKG_VERSION") }
                }),
            ))
        }
        "ping" => Some(ok(&id, json!({}))),
        "tools/list" => Some(ok(&id, json!({ "tools": tool_defs() }))),
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or(json!({}));
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            match run_tool_with_config(name, &args, sandbox, config) {
                Ok(text) => Some(ok(
                    &id,
                    json!({ "content": [ { "type": "text", "text": text } ] }),
                )),
                Err(msg) => Some(ok(
                    &id,
                    json!({
                        "content": [ { "type": "text", "text": msg } ],
                        "isError": true
                    }),
                )),
            }
        }
        _ => Some(err(&id, -32601, "Method not found")),
    }
}

fn ok(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn err(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// A schema with a required `path`, optional `limits`, plus any extra properties.
fn path_schema(extra: Value, required_extra: &[&str]) -> Value {
    let mut props = json!({
        "path": { "type": "string", "description": "Path to the document (PDF, HTML, Markdown, CSV or text; format is detected from content)" },
        "limits": { "description": "Optional per-call resource limits: preset string (\"default\" | \"strict\") or partial ResourceLimits JSON object (always clamped to the server host ceiling)" }
    });
    if let (Some(p), Some(e)) = (props.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            p.insert(k.clone(), v.clone());
        }
    }
    let mut required = vec![json!("path")];
    required.extend(required_extra.iter().map(|s| json!(s)));
    json!({ "type": "object", "properties": props, "required": required })
}

fn injection_policy_schema() -> Value {
    json!({
        "description": "Optional prompt-injection handling policy: \"allow\" | \"warn\" | \"strip\" | \"block\", or an InjectionPolicy object ({action, min_font_size, off_page_margin, filter_hidden, filter_off_page, filter_tiny_text}). Never looser than a host-configured floor."
    })
}

pub fn tool_defs() -> Vec<Value> {
    #[allow(unused_mut)]
    let mut tools = vec![
        json!({"name":"merge_documents","description":"Deterministically merge two native ADF replicas sharing the same doc_id lineage into a new create-only confined ADF output file, reporting added operations and any concurrent Lamport conflicts.","inputSchema":{"type":"object","properties":{"path":{"type":"string","description":"Path to local native ADF replica within served roots"},"other":{"type":"string","description":"Path to remote native ADF replica within served roots"},"output":{"type":"string","description":"New merged native ADF path within served roots; must not already exist"}},"required":["path","other","output"]}}),
        json!({"name":"list_comments","description":"List all anchored agentic comment threads (open, resolved, or orphaned) in a document along with @mentions, provenance citations, and linked proposals. Read-only.","inputSchema":path_schema(json!({}),&[])}),
        json!({"name":"add_comment","description":"Create a new anchored comment thread on a document, block node, cell range, or PDF region without changing content revision, writing native ADF to an explicit confined output path.","inputSchema":path_schema(json!({"anchor":{"type":"object","description":"Comment anchor: {anchor_kind:\"document\"}, {anchor_kind:\"block\",node:{counter,actor},char_range?:[start,end]}, {anchor_kind:\"cell_range\",sheet:0,range:{first_row,first_column,last_row,last_column}}, or {anchor_kind:\"pdf_region\",page:1,bounds:[l,b,r,t]}"},"body":{"type":"string","description":"Non-empty comment text (up to 4096 bytes; supports @mentions)"},"citations":{"type":"array","description":"Optional array of {doc_id, node:{counter,actor}, quote_hash} provenance citations"},"linked_proposal":{"type":"object","description":"Optional proposal id {counter,actor} linked to this thread"},"output":{"type":"string","description":"Native ADF output path within served roots"}}),&["body","output"])}),
        json!({"name":"reply_comment","description":"Append a reply to an existing anchored comment thread without changing content revision, writing native ADF to an explicit confined output path.","inputSchema":path_schema(json!({"thread":{"type":"object","description":"Thread id {counter, actor} from list_comments","properties":{"counter":{"type":"integer"},"actor":{"type":"integer"}},"required":["counter","actor"]},"body":{"type":"string","description":"Non-empty reply text (up to 4096 bytes)"},"citations":{"type":"array","description":"Optional array of provenance citation refs"},"linked_proposal":{"type":"object","description":"Optional proposal id {counter, actor}"},"output":{"type":"string","description":"Native ADF output path within served roots"}}),&["thread","body","output"])}),
        json!({"name":"resolve_comment","description":"Resolve or reopen an existing anchored comment thread without changing content revision, writing native ADF to an explicit confined output path.","inputSchema":path_schema(json!({"thread":{"type":"object","description":"Thread id {counter, actor} from list_comments","properties":{"counter":{"type":"integer"},"actor":{"type":"integer"}},"required":["counter","actor"]},"resolved":{"type":"boolean","description":"True to resolve the thread, false to reopen it (default true)"},"output":{"type":"string","description":"Native ADF output path within served roots"}}),&["thread","output"])}),
        json!({"name":"repreview_stale_proposal","description":"Re-preview an open (typically stale) proposal against the current revision, reporting whether intervening edits are disjoint and returning a fresh before/after diff without mutating the document.","inputSchema":path_schema(json!({"proposal":{"type":"object","description":"Proposal id {counter, actor} from list_proposals","properties":{"counter":{"type":"integer"},"actor":{"type":"integer"}},"required":["counter","actor"]}}),&["proposal"])}),
        json!({"name":"evaluate_policy","description":"Evaluate a multi-agent WorkspacePolicy role and scope verdict for an actor and action (NS-ONTO-001 governance). Read-only.","inputSchema":{"type":"object","properties":{"action":{"type":"string","description":"Action name (e.g. read, add_comment, propose_transaction, accept_proposal, execute_transaction)"},"role":{"type":"string","description":"Role: viewer | reviewer | research_agent | drafting_agent | formatting_agent"},"actor_id":{"type":"integer","description":"Actor ID (default 2)"},"is_agent":{"type":"boolean","description":"Whether the actor is an agent (default true)"},"policy":{"type":"object","description":"Optional full WorkspacePolicy JSON overriding role defaults"}},"required":["action"]}}),
        json!({"name":"run_automation","description":"Execute a versioned (1.0) capability-confined plugin/automation request against a document, enforcing NS-ONTO-001 manifest confinement, WorkspacePolicy governance, clamped per-operation ResourceLimits, and bounded audit logging. Imported VBA never executes.","inputSchema":path_schema(json!({"manifest":{"type":"object","description":"Versioned PluginManifest JSON (api_version: \"1.0\", id, version, actor_id, actor_name, role, declared_capabilities, limits?)"},"request":{"type":"object","description":"Versioned AutomationRequest JSON (schema: 1, api_version: \"1.0\", plugin_id, action, timestamp?)"},"policy":{"type":"object","description":"Optional WorkspacePolicy JSON overriding WorkspacePolicy::standard()"},"limits":{"type":"object","description":"Optional host ceiling ResourceLimits JSON overriding ResourceLimits::strict()"},"output":{"type":"string","description":"Explicit confined native ADF output path required when the automation mutates the document"}}),&["manifest","request"])}),
        json!({"name":"list_templates","description":"List built-in agentic document, spreadsheet, presentation, and notebook templates with typed parameter schemas and slot editing guidance. Takes no arguments.","inputSchema":{"type":"object","properties":{},"required":[]}}),
        json!({"name":"create_from_template","description":"Instantiate a built-in template into a new native ADF file at a confined create-only output path, returning live doc_id, schema-3 revision, and addressable slot coordinates for immediate follow-up transactions.","inputSchema":{"type":"object","properties":{"template_id":{"type":"string","description":"Template id returned by list_templates (e.g. exec_brief, tech_spec, meeting_notes, budget_model, kpi_tracker, pitch_deck, research_notebook)"},"output":{"type":"string","description":"New native ADF output path within served roots; must not already exist"},"params":{"type":"object","description":"Optional map of template parameter names to string values","additionalProperties":{"type":"string"}}},"required":["template_id","output"]}}),
        json!({"name":"create_notebook","description":"Create a blank notebook in a new confined ADF output file.","inputSchema":{"type":"object","properties":{"title":{"type":"string"},"output":{"type":"string"}},"required":["output"]}}),
        json!({"name":"get_notebook","description":"Read notebook sections and pages with stable IDs. Propose hierarchy changes using edit_notebook and page content using block commands.","inputSchema":path_schema(json!({}),&[])}),
        json!({"name":"search_notebook","description":"Search note titles and blocks on every page.","inputSchema":path_schema(json!({"query":{"type":"string"}}),&["query"])}),
        json!({"name":"edit_state","description":"Read editable block IDs, typed workbook cells, or PDF annotation IDs and overlay coordinates, with a clock-free schema-3 revision token. Pass optional limit (1..=500), offset, and section for bounded block pagination.","inputSchema":path_schema(json!({"section":{"type":"integer","minimum":0,"description":"Optional zero-based prose section index for bounded pagination"},"offset":{"type":"integer","minimum":0,"description":"Optional zero-based block offset for bounded pagination"},"limit":{"type":"integer","minimum":1,"maximum":500,"description":"Optional max blocks to return (enables bounded paginated response)"}}),&[])}),
        json!({"name":"preview_transaction","description":"Validate and calculate a typed transaction without writing. Uses the same executor and revision checks as commit.","inputSchema":path_schema(json!({"transaction":{"type":"object","description":"base_revision and commands from edit_state (including structural_edit, merge_cells, unmerge_cells, add_sheet, remove_sheet, rename_sheet, move_sheet, set_sheet_hidden, resize); optional idempotency_key for durable retries and optional rationale"}}),&["transaction"])}),
        json!({"name":"get_cell_author","description":"Report who last wrote one cell. known is false when the cell is as imported, or when rows, columns, merges or sheets changed after the last write. Read-only.","inputSchema":path_schema(json!({"sheet":{"type":"integer","description":"Zero-based sheet index"},"row":{"type":"integer","description":"Zero-based row"},"column":{"type":"integer","description":"Zero-based column"}}),&["sheet","row","column"])}),
        json!({"name":"history_conflicts","description":"Report whether one recorded edit can be undone now, and the later edits still in effect that touch the same blocks or cells (each with its transaction id and overlapping targets). An undo of an edit in a typing unit reverts the whole unit, and names the unit's latest transaction. Read-only.","inputSchema":path_schema(json!({"transaction":{"type":"object","description":"Transaction id of the edit, {counter, actor}, as given by edit_state history","properties":{"counter":{"type":"integer"},"actor":{"type":"integer"}},"required":["counter","actor"]}}),&["transaction"])}),
        json!({"name":"list_proposals","description":"List the staged-change review queue: every proposed transaction with its state (pending, stale, accepted, rejected or withdrawn), its proposer, rationale, commands and the revision it was previewed against. Read-only.","inputSchema":path_schema(json!({}),&[])}),
        json!({"name":"propose_transaction","description":"Propose a typed transaction for human review. The batch is validated and previewed against the current revision and recorded in the file's review queue, but nothing is applied and the document content and revision do not change. Written to an explicit confined output path. A reviewer accepts or rejects it; this agent may only withdraw its own proposals.","inputSchema":path_schema(json!({"transaction":{"type":"object","description":"base_revision and commands from edit_state (including structural_edit, merge_cells, unmerge_cells, add_sheet, remove_sheet, rename_sheet, move_sheet, set_sheet_hidden, resize); idempotency keys are not used for proposals"},"rationale":{"type":"string","description":"Why the change is proposed, shown to the reviewer"},"output":{"type":"string","description":"Native ADF output path within served roots"}}),&["transaction","output"])}),
        json!({"name":"set_style","description":"Propose a change of look (font, fill, borders, alignment) to a spreadsheet's cells, rows or columns, for human review. The change is validated and previewed and recorded in the file's review queue; nothing is applied and the content does not change. A reviewer accepts or rejects it. The look given replaces the scope's whole look, and omitting look clears the scope to the default. Colours are \"#RRGGBB\" or \"auto\". Written to an explicit confined output path.","inputSchema":path_schema(json!({"sheet":{"type":"integer","minimum":0,"description":"Zero-based sheet index; default 0"},"scope":{"type":"object","description":"{\"scope\":\"cells\",\"range\":\"A1:B2\"}, or {\"scope\":\"rows\",\"first\":0,\"last\":9}, or {\"scope\":\"columns\",\"first\":0,\"last\":2}; rows and columns are zero-based and inclusive"},"look":{"type":"object","description":"The whole look: {font:{name, size (hundredths of a point, 1100 is 11 pt), bold, italic, underline: none|single|double, strike, color, script: baseline|superscript|subscript}, fill:{pattern (0 none, 1 solid), fg, bg}, border:{left, right, top, bottom: {style, color}}, align:{horizontal: general|left|center|right|fill|justify|center_continuous|distributed, vertical: top|center|bottom|justify|distributed, wrap, indent, rotation}}. A border style is none, thin, medium, thick, double, hair, dotted, dashed, dash_dot, dash_dot_dot, medium_dashed, medium_dash_dot, medium_dash_dot_dot or slant_dash_dot. A colour is \"#RRGGBB\" or \"auto\". Omit for the default look."},"rationale":{"type":"string","description":"Why the change is proposed, shown to the reviewer"},"output":{"type":"string","description":"Native ADF output path within served roots"}}),&["scope","output"])}),
        json!({"name":"structural_edit","description":"Propose inserting or deleting rows or columns on a spreadsheet for human review. Formulas, merges, defined names, frozen panes, widths, heights, hidden flags and style runs follow the edit. Validated and previewed against the current revision and recorded in the review queue; nothing is applied until a reviewer accepts it. Written to an explicit confined output path.","inputSchema":path_schema(json!({"sheet":{"type":"integer","minimum":0,"description":"Zero-based sheet index; default 0"},"axis":{"type":"string","enum":["row","column"],"description":"Whether to edit rows or columns"},"delete":{"type":"boolean","description":"Delete when true, insert when false (default false)"},"at":{"type":"integer","minimum":0,"description":"Zero-based row or column index where the insert or delete starts"},"count":{"type":"integer","minimum":1,"description":"Number of rows or columns to insert or delete (default 1)"},"rationale":{"type":"string","description":"Why the change is proposed, shown to the reviewer"},"output":{"type":"string","description":"Native ADF output path within served roots"}}),&["axis","at","output"])}),
        json!({"name":"resolve_proposal","description":"Withdraw one of this agent's own pending proposals. Accepting or rejecting needs a human reviewer, so this tool refuses those actions; use the reader or `irondoc proposals`. Writes native ADF to an explicit confined output path.","inputSchema":path_schema(json!({"proposal":{"type":"object","description":"Proposal id as given by list_proposals","properties":{"counter":{"type":"integer"},"actor":{"type":"integer"}},"required":["counter","actor"]},"action":{"type":"string","enum":["withdraw","accept","reject"]},"output":{"type":"string","description":"Native ADF output path within served roots"}}),&["proposal","action","output"])}),
        json!({"name":"compact","description":"Compact a native ADF document's history into a new file at an explicit confined output path, which must not already exist (create-only). Keeps the newest keep_last transactions (default 50) and folds older history into the snapshot, keeping node ids, the review queue and the import lineage. Before anything is written the result is reopened and compared with the source (content, ids, workbook layout, search, verify --node, editor state, undo then redo of the newest kept edit); a failed check writes nothing. dry_run reports what would change without writing. In-place replacement is CLI only.","inputSchema":path_schema(json!({"keep_last":{"type":"integer","minimum":0,"description":"Transactions to keep, undo and redo entries included; default 50"},"output":{"type":"string","description":"New native ADF path within served roots; must not already exist. Required unless dry_run."},"dry_run":{"type":"boolean","description":"Report only; write nothing"}}),&[])}),
        json!({"name":"recover","description":"Salvage a truncated native ADF document into a new file at an explicit confined output path, which must not already exist. Keeps the snapshot and every operation that decodes whole, and reports which operations were kept and which were lost. Refuses a damaged snapshot or an op log altered in place. Never changes the input.","inputSchema":path_schema(json!({"output":{"type":"string","description":"New native ADF path within served roots; must not already exist"}}),&["output"])}),
        json!({"name":"execute_transaction","description":"Apply a typed transaction and atomically write native ADF to an explicit confined output path. Preserves original import provenance and history; optional idempotency_key recognizes committed retries and optional rationale is recorded in history; stale new or invalid batches are refused.","inputSchema":path_schema(json!({"transaction":{"type":"object","description":"base_revision and commands from edit_state (including structural_edit, merge_cells, unmerge_cells, add_sheet, remove_sheet, rename_sheet, move_sheet, set_sheet_hidden, resize); optional idempotency_key for durable retries and optional rationale"},"output":{"type":"string","description":"Native ADF output path within served roots"}}),&["transaction","output"])}),
        json!({
            "name": "formats",
            "description": "List every document format this engine can read, with each one's capabilities. Takes no arguments. Call this first if unsure whether a file is supported.",
            "inputSchema": { "type": "object", "properties": {}, "required": [] }
        }),
        json!({
            "name": "extract_text",
            "description": "Extract plain text from any supported document. Optional policy: visible (default), hidden, or forensic (returns untrusted_document_data envelope with prompt-injection metadata). Supports injection_policy (allow | warn | strip | block).",
            "inputSchema": path_schema(json!({
                "policy": { "type": "string", "enum": ["visible", "hidden", "forensic"], "description": "Visibility policy (default visible)" },
                "injection_policy": injection_policy_schema()
            }), &[])
        }),
        json!({
            "name": "markdown",
            "description": "Render any supported document as reading-order Markdown (headings, paragraphs, lists, tables). Set sanitize=true, injection_policy=allow|warn|strip|block, or policy=visible|hidden|forensic to control concealed content handling.",
            "inputSchema": path_schema(json!({
                "sanitize": { "type": "boolean", "description": "Drop hidden / off-page text (prompt-injection defense)" },
                "policy": { "type": "string", "enum": ["visible", "hidden", "forensic"], "description": "Visibility policy (default visible when omitted)" },
                "injection_policy": injection_policy_schema()
            }), &[])
        }),
        json!({
            "name": "search",
            "description": "Find blocks matching every term in a query. Supports optional policy (visible | hidden | forensic), injection_policy (allow | warn | strip | block), bounded pagination (offset, limit), expected_doc_id, and expected_revision for stale-result explanations. An ADF hit carries `node`, a stable identity that survives later edits.",
            "inputSchema": path_schema(json!({
                "query": { "type": "string", "description": "Terms to find; every term must match" },
                "policy": { "type": "string", "enum": ["visible", "hidden", "forensic"], "description": "Visibility policy (default visible)" },
                "injection_policy": injection_policy_schema(),
                "offset": { "type": "integer", "minimum": 0, "description": "Optional zero-based pagination offset" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Optional max hits per page (1..=500)" },
                "expected_revision": { "type": "object", "description": "Optional revision token to detect and explain stale search results" },
                "expected_doc_id": { "type": "string", "description": "Optional 32-character hex document lineage ID" }
            }), &["query"])
        }),
        json!({
            "name": "verify",
            "description": "Check a quotation against a document's recorded provenance. By position (section, block, as imported) returns matched, drifted or unrecorded, and names the node. By node ({counter, actor}) it checks the document as it stands now and survives insertions above the block; the node may be a list item, table row or table cell id from the editor state's children, answered with its place (within) and whether it changed since its list or table was promoted. Pass optional expected_revision to receive explicit stale-citation explanations. ADF only.",
            "inputSchema": path_schema(json!({
                "text": { "type": "string", "description": "The text being attributed to the document" },
                "section": { "type": "integer", "description": "Section index the text is claimed to come from (import-time position)" },
                "block": { "type": "integer", "description": "Block index within that section (import-time position)" },
                "node": { "type": "object", "description": "Stable node identity; takes precedence over section and block", "properties": { "counter": { "type": "integer" }, "actor": { "type": "integer" } }, "required": ["counter", "actor"] },
                "doc_id": { "type": "string", "description": "Optional 32-character hex document lineage ID; refuses if the document belongs to a different lineage" },
                "expected_revision": { "type": "object", "description": "Optional revision token; when supplied, enriches the verdict with revision_stale and stale_explanation" }
            }), &["text"])
        }),
        json!({
            "name": "convert",
            "description": "Convert a document to ADF, Markdown, HTML, text, JSON or Typst markup, or export a typed workbook to CSV or XLSX. Typst source can also be exported verbatim. ADF records import provenance and retrieval indexes. Binary ADF and XLSX output requires a confined output path. XLSX preserves modeled workbook fields only.",
            "inputSchema": path_schema(json!({
                "to": { "type": "string", "description": "adf | pdf | odt | odp | markdown | html | text | json | csv | xlsx | ods | docx | typst | latex | pptx (PDF renders searchable text, vectors, images and URI links from the shared display list; untagged/no PDF/UA; ODT/ODP write OpenDocument 1.3 packages with embedded pictures and speaker notes). ODS writes literal typed cells and visibility only; unsupported modeled fields are refused. XLSX writes typed workbook fields only; charts, macros, pivots and drawings are not preserved. CSV requires one worksheet. DOCX writes prose runs, headings, simple lists and tables; unimplemented content is refused." },
                "note_page": { "type": "integer", "minimum": 0, "maximum": u32::MAX, "description": "Stable note page ID from get_notebook. Markdown or HTML only. Cannot be combined with note_section." },
                "note_section": { "type": "integer", "minimum": 0, "maximum": u32::MAX, "description": "Stable notebook section ID from get_notebook. Markdown or HTML only. Cannot be combined with note_page." },
                "sanitize": { "type": "boolean", "description": "Drop hidden / off-page text (prompt-injection defense)" },
                "injection_policy": injection_policy_schema(),
                "output": { "type": "string", "description": "Path to write to. Required for adf, which is binary." }
            }), &["to"])
        }),
        json!({
            "name": "html",
            "description": "Render any supported document as an HTML fragment with semantic elements.",
            "inputSchema": path_schema(json!({
                "injection_policy": injection_policy_schema()
            }), &[])
        }),
        json!({
            "name": "extract_all",
            "description": "Everything in one call: metadata, Markdown, tables, semantic chunks, and a prompt-injection scan, as JSON.",
            "inputSchema": path_schema(json!({
                "size": { "type": "integer", "description": "Max chunk size in words (default 500)" },
                "overlap": { "type": "integer", "description": "Word overlap (default 50)" },
                "injection_policy": injection_policy_schema()
            }), &[])
        }),
        json!({
            "name": "layout",
            "description": "Reading-order structured blocks (heading/paragraph/list_item) with [left,bottom,right,top] bounding boxes, as JSON.",
            "inputSchema": path_schema(json!({
                "injection_policy": injection_policy_schema()
            }), &[])
        }),
        json!({
            "name": "tables",
            "description": "Extract tables as JSON. Authored tables (HTML, Office) are read directly with merged cells intact; PDF tables are reconstructed from ruling lines and text alignment.",
            "inputSchema": path_schema(json!({
                "injection_policy": injection_policy_schema()
            }), &[])
        }),
        json!({
            "name": "figures",
            "description": "Detect figures and link them to captions, as JSON.",
            "inputSchema": path_schema(json!({}), &[])
        }),
        json!({
            "name": "formula",
            "description": "Detect formulas and reconstruct best-effort LaTeX, as JSON.",
            "inputSchema": path_schema(json!({}), &[])
        }),
        json!({
            "name": "scanned",
            "description": "Detect likely-scanned (image-dominated, low-text) pages that need OCR, as JSON.",
            "inputSchema": path_schema(json!({}), &[])
        }),
        json!({
            "name": "sheet",
            "description": "Read a spreadsheet as typed cells rather than as text: the type of every value, the formula behind computed cells alongside the result the source cached, and the number format that says whether a number is a date. Reads .xlsx, supported literal .ods workbooks, and .adf written under the spreadsheet profile. Unsupported ODS features retain document reading only.",
            "inputSchema": path_schema(json!({
                "sheet": { "type": "string", "description": "Only this sheet, by name or zero-based index" }
            }), &[])
        }),
        json!({
            "name": "recalc",
            "description": "Recompute a spreadsheet's formulas and report where the stored result no longer follows from the formula beside it. Nothing is written back. A cell that disagrees is stale or hand-edited, which is what to know before quoting the number in it. Cycles and unparseable formulas are reported, not resolved.",
            "inputSchema": path_schema(json!({}), &[])
        }),
        json!({
            "name": "eval",
            "description": "Evaluate one formula in worksheet context and return its typed result. Cell references and defined names resolve against the workbook. Nothing is written back.",
            "inputSchema": path_schema(json!({
                "formula": { "type": "string", "description": "The expression, with or without a leading =" },
                "sheet": { "type": "string", "description": "Sheet name or zero-based index to evaluate on (default: first)" },
                "cell": { "type": "string", "description": "A1 cell to evaluate as if located there (default: A1)" }
            }), &["formula"])
        }),
        json!({
            "name": "structure",
            "description": "Extract the logical structure tree (headings, lists, tables) as JSON. Read from authored markup where the format has it, or from a tagged PDF's StructTreeRoot.",
            "inputSchema": path_schema(json!({}), &[])
        }),
        json!({
            "name": "forms",
            "description": "Extract interactive AcroForm fields (name, type, value, options, page), as JSON.",
            "inputSchema": path_schema(json!({}), &[])
        }),
        json!({
            "name": "scan_injection",
            "description": "Scan for hidden text used in prompt-injection attacks — off-page or zero-size in PDF, display:none or white-on-white in HTML and Office. Run this before trusting any untrusted document.",
            "inputSchema": path_schema(json!({
                "injection_policy": injection_policy_schema()
            }), &[])
        }),
        json!({
            "name": "inspect_macros",
            "description": "Statically inspect a document container (OOXML/ODF ZIP, OLE2 CFB, or PDF) for embedded VBA macros, macro sheets, ODF Basic scripts, or PDF active-content actions. Imported VBA NEVER executes (executable is always false).",
            "inputSchema": path_schema(json!({}), &[])
        }),
        json!({
            "name": "inspect_links",
            "description": "Statically enumerate hyperlinks and external references across prose, slides, spreadsheets (including external workbook formula references), PDF URI annotations, and OOXML TargetMode=External relationships without fetching any URL.",
            "inputSchema": path_schema(json!({}), &[])
        }),
        json!({
            "name": "metadata",
            "description": "Document metadata (format, title, author, dates, page count, features) as JSON.",
            "inputSchema": path_schema(json!({}), &[])
        }),
        json!({
            "name": "outline",
            "description": "Document outline / table of contents as JSON.",
            "inputSchema": path_schema(json!({}), &[])
        }),
        json!({
            "name": "annotations",
            "description": "All annotations (links, highlights, notes, widgets) as JSON.",
            "inputSchema": path_schema(json!({}), &[])
        }),
        json!({
            "name": "images",
            "description": "Enumerate image XObjects (dimensions, color space, filter) as JSON.",
            "inputSchema": path_schema(json!({}), &[])
        }),
        json!({
            "name": "chunk",
            "description": "Generate semantic chunks for RAG. Optional size (words, default 500), overlap (default 50), policy (visible | hidden | forensic), injection_policy (allow | warn | strip | block), offset, limit (1..=500), and expected_revision for stale explanations.",
            "inputSchema": path_schema(json!({
                "size": { "type": "integer", "description": "Max chunk size in words (default 500)" },
                "overlap": { "type": "integer", "description": "Word overlap (default 50)" },
                "policy": { "type": "string", "enum": ["visible", "hidden", "forensic"], "description": "Visibility policy (default visible)" },
                "injection_policy": injection_policy_schema(),
                "offset": { "type": "integer", "minimum": 0, "description": "Optional zero-based pagination offset" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Optional max chunks per page (1..=500)" },
                "expected_revision": { "type": "object", "description": "Optional revision token to detect and explain stale chunks" }
            }), &[])
        }),
    ];
    #[cfg(feature = "ocr")]
    tools.push(json!({
        "name": "ocr",
        "description": "Recognize text on likely-scanned PDF pages using Tesseract CLI, a host-configured HTTP /ocr server (PaddleOCR/EasyOCR), or an OpenAI-compatible vision model. Client-supplied endpoint URLs are refused unless explicitly permitted by host policy.",
        "inputSchema": path_schema(json!({
            "backend": { "type": "string", "enum": ["tesseract", "http", "vlm"], "description": "OCR backend (defaults to host configuration, or tesseract)" },
            "lang": { "type": "string", "description": "Tesseract language(s), e.g. \"eng\" or \"eng+deu\" (default \"eng\")" },
            "pages": { "type": "string", "description": "Optional 1-based page range or list (e.g. \"1-3\" or \"1,4,6\")" },
            "force": { "type": "boolean", "description": "OCR selected/all pages with an image even if not flagged as scanned (default false)" },
            "server": { "type": "string", "description": "Optional HTTP /ocr URL (refused unless host enables allow_client_urls)" },
            "vlm": { "type": "string", "description": "Optional OpenAI-compatible VLM URL (refused unless host enables allow_client_urls)" },
            "model": { "type": "string", "description": "Optional VLM model name override (default host config or PaddleOCR-VL-1.6)" }
        }), &[])
    }));
    tools
}

/// This device's replica (see `crate::replica`), read once, for the agent's
/// edits. Only tools that write ask for it.
fn replica() -> Result<u64, String> {
    static REPLICA: std::sync::OnceLock<Result<u64, String>> = std::sync::OnceLock::new();
    REPLICA.get_or_init(crate::replica::local).clone()
}

fn parse_limits_arg(
    args: &Value,
    ceiling: &crate::limits::ResourceLimits,
) -> Result<crate::limits::ResourceLimits, String> {
    match args.get("limits") {
        None | Some(Value::Null) => Ok(ceiling.clone()),
        Some(Value::String(preset)) => crate::limits::ResourceLimits::from_preset(preset)
            .map(|l| l.clamp_to(ceiling))
            .map_err(|e| e.to_string()),
        Some(v @ Value::Object(_)) => {
            serde_json::from_value::<crate::limits::ResourceLimits>(v.clone())
                .map(|l| l.clamp_to(ceiling))
                .map_err(|e| format!("invalid limits JSON: {e}"))
        }
        Some(_) => Err(
            "limits must be a preset string (\"default\" or \"strict\") or a ResourceLimits object"
                .into(),
        ),
    }
}

fn parse_injection_policy_arg(
    args: &Value,
    floor: Option<&crate::sanitize::InjectionPolicy>,
) -> Result<Option<crate::sanitize::InjectionPolicy>, String> {
    let requested = match args.get("injection_policy") {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) => {
            Some(crate::sanitize::InjectionPolicy::parse(name).map_err(|e| e.to_string())?)
        }
        Some(v @ Value::Object(_)) => Some(
            serde_json::from_value::<crate::sanitize::InjectionPolicy>(v.clone())
                .map_err(|e| format!("invalid injection_policy JSON: {e}"))?,
        ),
        Some(_) => {
            return Err(
                "injection_policy must be \"allow\", \"warn\", \"strip\", \"block\", or an InjectionPolicy object"
                    .into(),
            );
        }
    };
    Ok(match (requested, floor) {
        (Some(req), Some(min)) => Some(req.enforce_at_least(min)),
        (Some(req), None) => Some(req),
        (None, Some(min)) => Some(min.clone()),
        (None, None) => None,
    })
}

fn read_bounded(
    resolved: &std::path::Path,
    display_path: &str,
    limits: &crate::limits::ResourceLimits,
) -> Result<Vec<u8>, String> {
    if let Ok(meta) = std::fs::metadata(resolved) {
        let len = usize::try_from(meta.len()).unwrap_or(usize::MAX);
        limits.check_input_bytes(len).map_err(|e| e.to_string())?;
    }
    let data = std::fs::read(resolved).map_err(|e| format!("cannot read {display_path}: {e}"))?;
    limits
        .check_input_bytes(data.len())
        .map_err(|e| e.to_string())?;
    Ok(data)
}

#[cfg(test)]
fn run_tool_in(
    name: &str,
    args: &Value,
    sandbox: &crate::sandbox::Sandbox,
) -> Result<String, String> {
    run_tool_with_config(name, args, sandbox, &ServerConfig::default())
}

fn run_tool_with_config(
    name: &str,
    args: &Value,
    sandbox: &crate::sandbox::Sandbox,
    config: &ServerConfig,
) -> Result<String, String> {
    // `formats` and `list_templates` describe the engine rather than a file,
    // so they are answered before the path argument is required.
    if name == "formats" {
        return to_json(&crate::describe_formats());
    }
    if name == "list_templates" {
        return to_json(&json!({ "templates": crate::templates::list_templates() }));
    }
    if name == "evaluate_policy" {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .ok_or("missing required argument: action")?;
        let actor_id = args.get("actor_id").and_then(Value::as_u64).unwrap_or(2);
        let role = parse_policy_role(
            args.get("role")
                .and_then(Value::as_str)
                .unwrap_or("drafting_agent"),
        )?;
        let is_agent = args
            .get("is_agent")
            .and_then(Value::as_bool)
            .unwrap_or(matches!(
                role,
                crate::policy::Role::ResearchAgent
                    | crate::policy::Role::DraftingAgent
                    | crate::policy::Role::FormattingAgent
            ));
        let policy = match args.get("policy") {
            Some(v) if !v.is_null() => {
                serde_json::from_value::<crate::policy::WorkspacePolicy>(v.clone())
                    .map_err(|e| format!("invalid policy JSON: {e}"))?
            }
            _ => {
                let mut p = crate::policy::WorkspacePolicy::standard();
                p.set_actor(actor_id, role, role.default_scope(), "evaluated");
                p
            }
        };
        let actor = crate::adf::oplog::Actor {
            id: actor_id,
            name: format!("actor-{actor_id}"),
            is_agent,
        };
        return to_json(&policy.evaluate_action(&actor, action));
    }

    if name == "run_automation" {
        let path = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or("missing required argument: path")?;
        let manifest_val = args
            .get("manifest")
            .ok_or("missing required argument: manifest")?;
        let request_val = args
            .get("request")
            .ok_or("missing required argument: request")?;
        let manifest: crate::automation::PluginManifest =
            serde_json::from_value(manifest_val.clone())
                .map_err(|e| format!("invalid manifest JSON: {e}"))?;
        let request: crate::automation::AutomationRequest =
            serde_json::from_value(request_val.clone())
                .map_err(|e| format!("invalid request JSON: {e}"))?;
        let policy = match args.get("policy") {
            Some(v) if !v.is_null() => {
                serde_json::from_value::<crate::policy::WorkspacePolicy>(v.clone())
                    .map_err(|e| format!("invalid policy JSON: {e}"))?
            }
            _ => crate::policy::WorkspacePolicy::standard(),
        };
        let host_limits = match args.get("limits") {
            Some(v) if !v.is_null() => parse_limits_arg(args, &config.limits)?,
            _ => crate::limits::ResourceLimits::strict().clamp_to(&config.limits),
        };

        let mut host = crate::automation::AutomationHost::new(policy, host_limits);
        host.register_plugin(manifest)?;

        let source = sandbox.resolve_read(path)?;
        let output = args.get("output").and_then(Value::as_str);

        #[cfg(not(target_arch = "wasm32"))]
        let mut guard = match (output, request.action.mutates_document()) {
            (Some(dest), true) => {
                let target = sandbox.resolve_write(dest)?;
                Some(
                    crate::file_io::WriteGuard::acquire(&target)
                        .map_err(|e| format!("cannot lock {dest}: {e}"))?,
                )
            }
            (Some(dest), false) => {
                let _ = sandbox.resolve_write(dest)?;
                None
            }
            (None, _) => None,
        };

        let bytes = read_bounded(&source, path, host.host_limits())?;
        let mut editor =
            crate::editing::Editor::open_with_limits(&bytes, Some(path), host.host_limits(), None)
                .map_err(|e| e.to_string())?;

        let response = host.invoke(&mut editor, &request, None);
        let written_bytes: Option<usize> = if response.mutated {
            let dest = output.ok_or(
                "mutating run_automation action requires a confined 'output' path; nothing was written",
            )?;
            #[cfg(target_arch = "wasm32")]
            {
                let _ = dest;
                return Err("filesystem output is unavailable in the browser".into());
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let saved = editor.save(path).map_err(|e| e.to_string())?;
                let len = saved.len();
                guard
                    .take()
                    .expect("guard acquired for mutating output")
                    .write_adf(&saved)
                    .map_err(|e| format!("cannot write {dest}: {e}"))?;
                Some(len)
            }
        } else {
            None
        };
        return to_json(&json!({
            "response": response,
            "output": output.filter(|_| written_bytes.is_some()),
            "bytes": written_bytes,
            "audit": host.audit_log(),
        }));
    }

    #[cfg(target_arch = "wasm32")]
    if name == "merge_documents" {
        return Err("filesystem output is unavailable in the browser".into());
    }
    #[cfg(not(target_arch = "wasm32"))]
    if name == "merge_documents" {
        let ours = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or("missing required argument: path")?;
        let theirs = args
            .get("other")
            .and_then(Value::as_str)
            .ok_or("missing required argument: other")?;
        let output = args
            .get("output")
            .and_then(Value::as_str)
            .ok_or("missing required argument: output")?;
        let effective_limits = parse_limits_arg(args, &config.limits)?;
        let ours_resolved = sandbox.resolve_read(ours)?;
        let theirs_resolved = sandbox.resolve_read(theirs)?;
        let target = sandbox.resolve_write(output)?;
        let ours_bytes = read_bounded(&ours_resolved, ours, &effective_limits)?;
        let theirs_bytes = read_bounded(&theirs_resolved, theirs, &effective_limits)?;
        let (merged, report) =
            crate::sync::merge_adf(&ours_bytes, &theirs_bytes).map_err(|e| e.to_string())?;
        crate::file_io::create_atomic_checked(&target, &merged, &crate::file_io::verify_adf)
            .map_err(|error| error.to_string())?;
        return to_json(&json!({
            "output": output,
            "bytes": merged.len(),
            "report": report,
        }));
    }

    #[cfg(target_arch = "wasm32")]
    if name == "create_from_template" {
        return Err("filesystem output is unavailable in the browser".into());
    }
    #[cfg(not(target_arch = "wasm32"))]
    if name == "create_from_template" {
        let template_id = args
            .get("template_id")
            .and_then(Value::as_str)
            .ok_or("missing required argument: template_id")?;
        let output = args
            .get("output")
            .and_then(Value::as_str)
            .ok_or("missing required argument: output")?;
        let target = sandbox.resolve_write(output)?;
        let mut params = std::collections::BTreeMap::new();
        if let Some(obj) = args.get("params") {
            let map = obj
                .as_object()
                .ok_or("params must be an object mapping parameter names to values")?;
            for (k, v) in map {
                let text = match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    _ => return Err(format!("template parameter '{k}' must be a scalar value")),
                };
                params.insert(k.clone(), text);
            }
        }
        let instantiated =
            crate::templates::instantiate(template_id, &params).map_err(|e| e.to_string())?;
        crate::file_io::create_atomic_checked(
            &target,
            &instantiated.bytes,
            &crate::file_io::verify_adf,
        )
        .map_err(|error| error.to_string())?;
        return to_json(&json!({
            "output": output,
            "bytes": instantiated.bytes.len(),
            "template_id": instantiated.template_id,
            "kind": instantiated.kind,
            "title": instantiated.title,
            "doc_id": instantiated.doc_id,
            "revision": instantiated.revision,
            "slots": instantiated.slots,
        }));
    }

    // Recovery is answered before the document is opened: a damaged file is
    // exactly what it is for, and opening it would refuse it.
    if name == "recover" {
        let effective_limits = parse_limits_arg(args, &config.limits)?;
        return recover_tool(args, sandbox, &effective_limits);
    }

    // Compaction, like recovery, writes a new file and never the input, so it
    // is answered before the document is opened as an edit target.
    if name == "compact" {
        let effective_limits = parse_limits_arg(args, &config.limits)?;
        return compact_tool(args, sandbox, &effective_limits);
    }

    #[cfg(target_arch = "wasm32")]
    if name == "create_notebook" {
        return Err("filesystem output is unavailable in the browser".into());
    }
    #[cfg(not(target_arch = "wasm32"))]
    if name == "create_notebook" {
        let output = args
            .get("output")
            .and_then(Value::as_str)
            .ok_or("missing required argument: output")?;
        let target = sandbox.resolve_write(output)?;
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Untitled");
        let bytes = crate::notebook::Notebook::new_file(title)?;
        crate::file_io::create_atomic_checked(&target, &bytes, &crate::file_io::verify_adf)
            .map_err(|error| error.to_string())?;
        return to_json(&json!({"output":output,"bytes":bytes.len()}));
    }

    let path = args
        .get("path")
        .and_then(|p| p.as_str())
        .ok_or_else(|| "missing required argument: path".to_string())?;
    // The model chose this path, and a document can argue for a particular
    // one. Confine before touching the filesystem.
    let resolved = sandbox.resolve_read(path)?;
    #[cfg(not(target_arch = "wasm32"))]
    let mut output_guard = if matches!(
        name,
        "execute_transaction"
            | "propose_transaction"
            | "resolve_proposal"
            | "set_style"
            | "structural_edit"
            | "add_comment"
            | "reply_comment"
            | "resolve_comment"
    ) {
        let output = args
            .get("output")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing required argument: output".to_string())?;
        let target = sandbox.resolve_write(output)?;
        Some(
            crate::file_io::WriteGuard::acquire(&target)
                .map_err(|e| format!("cannot guard {output}: {e}"))?,
        )
    } else {
        None
    };
    let effective_limits = parse_limits_arg(args, &config.limits)?;
    let effective_injection_policy =
        parse_injection_policy_arg(args, config.injection_policy.as_ref())?;
    let data = read_bounded(&resolved, path, &effective_limits)?;
    let document = Document::open_with_limits(&data, Some(path), &effective_limits, None)
        .map_err(|e| e.to_string())?;

    if matches!(
        name,
        "edit_state"
            | "get_notebook"
            | "search_notebook"
            | "preview_transaction"
            | "execute_transaction"
            | "list_proposals"
            | "propose_transaction"
            | "resolve_proposal"
            | "history_conflicts"
            | "get_cell_author"
            | "set_style"
            | "structural_edit"
            | "list_comments"
            | "add_comment"
            | "reply_comment"
            | "resolve_comment"
            | "repreview_stale_proposal"
    ) {
        let editor = crate::editing::Editor::from_document(document).map_err(|e| e.to_string())?;
        if name == "edit_state" {
            if let Some(limit) = args.get("limit").and_then(Value::as_u64) {
                let section = args.get("section").and_then(Value::as_u64).unwrap_or(0) as u32;
                let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                return to_json(&editor.state_paginated(section, offset, limit as usize));
            }
            return to_json(&editor.state());
        }
        if name == "get_notebook" {
            let notebook = editor.notebook().ok_or("this document is not a notebook")?;
            return to_json(&json!({"revision":editor.revision(),"notebook":notebook}));
        }
        if name == "search_notebook" {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .ok_or("missing required argument: query")?;
            return to_json(
                &json!({"revision":editor.revision(),"hits":editor.search_notebook(query)?}),
            );
        }
        if name == "get_cell_author" {
            let number = |key: &str| {
                args.get(key)
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| format!("missing required argument: {key}"))
            };
            return to_json(&editor.cell_author(
                number("sheet")?,
                number("row")?,
                number("column")?,
            )?);
        }
        if name == "history_conflicts" {
            let value = args
                .get("transaction")
                .cloned()
                .ok_or_else(|| "missing required argument: transaction".to_string())?;
            let id: crate::id::NodeId = serde_json::from_value(value)
                .map_err(|_| "transaction must be a transaction id {counter, actor}".to_string())?;
            return to_json(&editor.history_conflicts(id).map_err(|r| r.because)?);
        }
        if name == "list_comments" {
            return to_json(&serde_json::json!({
                "comments": editor.comments(),
                "comments_revision": editor.comments_revision(),
            }));
        }
        if name == "repreview_stale_proposal" {
            let value = args
                .get("proposal")
                .cloned()
                .ok_or_else(|| "missing required argument: proposal".to_string())?;
            let id: crate::id::NodeId = serde_json::from_value(value)
                .map_err(|_| "proposal must be a proposal id {counter, actor}".to_string())?;
            return to_json(&editor.repreview_stale_proposal(id).map_err(|r| r.because)?);
        }
        if matches!(name, "add_comment" | "reply_comment" | "resolve_comment") {
            let output = args
                .get("output")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required argument: output".to_string())?;
            let _target = sandbox.resolve_write(output)?;
            let agent = editor.agent_on(replica()?);
            let mut editor = editor;
            let thread = match name {
                "add_comment" => {
                    let body = args
                        .get("body")
                        .and_then(Value::as_str)
                        .ok_or("missing required argument: body")?;
                    let anchor: crate::comments::CommentAnchor = match args.get("anchor") {
                        None | Some(Value::Null) => crate::comments::CommentAnchor::Document,
                        Some(v) => serde_json::from_value(v.clone())
                            .map_err(|e| format!("invalid comment anchor: {e}"))?,
                    };
                    let citations: Vec<crate::comments::CitationRef> = match args.get("citations") {
                        None | Some(Value::Null) => Vec::new(),
                        Some(v) => serde_json::from_value(v.clone())
                            .map_err(|e| format!("invalid citations: {e}"))?,
                    };
                    let linked_proposal: Option<crate::id::NodeId> =
                        match args.get("linked_proposal") {
                            None | Some(Value::Null) => None,
                            Some(v) => Some(
                                serde_json::from_value(v.clone())
                                    .map_err(|_| "linked_proposal must be {counter, actor}")?,
                            ),
                        };
                    editor
                        .add_comment(
                            agent,
                            anchor,
                            body,
                            citations,
                            linked_proposal,
                            false,
                            mcp_now_millis(),
                        )
                        .map_err(|r| r.because)?
                }
                "reply_comment" => {
                    let thread_id: crate::id::NodeId = serde_json::from_value(
                        args.get("thread")
                            .cloned()
                            .ok_or("missing required argument: thread")?,
                    )
                    .map_err(|_| "thread must be an object with counter and actor")?;
                    let body = args
                        .get("body")
                        .and_then(Value::as_str)
                        .ok_or("missing required argument: body")?;
                    let citations: Vec<crate::comments::CitationRef> = match args.get("citations") {
                        None | Some(Value::Null) => Vec::new(),
                        Some(v) => serde_json::from_value(v.clone())
                            .map_err(|e| format!("invalid citations: {e}"))?,
                    };
                    let linked_proposal: Option<crate::id::NodeId> =
                        match args.get("linked_proposal") {
                            None | Some(Value::Null) => None,
                            Some(v) => Some(
                                serde_json::from_value(v.clone())
                                    .map_err(|_| "linked_proposal must be {counter, actor}")?,
                            ),
                        };
                    editor
                        .reply_comment(
                            agent,
                            thread_id,
                            body,
                            citations,
                            linked_proposal,
                            false,
                            mcp_now_millis(),
                        )
                        .map_err(|r| r.because)?
                }
                _ => {
                    let thread_id: crate::id::NodeId = serde_json::from_value(
                        args.get("thread")
                            .cloned()
                            .ok_or("missing required argument: thread")?,
                    )
                    .map_err(|_| "thread must be an object with counter and actor")?;
                    let resolved = args
                        .get("resolved")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    editor
                        .set_comment_resolved(agent, thread_id, resolved, mcp_now_millis())
                        .map_err(|r| r.because)?
                }
            };
            #[cfg(target_arch = "wasm32")]
            {
                let _ = thread;
                return Err("filesystem output is unavailable in the browser".into());
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let bytes = editor.save(path).map_err(|e| e.to_string())?;
                output_guard
                    .take()
                    .expect("comment write acquired its output guard")
                    .write_adf(&bytes)
                    .map_err(|e| format!("cannot write {output}: {e}"))?;
                return to_json(&serde_json::json!({
                    "output": output,
                    "bytes": bytes.len(),
                    "thread": thread,
                    "comments_revision": editor.comments_revision(),
                }));
            }
        }
        if name == "list_proposals" {
            return to_json(&serde_json::json!({"proposals": editor.proposals()}));
        }
        if name == "resolve_proposal" {
            // This server acts as the agent. Only the proposer may withdraw; a
            // reviewer must accept or reject, so those are refused here.
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required argument: action".to_string())?;
            if action != "withdraw" {
                return Err(format!(
                    "{action} needs a human reviewer; this server acts as the agent, which may only withdraw its own proposals. Use the reader or `irondoc proposals {action}`"
                ));
            }
            let id: crate::id::NodeId = serde_json::from_value(
                args.get("proposal")
                    .cloned()
                    .ok_or_else(|| "missing required argument: proposal".to_string())?,
            )
            .map_err(|_| "proposal must be an object with counter and actor".to_string())?;
            let output = args
                .get("output")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required argument: output".to_string())?;
            let target = sandbox.resolve_write(output)?;
            let agent = editor.agent_on(replica()?);
            let authority = crate::command::EditAuthority {
                actor: agent.id,
                can_edit: false,
            };
            let mut editor = editor;
            editor
                .withdraw_proposal(agent, authority, id, mcp_now_millis())
                .map_err(|r| r.because)?;
            #[cfg(target_arch = "wasm32")]
            {
                let _ = target;
                return Err("filesystem output is unavailable in the browser".into());
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let bytes = editor.save(path).map_err(|e| e.to_string())?;
                let _ = target;
                output_guard
                    .take()
                    .expect("resolution acquired its output guard")
                    .write_adf(&bytes)
                    .map_err(|e| format!("cannot write {output}: {e}"))?;
                return to_json(
                    &serde_json::json!({"withdrawn":id,"path":output,"bytes":bytes.len()}),
                );
            }
        }
        // A style or structural edit is built from its own arguments against the
        // current revision, then takes the proposal path below like any batch.
        let built;
        let value = if name == "set_style" {
            built = style_request(args, &editor)?;
            &built
        } else if name == "structural_edit" {
            built = structural_edit_request(args, &editor)?;
            &built
        } else {
            args.get("transaction")
                .ok_or_else(|| "missing required argument: transaction".to_string())?
        };
        let actor = editor.agent_on(replica()?);
        let authority = crate::command::EditAuthority {
            actor: actor.id,
            can_edit: true,
        };
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let request = crate::editing::request(value, actor.id, timestamp).map_err(|r| r.because)?;
        if name == "preview_transaction" {
            return to_json(
                &serde_json::json!({"preview":editor.preview(actor,authority,request).map_err(|r|r.because)?}),
            );
        }
        if name == "propose_transaction" || name == "set_style" || name == "structural_edit" {
            // The proposer is not given editing authority. Its batch is checked
            // with the same executor and recorded; nothing is applied.
            let rationale = args.get("rationale").and_then(Value::as_str).unwrap_or("");
            let output = args
                .get("output")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required argument: output".to_string())?;
            let target = sandbox.resolve_write(output)?;
            let proposal_authority = crate::command::EditAuthority {
                actor: actor.id,
                can_edit: false,
            };
            #[cfg(target_arch = "wasm32")]
            {
                let _ = (target, proposal_authority, rationale);
                return Err("filesystem output is unavailable in the browser".into());
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let mut editor = editor;
                let receipt = editor
                    .propose(actor, proposal_authority, request, rationale)
                    .map_err(|r| r.because)?;
                let bytes = editor.save(path).map_err(|e| e.to_string())?;
                let _ = target;
                output_guard
                    .take()
                    .expect("proposal acquired its output guard")
                    .write_adf(&bytes)
                    .map_err(|e| format!("cannot write {output}: {e}"))?;
                return to_json(
                    &serde_json::json!({"proposal":receipt,"path":output,"bytes":bytes.len()}),
                );
            }
        }
        let output = args
            .get("output")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing required argument: output".to_string())?;
        let target = sandbox.resolve_write(output)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = target;
            return Err("filesystem output is unavailable in the browser".into());
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut editor = editor;
            let receipt = editor
                .execute(actor, authority, request)
                .map_err(|r| r.because)?;
            let bytes = editor.save(path).map_err(|e| e.to_string())?;
            let _ = target;
            output_guard
                .take()
                .expect("transaction acquired its output guard")
                .write_checked(&bytes, &crate::file_io::verify_adf)
                .map_err(|e| format!("cannot write {output}: {e}"))?;
            return to_json(
                &serde_json::json!({"receipt":receipt,"path":output,"bytes":bytes.len()}),
            );
        }
    }

    // Capabilities that need page geometry; the facade explains which formats
    // have it rather than failing with a parse error.
    // Capabilities that read PDF-specific structures rather than coordinates.
    let pdf_only = || document.require_pdf(name).map_err(|e| e.to_string());

    match name {
        "extract_text" => {
            if let Some(policy_str) = args.get("policy").and_then(Value::as_str) {
                let policy =
                    crate::agent_ops::QueryPolicy::parse(policy_str).map_err(|e| e.to_string())?;
                let inj_policy = effective_injection_policy
                    .unwrap_or_else(crate::sanitize::InjectionPolicy::strip);
                return crate::agent_ops::extract_with_injection_policy(
                    &data,
                    &document,
                    policy,
                    &inj_policy,
                    false,
                )
                .and_then(|v| {
                    serde_json::to_string_pretty(&v)
                        .map_err(|e| crate::PdfError::ExportError(e.to_string()))
                })
                .map_err(|e| e.to_string());
            }
            if let Some(ref inj_policy) = effective_injection_policy {
                let (filtered, _verdict) = document
                    .apply_injection_policy(inj_policy)
                    .map_err(|e| e.to_string())?;
                return Ok(filtered.extract_text());
            }
            Ok(document.extract_text())
        }

        // The three below route through the same code the CLI calls, so an
        // agent over MCP and a person at a shell cannot get different answers.
        "search" => {
            let query = args
                .get("query")
                .and_then(|q| q.as_str())
                .ok_or_else(|| "missing required argument: query".to_string())?;
            let has_opts = args.get("policy").is_some()
                || args.get("offset").is_some()
                || args.get("limit").is_some()
                || args.get("expected_revision").is_some()
                || args.get("expected_doc_id").is_some();
            if has_opts {
                let policy = match args.get("policy").and_then(Value::as_str) {
                    Some(p) => {
                        crate::agent_ops::QueryPolicy::parse(p).map_err(|e| e.to_string())?
                    }
                    None => crate::agent_ops::QueryPolicy::Visible,
                };
                let filtered = match &effective_injection_policy {
                    Some(inj) => Some(
                        document
                            .apply_injection_policy(inj)
                            .map_err(|e| e.to_string())?
                            .0,
                    ),
                    None => None,
                };
                let target_doc: &Document = match (&filtered, policy) {
                    (Some(doc), crate::agent_ops::QueryPolicy::Visible) => doc,
                    _ => &document,
                };
                let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|l| l as usize);
                let expected_revision = match args.get("expected_revision") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(
                        serde_json::from_value::<crate::command::Revision>(v.clone())
                            .map_err(|e| format!("invalid expected_revision: {e}"))?,
                    ),
                };
                let expected_doc_id = args
                    .get("expected_doc_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let opts = crate::agent_ops::QueryOptions {
                    policy,
                    offset,
                    limit,
                    expected_revision,
                    expected_doc_id,
                };
                return crate::agent_ops::search_with_options(&data, target_doc, query, &opts)
                    .map(|hits| hits.to_string())
                    .map_err(|e| e.to_string());
            }
            if let Some(ref inj) = effective_injection_policy {
                let (filtered, _verdict) = document
                    .apply_injection_policy(inj)
                    .map_err(|e| e.to_string())?;
                return crate::agent_ops::search(&data, &filtered, query)
                    .map(|hits| hits.to_string())
                    .map_err(|e| e.to_string());
            }
            crate::agent_ops::search(&data, &document, query)
                .map(|hits| hits.to_string())
                .map_err(|e| e.to_string())
        }
        "verify" => {
            let text = args
                .get("text")
                .and_then(|t| t.as_str())
                .ok_or_else(|| "missing required argument: text".to_string())?;
            let expected_doc_id = match args.get("doc_id") {
                None | Some(Value::Null) => None,
                Some(Value::String(id)) => Some(id.as_str()),
                Some(_) => return Err("doc_id must be a 32-character hex string".to_string()),
            };
            let expected_revision = match args.get("expected_revision") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    serde_json::from_value::<crate::command::Revision>(v.clone())
                        .map_err(|e| format!("invalid expected_revision: {e}"))?,
                ),
            };
            if let Some(node) = args.get("node") {
                let id = serde_json::from_value::<crate::id::NodeId>(node.clone())
                    .map_err(|_| "node must be {\"counter\": n, \"actor\": n}".to_string())?;
                return crate::agent_ops::verify_with_options(
                    &data,
                    text,
                    id,
                    expected_doc_id,
                    expected_revision.as_ref(),
                )
                .map(|v| v.to_string())
                .map_err(|e| e.to_string());
            }
            if let Some(doc_id) = expected_doc_id {
                let adf = crate::adf::AdfDoc::open(&data).map_err(|e| e.to_string())?;
                if doc_id.trim().to_ascii_lowercase() != adf.doc_id_hex() {
                    return Err(
                        "citation lineage mismatch: this document's lineage id does not match the cited document"
                            .to_string(),
                    );
                }
            }
            let section = args.get("section").and_then(Value::as_u64).unwrap_or(0) as u32;
            let block = args.get("block").and_then(Value::as_u64).unwrap_or(0) as u32;
            crate::agent_ops::verify(&data, text, section, block)
                .map(|verdict| verdict.to_string())
                .map_err(|e| e.to_string())
        }
        "convert" => {
            let to = args
                .get("to")
                .and_then(|t| t.as_str())
                .ok_or_else(|| "missing required argument: to".to_string())?;
            let sanitize = args
                .get("sanitize")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let combined_policy = match (effective_injection_policy, sanitize) {
                (Some(p), true) => {
                    Some(p.enforce_at_least(&crate::sanitize::InjectionPolicy::strip()))
                }
                (Some(p), false) => Some(p),
                (None, true) => Some(crate::sanitize::InjectionPolicy::strip()),
                (None, false) => None,
            };
            if combined_policy
                .as_ref()
                .is_some_and(|p| p.action == crate::sanitize::InjectionAction::Strip)
                && matches!(to.to_ascii_lowercase().as_str(), "xlsx" | "ods" | "csv")
            {
                return Err(
                    "typed workbook sanitization is not implemented; inspect the workbook before exporting"
                        .into(),
                );
            }
            let filtered = match &combined_policy {
                Some(p) => Some(
                    document
                        .apply_injection_policy(p)
                        .map_err(|e| e.to_string())?
                        .0,
                ),
                None => None,
            };
            let target_doc: &Document = filtered.as_deref().unwrap_or(&document);
            let scope =
                crate::notebook::ExportScope::from_parameters(args).map_err(|e| e.to_string())?;
            let bytes = match scope {
                Some(scope) => crate::agent_ops::convert_notebook(target_doc, scope, to)
                    .map(String::into_bytes),
                None => crate::agent_ops::convert(target_doc, path, to),
            }
            .map_err(|e| e.to_string())?;

            match args.get("output").and_then(|o| o.as_str()) {
                Some(out) => {
                    // Same confinement as the read side: an unconstrained
                    // output path lets an agent overwrite anything the server
                    // can write.
                    let target = sandbox.resolve_write(out)?;
                    #[cfg(not(target_arch = "wasm32"))]
                    let written = if to.eq_ignore_ascii_case("adf") {
                        crate::file_io::write_atomic_checked(
                            &target,
                            &bytes,
                            &crate::file_io::verify_adf,
                        )
                    } else {
                        crate::file_io::write_atomic(&target, &bytes)
                    };
                    #[cfg(not(target_arch = "wasm32"))]
                    written.map_err(|e| format!("cannot write {out}: {e}"))?;
                    #[cfg(target_arch = "wasm32")]
                    {
                        let _ = target;
                        return Err("filesystem output is unavailable in the browser".to_string());
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    Ok(json!({ "path": out, "bytes": bytes.len() }).to_string())
                }
                // ADF is binary; returning it as lossy text would hand back a
                // corrupted document that looks like it worked.
                None if ["adf", "pdf", "odt", "odp", "xlsx", "ods", "docx", "pptx"]
                    .iter()
                    .any(|format| to.eq_ignore_ascii_case(format)) =>
                {
                    Err(format!("converting to {to} requires an 'output' path"))
                }
                None => Ok(String::from_utf8_lossy(&bytes).into_owned()),
            }
        }
        "markdown" => {
            if let Some(policy_str) = args.get("policy").and_then(Value::as_str) {
                let policy =
                    crate::agent_ops::QueryPolicy::parse(policy_str).map_err(|e| e.to_string())?;
                let inj_policy = effective_injection_policy
                    .unwrap_or_else(crate::sanitize::InjectionPolicy::strip);
                return crate::agent_ops::extract_with_injection_policy(
                    &data,
                    &document,
                    policy,
                    &inj_policy,
                    true,
                )
                .and_then(|v| {
                    serde_json::to_string_pretty(&v)
                        .map_err(|e| crate::PdfError::ExportError(e.to_string()))
                })
                .map_err(|e| e.to_string());
            }
            let sanitize = args
                .get("sanitize")
                .and_then(|s| s.as_bool())
                .unwrap_or(false);
            let combined_policy = match (effective_injection_policy, sanitize) {
                (Some(p), true) => {
                    Some(p.enforce_at_least(&crate::sanitize::InjectionPolicy::strip()))
                }
                (Some(p), false) => Some(p),
                (None, true) => Some(crate::sanitize::InjectionPolicy::strip()),
                (None, false) => None,
            };
            let filtered = match &combined_policy {
                Some(p) => Some(
                    document
                        .apply_injection_policy(p)
                        .map_err(|e| e.to_string())?
                        .0,
                ),
                None => None,
            };
            let target_doc: &Document = filtered.as_deref().unwrap_or(&document);
            let bytes = crate::agent_ops::convert(target_doc, path, "markdown")
                .map_err(|why| why.to_string())?;
            String::from_utf8(bytes).map_err(|why| why.to_string())
        }
        "html" => {
            let filtered = match &effective_injection_policy {
                Some(p) => Some(
                    document
                        .apply_injection_policy(p)
                        .map_err(|e| e.to_string())?
                        .0,
                ),
                None => None,
            };
            let target_doc: &Document = filtered.as_deref().unwrap_or(&document);
            let bytes = crate::agent_ops::convert(target_doc, path, "html")
                .map_err(|why| why.to_string())?;
            String::from_utf8(bytes).map_err(|why| why.to_string())
        }
        "layout" => {
            let filtered = match &effective_injection_policy {
                Some(p) => Some(
                    document
                        .apply_injection_policy(p)
                        .map_err(|e| e.to_string())?
                        .0,
                ),
                None => None,
            };
            let target_doc: &Document = filtered.as_deref().unwrap_or(&document);
            to_json(&target_doc.to_structured().map_err(|e| e.to_string())?)
        }
        "tables" => {
            let filtered = match &effective_injection_policy {
                Some(p) => Some(
                    document
                        .apply_injection_policy(p)
                        .map_err(|e| e.to_string())?
                        .0,
                ),
                None => None,
            };
            let target_doc: &Document = filtered.as_deref().unwrap_or(&document);
            to_json(&target_doc.tables())
        }
        "figures" => to_json(&document.figures().map_err(|e| e.to_string())?),
        "formula" => to_json(&document.formulas()),
        "scanned" => {
            let doc = pdf_only()?;
            let pdf_bytes = document.original_pdf().unwrap_or(&data);
            let report = crate::ocr::detect_scanned(pdf_bytes, doc).map_err(|e| e.to_string())?;
            to_json(&report)
        }
        #[cfg(feature = "ocr")]
        "ocr" => {
            let doc = pdf_only()?;
            let pdf_bytes = document.original_pdf().unwrap_or(&data);
            let pages = match args.get("pages").and_then(Value::as_str) {
                Some(spec) => Some(crate::ocr::parse_page_list(spec, doc.pages.len())?),
                None => None,
            };
            let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
            let opts = crate::ocr::OcrOptions { pages, force };

            let client_server = args.get("server").and_then(Value::as_str);
            let client_vlm = args.get("vlm").and_then(Value::as_str);
            if (client_server.is_some() || client_vlm.is_some()) && !config.ocr.allow_client_urls {
                return Err(
                    "client-supplied OCR endpoint URLs are disabled by host policy \
                     (configure IRONDOC_OCR_HTTP_URL / IRONDOC_OCR_VLM_URL on the host \
                     or set allow_client_urls)"
                        .to_string(),
                );
            }

            let backend_name = args
                .get("backend")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    if client_vlm.is_some() {
                        Some("vlm".to_string())
                    } else if client_server.is_some() {
                        Some("http".to_string())
                    } else {
                        config.ocr.default_backend.clone()
                    }
                })
                .or_else(|| {
                    if config.ocr.vlm_endpoint.is_some() {
                        Some("vlm".to_string())
                    } else if config.ocr.http_endpoint.is_some() {
                        Some("http".to_string())
                    } else {
                        Some("tesseract".to_string())
                    }
                })
                .unwrap_or_else(|| "tesseract".to_string());

            let results = match backend_name.as_str() {
                "tesseract" => {
                    let lang = args.get("lang").and_then(Value::as_str).unwrap_or("eng");
                    crate::ocr::recognize_scanned_with_options(pdf_bytes, doc, lang, &opts)
                        .map_err(|e| e.to_string())?
                }
                "http" => {
                    let endpoint = client_server
                        .or(config.ocr.http_endpoint.as_deref())
                        .ok_or_else(|| {
                            "HTTP OCR backend requires a host-configured IRONDOC_OCR_HTTP_URL \
                             (or client `server` when allow_client_urls is enabled)"
                                .to_string()
                        })?;
                    crate::ocr::recognize_scanned_http_with_options(pdf_bytes, doc, endpoint, &opts)
                        .map_err(|e| e.to_string())?
                }
                "vlm" => {
                    let endpoint = client_vlm
                        .or(config.ocr.vlm_endpoint.as_deref())
                        .ok_or_else(|| {
                            "VLM OCR backend requires a host-configured IRONDOC_OCR_VLM_URL \
                             (or client `vlm` when allow_client_urls is enabled)"
                                .to_string()
                        })?;
                    let model = args
                        .get("model")
                        .and_then(Value::as_str)
                        .or(config.ocr.vlm_model.as_deref())
                        .unwrap_or("PaddleOCR-VL-1.6");
                    crate::ocr::recognize_scanned_vlm_with_options(
                        pdf_bytes,
                        doc,
                        endpoint,
                        model,
                        config.ocr.vlm_api_key.clone(),
                        &opts,
                    )
                    .map_err(|e| e.to_string())?
                }
                other => {
                    return Err(format!(
                        "unknown OCR backend `{other}` (expected tesseract, http, or vlm)"
                    ));
                }
            };
            to_json(&json!({
                "backend": backend_name,
                "results": results,
                "markdown": crate::ocr::results_to_markdown(&results),
            }))
        }
        "sheet" => {
            let wanted = args.get("sheet").and_then(|s| s.as_str());
            to_json(&crate::agent_ops::sheet(&data, &document, wanted).map_err(|e| e.to_string())?)
        }
        "recalc" => {
            to_json(&crate::agent_ops::recalc(&data, &document).map_err(|e| e.to_string())?)
        }
        "eval" => {
            let formula = args
                .get("formula")
                .and_then(|s| s.as_str())
                .ok_or("missing required argument: formula")?;
            let sheet = args.get("sheet").and_then(|s| s.as_str());
            let cell = args.get("cell").and_then(|s| s.as_str());
            to_json(
                &crate::agent_ops::eval(&data, &document, formula, sheet, cell)
                    .map_err(|e| e.to_string())?,
            )
        }
        "structure" => to_json(&document.structure().map_err(|e| e.to_string())?),
        "forms" => {
            pdf_only()?;
            let fields = crate::engine::extract_form_fields(&data).map_err(|e| e.to_string())?;
            to_json(&fields)
        }
        "scan_injection" => {
            if let Some(ref inj) = effective_injection_policy {
                let report = document.scan_with_policy(inj);
                let verdict = crate::sanitize::evaluate_report(&report, inj);
                if !verdict.allowed {
                    return Err(verdict.message);
                }
                let mut obj = serde_json::to_value(&report).map_err(|e| e.to_string())?;
                if let Some(map) = obj.as_object_mut() {
                    map.insert(
                        "verdict".into(),
                        serde_json::to_value(&verdict).map_err(|e| e.to_string())?,
                    );
                }
                return to_json(&obj);
            }
            to_json(&document.scan())
        }
        "inspect_macros" => {
            to_json(&crate::agent_ops::inspect_macros(&data, &document).map_err(|e| e.to_string())?)
        }
        "inspect_links" => {
            to_json(&crate::agent_ops::inspect_links(&data, &document).map_err(|e| e.to_string())?)
        }
        "metadata" => to_json(document.metadata()),
        "outline" => to_json(document.geometric().get_outline()),
        "annotations" => to_json(document.geometric().get_annotations()),
        "images" => {
            pdf_only()?;
            let images = crate::engine::extract_images(&data).map_err(|e| e.to_string())?;
            to_json(&images)
        }
        "chunk" => {
            let size = args.get("size").and_then(|s| s.as_u64()).unwrap_or(500) as usize;
            let overlap = args.get("overlap").and_then(|s| s.as_u64()).unwrap_or(50) as usize;
            let size = size.clamp(50, 10_000);
            let overlap = overlap.clamp(0, size / 2);
            let has_opts = args.get("policy").is_some()
                || args.get("offset").is_some()
                || args.get("limit").is_some()
                || args.get("expected_revision").is_some();
            if has_opts {
                let policy = match args.get("policy").and_then(Value::as_str) {
                    Some(p) => {
                        crate::agent_ops::QueryPolicy::parse(p).map_err(|e| e.to_string())?
                    }
                    None => crate::agent_ops::QueryPolicy::Visible,
                };
                let filtered = match &effective_injection_policy {
                    Some(inj) => Some(
                        document
                            .apply_injection_policy(inj)
                            .map_err(|e| e.to_string())?
                            .0,
                    ),
                    None => None,
                };
                let target_doc: &Document = match (&filtered, policy) {
                    (Some(doc), crate::agent_ops::QueryPolicy::Visible) => doc,
                    _ => &document,
                };
                let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|l| l as usize);
                let expected_revision = match args.get("expected_revision") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(
                        serde_json::from_value::<crate::command::Revision>(v.clone())
                            .map_err(|e| format!("invalid expected_revision: {e}"))?,
                    ),
                };
                let opts = crate::agent_ops::QueryOptions {
                    policy,
                    offset,
                    limit,
                    expected_revision,
                    expected_doc_id: None,
                };
                return to_json(
                    &crate::agent_ops::chunk_with_options(&data, target_doc, size, overlap, &opts)
                        .map_err(|e| e.to_string())?,
                );
            }
            if let Some(ref inj) = effective_injection_policy {
                let (filtered, _verdict) = document
                    .apply_injection_policy(inj)
                    .map_err(|e| e.to_string())?;
                return to_json(&filtered.generate_chunks(size, overlap));
            }
            to_json(&document.generate_chunks(size, overlap))
        }
        "extract_all" => {
            let size = args.get("size").and_then(|s| s.as_u64()).unwrap_or(500) as usize;
            let overlap = args.get("overlap").and_then(|s| s.as_u64()).unwrap_or(50) as usize;
            if let Some(ref inj) = effective_injection_policy {
                let report = document.scan_with_policy(inj);
                let (filtered, verdict) = document
                    .apply_injection_policy(inj)
                    .map_err(|e| e.to_string())?;
                let mut full = filtered.extract_all(size.clamp(50, 10_000), overlap);
                full.scan = Some(report);
                let mut obj = serde_json::to_value(&full).map_err(|e| e.to_string())?;
                if let Some(map) = obj.as_object_mut() {
                    map.insert(
                        "injection_policy".into(),
                        serde_json::to_value(&verdict).map_err(|e| e.to_string())?,
                    );
                }
                return to_json(&obj);
            }
            to_json(&document.extract_all(size.clamp(50, 10_000), overlap))
        }
        other => Err(format!("unknown tool: {}", other)),
    }
}

/// Salvage a damaged native ADF file into a new file at a confined output path.
/// The source is only read, and the output must not already exist.
fn mcp_now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn recover_tool(
    args: &Value,
    sandbox: &crate::sandbox::Sandbox,
    limits: &crate::limits::ResourceLimits,
) -> Result<String, String> {
    let path = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required argument: path".to_string())?;
    let output = args
        .get("output")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required argument: output".to_string())?;
    let source = sandbox.resolve_read(path)?;
    let target = sandbox.resolve_write(output)?;
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (source, target, limits);
        Err("filesystem output is unavailable in the browser".to_string())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let data = read_bounded(&source, path, limits)?;
        let (bytes, mut report) = crate::agent_ops::recover(&data).map_err(|e| e.to_string())?;
        crate::file_io::create_atomic_checked(&target, &bytes, &crate::file_io::verify_adf)
            .map_err(|e| format!("cannot write {output}: {e}"))?;
        let leftovers = crate::file_io::staging_leftovers(&source).map_err(|e| e.to_string())?;
        report["path"] = json!(output);
        report["staging_leftovers"] = json!(
            leftovers
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
        );
        to_json(&report)
    }
}

fn compact_tool(
    args: &Value,
    sandbox: &crate::sandbox::Sandbox,
    limits: &crate::limits::ResourceLimits,
) -> Result<String, String> {
    let path = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required argument: path".to_string())?;
    let source = sandbox.resolve_read(path)?;
    let keep_last = args
        .get("keep_last")
        .and_then(Value::as_u64)
        .map_or(crate::compaction::DEFAULT_KEEP_LAST, |n| n as usize);
    let dry_run = args
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (source, keep_last, dry_run, limits);
        Err("filesystem output is unavailable in the browser".to_string())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let data = read_bounded(&source, path, limits)?;
        let (bytes, report) =
            crate::compaction::compact(&data, crate::compaction::Policy { keep_last })
                .map_err(|e| e.to_string())?;
        let mut report = serde_json::to_value(&report).map_err(|e| e.to_string())?;
        report["dry_run"] = json!(dry_run);
        report["written"] = Value::Null;
        if !dry_run && report["changed"] == json!(true) {
            let output = args
                .get("output")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required argument: output".to_string())?;
            let target = sandbox.resolve_write(output)?;
            crate::file_io::create_atomic_checked(&target, &bytes, &crate::file_io::verify_adf)
                .map_err(|e| format!("cannot write {output}: {e}"))?;
            report["written"] = json!(output);
        }
        to_json(&report)
    }
}

/// The transaction request a `set_style` call stands for: one `set_style`
/// command, at the revision the file has now.
fn style_request(args: &Value, editor: &crate::editing::Editor) -> Result<Value, String> {
    let scope = args
        .get("scope")
        .ok_or_else(|| "missing required argument: scope".to_string())?;
    let sheet = args.get("sheet").and_then(Value::as_u64).unwrap_or(0);
    let mut command = json!({ "command": "set_style", "sheet": sheet, "scope": scope });
    if let Some(look) = args.get("look").filter(|look| !look.is_null()) {
        command["look"] = look.clone();
    }
    Ok(json!({ "base_revision": editor.state()["revision"].clone(), "commands": [command] }))
}

/// The transaction request a `structural_edit` call stands for: one
/// `structural_edit` command, at the revision the file has now.
fn structural_edit_request(args: &Value, editor: &crate::editing::Editor) -> Result<Value, String> {
    let axis = args
        .get("axis")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required argument: axis".to_string())?;
    let axis = match axis.trim().to_ascii_lowercase().as_str() {
        "row" | "rows" => "row",
        "col" | "column" | "columns" => "column",
        other => return Err(format!("axis {other:?} must be \"row\" or \"column\"")),
    };
    let delete = args.get("delete").and_then(Value::as_bool).unwrap_or(false);
    let at = args
        .get("at")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| "missing required argument: at".to_string())?;
    let count = args.get("count").and_then(Value::as_u64).unwrap_or(1);
    let count = u32::try_from(count)
        .ok()
        .filter(|n| *n >= 1)
        .ok_or_else(|| "count must be an integer >= 1".to_string())?;
    let sheet = args.get("sheet").and_then(Value::as_u64).unwrap_or(0);
    let command = json!({
        "command": "structural_edit",
        "sheet": sheet,
        "edit": {
            "axis": axis,
            "delete": delete,
            "at": at,
            "count": count,
        }
    });
    let revision = serde_json::to_value(editor.revision()).map_err(|e| e.to_string())?;
    Ok(json!({ "base_revision": revision, "commands": [command] }))
}

fn parse_policy_role(name: &str) -> Result<crate::policy::Role, String> {
    match name.to_ascii_lowercase().as_str() {
        "viewer" => Ok(crate::policy::Role::Viewer),
        "reviewer" => Ok(crate::policy::Role::Reviewer),
        "research_agent" => Ok(crate::policy::Role::ResearchAgent),
        "drafting_agent" => Ok(crate::policy::Role::DraftingAgent),
        "formatting_agent" => Ok(crate::policy::Role::FormattingAgent),
        other => Err(format!(
            "unknown role '{other}'; expected viewer, reviewer, research_agent, drafting_agent, or formatting_agent"
        )),
    }
}

fn to_json<T: serde::Serialize + ?Sized>(v: &T) -> Result<String, String> {
    serde_json::to_string_pretty(v).map_err(|e| e.to_string())
}

#[cfg(test)]
mod sandbox_tests {
    use super::*;
    use crate::sandbox::Sandbox;
    use std::fs;

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let base = std::env::temp_dir().join(format!("apdf-mcp-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            fs::create_dir_all(&base).expect("create temp dir");
            TempDir(base.canonicalize().expect("canonicalize"))
        }
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The finding this guards: `extract_text` on a non-document returned the
    /// file's bytes verbatim, so an agent could read any file the server
    /// could. Tests the dispatch, not just the helper -- a sandbox that is
    /// correct but unwired protects nothing.
    #[test]
    fn extract_text_cannot_read_outside_the_root() {
        let served = TempDir::new("served");
        let elsewhere = TempDir::new("elsewhere");
        let secret = elsewhere.path().join("secret.env");
        fs::write(&secret, b"AWS_SECRET_ACCESS_KEY=not-a-real-key").unwrap();

        let sandbox = Sandbox::with_root(served.path());
        let args = json!({ "path": secret.to_str().unwrap() });
        let err = run_tool_in("extract_text", &args, &sandbox)
            .expect_err("reading outside the root must fail");

        assert!(err.contains("outside the permitted roots"), "{err}");
        // The point is the secret does not come back in the error either.
        assert!(!err.contains("not-a-real-key"), "leaked contents: {err}");
    }

    #[test]
    fn extract_text_still_works_inside_the_root() {
        let served = TempDir::new("served-ok");
        let doc = served.path().join("notes.txt");
        fs::write(&doc, b"the quick brown fox").unwrap();

        let sandbox = Sandbox::with_root(served.path());
        let args = json!({ "path": doc.to_str().unwrap() });
        let text = run_tool_in("extract_text", &args, &sandbox).expect("in-root read works");
        assert!(text.contains("quick brown fox"), "{text}");
    }

    /// The other half of the finding: `convert --output` silently overwrote
    /// any existing file.
    #[test]
    fn convert_cannot_overwrite_outside_the_root() {
        let served = TempDir::new("conv-served");
        let elsewhere = TempDir::new("conv-elsewhere");
        let source = served.path().join("in.txt");
        fs::write(&source, b"hello").unwrap();
        let victim = elsewhere.path().join("victim.txt");
        fs::write(&victim, b"ORIGINAL").unwrap();

        let sandbox = Sandbox::with_root(served.path());
        let args = json!({
            "path": source.to_str().unwrap(),
            "to": "markdown",
            "output": victim.to_str().unwrap(),
        });
        let err = run_tool_in("convert", &args, &sandbox)
            .expect_err("writing outside the root must fail");

        assert!(err.contains("outside the permitted roots"), "{err}");
        assert_eq!(
            fs::read(&victim).unwrap(),
            b"ORIGINAL",
            "the refusal must leave the file untouched"
        );
    }

    #[test]
    fn compact_writes_a_new_file_only_inside_the_served_root() {
        let served = TempDir::new("compact-served");
        let elsewhere = TempDir::new("compact-elsewhere");
        let mut editor =
            crate::editing::Editor::open(b"# Report\n\nAlpha.\n\nBeta.\n", Some("r.md")).unwrap();
        for text in ["One.", "Two.", "Three."] {
            let state = editor.state();
            let first = state["blocks"][0][0].clone();
            let value = json!({"base_revision": state["revision"], "commands": [
                {"command": "replace_block", "target": first,
                 "block": serde_json::to_value(crate::doc::Block::paragraph(text)).unwrap()}]});
            let request = crate::editing::request(&value, crate::editing::AGENT_ACTOR, 1).unwrap();
            let authority = crate::command::EditAuthority {
                actor: crate::editing::AGENT_ACTOR,
                can_edit: true,
            };
            editor
                .execute(crate::editing::agent(), authority, request)
                .unwrap();
        }
        let saved = editor.save("r.md").unwrap();
        let source = served.path().join("report.adf");
        fs::write(&source, &saved).unwrap();
        let sandbox = Sandbox::with_root(served.path());

        // A dry run reports the plan and writes nothing.
        let dry: Value = serde_json::from_str(
            &run_tool_in(
                "compact",
                &json!({"path": source, "keep_last": 1, "dry_run": true}),
                &sandbox,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(dry["changed"], true);
        assert_eq!(dry["dry_run"], true);
        assert!(dry["written"].is_null());
        assert_eq!(fs::read(&source).unwrap(), saved);

        // Output outside the served root is refused, and the victim is untouched.
        let victim = elsewhere.path().join("victim.adf");
        fs::write(&victim, b"UNCHANGED").unwrap();
        let refused = run_tool_in(
            "compact",
            &json!({"path": source, "keep_last": 1, "output": victim}),
            &sandbox,
        )
        .expect_err("compaction outside the served root must fail");
        assert!(refused.contains("outside the permitted roots"), "{refused}");
        assert_eq!(fs::read(&victim).unwrap(), b"UNCHANGED");

        // Inside the root, the output is created, and only once.
        let output = served.path().join("report.compacted.adf");
        let report: Value = serde_json::from_str(
            &run_tool_in(
                "compact",
                &json!({"path": source, "keep_last": 1, "output": output}),
                &sandbox,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(report["changed"], true);
        assert_eq!(report["transactions_kept"], 1);
        let written = fs::read(&output).unwrap();
        assert!(crate::adf::AdfDoc::open(&written).is_ok());
        assert_eq!(fs::read(&source).unwrap(), saved, "the input is only read");
        assert!(
            run_tool_in(
                "compact",
                &json!({"path": source, "keep_last": 1, "output": output}),
                &sandbox,
            )
            .is_err(),
            "an existing output is never replaced"
        );
        assert_eq!(fs::read(&output).unwrap(), written);
    }

    #[test]
    fn recover_salvages_a_truncated_file_only_into_the_served_root() {
        let served = TempDir::new("recover-served");
        let elsewhere = TempDir::new("recover-elsewhere");
        let saved = crate::editing::Editor::open(b"# Report\n\nAlpha.\n\nBeta.\n", Some("r.md"))
            .unwrap()
            .save("r.md")
            .unwrap();
        let header = crate::adf::Header::read(&saved).unwrap();
        let damaged = served.path().join("damaged.adf");
        let cut = header.oplog_offset as usize + header.oplog_len as usize / 2;
        fs::write(&damaged, &saved[..cut]).unwrap();
        let victim = elsewhere.path().join("victim.adf");
        fs::write(&victim, b"UNCHANGED").unwrap();
        let sandbox = Sandbox::with_root(served.path());

        let refused = run_tool_in(
            "recover",
            &json!({"path": damaged, "output": victim}),
            &sandbox,
        )
        .expect_err("recovery outside the served root must fail");
        assert!(refused.contains("outside the permitted roots"), "{refused}");
        assert_eq!(fs::read(&victim).unwrap(), b"UNCHANGED");

        let output = served.path().join("recovered.adf");
        let report: Value = serde_json::from_str(
            &run_tool_in(
                "recover",
                &json!({"path": damaged, "output": output}),
                &sandbox,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(report["outcome"], "log_truncated");
        assert_eq!(report["exact"], false);
        let bytes = fs::read(&output).unwrap();
        assert!(crate::adf::AdfDoc::open(&bytes).is_ok());
        assert_eq!(
            fs::read(&damaged).unwrap(),
            &saved[..cut],
            "input is only read"
        );
    }

    #[test]
    fn transactions_preview_commit_reopen_and_refuse_stale_or_unconfined_output() {
        let served = TempDir::new("transactions");
        let elsewhere = TempDir::new("transaction-outside");
        let source = served.path().join("source.md");
        let output = served.path().join("result.adf");
        let victim = elsewhere.path().join("untouched.adf");
        fs::write(&source, b"# Report\n\nOriginal forecast.\n").unwrap();
        fs::write(&victim, b"UNCHANGED").unwrap();
        let sandbox = Sandbox::with_root(served.path());
        let state: Value = serde_json::from_str(
            &run_tool_in("edit_state", &json!({"path":source}), &sandbox).unwrap(),
        )
        .unwrap();
        let request = json!({"idempotency_key":"mcp-forecast","base_revision":state["revision"],"actor":999,"commands":[{"command":"replace_block","target":state["blocks"][1][0],"block":crate::doc::Block::paragraph("MCP forecast.")}]});
        let preview = run_tool_in(
            "preview_transaction",
            &json!({"path":source,"transaction":request}),
            &sandbox,
        )
        .unwrap();
        assert!(preview.contains("MCP forecast."));
        let reviewed: Value = serde_json::from_str(&preview).unwrap();
        assert_eq!(
            reviewed["preview"]["diff"][0]["target"],
            state["blocks"][1][0]
        );
        assert_eq!(
            reviewed["preview"]["diff"][0]["before"],
            state["blocks"][1][1]
        );
        assert!(!output.exists());
        let refused = run_tool_in(
            "execute_transaction",
            &json!({"path":source,"transaction":request,"output":victim}),
            &sandbox,
        )
        .unwrap_err();
        assert!(refused.contains("outside the permitted roots"));
        assert_eq!(fs::read(&victim).unwrap(), b"UNCHANGED");
        let held = crate::file_io::WriteGuard::acquire(&output).unwrap();
        let blocked = run_tool_in(
            "execute_transaction",
            &json!({"path":source,"transaction":request,"output":output}),
            &sandbox,
        )
        .unwrap_err();
        assert!(blocked.contains("lock output"));
        assert!(!output.exists());
        drop(held);
        let response: Value = serde_json::from_str(
            &run_tool_in(
                "execute_transaction",
                &json!({"path":source,"transaction":request,"output":output}),
                &sandbox,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            response["receipt"]["operations"][0]["actor"],
            crate::editing::AGENT_ACTOR
        );
        let saved = fs::read(&output).unwrap();
        let repeated: Value = serde_json::from_str(
            &run_tool_in(
                "execute_transaction",
                &json!({"path":output,"transaction":request,"output":output}),
                &sandbox,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(repeated["receipt"]["replayed"], true);
        assert_eq!(
            repeated["receipt"]["transaction"],
            response["receipt"]["transaction"]
        );
        assert_eq!(fs::read(&output).unwrap(), saved);
        let mut unkeyed = request.clone();
        unkeyed.as_object_mut().unwrap().remove("idempotency_key");
        assert!(
            Document::open(&saved)
                .unwrap()
                .extract_text()
                .contains("MCP forecast.")
        );
        assert!(
            run_tool_in(
                "execute_transaction",
                &json!({"path":output,"transaction":unkeyed,"output":output}),
                &sandbox
            )
            .unwrap_err()
            .contains("revision")
        );
        assert_eq!(fs::read(&output).unwrap(), saved);
        run_tool_in("execute_transaction",&json!({"path":output,"output":output,"transaction":{"base_revision":response["receipt"]["revision"],"commands":[{"command":"undo","transaction":response["receipt"]["transaction"]}]}}),&sandbox).unwrap();
        assert!(
            Document::open(&fs::read(&output).unwrap())
                .unwrap()
                .extract_text()
                .contains("Original forecast.")
        );
        assert_eq!(
            fs::read(source).unwrap(),
            b"# Report\n\nOriginal forecast.\n"
        );
    }

    /// The agent proposes, lists and withdraws; it can neither accept nor
    /// reject, and a refused resolution writes nothing.
    #[test]
    fn proposals_are_proposed_listed_and_withdrawn_but_never_accepted_over_mcp() {
        let served = TempDir::new("proposals-mcp");
        let source = served.path().join("report.md");
        fs::write(&source, b"Original.\n").unwrap();
        let queued = served.path().join("queued.adf");
        let accepted = served.path().join("accepted.adf");
        let sandbox = Sandbox::with_root(served.path());
        let source_path = source.to_str().unwrap();

        let state: Value = serde_json::from_str(
            &run_tool_in("edit_state", &json!({ "path": source_path }), &sandbox).unwrap(),
        )
        .unwrap();
        let proposed = run_tool_in(
            "propose_transaction",
            &json!({
                "path": source_path,
                "output": queued.to_str().unwrap(),
                "rationale": "From MCP.",
                "transaction": {
                    "base_revision": state["revision"],
                    "commands": [{"command": "insert_block", "after": null, "block": crate::doc::Block::paragraph("MCP proposed.")}]
                }
            }),
            &sandbox,
        )
        .expect("an agent without editing authority may propose");
        let id = serde_json::from_str::<Value>(&proposed).unwrap()["proposal"]["id"].clone();

        let queued_path = queued.to_str().unwrap();
        let listed: Value = serde_json::from_str(
            &run_tool_in("list_proposals", &json!({ "path": queued_path }), &sandbox).unwrap(),
        )
        .unwrap();
        assert_eq!(listed["proposals"][0]["state"], "pending");
        assert_eq!(listed["proposals"][0]["proposer_is_agent"], true);
        assert_eq!(listed["proposals"][0]["rationale"], "From MCP.");

        let refused = run_tool_in(
            "resolve_proposal",
            &json!({
                "path": queued_path,
                "proposal": id,
                "action": "accept",
                "output": accepted.to_str().unwrap()
            }),
            &sandbox,
        )
        .expect_err("the agent cannot accept");
        assert!(refused.contains("human reviewer"), "{refused}");
        assert!(!accepted.exists(), "a refused acceptance writes nothing");

        run_tool_in(
            "resolve_proposal",
            &json!({
                "path": queued_path,
                "proposal": id,
                "action": "withdraw",
                "output": accepted.to_str().unwrap()
            }),
            &sandbox,
        )
        .expect("the proposer may withdraw");
        let after: Value = serde_json::from_str(
            &run_tool_in(
                "list_proposals",
                &json!({ "path": accepted.to_str().unwrap() }),
                &sandbox,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(after["proposals"][0]["state"], "withdrawn");
    }

    #[test]
    fn ods_conversion_requires_binary_output_and_writes_inside_root() {
        let served = TempDir::new("ods-convert");
        let source = served.path().join("source.adf");
        let output = served.path().join("out.ods");
        let mut sheet = crate::sheet::Sheet::new("Literal");
        sheet.set(crate::sheet::Cell::new(
            0,
            0,
            crate::sheet::Value::Number(4.0),
        ));
        let book = crate::sheet::Workbook {
            sheets: vec![sheet],
            ..Default::default()
        };
        let bytes = crate::adf::write::AdfWriter::new().write_workbook(
            &book,
            &crate::doc::SemanticDoc::default(),
            "adf",
        );
        fs::write(&source, &bytes).unwrap();
        let sandbox = Sandbox::with_root(served.path());
        assert!(
            run_tool_in("convert", &json!({"path":source,"to":"ods"}), &sandbox)
                .unwrap_err()
                .contains("requires an 'output' path")
        );
        run_tool_in(
            "convert",
            &json!({"path":source,"to":"ods","output":output}),
            &sandbox,
        )
        .unwrap();
        assert_eq!(
            fs::read(&output).unwrap(),
            crate::writer::ods(&book).unwrap()
        );
    }

    #[test]
    fn convert_still_writes_inside_the_root() {
        let served = TempDir::new("conv-ok");
        let source = served.path().join("in.txt");
        fs::write(&source, b"hello").unwrap();
        let out = served.path().join("out.md");

        let sandbox = Sandbox::with_root(served.path());
        let args = json!({
            "path": source.to_str().unwrap(),
            "to": "markdown",
            "output": out.to_str().unwrap(),
        });
        run_tool_in("convert", &args, &sandbox).expect("in-root write works");
        assert!(out.exists(), "output file should have been written");
    }
}
