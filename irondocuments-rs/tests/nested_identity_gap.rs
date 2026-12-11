// SPDX-License-Identifier: AGPL-3.0-or-later
//! Characterises the gap `docs/implementation/NESTED_IDENTITY.md` proposes to
//! close: a block's children (table cells, list items, quote and frame
//! contents) have no node ids, so an edit to one child replaces the whole
//! parent block, last-writer-wins. Two concurrent edits to *different*
//! children of the same parent therefore lose one of them on merge.
//!
//! These tests assert today's behaviour. If nested identity lands, they are
//! expected to fail and must be rewritten to assert that both edits survive.

use irondocuments::adf::oplog::{Change, OpLog, section_parent};
use irondocuments::doc::{Block, Cell, List, ListItem, Row, Table};

fn text(block: &Block) -> String {
    let mut out = String::new();
    irondocuments::doc::block_text_into(block, &mut out);
    out
}

/// One replica's edit: replace `target` with `edited`, on a copy of `base`.
fn replica(base: &OpLog, actor: u64, target: irondocuments::id::NodeId, edited: Block) -> OpLog {
    let mut log = base.clone();
    log.push(
        actor,
        2,
        Change::Replace {
            target,
            block: edited,
        },
    );
    log
}

fn table(a: &str, b: &str) -> Block {
    Block::Table(Table {
        rows: vec![Row {
            cells: vec![Cell::text(a), Cell::text(b)],
        }],
        ..Table::default()
    })
}

#[test]
fn concurrent_edits_to_different_cells_of_one_table_keep_only_one() {
    let mut base = OpLog::new();
    let id = base.push(
        1,
        1,
        Change::Insert {
            parent: section_parent(0),
            left: None,
            block: table("north", "south"),
        },
    );

    let left = replica(&base, 2, id, table("north, revised", "south"));
    let right = replica(&base, 3, id, table("north", "south, revised"));
    let mut merged = left.clone();
    merged.merge(&right);
    let mut other_order = right.clone();
    other_order.merge(&left);

    let blocks = merged.materialize_with_ids(section_parent(0));
    assert_eq!(blocks.len(), 1);
    let now = text(&blocks[0].1);
    let both = now.contains("north, revised") && now.contains("south, revised");
    let one = now.contains("north, revised") ^ now.contains("south, revised");
    assert!(
        !both && one,
        "expected exactly one cell edit to survive, got {now:?}"
    );
    // Convergent, so the loss is the same on every replica: not a sync bug.
    assert_eq!(
        text(&other_order.materialize_with_ids(section_parent(0))[0].1),
        now
    );
}

#[test]
fn concurrent_edits_to_different_items_of_one_list_keep_only_one() {
    let list = |a: &str, b: &str| {
        Block::List(List {
            ordered: false,
            start: 1,
            items: [a, b]
                .into_iter()
                .map(|t| ListItem {
                    blocks: vec![Block::paragraph(t)],
                    checked: None,
                })
                .collect(),
        })
    };
    let mut base = OpLog::new();
    let id = base.push(
        1,
        1,
        Change::Insert {
            parent: section_parent(0),
            left: None,
            block: list("milk", "eggs"),
        },
    );

    let mut merged = replica(&base, 2, id, list("oat milk", "eggs"));
    merged.merge(&replica(&base, 3, id, list("milk", "free-range eggs")));

    let now = text(&merged.materialize_with_ids(section_parent(0))[0].1);
    assert!(
        now.contains("oat milk") ^ now.contains("free-range eggs"),
        "expected exactly one item edit to survive, got {now:?}"
    );
}

/// The same gap through the product path: two copies of one saved document,
/// each with a different cell edited, merged with `sync::merge_adf`. The merge
/// reports a block conflict and keeps one edit; the other survives only as
/// the overridden operation a reviewer must re-apply by hand.
#[test]
fn merging_two_copies_with_different_cells_edited_reports_a_conflict_and_keeps_one() {
    use irondocuments::command::EditAuthority;
    use irondocuments::editing::{self, Editor};
    use serde_json::json;

    let markdown = b"| Region | Lead |\n|---|---|\n| north | south |\n";
    let editor = Editor::open(markdown, Some("plan.md")).unwrap();
    let base = editor.save("plan.adf").unwrap();

    // Different actors, as two collaborators are: copies edited under one actor
    // id are refused outright (`tests/merge_reused_op_ids.rs`).
    let edit = |actor: u64, from: &str, to: &str| {
        let mut editor = Editor::open(&base, Some("plan.adf")).unwrap();
        let state = editor.state();
        let (id, block) = (&state["blocks"][0][0], &state["blocks"][0][1]);
        let edited: serde_json::Value =
            serde_json::from_str(&block.to_string().replace(from, to)).unwrap();
        let request = editing::request(
            &json!({"base_revision": state["revision"],
                    "commands": [{"command": "replace_block", "target": id, "block": edited}]}),
            actor,
            2,
        )
        .unwrap();
        let authority = EditAuthority {
            actor,
            can_edit: true,
        };
        editor
            .execute(
                irondocuments::adf::oplog::Actor {
                    id: actor,
                    name: format!("actor {actor}"),
                    is_agent: actor != editing::USER_ACTOR,
                },
                authority,
                request,
            )
            .unwrap();
        editor.save("plan.adf").unwrap()
    };
    let left = edit(editing::USER_ACTOR, "\"north\"", "\"north, revised\"");
    let right = edit(editing::AGENT_ACTOR, "\"south\"", "\"south, revised\"");

    let (merged, report) = irondocuments::sync::merge_adf(&left, &right).unwrap();
    assert_eq!(report.conflicts.len(), 1, "{report:?}");
    assert_eq!(
        report.conflicts[0].kind,
        irondocuments::sync::ConflictKind::Block
    );

    let state = Editor::open(&merged, Some("plan.adf")).unwrap().state();
    let now = state["blocks"][0][1].to_string();
    assert!(
        now.contains("north, revised") ^ now.contains("south, revised"),
        "expected exactly one cell edit to survive, got {now}"
    );
}
