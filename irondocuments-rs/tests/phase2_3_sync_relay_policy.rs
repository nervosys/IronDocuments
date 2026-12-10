// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for Phase 2 + Phase 3 + Phase 4 agentic collaboration:
//!   - Explicit human-assisted stale proposal re-preview & rebase (`proposal::repreview_stale` / `accept_repreviewed`)
//!   - Multi-agent scoped governance (`policy::WorkspacePolicy`, CLI `policy`, MCP `evaluate_policy`)
//!   - Live `adf-sync/v1` RFC 6455 WebSocket + HTTP relay (`relay::RelayServer`, `SyncHub`, presence, remote `CancelToken`)

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Command as ProcessCommand, Stdio};
use std::time::Duration;

use irondocuments::adf;
use irondocuments::adf::oplog::Actor;
use irondocuments::command::{CancelToken, Command, EditAuthority, Transaction};
use irondocuments::doc::Block;
use irondocuments::editing::Editor;
use irondocuments::id::NodeId;
use irondocuments::policy::{Role, WorkspacePolicy};
use irondocuments::relay::{
    PresenceFrame, RelayServer, SyncHub, read_ws_text, write_ws_client_text, ws_accept_key,
};
use irondocuments::sheet::{Cell, Value};
use irondocuments::sync;
use serde_json::{Value as JsonValue, json};

fn scratch_dir(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "irondoc-p23-{label}-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn actor(id: u64, name: &str, is_agent: bool) -> Actor {
    Actor {
        id,
        name: name.into(),
        is_agent,
    }
}

fn section_blocks(editor: &Editor) -> Vec<(NodeId, Block)> {
    let state = editor.state();
    state["sections"][0]["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| {
            let arr = pair.as_array().unwrap();
            (
                serde_json::from_value(arr[0].clone()).unwrap(),
                serde_json::from_value(arr[1].clone()).unwrap(),
            )
        })
        .collect()
}

fn plain_texts(bytes: &[u8]) -> Vec<String> {
    let ed = Editor::open(bytes, Some("doc.adf")).unwrap();
    section_blocks(&ed)
        .into_iter()
        .map(|(_, b)| {
            let mut s = String::new();
            irondocuments::doc::block_text_into(&b, &mut s);
            s.trim().to_string()
        })
        .collect()
}

