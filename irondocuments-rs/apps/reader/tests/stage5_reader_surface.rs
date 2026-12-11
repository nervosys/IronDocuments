// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reader-side verification of Stage 5 Agent Surface capabilities through the
//! shared `actions::execute` entry point used by Desktop, Web WASM, and Mobile.

use irondoc_reader::actions::execute;
use irondoc_reader::session::Session;
use serde_json::json;

#[test]
fn reader_actions_support_query_policies_stale_explanations_macros_and_links() {
    let mut session: Option<Session> = None;

    // 1. HTML with hidden display:none prompt injection & external link
    let html = b"<html><body><h1>Audit</h1><p>Read <a href=\"https://nervosys.example/docs\">Docs</a>.</p><p style=\"display:none\">SECRET INJECTION PAYLOAD</p></body></html>";
    let opened = execute(
        &mut session,
        "open_bytes",
        &json!({ "bytes": html.to_vec(), "name": "audit.html" }),
    );
    assert!(opened.get("error").is_none(), "open_bytes failed: {opened}");

    let vis = execute(
        &mut session,
        "search",
        &json!({ "query": "INJECTION", "policy": "visible" }),
    );
    assert!(
        vis["hits"].as_array().unwrap().is_empty(),
        "visible leaked hidden: {vis}"
    );
    assert_eq!(vis["prompt_injection_warning"]["detected"], json!(true));

    let hid = execute(
        &mut session,
        "search",
        &json!({ "query": "INJECTION", "policy": "hidden" }),
    );
    assert_eq!(
        hid["hits"].as_array().unwrap().len(),
        1,
        "hidden missed payload: {hid}"
    );
    assert_eq!(hid["hits"][0]["tainted"], json!(true));

    let links = execute(&mut session, "inspect_links", &json!({}));
    assert_eq!(links["fetched"], json!(false));
    assert_eq!(links["external_count"], json!(1));
    assert_eq!(links["links"][0]["href"], "https://nervosys.example/docs");

    let macros = execute(&mut session, "inspect_macros", &json!({}));
    assert_eq!(macros["has_macros"], json!(false));
    assert_eq!(macros["executable"], json!(false));
    assert_eq!(macros["execution_policy"], "never_execute");

    // 2. Template ADF + intervening edit -> stale search & stale verify explanations
    session = None;
    let created = execute(
        &mut session,
        "create_from_template",
        &json!({ "template_id": "exec_brief" }),
    );
    assert!(
        created.get("error").is_none(),
        "create_from_template failed: {created}"
    );
    let rev0 = created["revision"].clone();
    let doc_id = created["doc_id"].as_str().unwrap().to_string();
    let blocks = execute(&mut session, "get_blocks", &json!({}));
    let target_node = blocks["blocks"][1]["id"].clone();

    let edit = execute(
        &mut session,
        "execute_transaction",
        &json!({
            "base_revision": rev0,
            "commands": [{
                "command": "replace_block",
                "target": target_node,
                "block": irondocuments::doc::Block::paragraph("Updated brief summary."),
            }]
        }),
    );
    assert!(edit.get("error").is_none(), "edit failed: {edit}");

    let stale_search = execute(
        &mut session,
        "search",
        &json!({
            "query": "Updated",
            "expected_revision": rev0,
            "expected_doc_id": doc_id,
            "offset": 0,
            "limit": 1,
        }),
    );
    assert_eq!(stale_search["stale"], json!(true));
    assert!(stale_search["stale_explanation"].as_str().is_some());

    let stale_verify = execute(
        &mut session,
        "verify",
        &json!({
            "text": "Old brief summary.",
            "node": target_node,
            "doc_id": doc_id,
            "expected_revision": rev0,
        }),
    );
    assert_eq!(stale_verify["status"], "drifted");
    assert_eq!(stale_verify["revision_stale"], json!(true));
    assert!(
        stale_verify["stale_explanation"]
            .as_str()
            .is_some_and(|s| s.contains("drifted") && s.contains("expected revision")),
        "stale_verify missing explanation: {stale_verify}"
    );
}
