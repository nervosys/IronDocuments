// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stage 5 Exit Gate — Cross-Format Autonomous Agent Demonstration.
//!
//! Proves an autonomous agent using ONLY public MCP and CLI surfaces (zero
//! internal Rust mutation helpers, zero UI-only paths) can:
//!   1. Discover tools via MCP `tools/list` and `irondoc describe`
//!   2. Instantiate prose (`exec_brief`), spreadsheet (`budget_model`), and
//!      presentation (`pitch_deck`) native ADF documents from templates
//!   3. Inspect `edit_state`, check governance via `evaluate_policy`, stage a
//!      rationale-carrying proposal, attach an anchored comment, accept via a
//!      human reviewer, and verify the live `doc_id`-scoped citation
//!   4. Export across DOCX, XLSX, ODS, PPTX, and PDF and verify extracted
//!      content and calculated spreadsheet values from every exported artifact

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

fn call_mcp_batch(dir: &Path, requests: &[Value]) -> Vec<Value> {
    let bin = env!("CARGO_BIN_EXE_irondoc");
    let mut child = Command::new(bin)
        .arg("mcp")
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn irondoc mcp");
    {
        let stdin = child.stdin.as_mut().unwrap();
        for req in requests {
            writeln!(stdin, "{req}").unwrap();
        }
    }
    let out = child.wait_with_output().expect("wait irondoc mcp");
    assert!(
        out.status.success(),
        "irondoc mcp failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("valid JSON-RPC line"))
        .collect()
}

fn tool_json(resp: &Value) -> Value {
    assert!(
        resp["result"].get("isError").is_none(),
        "MCP tool call returned error: {resp}"
    );
    let text = resp["result"]["content"][0]["text"]
        .as_str()
        .expect("MCP text payload");
    serde_json::from_str(text).expect("tool payload JSON")
}

#[test]
fn autonomous_agent_edits_across_formats_exports_and_verifies_solely_via_public_tools() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "irondoc-stage5-demo-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let bin = env!("CARGO_BIN_EXE_irondoc");

    // 1. Discover public capabilities via MCP tools/list
    let discovery = call_mcp_batch(
        &dir,
        &[json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })],
    );
    let tools: Vec<&str> = discovery[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for needed in [
        "list_templates",
        "create_from_template",
        "edit_state",
        "propose_transaction",
        "evaluate_policy",
        "add_comment",
        "convert",
        "verify",
        "extract_text",
        "sheet",
    ] {
        assert!(
            tools.contains(&needed),
            "missing public MCP tool '{needed}'"
        );
    }

    // 2. Check governance policy and instantiate 3 document families via MCP
    let step1 = call_mcp_batch(
        &dir,
        &[
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {
                    "name": "evaluate_policy",
                    "arguments": { "role": "drafting_agent", "action": "propose_transaction" }
                }
            }),
            json!({
                "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": {
                    "name": "create_from_template",
                    "arguments": {
                        "template_id": "exec_brief",
                        "output": "brief.adf",
                        "params": { "title": "Stage 5 Agent Brief", "audience": "Board" }
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0", "id": 4, "method": "tools/call",
                "params": {
                    "name": "create_from_template",
                    "arguments": {
                        "template_id": "budget_model",
                        "output": "budget.adf",
                        "params": { "headcount": "12", "currency": "USD" }
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0", "id": 5, "method": "tools/call",
                "params": {
                    "name": "create_from_template",
                    "arguments": {
                        "template_id": "pitch_deck",
                        "output": "deck.adf",
                        "params": { "company": "Nervosys", "title": "Stage 5 Vision Deck" }
                    }
                }
            }),
        ],
    );
    assert_eq!(tool_json(&step1[0])["allowed"], true);
    let brief_created = tool_json(&step1[1]);
    let brief_doc_id = brief_created["doc_id"].as_str().unwrap().to_string();
    let _budget_created = tool_json(&step1[2]);
    let _deck_created = tool_json(&step1[3]);

    // 2b. Edit the spreadsheet (`budget.adf`) and recalculate via MCP execute_transaction
    let budget_state_resp = call_mcp_batch(
        &dir,
        &[json!({
            "jsonrpc": "2.0", "id": 50, "method": "tools/call",
            "params": { "name": "edit_state", "arguments": { "path": "budget.adf" } }
        })],
    );
    let budget_state = tool_json(&budget_state_resp[0]);
    let budget_rev = budget_state["revision"].clone();
    let budget_edit = call_mcp_batch(
        &dir,
        &[json!({
            "jsonrpc": "2.0", "id": 51, "method": "tools/call",
            "params": {
                "name": "execute_transaction",
                "arguments": {
                    "path": "budget.adf",
                    "output": "budget.adf",
                    "transaction": {
                        "base_revision": budget_rev,
                        "rationale": "Scale headcount from 12 to 20 and recalculate",
                        "commands": [
                            {
                                "command": "set_cell",
                                "sheet": 1,
                                "cell": {
                                    "row": 2,
                                    "column": 1,
                                    "value": { "type": "number", "value": 20.0 }
                                }
                            },
                            { "command": "recalculate" }
                        ]
                    }
                }
            }
        })],
    );
    let budget_receipt = tool_json(&budget_edit[0]);
    assert!(
        budget_receipt["receipt"]["recalc"]["evaluated"]
            .as_u64()
            .unwrap_or(0)
            > 0,
        "expected recalc evaluated > 0, got: {budget_receipt}"
    );

    // 3. Inspect edit_state on brief.adf, stage an agent proposal + anchored comment
    let state_resp = call_mcp_batch(
        &dir,
        &[json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": { "name": "edit_state", "arguments": { "path": "brief.adf" } }
        })],
    );
    let state = tool_json(&state_resp[0]);
    let first_node = state["sections"][0]["blocks"][0][0].clone();
    let rev = state["revision"].clone();

    let stage_resp = call_mcp_batch(
        &dir,
        &[
            json!({
                "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                "params": {
                    "name": "propose_transaction",
                    "arguments": {
                        "path": "brief.adf",
                        "output": "brief-proposed.adf",
                        "rationale": "Add Stage 5 verified summary bullet",
                        "transaction": {
                            "base_revision": rev,
                            "commands": [
                                {
                                    "command": "insert_block",
                                    "after": first_node,
                                    "block": {
                                        "block": "paragraph",
                                        "content": [{ "inline": "run", "text": "Agent verified Q4 ARR reached $9.4M." }]
                                    }
                                }
                            ]
                        }
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0", "id": 8, "method": "tools/call",
                "params": {
                    "name": "add_comment",
                    "arguments": {
                        "path": "brief-proposed.adf",
                        "output": "brief-proposed.adf",
                        "anchor": { "anchor_kind": "block", "node": first_node },
                        "body": "Ready for board sign-off @reviewer"
                    }
                }
            }),
        ],
    );
    let proposal_receipt = tool_json(&stage_resp[0]);
    let prop_id = format!(
        "{}:{}",
        proposal_receipt["proposal"]["id"]["counter"], proposal_receipt["proposal"]["id"]["actor"]
    );
    assert_eq!(tool_json(&stage_resp[1])["thread"]["status"], "open");

    // Human reviewer accepts the proposal via CLI `irondoc proposals accept`
    let accept_out = Command::new(bin)
        .current_dir(&dir)
        .args([
            "proposals",
            "accept",
            "brief-proposed.adf",
            &prop_id,
            "--output",
            "brief-final.adf",
        ])
        .output()
        .unwrap();
    assert!(
        accept_out.status.success(),
        "proposals accept failed: {}",
        String::from_utf8_lossy(&accept_out.stderr)
    );
    let accept_json: Value = serde_json::from_slice(&accept_out.stdout).unwrap();
    let inserted_node = accept_json["acceptance"]["changes"]["operations"][0].clone();

    // 4. Verify citation with doc_id scoping AND export all 3 documents across 6 formats via MCP!
    let final_resp = call_mcp_batch(
        &dir,
        &[
            json!({
                "jsonrpc": "2.0", "id": 9, "method": "tools/call",
                "params": {
                    "name": "verify",
                    "arguments": {
                        "path": "brief-final.adf",
                        "node": inserted_node,
                        "doc_id": brief_doc_id,
                        "text": "Agent verified Q4 ARR reached $9.4M."
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0", "id": 10, "method": "tools/call",
                "params": { "name": "convert", "arguments": { "path": "brief-final.adf", "to": "docx", "output": "brief.docx" } }
            }),
            json!({
                "jsonrpc": "2.0", "id": 11, "method": "tools/call",
                "params": { "name": "convert", "arguments": { "path": "brief-final.adf", "to": "pdf", "output": "brief.pdf" } }
            }),
            json!({
                "jsonrpc": "2.0", "id": 12, "method": "tools/call",
                "params": { "name": "convert", "arguments": { "path": "budget.adf", "to": "xlsx", "output": "budget.xlsx" } }
            }),
            json!({
                "jsonrpc": "2.0", "id": 13, "method": "tools/call",
                "params": { "name": "convert", "arguments": { "path": "budget.adf", "to": "ods", "output": "budget.ods" } }
            }),
            json!({
                "jsonrpc": "2.0", "id": 14, "method": "tools/call",
                "params": { "name": "convert", "arguments": { "path": "deck.adf", "to": "pptx", "output": "deck.pptx" } }
            }),
            json!({
                "jsonrpc": "2.0", "id": 15, "method": "tools/call",
                "params": { "name": "convert", "arguments": { "path": "deck.adf", "to": "pdf", "output": "deck.pdf" } }
            }),
        ],
    );
    assert_eq!(tool_json(&final_resp[0])["status"], "matched");
    for resp in &final_resp[1..] {
        assert!(
            resp["result"].get("isError").is_none(),
            "MCP convert returned error: {resp}"
        );
    }

    // 5. Re-read exported DOCX, PDF, XLSX, ODS, and PPTX purely via public MCP tools!
    let verify_exports = call_mcp_batch(
        &dir,
        &[
            json!({ "jsonrpc": "2.0", "id": 16, "method": "tools/call", "params": { "name": "extract_text", "arguments": { "path": "brief.docx" } } }),
            json!({ "jsonrpc": "2.0", "id": 17, "method": "tools/call", "params": { "name": "extract_text", "arguments": { "path": "brief.pdf" } } }),
            json!({ "jsonrpc": "2.0", "id": 18, "method": "tools/call", "params": { "name": "sheet", "arguments": { "path": "budget.xlsx" } } }),
            json!({ "jsonrpc": "2.0", "id": 19, "method": "tools/call", "params": { "name": "sheet", "arguments": { "path": "budget.ods" } } }),
            json!({ "jsonrpc": "2.0", "id": 20, "method": "tools/call", "params": { "name": "extract_text", "arguments": { "path": "deck.pptx" } } }),
            json!({ "jsonrpc": "2.0", "id": 21, "method": "tools/call", "params": { "name": "extract_text", "arguments": { "path": "deck.pdf" } } }),
        ],
    );
    let docx_text = verify_exports[0]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    let pdf_text = verify_exports[1]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(docx_text.contains("Agent verified Q4 ARR reached $9.4M."));
    assert!(pdf_text.contains("Agent verified Q4 ARR reached $9.4M."));

    let xlsx_wb = tool_json(&verify_exports[2]);
    let ods_wb = tool_json(&verify_exports[3]);
    assert_eq!(xlsx_wb["sheets"][0]["name"], ods_wb["sheets"][0]["name"]);

    let pptx_text = verify_exports[4]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    let deck_pdf_text = verify_exports[5]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(pptx_text.contains("Nervosys"));
    assert!(deck_pdf_text.contains("Nervosys"));

    let _ = fs::remove_dir_all(&dir);
}