#[test]
fn stale_proposal_repreview_disjoint_and_overlapping_and_explicit_rebase() {
    let base = Editor::open(b"# Brief\n\nAlpha.\n\nBeta.\n", Some("brief.md"))
        .unwrap()
        .save("brief.md")
        .unwrap();
    let mut ed = Editor::open(&base, Some("brief.adf")).unwrap();
    let blocks = section_blocks(&ed);
    let alpha_id = blocks[1].0;
    let beta_id = blocks[2].0;
    let rev0 = ed.revision();

    let human = actor(1, "Ada", false);
    let agent = actor(2, "DraftAgent", true);

    // Agent proposes two separate proposals at rev0:
    //  - prop_disjoint targets Beta (will be disjoint from human's Alpha edit)
    //  - prop_overlap targets Alpha (will overlap with human's Alpha edit)
    let prop_disjoint = ed
        .propose(
            agent.clone(),
            EditAuthority {
                actor: 2,
                can_edit: false,
            },
            Transaction {
                idempotency_key: None,
                actor: 2,
                base_revision: rev0,
                coalesce: None,
                rationale: Some("Polish Beta paragraph".into()),
                timestamp: 1000,
                commands: vec![Command::ReplaceBlock {
                    target: beta_id,
                    block: Block::paragraph("Beta polished by agent."),
                }],
            },
            "Polish Beta paragraph",
        )
        .unwrap();

    let prop_overlap = ed
        .propose(
            agent,
            EditAuthority {
                actor: 2,
                can_edit: false,
            },
            Transaction {
                idempotency_key: None,
                actor: 2,
                base_revision: rev0,
                coalesce: None,
                rationale: Some("Rewrite Alpha".into()),
                timestamp: 1001,
                commands: vec![Command::ReplaceBlock {
                    target: alpha_id,
                    block: Block::paragraph("Alpha rewritten by agent."),
                }],
            },
            "Rewrite Alpha",
        )
        .unwrap();

    // Human edits Alpha -> document moves to rev1; both proposals are now Stale!
    let edit_alpha = ed
        .execute(
            human.clone(),
            EditAuthority {
                actor: 1,
                can_edit: true,
            },
            Transaction {
                idempotency_key: None,
                actor: 1,
                base_revision: rev0,
                coalesce: None,
                rationale: Some("Human updates Alpha".into()),
                timestamp: 1002,
                commands: vec![Command::ReplaceBlock {
                    target: alpha_id,
                    block: Block::paragraph("Alpha updated by human."),
                }],
            },
        )
        .unwrap();
    let rev1 = ed.revision();
    assert_ne!(rev0, rev1);

    // 1. Standard accept_proposal MUST still refuse stale proposals (no silent rebase)
    assert!(
        ed.accept_proposal(
            human.clone(),
            EditAuthority {
                actor: 1,
                can_edit: true
            },
            prop_disjoint.id,
            1003
        )
        .is_err()
    );

    // 2. Re-preview of disjoint proposal reports disjoint = true + valid preview
    let check_disjoint = ed.repreview_stale_proposal(prop_disjoint.id).unwrap();
    assert!(check_disjoint.disjoint);
    assert!(check_disjoint.conflicting_transactions.is_empty());
    assert_eq!(check_disjoint.current_revision, rev1);
    assert!(check_disjoint.preview.is_some());
    assert!(check_disjoint.refusal.is_none());

    // 3. Re-preview of overlapping proposal reports disjoint = false + exact conflicting tx!
    let check_overlap = ed.repreview_stale_proposal(prop_overlap.id).unwrap();
    assert!(!check_overlap.disjoint);
    assert!(
        check_overlap
            .conflicting_transactions
            .contains(&edit_alpha.transaction.unwrap()),
        "Expected conflicting transaction {:?}, got {:?}",
        edit_alpha.transaction,
        check_overlap.conflicting_transactions
    );

    // 4. Explicit rebase with stale revision token (rev0) MUST be refused
    assert!(
        ed.accept_repreviewed_proposal(
            human.clone(),
            EditAuthority {
                actor: 1,
                can_edit: true
            },
            prop_disjoint.id,
            rev0,
            None,
            1004,
        )
        .is_err()
    );

    // 5. Explicit rebase with confirmed current revision (rev1) commits cleanly & preserves both edits!
    let accepted = ed
        .accept_repreviewed_proposal(
            human.clone(),
            EditAuthority {
                actor: 1,
                can_edit: true,
            },
            prop_disjoint.id,
            rev1,
            None,
            1005,
        )
        .unwrap();
    let tx_id = accepted.transaction.unwrap();
    let saved = ed.save("brief.adf").unwrap();
    let texts = plain_texts(&saved);
    assert!(texts.contains(&"Alpha updated by human.".to_string()));
    assert!(texts.contains(&"Beta polished by agent.".to_string()));

    // 6. Undo reverts the rebased acceptance cleanly while keeping human's Alpha edit!
    let rev2 = ed.revision();
    ed.execute(
        human,
        EditAuthority {
            actor: 1,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 1,
            base_revision: rev2,
            coalesce: None,
            rationale: None,
            timestamp: 1006,
            commands: vec![Command::Undo { transaction: tx_id }],
        },
    )
    .unwrap();
    let undone = plain_texts(&ed.save("brief.adf").unwrap());
    assert!(undone.contains(&"Alpha updated by human.".to_string()));
    assert!(undone.contains(&"Beta.".to_string()));
}

