// SPDX-License-Identifier: AGPL-3.0-or-later
//! Citations and comments that name a list item, table row or table cell.
//!
//! Once a list or table is promoted (`tests/list_item_nodes.rs`,
//! `tests/table_cell_nodes.rs`), its children have node ids. The editor state
//! lists them under `children`; `verify --node` and `evidence` answer for them
//! as they do for a block; and a comment anchored to one is orphaned when it,
//! or a row or block holding it, is deleted.

use irondocuments::adf::oplog::Actor;
use irondocuments::command::EditAuthority;
use irondocuments::comments::{CommentAnchor, ThreadStatus};
use irondocuments::editing::{self, Editor};
use irondocuments::id::NodeId;
use irondocuments::replica::person;
use serde_json::{Value, json};

const PLAN: &[u8] =
    b"Plan.\n\n| Region | Lead |\n|---|---|\n| north | Ana |\n| south | Bo |\n\n- milk\n- eggs\n";

fn actor(id: u64) -> Actor {
    Actor {
        id,
        name: format!("device {id}"),
        is_agent: false,
    }
}

/// Run `commands` as one transaction, returning its id.
fn run(editor: &mut Editor, commands: Value) -> Option<NodeId> {
    let state = editor.state();
    let request = editing::request(
        &json!({"base_revision": state["revision"], "commands": commands}),
        person(5),
        2,
    )
    .unwrap();
    editor
        .execute(
            actor(person(5)),
            EditAuthority {
                actor: person(5),
                can_edit: true,
            },
            request,
        )
        .unwrap()
        .transaction
}

