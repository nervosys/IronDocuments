// SPDX-License-Identifier: AGPL-3.0-or-later
//! The one-pass materialization in `OpLog` answers exactly what the per-node
//! algorithm it replaced answered.
//!
//! `reference_*` below are that algorithm, copied from the code before the
//! change: a winner search over the whole log for every node, a deleted-set
//! rebuild for every node, and the RGA ordering. The fixtures are multi-edit
//! prose histories, and one merged history with concurrent replaces of the same
//! node from two branches, which is the case where the choice of winner matters.

use std::collections::HashMap;

use irondocuments::{
    adf::{
        AdfDoc,
        oplog::{Actor, Change, Op, OpLog, section_parent},
    },
    command::EditAuthority,
    doc::Block,
    editing::{self, AGENT_ACTOR, Editor, USER_ACTOR},
    id::NodeId,
};
use serde_json::{Value, json};

const DECK: &[u8] = b"<html><body>\
<section><p>Alpha one.</p><p>Beta one.</p><p>Gamma one.</p></section>\
<section><p>Alpha two.</p><p>Beta two.</p></section>\
<section><p>Alpha three.</p><p>Beta three.</p><p>Gamma three.</p></section>\
</body></html>";

fn user() -> Actor {
    Actor {
        id: USER_ACTOR,
        name: "user".into(),
        is_agent: false,
    }
}

/// The winner of `node`, the way the replaced code found it: the insert, unless
/// a later `Replace` of the node beats it. Scans the whole log.
fn reference_winner(log: &OpLog, node: NodeId) -> Option<&Op> {
    let mut winner = log.ops().find(|op| op.id == node)?;
    for op in log.ops() {
        if let Change::Replace { target, .. } = &op.change
            && *target == node
            && op.id > winner.id
        {
            winner = op;
        }
    }
    Some(winner)
}

/// The content of a node: its winner's block, unless deleted.
fn reference_resolve(log: &OpLog, node: NodeId) -> Option<Block> {
    if log.deleted().contains(&node) {
        return None;
    }
    match &reference_winner(log, node)?.change {
        Change::Insert { block, .. } | Change::Replace { block, .. } => Some(block.clone()),
        _ => None,
    }
}

/// RGA order of `parent`'s live children, as the replaced code computed it.
fn reference_order(log: &OpLog, parent: NodeId) -> Vec<NodeId> {
    let inserts: Vec<(NodeId, Option<NodeId>)> = log
        .ops()
        .filter_map(|op| match &op.change {
            Change::Insert {
                parent: p, left, ..
            } if *p == parent => Some((op.id, *left)),
            _ => None,
        })
        .collect();
    let mut sequence: Vec<NodeId> = Vec::new();
    for (id, left) in inserts {
        let mut at = match left {
            None => 0,
            Some(anchor) => sequence
                .iter()
                .position(|node| *node == anchor)
                .map_or(0, |index| index + 1),
        };
        while at < sequence.len() && sequence[at] > id {
            at += 1;
        }
        sequence.insert(at, id);
    }
    let deleted = log.deleted();
    sequence.retain(|node| !deleted.contains(node));
    sequence
}

fn reference_materialize_with_ids(log: &OpLog, parent: NodeId) -> Vec<(NodeId, Block)> {
    reference_order(log, parent)
        .into_iter()
        .filter_map(|id| reference_resolve(log, id).map(|block| (id, block)))
        .collect()
}

fn apply(editor: &mut Editor, actor: u64, commands: Value, at: u64) {
    let state = editor.state();
    let value = json!({"base_revision": state["revision"], "commands": commands});
    let request = editing::request(&value, actor, at).unwrap();
    let who = if actor == USER_ACTOR {
        user()
    } else {
        editing::agent()
    };
    let authority = EditAuthority {
        actor,
        can_edit: true,
    };
    let _ = editor.execute(who, authority, request);
}

fn live_node_ids(editor: &Editor) -> Vec<NodeId> {
    let state = editor.state();
    state["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|section| {
            section["blocks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|pair| serde_json::from_value(pair[0].clone()).unwrap())
                .collect::<Vec<NodeId>>()
        })
        .collect()
}

