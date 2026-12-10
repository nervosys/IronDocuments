// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for Phase 0 + Phase 1 collaboration foundations:
//!   - Deterministic multi-replica ADF merge (`sync::merge_adf`, `frontier`, `diff_delta`, `apply_delta`)
//!   - Anchored agentic comment threads (`comments::*`, ADF 1.21, compaction & merge survival)
//!   - Selective hunk proposal acceptance (`proposal::accept_subset`)
//!   - CLI (`irondoc merge`, `irondoc comments`) and MCP (`merge_documents`, `*_comment*`) parity

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command as ProcessCommand, Stdio};

use irondocuments::adf::oplog::Actor;
use irondocuments::adf::{self, AdfDoc};
use irondocuments::command::{Command, EditAuthority, Transaction};
use irondocuments::comments::{CitationRef, CommentAnchor, ThreadStatus};
use irondocuments::compaction;
use irondocuments::doc::Block;
use irondocuments::editing::Editor;
use irondocuments::id::NodeId;
use irondocuments::sync::{self, ConflictKind, SYNC_PROTOCOL_VERSION};
use serde_json::json;

fn scratch_dir(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "irondoc-phase0-{label}-{}-{stamp}",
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
    let pairs = state["sections"][0]["blocks"]
        .as_array()
        .expect("section 0 blocks");
    pairs
        .iter()
        .map(|pair| {
            let arr = pair.as_array().expect("block tuple [id, block]");
            let id: NodeId = serde_json::from_value(arr[0].clone()).expect("node id");
            let block: Block = serde_json::from_value(arr[1].clone()).expect("block");
            (id, block)
        })
        .collect()
}

fn plain_texts(bytes: &[u8]) -> Vec<String> {
    let editor = Editor::open(bytes, Some("doc.adf")).unwrap();
    let mut out = Vec::new();
    for (_, block) in section_blocks(&editor) {
        let mut s = String::new();
        irondocuments::doc::block_text_into(&block, &mut s);
        out.push(s.trim().to_string());
    }
    out
}

