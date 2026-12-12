// SPDX-License-Identifier: AGPL-3.0-or-later
//! Table rows and cells as child nodes (phase 2 of
//! `docs/implementation/NESTED_IDENTITY.md`).
//!
//! A table is one node until something edits its rows or cells. The first such
//! edit promotes it: its rows become nodes under it and each row's cells nodes
//! under the row (`Change::InsertRow`, `Change::InsertCell`, ADF 1.23). Two
//! devices that edit different cells of one table, even in one row, merge with
//! both edits and no conflict. These run the product path: saved copies, the
//! transaction executor, and `sync::merge_adf`.

use irondocuments::adf::AdfDoc;
use irondocuments::command::EditAuthority;
use irondocuments::editing::{self, Editor};
use irondocuments::replica::person;
use irondocuments::sync::{ConflictKind, merge_adf};
use serde_json::{Value, json};

const PLAN: &[u8] = b"Plan.\n\n| Region | Lead |\n|---|---|\n| north | Ana |\n| south | Bo |\n";

fn base() -> Vec<u8> {
    Editor::open(PLAN, Some("plan.md"))
        .unwrap()
        .save("plan.adf")
        .unwrap()
}

fn run(
    editor: &mut Editor,
    actor: u64,
    commands: Value,
) -> Result<irondocuments::command::ChangeSet, irondocuments::command::Refusal> {
    let state = editor.state();
    let request = editing::request(
        &json!({"base_revision": state["revision"], "commands": commands}),
        actor,
        2,
    )
    .unwrap();
    editor.execute(
        irondocuments::adf::oplog::Actor {
            id: actor,
            name: format!("device {actor}"),
            is_agent: false,
        },
        EditAuthority {
            actor,
            can_edit: true,
        },
        request,
    )
}

fn apply(bytes: &[u8], actor: u64, commands: Value) -> Vec<u8> {
    let mut editor = Editor::open(bytes, Some("plan.adf")).unwrap();
    run(&mut editor, actor, commands).unwrap();
    editor.save("plan.adf").unwrap()
}

/// The table's node id and block, from an editor's state.
fn table_of(state: &Value) -> (Value, Value) {
    state["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| (pair[0].clone(), pair[1].clone()))
        .find(|(_, block)| block["block"] == "table")
        .expect("the document holds a table")
}

/// The table's node id and its cells' text, row by row.
fn table(bytes: &[u8]) -> (Value, Vec<Vec<String>>) {
    let (id, block) = table_of(&Editor::open(bytes, Some("plan.adf")).unwrap().state());
    let rows = block["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            row["cells"]
                .as_array()
                .unwrap()
                .iter()
                .map(|cell| {
                    let cell: irondocuments::doc::Cell =
                        serde_json::from_value(cell.clone()).unwrap();
                    let mut text = String::new();
                    for block in &cell.blocks {
                        irondocuments::doc::block_text_into(block, &mut text);
                    }
                    text.trim().to_string()
                })
                .collect()
        })
        .collect();
    (id, rows)
}

fn rows(bytes: &[u8]) -> Vec<Vec<String>> {
    table(bytes).1
}

fn cell(text: &str) -> Value {
    json!([irondocuments::doc::Block::paragraph(text)])
}

fn edit_cell(row: usize, column: usize, text: &str, bytes: &[u8]) -> Value {
    let (id, _) = table(bytes);
    json!([{"command": "edit_table_cell", "target": id, "row": row, "column": column, "blocks": cell(text)}])
}

fn minor(bytes: &[u8]) -> u16 {
    AdfDoc::open(bytes).unwrap().header().version_minor
}

fn strings(rows: &[&[&str]]) -> Vec<Vec<String>> {
    rows.iter()
        .map(|row| row.iter().map(|text| text.to_string()).collect())
        .collect()
}

#[test]
fn two_devices_editing_different_cells_of_one_row_merge_with_both() {
    let base = base();
    let here = apply(&base, person(5), edit_cell(1, 0, "north-east", &base));
    let there = apply(&base, person(9), edit_cell(1, 1, "Ana Diaz", &base));
    assert_eq!(minor(&here), irondocuments::adf::MINOR_WITH_TABLE_CELLS);

    let (merged, report) = merge_adf(&here, &there).unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    let expected = strings(&[
        &["Region", "Lead"],
        &["north-east", "Ana Diaz"],
        &["south", "Bo"],
    ]);
    assert_eq!(rows(&merged), expected);
    // Both promoted the table on their own and still name the same cells.
    let (other_way, _) = merge_adf(&there, &here).unwrap();
    assert_eq!(rows(&other_way), expected);
}