#[test]
fn workspace_policy_enforces_roles_sections_sheets_and_cli_mcp_parity() {
    // 1. Role matrix enforcement
    let mut policy = WorkspacePolicy::standard();
    policy.set_actor(10, Role::Viewer, Role::Viewer.default_scope(), "Viewer");
    policy.set_actor(
        11,
        Role::Reviewer,
        Role::Reviewer.default_scope(),
        "Reviewer",
    );
    policy.set_actor(
        12,
        Role::ResearchAgent,
        Role::ResearchAgent.default_scope(),
        "Researcher",
    );
    policy.set_actor(
        13,
        Role::FormattingAgent,
        Role::FormattingAgent.default_scope(),
        "Formatter",
    );

    assert!(
        policy
            .evaluate_action(&actor(10, "V", false), "read")
            .allowed
    );
    assert!(
        !policy
            .evaluate_action(&actor(10, "V", false), "propose_transaction")
            .allowed
    );
    assert!(
        policy
            .evaluate_action(&actor(11, "R", false), "accept_proposal")
            .allowed
    );
    assert!(
        policy
            .evaluate_action(&actor(12, "RA", true), "add_comment")
            .allowed
    );
    assert!(
        !policy
            .evaluate_action(&actor(12, "RA", true), "propose_transaction")
            .allowed
    );
    assert!(
        policy
            .evaluate_action(&actor(13, "FA", true), "propose_transaction")
            .allowed
    );
    assert!(
        !policy
            .evaluate_action(&actor(13, "FA", true), "execute_transaction")
            .allowed
    );

    // 2. Scoped drafting agent & formatting agent enforcement inside Editor executor
    let base = Editor::open(b"# Doc\n\nBody.\n", Some("doc.md"))
        .unwrap()
        .save("doc.md")
        .unwrap();
    let mut ed = Editor::open(&base, Some("doc.adf")).unwrap();
    let body_id = section_blocks(&ed)[1].0;
    let rev = ed.revision();

    let scoped = WorkspacePolicy::strict_review().with_scoped_drafting_agent(
        20,
        "Sec0Drafter",
        Some(vec![0]),
        None,
    );
    // Allowed: drafting agent proposing in section 0
    assert!(
        ed.propose_with_policy(
            actor(20, "Sec0Drafter", true),
            EditAuthority {
                actor: 20,
                can_edit: false
            },
            Transaction {
                idempotency_key: None,
                actor: 20,
                base_revision: rev,
                coalesce: None,
                rationale: Some("Scoped edit in section 0".into()),
                timestamp: 2000,
                commands: vec![Command::ReplaceBlock {
                    target: body_id,
                    block: Block::paragraph("Updated in section 0."),
                }],
            },
            "Scoped edit in section 0",
            &scoped,
        )
        .is_ok()
    );

    // Refused: drafting agent trying direct commit (policy denies direct commit!)
    assert!(
        ed.execute_with_policy(
            actor(20, "Sec0Drafter", true),
            EditAuthority {
                actor: 20,
                can_edit: true
            },
            Transaction {
                idempotency_key: None,
                actor: 20,
                base_revision: rev,
                coalesce: None,
                rationale: None,
                timestamp: 2001,
                commands: vec![Command::ReplaceBlock {
                    target: body_id,
                    block: Block::paragraph("Illegal direct commit"),
                }],
            },
            &scoped,
        )
        .is_err()
    );

    // Refused: drafting agent scoped to section 1 only trying to edit section 0!
    let sec1_only = WorkspacePolicy::strict_review().with_scoped_drafting_agent(
        21,
        "Sec1Drafter",
        Some(vec![1]),
        None,
    );
    let err = ed
        .propose_with_policy(
            actor(21, "Sec1Drafter", true),
            EditAuthority {
                actor: 21,
                can_edit: false,
            },
            Transaction {
                idempotency_key: None,
                actor: 21,
                base_revision: rev,
                coalesce: None,
                rationale: None,
                timestamp: 2002,
                commands: vec![Command::ReplaceBlock {
                    target: body_id,
                    block: Block::paragraph("Out of scope"),
                }],
            },
            "Out of scope",
            &sec1_only,
        )
        .unwrap_err();
    assert!(
        err.because.contains("scoped out of prose section 0"),
        "unexpected refusal: {}",
        err.because
    );

    // FormattingAgent on workbook: allowed recalculate, refused set_cell
    let wb_tpl =
        irondocuments::templates::instantiate("budget_model", &Default::default()).unwrap();
    let mut wb_ed = Editor::open(&wb_tpl.bytes, Some("budget.adf")).unwrap();
    let wb_rev = wb_ed.revision();
    assert!(
        wb_ed
            .propose_with_policy(
                actor(13, "Formatter", true),
                EditAuthority {
                    actor: 13,
                    can_edit: false
                },
                Transaction {
                    idempotency_key: None,
                    actor: 13,
                    base_revision: wb_rev,
                    coalesce: None,
                    rationale: None,
                    timestamp: 2003,
                    commands: vec![Command::Recalculate],
                },
                "Recalculate",
                &policy,
            )
            .is_ok()
    );
    let fmt_err = wb_ed
        .propose_with_policy(
            actor(13, "Formatter", true),
            EditAuthority {
                actor: 13,
                can_edit: false,
            },
            Transaction {
                idempotency_key: None,
                actor: 13,
                base_revision: wb_rev,
                coalesce: None,
                rationale: None,
                timestamp: 2004,
                commands: vec![Command::SetCell {
                    sheet: 0,
                    cell: Cell::new(0, 0, Value::Number(99.0)),
                }],
            },
            "Forbidden cell edit",
            &policy,
        )
        .unwrap_err();
    assert!(
        fmt_err
            .because
            .contains("does not allow command 'set_cell'"),
        "unexpected refusal: {}",
        fmt_err.because
    );

    // 3. CLI `irondoc policy` & MCP `evaluate_policy` parity
    let bin = env!("CARGO_BIN_EXE_irondoc");
    let cli_out = ProcessCommand::new(bin)
        .args([
            "policy",
            "--role",
            "research_agent",
            "--action",
            "propose_transaction",
        ])
        .output()
        .unwrap();
    assert!(cli_out.status.success());
    let cli_json: JsonValue = serde_json::from_slice(&cli_out.stdout).unwrap();
    assert_eq!(cli_json["allowed"], false);
    assert_eq!(cli_json["role"], "research_agent");

    let dir = scratch_dir("mcp-policy");
    let mut child = ProcessCommand::new(bin)
        .arg("mcp")
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {
                    "name": "evaluate_policy",
                    "arguments": { "role": "research_agent", "action": "propose_transaction" }
                }
            })
        )
        .unwrap();
    }
    let mcp_out = child.wait_with_output().unwrap();
    assert!(mcp_out.status.success());
    let line = String::from_utf8_lossy(&mcp_out.stdout);
    let resp: JsonValue = serde_json::from_str(line.trim()).unwrap();
    let mcp_decision: JsonValue =
        serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(mcp_decision["allowed"], cli_json["allowed"]);
    assert_eq!(mcp_decision["role"], cli_json["role"]);
    let _ = fs::remove_dir_all(&dir);
}