#[test]
fn merge_is_commutative_associative_idempotent_and_surfaces_conflicts() {
    let base = Editor::open(b"# Plan\n\nAlpha.\n\nBeta.\n", Some("plan.md"))
        .unwrap()
        .save("plan.md")
        .unwrap();

    let blocks_base = section_blocks(&Editor::open(&base, Some("plan.adf")).unwrap());
    let alpha_id = blocks_base[1].0;
    let beta_id = blocks_base[2].0;

    // Replica A edits Alpha (actor 10)
    let mut ed_a = Editor::open(&base, Some("plan.adf")).unwrap();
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
            rationale: Some("Alice updates Alpha".into()),
            timestamp: 1000,
            commands: vec![Command::ReplaceBlock {
                target: alpha_id,
                block: Block::paragraph("Alpha revised by Alice."),
            }],
        },
    )
    .unwrap();
    let bytes_a = ed_a.save("plan.adf").unwrap();

    // Replica B edits Beta (actor 20) — disjoint from A
    let mut ed_b = Editor::open(&base, Some("plan.adf")).unwrap();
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
            rationale: Some("Bob updates Beta".into()),
            timestamp: 1001,
            commands: vec![Command::ReplaceBlock {
                target: beta_id,
                block: Block::paragraph("Beta revised by Bob."),
            }],
        },
    )
    .unwrap();
    let bytes_b = ed_b.save("plan.adf").unwrap();

    // Disjoint merge: commutative & zero conflicts
    let (ab, rep_ab) = sync::merge_adf(&bytes_a, &bytes_b).unwrap();
    let (ba, rep_ba) = sync::merge_adf(&bytes_b, &bytes_a).unwrap();
    assert!(rep_ab.conflicts.is_empty());
    assert!(rep_ba.conflicts.is_empty());
    assert_eq!(plain_texts(&ab), plain_texts(&ba));
    assert!(plain_texts(&ab).contains(&"Alpha revised by Alice.".to_string()));
    assert!(plain_texts(&ab).contains(&"Beta revised by Bob.".to_string()));
    adf::verify(&ab).unwrap();

    // Idempotency
    let (idem, rep_idem) = sync::merge_adf(&ab, &ab).unwrap();
    assert_eq!(rep_idem.ops_added, 0);
    assert_eq!(plain_texts(&idem), plain_texts(&ab));

    // Replica C concurrently edits Alpha (actor 30) — conflicts with A!
    let mut ed_c = Editor::open(&base, Some("plan.adf")).unwrap();
    let rev_c = ed_c.revision();
    ed_c.execute(
        actor(30, "Carol", false),
        EditAuthority {
            actor: 30,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 30,
            base_revision: rev_c,
            coalesce: None,
            rationale: Some("Carol edits Alpha concurrently".into()),
            timestamp: 1002,
            commands: vec![Command::ReplaceBlock {
                target: alpha_id,
                block: Block::paragraph("Alpha revised by Carol."),
            }],
        },
    )
    .unwrap();
    let bytes_c = ed_c.save("plan.adf").unwrap();

    // Commutativity & Associativity even WITH conflicts:
    // merge(merge(A, B), C) == merge(A, merge(B, C))
    let (ab_c, rep_abc) = sync::merge_adf(&ab, &bytes_c).unwrap();
    let (bc, _) = sync::merge_adf(&bytes_b, &bytes_c).unwrap();
    let (a_bc, _) = sync::merge_adf(&bytes_a, &bc).unwrap();
    assert_eq!(plain_texts(&ab_c), plain_texts(&a_bc));
    assert!(
        rep_abc
            .conflicts
            .iter()
            .any(|c| c.kind == ConflictKind::Block),
        "Expected Block conflict report, got {:?}",
        rep_abc.conflicts
    );

    // Sync protocol frontier + delta round-trip converges identically
    let frontier_a = sync::frontier(&bytes_a).unwrap();
    assert_eq!(frontier_a.schema, SYNC_PROTOCOL_VERSION);
    let delta_b_to_a = sync::diff_delta(&bytes_b, &frontier_a).unwrap();
    assert!(!delta_b_to_a.ops_encoded.is_empty());
    let (synced_a, sync_rep) = sync::apply_delta(&bytes_a, &delta_b_to_a).unwrap();
    assert!(sync_rep.ops_added > 0);
    assert_eq!(plain_texts(&synced_a), plain_texts(&ab));

    // Unrelated doc_id merge must be refused
    let unrelated = Editor::open(b"# Other\n\nDifferent doc.\n", Some("other.md"))
        .unwrap()
        .save("other.md")
        .unwrap();
    let err = sync::merge_adf(&bytes_a, &unrelated).unwrap_err();
    assert!(
        err.to_string().contains("doc_id mismatch"),
        "unexpected error: {err}"
    );
}

