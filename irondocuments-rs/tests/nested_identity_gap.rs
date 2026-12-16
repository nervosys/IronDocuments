// SPDX-License-Identifier: AGPL-3.0-or-later
//! The gap `docs/implementation/NESTED_IDENTITY.md` set out to close, and what
//! is left of it. Before list and table nodes, an edit to a table cell or a list
//! item replaced the whole block, last-writer-wins, so concurrent edits to
//! *different* children of one block kept only one, with a false conflict.
//!
//! Through every editing surface they now merge with both edits: the first
//! child edit promotes the block, and child edits address the children. What
//! remains is the op log's own rule for a whole-block replacement, which is
//! what a build from before list and table nodes writes: two such edits still
//! keep one, with a conflict, and one made over a promoted block is reported
//! (`tests/promoted_merge_gap.rs`).

use irondocuments::adf::oplog::{Change, OpLog, section_parent};
use irondocuments::command::EditAuthority;
use irondocuments::doc::{Block, Cell, Row, Table};
use irondocuments::editing::{self, Editor};
use irondocuments::replica::person;
use serde_json::json;

fn text(block: &Block) -> String {
    let mut out = String::new();
    irondocuments::doc::block_text_into(block, &mut out);
    out
}

/// Edit the first block of a saved copy by replacing it whole, with the edit
/// `from` → `to` made to its JSON: what a client that sends the whole block
/// does. The executor makes it as child edits.
fn replace_whole(base: &[u8], actor: u64, from: &str, to: &str) -> Vec<u8> {
    let mut editor = Editor::open(base, Some("d.adf")).unwrap();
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
    editor
        .execute(
            irondocuments::adf::oplog::Actor {
                id: actor,
                name: format!("actor {actor}"),
                is_agent: false,
            },
            EditAuthority {
                actor,
                can_edit: true,
            },
            request,
        )
        .unwrap();
    editor.save("d.adf").unwrap()
}

fn merged_text(left: &[u8], right: &[u8]) -> (String, usize) {
    let (merged, report) = irondocuments::sync::merge_adf(left, right).unwrap();
    let state = Editor::open(&merged, Some("d.adf")).unwrap().state();
    (state["blocks"][0][1].to_string(), report.conflicts.len())
}

#[test]
fn merging_two_copies_with_different_cells_edited_keeps_both() {
    let base = Editor::open(
        b"| Region | Lead |\n|---|---|\n| north | south |\n",
        Some("d.md"),
    )
    .unwrap()
    .save("d.adf")
    .unwrap();
    let left = replace_whole(&base, person(5), "\"north\"", "\"north, revised\"");
    let right = replace_whole(&base, person(9), "\"south\"", "\"south, revised\"");
    for (a, b) in [(&left, &right), (&right, &left)] {
        let (now, conflicts) = merged_text(a, b);
        assert_eq!(conflicts, 0);
        assert!(
            now.contains("north, revised") && now.contains("south, revised"),
            "{now}"
        );
    }
}

#[test]
fn merging_two_copies_with_different_list_items_edited_keeps_both() {
    let base = Editor::open(b"- milk\n- eggs\n", Some("d.md"))
        .unwrap()
        .save("d.adf")
        .unwrap();
    let left = replace_whole(&base, person(5), "\"milk\"", "\"oat milk\"");
    let right = replace_whole(&base, person(9), "\"eggs\"", "\"free-range eggs\"");
    let (now, conflicts) = merged_text(&left, &right);
    assert_eq!(conflicts, 0);
    assert!(
        now.contains("oat milk") && now.contains("free-range eggs"),
        "{now}"
    );
}

/// Two whole-table replacements in the log itself, as builds from before
/// table nodes write them, still keep one: the log decides a block's content
/// last-writer-wins. Convergent, so the loss is the same on every replica.
#[test]
fn two_older_whole_table_replacements_still_keep_one() {
    let table = |a: &str, b: &str| {
        Block::Table(Table {
            rows: vec![Row {
                cells: vec![Cell::text(a), Cell::text(b)],
            }],
            ..Table::default()
        })
    };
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
    let replica = |actor: u64, edited: Block| {
        let mut log = base.clone();
        log.push(
            actor,
            2,
            Change::Replace {
                target: id,
                block: edited,
            },
        );
        log
    };
    let left = replica(person(5), table("north, revised", "south"));
    let right = replica(person(9), table("north", "south, revised"));
    let (mut merged, mut other_order) = (left.clone(), right.clone());
    merged.merge(&right);
    other_order.merge(&left);

    let now = text(&merged.materialize_with_ids(section_parent(0))[0].1);
    assert!(
        now.contains("north, revised") ^ now.contains("south, revised"),
        "expected exactly one cell edit to survive, got {now:?}"
    );
    assert_eq!(
        text(&other_order.materialize_with_ids(section_parent(0))[0].1),
        now
    );
}