#[test]
fn edits_to_the_same_cell_still_conflict_and_name_the_cell() {
    let base = base();
    let here = apply(&base, person(5), edit_cell(2, 1, "Bea", &base));
    let there = apply(&base, person(9), edit_cell(2, 1, "Bob", &base));
    let (merged, report) = merge_adf(&here, &there).unwrap();
    assert_eq!(report.conflicts.len(), 1, "{:?}", report.conflicts);
    assert_eq!(report.conflicts[0].kind, ConflictKind::Block);
    assert!(
        report.conflicts[0].target.starts_with("table cell "),
        "{}",
        report.conflicts[0].target
    );
    let lead = &rows(&merged)[2][1];
    assert!(lead == "Bea" || lead == "Bob", "{lead}");
}

#[test]
fn concurrent_row_inserts_and_a_cell_edit_all_survive() {
    let base = base();
    let (id, _) = table(&base);
    let here = apply(
        &base,
        person(5),
        json!([{"command": "insert_table_row", "target": id, "at": 2, "cells": [cell("east"), cell("Cy")]}]),
    );
    let there = apply(
        &base,
        person(9),
        json!([
            {"command": "insert_table_row", "target": id, "at": 3, "cells": [cell("west"), cell("Di")]},
            {"command": "edit_table_cell", "target": id, "row": 1, "column": 1, "blocks": cell("Ana Diaz")}
        ]),
    );
    let (merged, report) = merge_adf(&here, &there).unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    assert_eq!(
        rows(&merged),
        strings(&[
            &["Region", "Lead"],
            &["north", "Ana Diaz"],
            &["east", "Cy"],
            &["south", "Bo"],
            &["west", "Di"],
        ])
    );
}

#[test]
fn a_row_delete_and_an_edit_in_another_row_both_apply() {
    let base = base();
    let (id, _) = table(&base);
    let here = apply(
        &base,
        person(5),
        json!([{"command": "delete_table_row", "target": id, "row": 2}]),
    );
    let there = apply(&base, person(9), edit_cell(1, 1, "Ana Diaz", &base));
    let (merged, report) = merge_adf(&here, &there).unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    assert_eq!(
        rows(&merged),
        strings(&[&["Region", "Lead"], &["north", "Ana Diaz"]])
    );
}

/// A client that sends the whole table still edits only the cells that
/// changed, so it merges with a device editing another cell.
#[test]
fn a_whole_table_replacement_is_made_as_cell_edits() {
    let base = base();
    let (id, mut block) = table_of(&Editor::open(&base, Some("plan.adf")).unwrap().state());
    block["rows"][2]["cells"][0]["blocks"] = cell("south-west");
    block["rows"]
        .as_array_mut()
        .unwrap()
        .push(json!({"cells": [{"blocks": cell("west")}, {"blocks": cell("Di")}]}));
    let here = apply(
        &base,
        person(5),
        json!([{"command": "replace_block", "target": id, "block": block}]),
    );
    let there = apply(&base, person(9), edit_cell(2, 1, "Bo Li", &base));
    let (merged, report) = merge_adf(&here, &there).unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    assert_eq!(
        rows(&merged),
        strings(&[
            &["Region", "Lead"],
            &["north", "Ana"],
            &["south-west", "Bo Li"],
            &["west", "Di"],
        ])
    );
}

#[test]
fn a_cell_edit_undoes_and_redoes_past_a_later_edit_to_another_cell() {
    let mut editor = Editor::open(&base(), Some("plan.adf")).unwrap();
    let saved = editor.save("plan.adf").unwrap();
    let mine = run(
        &mut editor,
        person(5),
        edit_cell(1, 0, "north-east", &saved),
    )
    .unwrap()
    .transaction
    .unwrap();
    let now = editor.save("plan.adf").unwrap();
    run(&mut editor, person(9), edit_cell(1, 1, "Ana Diaz", &now)).unwrap();

    run(
        &mut editor,
        person(5),
        json!([{"command": "undo", "transaction": mine}]),
    )
    .unwrap();
    assert_eq!(
        rows(&editor.save("plan.adf").unwrap())[1],
        ["north", "Ana Diaz"]
    );
    run(
        &mut editor,
        person(5),
        json!([{"command": "redo", "transaction": mine}]),
    )
    .unwrap();
    assert_eq!(
        rows(&editor.save("plan.adf").unwrap())[1],
        ["north-east", "Ana Diaz"]
    );
}