#[test]
fn anchored_comments_mentions_orphans_compaction_and_merge_survival() {
    let base_md = Editor::open(
        b"# Spec\n\nParagraph one.\n\nParagraph two.\n",
        Some("spec.md"),
    )
    .unwrap()
    .save("spec.md")
    .unwrap();

    // Non-comment file stays at minor <= 20 (zero golden drift)
    let base_doc = AdfDoc::open(&base_md).unwrap();
    assert!(
        base_doc.header().version_minor <= 20,
        "non-comment file must not bump to minor 21, got {}",
        base_doc.header().version_minor
    );

    let mut ed = Editor::open(&base_md, Some("spec.adf")).unwrap();
    let rev_before = ed.revision();
    let blocks = section_blocks(&ed);
    let p1 = blocks[1].0;
    let p2 = blocks[2].0;

    let human = actor(1, "Ada", false);
    let agent = actor(2, "Analyst", true);

    // Create anchored thread with @mention and verifiable citation
    let thread = ed
        .add_comment(
            human.clone(),
            CommentAnchor::Block {
                node: p1,
                char_range: Some((0, 9)),
            },
            "Please verify figures @analyst and @finance-lead.",
            vec![CitationRef {
                doc_id: "0123456789abcdef0123456789abcdef".into(),
                node: p1,
                quote_hash: 0xdead_beef_cafe_babe,
            }],
            None,
            false,
            2000,
        )
        .unwrap();
    assert_eq!(thread.status, ThreadStatus::Open);
    assert_eq!(thread.messages[0].mentions, vec!["analyst", "finance-lead"]);

    // Comments MUST NOT invalidate the schema-3 document revision!
    assert_eq!(
        ed.revision(),
        rev_before,
        "Comments must not alter document content revision"
    );

    // Agent reply carries untrusted_data = true
    let replied = ed
        .reply_comment(
            agent,
            thread.id,
            "Checked against primary source.",
            vec![],
            None,
            true,
            2001,
        )
        .unwrap();
    assert_eq!(replied.messages.len(), 2);
    assert!(replied.messages[1].untrusted_data);

    // Resolve and reopen
    let resolved = ed
        .set_comment_resolved(human.clone(), thread.id, true, 2002)
        .unwrap();
    assert_eq!(resolved.status, ThreadStatus::Resolved);
    let reopened = ed
        .set_comment_resolved(human.clone(), thread.id, false, 2003)
        .unwrap();
    assert_eq!(reopened.status, ThreadStatus::Open);

    // Save -> bumps minor to 21 and passes adf::verify
    let with_comments = ed.save("spec.adf").unwrap();
    adf::verify(&with_comments).unwrap();
    let with_doc = AdfDoc::open(&with_comments).unwrap();
    assert_eq!(with_doc.header().version_minor, adf::MINOR_WITH_COMMENTS);

    // Survives compaction!
    let (compacted, _report) =
        compaction::compact(&with_comments, compaction::Policy { keep_last: 0 }).unwrap();
    adf::verify(&compacted).unwrap();
    let ed_compacted = Editor::open(&compacted, Some("spec.adf")).unwrap();
    let kept = ed_compacted.comments();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].messages.len(), 2);

    // Survives merge with a concurrent replica that edited Paragraph two!
    let mut replica = Editor::open(&base_md, Some("spec.adf")).unwrap();
    let rep_rev = replica.revision();
    replica
        .execute(
            actor(5, "Peer", false),
            EditAuthority {
                actor: 5,
                can_edit: true,
            },
            Transaction {
                idempotency_key: None,
                actor: 5,
                base_revision: rep_rev,
                coalesce: None,
                rationale: None,
                timestamp: 2010,
                commands: vec![Command::ReplaceBlock {
                    target: p2,
                    block: Block::paragraph("Paragraph two edited concurrently."),
                }],
            },
        )
        .unwrap();
    let replica_bytes = replica.save("spec.adf").unwrap();
    let (merged, _) = sync::merge_adf(&with_comments, &replica_bytes).unwrap();
    adf::verify(&merged).unwrap();
    let mut ed_merged = Editor::open(&merged, Some("spec.adf")).unwrap();
    assert_eq!(ed_merged.comments().len(), 1);
    assert_eq!(ed_merged.comments()[0].messages.len(), 2);

    // Deleting the anchored block marks the thread Orphaned while keeping all messages
    let cur_rev = ed_merged.revision();
    ed_merged
        .execute(
            human,
            EditAuthority {
                actor: 1,
                can_edit: true,
            },
            Transaction {
                idempotency_key: None,
                actor: 1,
                base_revision: cur_rev,
                coalesce: None,
                rationale: None,
                timestamp: 2020,
                commands: vec![Command::DeleteBlock { target: p1 }],
            },
        )
        .unwrap();
    let after_delete = ed_merged.comments();
    assert_eq!(after_delete.len(), 1);
    assert_eq!(after_delete[0].status, ThreadStatus::Orphaned);
    assert_eq!(after_delete[0].messages.len(), 2);
}