fn block_of(editor: &Editor, kind: &str) -> Value {
    editor.state()["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pair| pair[1]["block"] == kind)
        .unwrap()[0]
        .clone()
}

fn id(value: &Value) -> NodeId {
    serde_json::from_value(value.clone()).unwrap()
}

fn paragraph(text: &str) -> Value {
    json!([irondocuments::doc::Block::paragraph(text)])
}

/// An editor with both the table and the list promoted by one edit each.
fn promoted() -> Editor {
    let saved = Editor::open(PLAN, Some("plan.md"))
        .unwrap()
        .save("plan.adf")
        .unwrap();
    let mut editor = Editor::open(&saved, Some("plan.adf")).unwrap();
    let (table, list) = (block_of(&editor, "table"), block_of(&editor, "list"));
    run(
        &mut editor,
        json!([
            {"command": "edit_table_cell", "target": table, "row": 2, "column": 1, "blocks": paragraph("Bo Li")},
            {"command": "edit_list_item", "target": list, "item": 0, "blocks": paragraph("oat milk")}
        ]),
    );
    editor
}

/// The cell at `row`, `column` of the promoted table, from the state's
/// `children`.
fn cell(editor: &Editor, row: usize, column: usize) -> NodeId {
    let state = editor.state();
    let table = block_of(editor, "table");
    let entry = state["children"]
        .as_array()
        .expect("a promoted document lists child ids")
        .iter()
        .find(|entry| entry["block"] == table)
        .unwrap();
    id(&entry["rows"][row]["cells"][column])
}

#[test]
fn an_unpromoted_document_reports_the_state_it_always_did() {
    let editor = Editor::open(PLAN, Some("plan.md")).unwrap();
    assert!(editor.state().get("children").is_none());
}

#[test]
fn state_lists_the_ids_of_promoted_items_rows_and_cells() {
    let editor = promoted();
    let state = editor.state();
    let children = state["children"].as_array().unwrap();
    assert_eq!(children.len(), 2, "{children:?}");
    let table = &children[0];
    assert_eq!(table["block"], block_of(&editor, "table"));
    assert_eq!(table["rows"].as_array().unwrap().len(), 3);
    assert!(
        table["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["cells"].as_array().unwrap().len() == 2)
    );
    assert_eq!(children[1]["block"], block_of(&editor, "list"));
    assert_eq!(children[1]["items"].as_array().unwrap().len(), 2);

    // The paginated view lists the children of the blocks on its page.
    let page = editor.state_paginated(0, 0, 50);
    assert_eq!(page["children"].as_array().unwrap().len(), 2);
}

#[test]
fn a_cell_citation_verifies_drifts_and_survives_a_row_insert_above_it() {
    let mut editor = promoted();
    let bo = cell(&editor, 2, 1);
    let answer = editor.verify_node("Bo Li", bo, None).unwrap();
    assert_eq!(answer["status"], "matched", "{answer}");
    assert_eq!(answer["within"]["kind"], "table_cell");
    assert_eq!(
        (&answer["within"]["row"], &answer["within"]["column"]),
        (&json!(2), &json!(1))
    );
    assert_eq!(answer["within"]["block"], block_of(&editor, "table"));
    assert_eq!(
        answer["provenance"]["edited_since_promotion"], true,
        "{answer}"
    );
    assert_eq!(answer["provenance"]["promoted_text"], "Bo");
    assert_eq!(
        editor.verify_node("Ana", bo, None).unwrap()["status"],
        "drifted"
    );

    // A row inserted above moves the cell down; the citation still names it.
    let table = block_of(&editor, "table");
    run(
        &mut editor,
        json!([{"command": "insert_table_row", "target": table, "at": 1, "cells": [paragraph("east"), paragraph("Cy")]}]),
    );
    let answer = editor.verify_node("Bo Li", bo, None).unwrap();
    assert_eq!(answer["status"], "matched", "{answer}");
    assert_eq!(answer["within"]["row"], 3);
    assert_eq!(answer["moved"], true);

    // Its lineage is checked like a block's.
    let doc_id = editor.doc_id().expect("a saved document has a lineage");
    assert_eq!(
        editor.verify_node("Bo Li", bo, Some(&doc_id)).unwrap()["status"],
        "matched"
    );
    assert!(
        editor
            .verify_node("Bo Li", bo, Some(&"0".repeat(32)))
            .is_err()
    );
}

#[test]
fn a_deleted_row_deletes_its_cells_citations_and_a_restore_brings_them_back() {
    let mut editor = promoted();
    let bo = cell(&editor, 2, 1);
    let table = block_of(&editor, "table");
    let deleted = run(
        &mut editor,
        json!([{"command": "delete_table_row", "target": table, "row": 2}]),
    );
    let answer = editor.verify_node("Bo Li", bo, None).unwrap();
    assert_eq!(answer["status"], "deleted", "{answer}");
    assert!(answer["within"]["row"].is_null());

    run(
        &mut editor,
        json!([{"command": "undo", "transaction": deleted}]),
    );
    assert_eq!(
        editor.verify_node("Bo Li", bo, None).unwrap()["status"],
        "matched"
    );
}

#[test]
fn a_list_item_has_evidence_of_who_changed_it() {
    let editor = promoted();
    let state = editor.state();
    let item = id(&state["children"][1]["items"][0]);
    let evidence = editor.node_evidence(item).unwrap();
    assert_eq!(evidence["status"], "live", "{evidence}");
    assert_eq!(evidence["current_text"], "oat milk");
    assert_eq!(evidence["within"]["kind"], "list_item");
    assert_eq!(evidence["within"]["item"], 0);
    assert_eq!(evidence["edit_ops"], 1);
    assert_eq!(evidence["attribution"]["author_id"], person(5));
    assert_eq!(evidence["doc_id"], json!(editor.doc_id()));

    // The untouched item was promoted and not edited since.
    let eggs = id(&state["children"][1]["items"][1]);
    let answer = editor.verify_node("eggs", eggs, None).unwrap();
    assert_eq!(answer["status"], "matched");
    assert_eq!(answer["provenance"]["edited_since_promotion"], false);
}

#[test]
fn a_comment_on_a_cell_is_orphaned_when_its_row_is_deleted() {
    let mut editor = promoted();
    let (ana, bo) = (cell(&editor, 1, 1), cell(&editor, 2, 1));
    for (node, body) in [(ana, "Is Ana confirmed?"), (bo, "Bo's surname?")] {
        editor
            .add_comment(
                actor(person(9)),
                CommentAnchor::Block {
                    node,
                    char_range: None,
                },
                body,
                Vec::new(),
                None,
                false,
                3,
            )
            .unwrap();
    }
    let table = block_of(&editor, "table");
    run(
        &mut editor,
        json!([{"command": "delete_table_row", "target": table, "row": 2}]),
    );
    let status = |editor: &Editor, node: NodeId| {
        editor
            .comments()
            .into_iter()
            .find(|thread| {
                matches!(&thread.anchor, CommentAnchor::Block { node: anchored, .. } if *anchored == node)
            })
            .unwrap()
            .status
    };
    assert_eq!(status(&editor, ana), ThreadStatus::Open);
    assert_eq!(status(&editor, bo), ThreadStatus::Orphaned);

    // Deleting the whole table orphans the other one too.
    run(
        &mut editor,
        json!([{"command": "delete_block", "target": table}]),
    );
    assert_eq!(status(&editor, ana), ThreadStatus::Orphaned);
}

/// Two devices promote one table independently. A citation made on one names
/// its own promotion's cell; after the merge it still verifies, against the
/// same cell the other device's id names.
#[test]
fn a_citation_of_a_duplicate_promotion_names_the_merged_cell() {
    let base = Editor::open(PLAN, Some("plan.md"))
        .unwrap()
        .save("plan.adf")
        .unwrap();
    let edit = |device: u64, row: usize, text: &str| {
        let mut editor = Editor::open(&base, Some("plan.adf")).unwrap();
        let table = block_of(&editor, "table");
        let state = editor.state();
        let request = editing::request(
            &json!({"base_revision": state["revision"], "commands": [
                {"command": "edit_table_cell", "target": table, "row": row, "column": 1, "blocks": paragraph(text)}
            ]}),
            person(device),
            2,
        )
        .unwrap();
        editor
            .execute(
                actor(person(device)),
                EditAuthority {
                    actor: person(device),
                    can_edit: true,
                },
                request,
            )
            .unwrap();
        let bo = cell(&editor, 2, 1);
        (editor.save("plan.adf").unwrap(), bo)
    };
    let (here, _) = edit(5, 1, "Ana Diaz");
    let (there, their_bo) = edit(9, 2, "Bo Li");
    let (merged, _) = irondocuments::sync::merge_adf(&here, &there).unwrap();
    let editor = Editor::open(&merged, Some("plan.adf")).unwrap();
    let answer = editor.verify_node("Bo Li", their_bo, None).unwrap();
    assert_eq!(answer["status"], "matched", "{answer}");
    // The answer names the cell the merged state lists.
    assert_eq!(id(&answer["node"]), cell(&editor, 2, 1));
}