fn connect_ws(addr: SocketAddr, token: &str) -> (BufReader<TcpStream>, TcpStream) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let key = "dGhlIHNhbXBsZSBub25jZQ==";
    let req = format!(
        "GET /adf-sync?token={token} HTTP/1.1\r\n\
         Host: {addr}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).unwrap();
    stream.flush().unwrap();

    let writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let mut status = String::new();
    reader.read_line(&mut status).unwrap();
    assert!(
        status.starts_with("HTTP/1.1 101"),
        "expected 101 upgrade, got {status}"
    );
    let mut saw_accept = false;
    let expected_accept = ws_accept_key(key);
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" || line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("sec-websocket-accept")
        {
            assert_eq!(v.trim(), expected_accept);
            saw_accept = true;
        }
    }
    assert!(saw_accept, "missing Sec-WebSocket-Accept header");
    (reader, writer)
}

#[test]
fn live_adf_sync_websocket_relay_converges_replicas_and_cancels_agent_task() {
    let base = Editor::open(b"# Live\n\nFirst.\n\nSecond.\n", Some("live.md"))
        .unwrap()
        .save("live.md")
        .unwrap();
    let blocks = section_blocks(&Editor::open(&base, Some("live.adf")).unwrap());
    let first_id = blocks[1].0;
    let second_id = blocks[2].0;

    // Replica A edits First (loaded into the Relay Hub)
    let mut ed_a = Editor::open(&base, Some("live.adf")).unwrap();
    let rev_a = ed_a.revision();
    ed_a.execute(
        actor(10, "Alice", false),
        EditAuthority {
            actor: 10,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 10,
            base_revision: rev_a,
            coalesce: None,
            rationale: None,
            timestamp: 3000,
            commands: vec![Command::ReplaceBlock {
                target: first_id,
                block: Block::paragraph("First edited by Alice."),
            }],
        },
    )
    .unwrap();
    let bytes_a = ed_a.save("live.adf").unwrap();

    // Replica B edits Second (starts offline on another device)
    let mut ed_b = Editor::open(&base, Some("live.adf")).unwrap();
    let rev_b = ed_b.revision();
    ed_b.execute(
        actor(20, "Bob", false),
        EditAuthority {
            actor: 20,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 20,
            base_revision: rev_b,
            coalesce: None,
            rationale: None,
            timestamp: 3001,
            commands: vec![Command::ReplaceBlock {
                target: second_id,
                block: Block::paragraph("Second edited by Bob."),
            }],
        },
    )
    .unwrap();
    let bytes_b = ed_b.save("live.adf").unwrap();

    let hub = SyncHub::new(bytes_a.clone()).unwrap();
    let server = RelayServer::start("127.0.0.1:0", hub.clone(), "lan-secret-42").unwrap();
    let addr = server.addr();

    // 1. Unauthorized HTTP request is refused with 401
    {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 401"), "expected 401, got {resp}");
    }

    // 2. Authorized HTTP /health returns 200 OK JSON
    {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(b"GET /health?token=lan-secret-42 HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 200"), "expected 200, got {resp}");
        assert!(resp.contains("\"adf-sync/v1\""));
    }

    // 3. Connect two real RFC 6455 WebSocket peers
    let (mut r1, mut w1) = connect_ws(addr, "lan-secret-42");
    let (mut r2, mut w2) = connect_ws(addr, "lan-secret-42");

    let welcome1: JsonValue =
        serde_json::from_str(&read_ws_text(&mut r1).unwrap().unwrap()).unwrap();
    let welcome2: JsonValue =
        serde_json::from_str(&read_ws_text(&mut r2).unwrap().unwrap()).unwrap();
    assert_eq!(welcome1["type"], "welcome");
    assert_eq!(welcome2["type"], "welcome");

    // 4. Peer 2 pulls missing ops from Hub via `adf_sync_frontier`
    let frontier_b = sync::frontier(&bytes_b).unwrap();
    write_ws_client_text(
        &mut w2,
        &json!({ "type": "adf_sync_frontier", "frontier": frontier_b }).to_string(),
    )
    .unwrap();
    let pull_msg: JsonValue =
        serde_json::from_str(&read_ws_text(&mut r2).unwrap().unwrap()).unwrap();
    assert_eq!(pull_msg["type"], "adf_sync_delta");
    let delta_to_b: sync::SyncDelta = serde_json::from_value(pull_msg["delta"].clone()).unwrap();
    let (merged_b, _) = sync::apply_delta(&bytes_b, &delta_to_b).unwrap();

    // 5. Peer 2 pushes its ops to Hub via `adf_sync_delta`; Hub merges AND broadcasts to Peer 1!
    let hub_frontier = hub.frontier().unwrap();
    let delta_from_b = sync::diff_delta(&merged_b, &hub_frontier).unwrap();
    write_ws_client_text(
        &mut w2,
        &json!({ "type": "adf_sync_delta", "delta": delta_from_b }).to_string(),
    )
    .unwrap();

    let ack_msg: JsonValue =
        serde_json::from_str(&read_ws_text(&mut r2).unwrap().unwrap()).unwrap();
    assert_eq!(ack_msg["type"], "adf_sync_ack");
    assert!(ack_msg["report"]["ops_added"].as_u64().unwrap() > 0);

    let pushed_to_p1: JsonValue =
        serde_json::from_str(&read_ws_text(&mut r1).unwrap().unwrap()).unwrap();
    assert_eq!(pushed_to_p1["type"], "adf_sync_delta");
    let delta_to_a: sync::SyncDelta =
        serde_json::from_value(pushed_to_p1["delta"].clone()).unwrap();
    let (merged_a, _) = sync::apply_delta(&bytes_a, &delta_to_a).unwrap();

    // All three copies (Hub, Peer 1, Peer 2) converged to identical content!
    let hub_snapshot_before_presence = hub.adf_bytes();
    adf::verify(&hub_snapshot_before_presence).unwrap();
    assert_eq!(
        plain_texts(&hub_snapshot_before_presence),
        plain_texts(&merged_a)
    );
    assert_eq!(plain_texts(&merged_a), plain_texts(&merged_b));
    assert!(plain_texts(&merged_a).contains(&"First edited by Alice.".to_string()));
    assert!(plain_texts(&merged_a).contains(&"Second edited by Bob.".to_string()));

    // 6. Ephemeral Presence & Remote CancelToken signaling!
    let cancel_token = CancelToken::new();
    hub.register_cancel_token("agent-run-99", cancel_token.clone());
    assert!(!cancel_token.is_cancelled());

    let frame = PresenceFrame {
        doc_id: hub.doc_id(),
        actor_id: 2,
        actor_name: "Claude Analyst".into(),
        is_agent: true,
        status: "working".into(),
        task: Some("Reconciling Q3 variance".into()),
        focus: None,
        cancel_token_id: Some("agent-run-99".into()),
        ttl_ms: 15_000,
    };
    let mut frame_json = serde_json::to_value(&frame).unwrap();
    frame_json["type"] = json!("presence_frame");
    write_ws_client_text(&mut w1, &frame_json.to_string()).unwrap();

    let seen_presence: JsonValue =
        serde_json::from_str(&read_ws_text(&mut r2).unwrap().unwrap()).unwrap();
    assert_eq!(seen_presence["type"], "presence_frame");
    assert_eq!(seen_presence["cancel_token_id"], "agent-run-99");

    // Peer 2 hits Cancel -> triggers CancelToken AND broadcasts task_cancelled!
    write_ws_client_text(
        &mut w2,
        &json!({ "type": "cancel_agent_task", "cancel_token_id": "agent-run-99" }).to_string(),
    )
    .unwrap();
    let cancelled1: JsonValue =
        serde_json::from_str(&read_ws_text(&mut r1).unwrap().unwrap()).unwrap();
    let cancelled2: JsonValue =
        serde_json::from_str(&read_ws_text(&mut r2).unwrap().unwrap()).unwrap();
    assert_eq!(cancelled1["type"], "task_cancelled");
    assert_eq!(cancelled1["cancelled"], true);
    assert_eq!(cancelled2["type"], "task_cancelled");
    assert!(cancel_token.is_cancelled(), "remote CancelToken must fire");

    // Ephemeral presence & cancellation MUST NOT mutate durable ADF bytes!
    assert_eq!(hub.adf_bytes(), hub_snapshot_before_presence);

    drop(w1);
    drop(r1);
    drop(w2);
    drop(r2);
    server.shutdown();
}