#[test]
fn selective_hunk_proposal_acceptance_commits_subset_and_undoes_cleanly() {
    let base = Editor::open(b"# Memo\n\nIntro.\n", Some("memo.md"))
        .unwrap()
        .save("memo.md")
        .unwrap();
    let mut ed = Editor::open(&base, Some("memo.adf")).unwrap();
    let intro_id = section_blocks(&ed)[1].0;
    let rev = ed.revision();

    let agent = actor(2, "DraftAgent", true);
    let human = actor(1, "Reviewer", false);

    // Agent proposes 3 separate insertions
    let receipt = ed
        .propose(
            agent,
            EditAuthority {
                actor: 2,
                can_edit: false,
            },
            Transaction {
                idempotency_key: None,
                actor: 2,
                base_revision: rev,
                coalesce: None,
                rationale: Some("Three proposed bullet points".into()),
                timestamp: 3000,
                commands: vec![
                    Command::InsertBlock {
                        after: Some(intro_id),
                        block: Block::paragraph("Hunk zero: accepted."),
                        section: None,
                    },
                    Command::InsertBlock {
                        after: Some(intro_id),
                        block: Block::paragraph("Hunk one: skipped."),
                        section: None,
                    },
                    Command::InsertBlock {
                        after: Some(intro_id),
                        block: Block::paragraph("Hunk two: accepted."),
                        section: None,
                    },
                ],
            },
            "Three proposed bullet points",
        )
        .unwrap();

    // Empty and out-of-bounds subsets must be refused without mutation
    assert!(
        ed.accept_proposal_subset(
            human.clone(),
            EditAuthority {
                actor: 1,
                can_edit: true
            },
            receipt.id,
            &[],
            3001
        )
        .is_err()
    );
    assert!(
        ed.accept_proposal_subset(
            human.clone(),
            EditAuthority {
                actor: 1,
                can_edit: true
            },
            receipt.id,
            &[9],
            3001
        )
        .is_err()
    );

    // Accept indices [0, 2]
    let acceptance = ed
        .accept_proposal_subset(
            human.clone(),
            EditAuthority {
                actor: 1,
                can_edit: true,
            },
            receipt.id,
            &[0, 2],
            3002,
        )
        .unwrap();
    assert_eq!(acceptance.accepted_commands, Some(vec![0, 2]));
    let tx_id = acceptance
        .transaction
        .expect("subset acceptance commits a transaction");

    let saved = ed.save("memo.adf").unwrap();
    let texts = plain_texts(&saved);
    assert!(texts.contains(&"Hunk zero: accepted.".to_string()));
    assert!(texts.contains(&"Hunk two: accepted.".to_string()));
    assert!(!texts.contains(&"Hunk one: skipped.".to_string()));

    // Undo cleanly reverts the selective acceptance!
    let rev_after = ed.revision();
    ed.execute(
        human,
        EditAuthority {
            actor: 1,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 1,
            base_revision: rev_after,
            coalesce: None,
            rationale: None,
            timestamp: 3003,
            commands: vec![Command::Undo { transaction: tx_id }],
        },
    )
    .unwrap();
    let undone_texts = plain_texts(&ed.save("memo.adf").unwrap());
    assert!(!undone_texts.contains(&"Hunk zero: accepted.".to_string()));
    assert!(!undone_texts.contains(&"Hunk two: accepted.".to_string()));
}

