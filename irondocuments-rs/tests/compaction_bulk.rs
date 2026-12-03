// SPDX-License-Identifier: AGPL-3.0-or-later
//! The bulk history builder writes what the executor writes.
//!
//! `Editor::append_replacements` builds prose history without the executor's
//! per-command cost. These tests build the same history both ways, through real
//! transactions and through the builder, and compare the saved bytes, the state
//! (content, history and revision), a reopen, an undo, and a compaction. A
//! history that differs in any operation, history entry or fingerprint fails one
//! of them.

use irondocuments::{
    adf,
    command::{Command, EditAuthority},
    compaction::{self, Policy},
    doc::Block,
    editing::{self, AGENT_ACTOR, Editor},
    id::NodeId,
};
use serde_json::{Value, json};

const SOURCE: &str = "bulk.md";

fn paragraphs(count: usize) -> String {
    (0..count)
        .map(|i| format!("Paragraph {i} opens the section of the report.\n\n"))
        .collect()
}

fn open(count: usize) -> Editor {
    Editor::open(paragraphs(count).as_bytes(), Some(SOURCE)).unwrap()
}

fn live_ids(editor: &Editor) -> Vec<NodeId> {
    editor.state()["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| serde_json::from_value(pair[0].clone()).unwrap())
        .collect()
}

/// Six transactions of five replacements. The third replaces the first block
/// twice, so the undo order within a transaction is exercised.
fn plan(ids: &[NodeId]) -> Vec<(u64, Vec<(NodeId, Block)>)> {
    let mut seed = 0x2545_f491_u64;
    (0..6u64)
        .map(|transaction| {
            let mut replacements: Vec<(NodeId, Block)> = (0..5)
                .map(|slot| {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    let index = (seed >> 33) as usize % ids.len();
                    (
                        ids[index],
                        Block::paragraph(format!(
                            "Edit {transaction}.{slot} to paragraph {index}."
                        )),
                    )
                })
                .collect();
            if transaction == 2 {
                replacements.push((
                    ids[0],
                    Block::paragraph("Edit 2.first, then again.".to_string()),
                ));
            }
            (transaction * 10 + 10, replacements)
        })
        .collect()
}

/// The same batches through the executor, one real transaction each.
fn apply_real(editor: &mut Editor, batches: &[(u64, Vec<(NodeId, Block)>)]) {
    for (timestamp, replacements) in batches {
        let state = editor.state();
        let commands: Vec<Command> = replacements
            .iter()
            .map(|(target, block)| Command::ReplaceBlock {
                target: *target,
                block: block.clone(),
            })
            .collect();
        let value = json!({"base_revision": state["revision"], "commands": commands});
        let request = editing::request(&value, AGENT_ACTOR, *timestamp).unwrap();
        editor
            .execute(
                editing::agent(),
                EditAuthority {
                    actor: AGENT_ACTOR,
                    can_edit: true,
                },
                request,
            )
            .unwrap();
    }
}

/// Undo one transaction, as the user, against the current revision.
fn undo(editor: &mut Editor, transaction: NodeId) {
    let state = editor.state();
    let value = json!({
        "base_revision": state["revision"],
        "commands": [{"command": "undo", "transaction": {"counter": transaction.counter, "actor": transaction.actor}}]
    });
    let request = editing::request(&value, editing::USER_ACTOR, 0).unwrap();
    let user = irondocuments::adf::oplog::Actor {
        id: editing::USER_ACTOR,
        name: "user".into(),
        is_agent: false,
    };
    editor
        .execute(
            user,
            EditAuthority {
                actor: editing::USER_ACTOR,
                can_edit: true,
            },
            request,
        )
        .unwrap();
}

fn last_transaction(state: &Value) -> NodeId {
    let id = &state["history"].as_array().unwrap().last().unwrap()["id"];
    serde_json::from_value(id.clone()).unwrap()
}

#[test]
fn bulk_history_is_the_history_real_transactions_write() {
    let mut real = open(12);
    let ids = live_ids(&real);
    let batches = plan(&ids);
    apply_real(&mut real, &batches);

    let mut bulk = open(12);
    bulk.append_replacements(editing::agent(), &batches)
        .unwrap();

    // The same state: content, history, fingerprints and revision.
    assert_eq!(real.state(), bulk.state());

    // The same bytes when saved, and they verify.
    let real_bytes = real.save(SOURCE).unwrap();
    let bulk_bytes = bulk.save(SOURCE).unwrap();
    assert_eq!(real_bytes, bulk_bytes);
    adf::verify(&bulk_bytes).unwrap();

    // Reopened, it says what the real file says.
    let reopened = Editor::open(&bulk_bytes, Some(SOURCE)).unwrap();
    assert_eq!(reopened.state(), real.state());

    // Undo of the newest transaction works, because its fingerprints are the
    // executor's, and leaves the same state in both.
    let newest = last_transaction(&real.state());
    undo(&mut real, newest);
    undo(&mut bulk, newest);
    assert_eq!(real.state(), bulk.state());

    // Compaction of either file gives the same bytes.
    let policy = Policy { keep_last: 2 };
    let (from_real, _) = compaction::compact(&real_bytes, policy).unwrap();
    let (from_bulk, report) = compaction::compact(&bulk_bytes, policy).unwrap();
    assert!(report.changed);
    assert_eq!(from_real, from_bulk);
}

#[test]
fn a_batch_with_an_absent_target_changes_nothing() {
    let mut editor = open(4);
    let ids = live_ids(&editor);
    let before = editor.save(SOURCE).unwrap();
    let mut batch = plan(&ids);
    batch.push((
        999,
        vec![(
            NodeId {
                counter: 9_999_999,
                actor: 1,
            },
            Block::paragraph("never placed".to_string()),
        )],
    ));
    assert!(
        editor
            .append_replacements(editing::agent(), &batch)
            .is_err()
    );
    assert_eq!(editor.save(SOURCE).unwrap(), before);
}