/// A multi-edit history: replaces, deletes, restores, inserts and repeated
/// replaces of the same nodes, across three sections, by both actors.
fn multi_edit_log() -> OpLog {
    let mut editor = Editor::open(DECK, Some("deck.html")).unwrap();
    let mut at = 1u64;
    for round in 0..40u64 {
        let ids = live_node_ids(&editor);
        let target = ids[(round as usize * 7) % ids.len()];
        let actor = if round % 3 == 0 {
            USER_ACTOR
        } else {
            AGENT_ACTOR
        };
        let commands = match round % 5 {
            0 => json!([{"command": "replace_block", "target": target,
                "block": serde_json::to_value(Block::paragraph(format!("Round {round}."))).unwrap()}]),
            1 => json!([{"command": "delete_block", "target": target}]),
            2 => json!([{"command": "restore_block", "target": target}]),
            3 => json!([{"command": "replace_block", "target": target,
                "block": serde_json::to_value(Block::paragraph(format!("Again {round}."))).unwrap()}]),
            _ => json!([{"command": "insert_block", "after": target,
                "block": serde_json::to_value(Block::paragraph(format!("Inserted {round}."))).unwrap()}]),
        };
        apply(&mut editor, actor, commands, at);
        at += 10;
    }
    let bytes = editor.save("deck.adf").unwrap();
    AdfDoc::open(&bytes).unwrap().oplog().unwrap()
}

/// Two branches from the same document, each replacing the same nodes with
/// different content, merged. Each replace of a node is concurrent with the
/// other branch's, so the winner is decided by operation id alone.
fn merged_concurrent_log() -> OpLog {
    let base = Editor::open(DECK, Some("deck.html"))
        .unwrap()
        .save("deck.adf")
        .unwrap();
    let ids = live_node_ids(&Editor::open(&base, Some("deck.adf")).unwrap());
    let mut branch_a = Editor::open(&base, Some("deck.adf")).unwrap();
    let mut branch_b = Editor::open(&base, Some("deck.adf")).unwrap();
    for (step, target) in ids.iter().take(4).enumerate() {
        let step = step as u64;
        apply(
            &mut branch_a,
            AGENT_ACTOR,
            json!([{"command": "replace_block", "target": target,
                "block": serde_json::to_value(Block::paragraph(format!("Branch A {step}."))).unwrap()}]),
            100 + step * 10,
        );
        apply(
            &mut branch_b,
            USER_ACTOR,
            json!([{"command": "replace_block", "target": target,
                "block": serde_json::to_value(Block::paragraph(format!("Branch B {step}."))).unwrap()}]),
            100 + step * 10,
        );
    }
    let a = AdfDoc::open(&branch_a.save("deck.adf").unwrap())
        .unwrap()
        .oplog()
        .unwrap();
    let b = AdfDoc::open(&branch_b.save("deck.adf").unwrap())
        .unwrap()
        .oplog()
        .unwrap();
    let mut merged = a.clone();
    for actor in b.actors() {
        merged.register_actor(actor.clone());
    }
    for op in b.ops() {
        merged.apply(op.clone());
    }
    merged
}

fn assert_matches_reference(log: &OpLog, label: &str) {
    let mut parents: Vec<NodeId> = vec![section_parent(0)];
    for section in 1..3 {
        parents.push(section_parent(section));
    }
    let mut checked = 0;
    for parent in parents {
        let production = log.materialize_with_ids(parent);
        let reference = reference_materialize_with_ids(log, parent);
        assert_eq!(
            serde_json::to_value(&production).unwrap(),
            serde_json::to_value(&reference).unwrap(),
            "{label}: materialize_with_ids differs under parent {parent:?}"
        );
        let blocks: Vec<Block> = reference.iter().map(|(_, block)| block.clone()).collect();
        assert_eq!(
            serde_json::to_value(log.materialize(parent)).unwrap(),
            serde_json::to_value(&blocks).unwrap(),
            "{label}: materialize differs under parent {parent:?}"
        );
        checked += production.len();
    }
    assert!(checked > 0, "{label}: the fixture has live blocks");

    // The one-pass winners agree with the per-node winner for every insert.
    let winning: HashMap<NodeId, Block> = log.winning_blocks();
    let mut inserts = 0;
    for op in log.ops() {
        if let Change::Insert { .. } = op.change {
            inserts += 1;
            let expected = match &reference_winner(log, op.id).unwrap().change {
                Change::Insert { block, .. } | Change::Replace { block, .. } => Some(block.clone()),
                _ => None,
            };
            assert_eq!(
                winning
                    .get(&op.id)
                    .map(|block| serde_json::to_value(block).unwrap()),
                expected.map(|block| serde_json::to_value(block).unwrap()),
                "{label}: winning block differs for insert {:?}",
                op.id
            );
        }
    }
    assert!(inserts > 0);
}

#[test]
fn multi_edit_history_materializes_as_the_reference_does() {
    let log = multi_edit_log();
    assert!(log.len() > 40, "the fixture is a real history");
    assert_matches_reference(&log, "multi-edit");
}

#[test]
fn concurrent_replaces_materialize_as_the_reference_does() {
    let log = merged_concurrent_log();
    // Each node was replaced by both branches: the merged log holds two replaces
    // per node, and the greater id must win.
    let replaces = log
        .ops()
        .filter(|op| matches!(op.change, Change::Replace { .. }))
        .count();
    assert!(replaces >= 8, "both branches replaced the nodes");
    assert_matches_reference(&log, "concurrent");
}