#[test]
fn cli_and_mcp_parity_for_merge_and_comments() {
    let dir = scratch_dir("cli-mcp");
    let base_bytes = Editor::open(b"# Shared\n\nLine A.\n\nLine B.\n", Some("shared.md"))
        .unwrap()
        .save("shared.md")
        .unwrap();
    let blocks = section_blocks(&Editor::open(&base_bytes, Some("shared.adf")).unwrap());

    // Create two diverged replicas on disk
    let mut ed_a = Editor::open(&base_bytes, Some("shared.adf")).unwrap();
    let rev_a = ed_a.revision();
    ed_a.execute(
        actor(11, "A", false),
        EditAuthority {
            actor: 11,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 11,
            base_revision: rev_a,
            coalesce: None,
            rationale: None,
            timestamp: 4000,
            commands: vec![Command::ReplaceBlock {
                target: blocks[1].0,
                block: Block::paragraph("Line A from replica 1."),
            }],
        },
    )
    .unwrap();
    let file_a = dir.join("a.adf");
    fs::write(&file_a, ed_a.save("shared.adf").unwrap()).unwrap();

    let mut ed_b = Editor::open(&base_bytes, Some("shared.adf")).unwrap();
    let rev_b = ed_b.revision();
    ed_b.execute(
        actor(12, "B", false),
        EditAuthority {
            actor: 12,
            can_edit: true,
        },
        Transaction {
            idempotency_key: None,
            actor: 12,
            base_revision: rev_b,
            coalesce: None,
            rationale: None,
            timestamp: 4001,
            commands: vec![Command::ReplaceBlock {
                target: blocks[2].0,
                block: Block::paragraph("Line B from replica 2."),
            }],
        },
    )
    .unwrap();
    let file_b = dir.join("b.adf");
    fs::write(&file_b, ed_b.save("shared.adf").unwrap()).unwrap();

    // 1. CLI `irondoc merge`
    let merged_cli = dir.join("merged-cli.adf");
    let bin = env!("CARGO_BIN_EXE_irondoc");
    let out = ProcessCommand::new(bin)
        .args([
            "merge",
            file_a.to_str().unwrap(),
            file_b.to_str().unwrap(),
            "--output",
            merged_cli.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "irondoc merge failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let cli_texts = plain_texts(&fs::read(&merged_cli).unwrap());
    assert!(cli_texts.contains(&"Line A from replica 1.".to_string()));
    assert!(cli_texts.contains(&"Line B from replica 2.".to_string()));

    // Create-only check: second merge to same path fails
    let second = ProcessCommand::new(bin)
        .args([
            "merge",
            file_a.to_str().unwrap(),
            file_b.to_str().unwrap(),
            "--output",
            merged_cli.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        !second.status.success(),
        "merge must refuse overwriting existing file"
    );

    // 2. Live MCP JSON-RPC `merge_documents` + `add_comment` + `reply_comment` + `resolve_comment`
    let merged_mcp = dir.join("merged-mcp.adf");
    let run_mcp = |reqs: &[serde_json::Value]| -> Vec<serde_json::Value> {
        let mut child = ProcessCommand::new(bin)
            .arg("mcp")
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn irondoc mcp");
        {
            let stdin = child.stdin.as_mut().unwrap();
            for r in reqs {
                writeln!(stdin, "{r}").unwrap();
            }
        }
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };

    let step1 = run_mcp(&[
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {
                "name": "merge_documents",
                "arguments": {
                    "path": "a.adf",
                    "other": "b.adf",
                    "output": "merged-mcp.adf"
                }
            }
        }),
        json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {
                "name": "add_comment",
                "arguments": {
                    "path": "merged-mcp.adf",
                    "output": "merged-mcp.adf",
                    "body": "Review merged edits @reviewer",
                    "anchor": { "anchor_kind": "document" }
                }
            }
        }),
    ]);
    assert!(step1[0]["result"].get("isError").is_none(), "{}", step1[0]);
    let mcp_merge: serde_json::Value =
        serde_json::from_str(step1[0]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        mcp_merge["report"]["conflicts"].as_array().unwrap().len(),
        0
    );
    assert_eq!(plain_texts(&fs::read(&merged_mcp).unwrap()), cli_texts);

    assert!(step1[1]["result"].get("isError").is_none(), "{}", step1[1]);
    let added: serde_json::Value =
        serde_json::from_str(step1[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let thread_id = added["thread"]["id"].clone();
    assert_eq!(added["thread"]["status"], "open");

    let step2 = run_mcp(&[
        json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {
                "name": "reply_comment",
                "arguments": {
                    "path": "merged-mcp.adf",
                    "output": "merged-mcp.adf",
                    "thread": thread_id,
                    "body": "Looks great!"
                }
            }
        }),
        json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": {
                "name": "resolve_comment",
                "arguments": {
                    "path": "merged-mcp.adf",
                    "output": "merged-mcp.adf",
                    "thread": thread_id,
                    "resolved": true
                }
            }
        }),
    ]);
    assert!(step2[0]["result"].get("isError").is_none(), "{}", step2[0]);
    let replied: serde_json::Value =
        serde_json::from_str(step2[0]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(replied["thread"]["messages"].as_array().unwrap().len(), 2);

    assert!(step2[1]["result"].get("isError").is_none(), "{}", step2[1]);
    let resolved: serde_json::Value =
        serde_json::from_str(step2[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(resolved["thread"]["status"], "resolved");

    // CLI `irondoc comments list` reads back the exact MCP comment thread!
    let cli_list = ProcessCommand::new(bin)
        .args(["comments", "list", merged_mcp.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        cli_list.status.success(),
        "irondoc comments list failed: {}",
        String::from_utf8_lossy(&cli_list.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&cli_list.stdout).unwrap();
    assert_eq!(parsed["comments"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["comments"][0]["status"], "resolved");

    let _ = fs::remove_dir_all(&dir);
}