/// Deleting the header row takes the header count down with it, and its undo
/// puts both back.
#[test]
fn row_inserts_and_deletes_undo_with_the_header_count() {
    let mut editor = Editor::open(&base(), Some("plan.adf")).unwrap();
    let (id, _) = table(&editor.save("plan.adf").unwrap());
    let inserted = run(
        &mut editor,
        person(5),
        json!([{"command": "insert_table_row", "target": id, "at": 3, "cells": [cell("west"), cell("Di")]}]),
    )
    .unwrap()
    .transaction
    .unwrap();
    let deleted = run(
        &mut editor,
        person(5),
        json!([{"command": "delete_table_row", "target": id, "row": 0}]),
    )
    .unwrap()
    .transaction
    .unwrap();
    let (_, block) = table_of(&editor.state());
    assert_eq!(block["header_rows"], 0);
    assert_eq!(
        rows(&editor.save("plan.adf").unwrap()),
        strings(&[&["north", "Ana"], &["south", "Bo"], &["west", "Di"]])
    );
    for transaction in [deleted, inserted] {
        run(
            &mut editor,
            person(5),
            json!([{"command": "undo", "transaction": transaction}]),
        )
        .unwrap();
    }
    let (_, block) = table_of(&editor.state());
    assert_eq!(block["header_rows"], 1);
    assert_eq!(
        rows(&editor.save("plan.adf").unwrap()),
        strings(&[&["Region", "Lead"], &["north", "Ana"], &["south", "Bo"]])
    );
}

#[test]
fn table_attributes_change_and_undo_without_touching_cells() {
    let base = base();
    let (id, _) = table(&base);
    let mut editor = Editor::open(&base, Some("plan.adf")).unwrap();
    run(&mut editor, person(5), edit_cell(2, 1, "Bo Li", &base)).unwrap();
    let captioned = run(
        &mut editor,
        person(5),
        json!([{"command": "set_table_attributes", "target": id, "caption": "Leads by region", "header_rows": 1, "column_widths": [2.0, 1.0]}]),
    )
    .unwrap()
    .transaction
    .unwrap();
    let (_, block) = table_of(&editor.state());
    assert_eq!(block["caption"], "Leads by region");
    assert_eq!(block["column_widths"], json!([2.0, 1.0]));
    assert_eq!(
        rows(&editor.save("plan.adf").unwrap())[2],
        ["south", "Bo Li"]
    );

    run(
        &mut editor,
        person(5),
        json!([{"command": "undo", "transaction": captioned}]),
    )
    .unwrap();
    let (_, block) = table_of(&editor.state());
    assert!(block.get("caption").is_none_or(Value::is_null), "{block}");
    assert_eq!(
        rows(&editor.save("plan.adf").unwrap())[2],
        ["south", "Bo Li"]
    );

    let refused = run(
        &mut editor,
        person(5),
        json!([{"command": "set_table_attributes", "target": id, "header_rows": 9}]),
    )
    .unwrap_err();
    assert!(
        refused.because.contains("header_rows"),
        "{}",
        refused.because
    );
}

/// Tables cost nothing until their cells are edited; and a document whose
/// only promoted block is a list stays at the list minor.
#[test]
fn a_table_whose_cells_are_not_edited_stays_one_node() {
    let base = base();
    let (id, _) = table(&base);
    let captioned = apply(
        &base,
        person(5),
        json!([{"command": "set_table_attributes", "target": id, "caption": "Leads", "header_rows": 1}]),
    );
    assert!(minor(&captioned) < irondocuments::adf::MINOR_WITH_LIST_ITEMS);
    let log = AdfDoc::open(&captioned).unwrap().oplog().unwrap();
    assert!(!log.has_table_cells());

    let listed = Editor::open(b"- a\n- b\n", Some("l.md"))
        .unwrap()
        .save("l.adf")
        .unwrap();
    let state = Editor::open(&listed, Some("l.adf")).unwrap().state();
    let list = state["blocks"][0][0].clone();
    let edited = apply(
        &listed,
        person(5),
        json!([{"command": "edit_list_item", "target": list, "item": 0, "blocks": cell("A")}]),
    );
    assert_eq!(minor(&edited), irondocuments::adf::MINOR_WITH_LIST_ITEMS);
}

#[test]
fn compacting_a_promoted_table_keeps_its_cells() {
    let mut bytes = base();
    for (row, column, text) in [(1, 0, "north-east"), (1, 1, "Ana Diaz"), (2, 1, "Bo Li")] {
        let commands = edit_cell(row, column, text, &bytes);
        bytes = apply(&bytes, person(5), commands);
    }
    let (compacted, report) = irondocuments::compaction::compact(
        &bytes,
        irondocuments::compaction::Policy { keep_last: 1 },
    )
    .unwrap();
    assert!(report.changed, "{report:?}");
    assert_eq!(
        rows(&compacted),
        strings(&[
            &["Region", "Lead"],
            &["north-east", "Ana Diaz"],
            &["south", "Bo Li"],
        ])
    );
}
