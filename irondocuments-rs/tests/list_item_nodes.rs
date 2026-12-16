// SPDX-License-Identifier: AGPL-3.0-or-later
//! List items as child nodes (phase 1 of `docs/implementation/NESTED_IDENTITY.md`).
//!
//! A list is one node until something edits its items. The first such edit
//! promotes it: its items become nodes under it (`Change::InsertItem`, ADF 1.22),
//! and every later edit addresses an item. Two devices that edit different items
//! of one list, each promoting it without seeing the other, merge with both
//! edits and no conflict. These run the product path: saved copies, the
//! transaction executor, and `sync::merge_adf`.

use irondocuments::adf::AdfDoc;
use irondocuments::command::EditAuthority;
use irondocuments::editing::{self, Editor};
use irondocuments::replica::person;
use irondocuments::sync::{ConflictKind, merge_adf};
use serde_json::{Value, json};

const GROCERIES: &[u8] = b"Shopping.\n\n- milk\n- eggs\n- bread\n";

/// The saved document every device starts from.
fn base() -> Vec<u8> {
    Editor::open(GROCERIES, Some("list.md"))
        .unwrap()
        .save("list.adf")
        .unwrap()
}

/// Run `commands` as `actor` on `bytes`, which must apply, and save.
fn apply(bytes: &[u8], actor: u64, commands: Value) -> Vec<u8> {
    let mut editor = Editor::open(bytes, Some("list.adf")).unwrap();
    run(&mut editor, actor, commands).unwrap();
    editor.save("list.adf").unwrap()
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

/// The list's node id and its items' text, from a saved copy.
fn list(bytes: &[u8]) -> (Value, Vec<String>) {
    let state = Editor::open(bytes, Some("list.adf")).unwrap().state();
    let (id, block) = state["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| (pair[0].clone(), pair[1].clone()))
        .find(|(_, block)| block["block"] == "list")
        .expect("the document holds a list");
    let items = block["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            item["blocks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|block| {
                    let block: irondocuments::doc::Block =
                        serde_json::from_value(block.clone()).unwrap();
                    let mut text = String::new();
                    irondocuments::doc::block_text_into(&block, &mut text);
                    text.trim().to_string()
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    (id, items)
}

fn item(text: &str) -> Value {
    json!([irondocuments::doc::Block::paragraph(text)])
}

fn minor(bytes: &[u8]) -> u16 {
    AdfDoc::open(bytes).unwrap().header().version_minor
}

fn edit_item(index: usize, text: &str, bytes: &[u8]) -> Value {
    let (id, _) = list(bytes);
    json!([{"command": "edit_list_item", "target": id, "item": index, "blocks": item(text)}])
}

#[test]
fn two_devices_editing_different_items_of_one_list_merge_with_both() {
    let base = base();
    let here = apply(&base, person(5), edit_item(0, "oat milk", &base));
    let there = apply(&base, person(9), edit_item(2, "rye bread", &base));
    assert_eq!(minor(&here), irondocuments::adf::MINOR_WITH_LIST_ITEMS);

    let (merged, report) = merge_adf(&here, &there).unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    assert_eq!(list(&merged).1, ["oat milk", "eggs", "rye bread"]);
    // Both promoted the list on their own, and still name the same three items.
    let (other_way, _) = merge_adf(&there, &here).unwrap();
    assert_eq!(list(&other_way).1, list(&merged).1);
}

#[test]
fn concurrent_inserts_into_one_list_both_survive_where_they_were_made() {
    let base = base();
    let (id, _) = list(&base);
    let here = apply(
        &base,
        person(5),
        json!([{"command": "insert_list_item", "target": id, "at": 1, "blocks": item("butter")}]),
    );
    let there = apply(
        &base,
        person(9),
        json!([{"command": "insert_list_item", "target": id, "at": 3, "blocks": item("jam")}]),
    );
    let (merged, report) = merge_adf(&here, &there).unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    assert_eq!(list(&merged).1, ["milk", "butter", "eggs", "bread", "jam"]);
}

#[test]
fn a_delete_and_an_edit_of_different_items_both_apply() {
    let base = base();
    let (id, _) = list(&base);
    let here = apply(
        &base,
        person(5),
        json!([{"command": "delete_list_item", "target": id, "item": 1}]),
    );
    let there = apply(&base, person(9), edit_item(2, "rye bread", &base));
    let (merged, report) = merge_adf(&here, &there).unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    assert_eq!(list(&merged).1, ["milk", "rye bread"]);
}

#[test]
fn edits_to_the_same_item_still_conflict_and_name_the_item() {
    let base = base();
    let here = apply(&base, person(5), edit_item(1, "brown eggs", &base));
    let there = apply(&base, person(9), edit_item(1, "duck eggs", &base));
    let (merged, report) = merge_adf(&here, &there).unwrap();
    assert_eq!(report.conflicts.len(), 1, "{:?}", report.conflicts);
    assert_eq!(report.conflicts[0].kind, ConflictKind::Block);
    assert!(
        report.conflicts[0].target.starts_with("list item "),
        "{}",
        report.conflicts[0].target
    );
    let items = list(&merged).1;
    assert_eq!(items.len(), 3);
    assert!(
        items[1] == "brown eggs" || items[1] == "duck eggs",
        "{items:?}"
    );
}

/// A client that sends the whole list (the web editor does) still edits only
/// the items that changed, so it merges with a device editing another item.
#[test]
fn a_whole_list_replacement_is_made_as_item_edits() {
    let base = base();
    let (id, _) = list(&base);
    let state = Editor::open(&base, Some("list.adf")).unwrap().state();
    let mut block = state["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pair| pair[0] == id)
        .unwrap()[1]
        .clone();
    let items = block["items"].as_array_mut().unwrap();
    items[1]["blocks"] = item("brown eggs");
    items.push(json!({"blocks": item("coffee")}));
    let here = apply(
        &base,
        person(5),
        json!([{"command": "replace_block", "target": id, "block": block}]),
    );
    let there = apply(&base, person(9), edit_item(0, "oat milk", &base));
    let (merged, report) = merge_adf(&here, &there).unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    assert_eq!(
        list(&merged).1,
        ["oat milk", "brown eggs", "bread", "coffee"]
    );
}

#[test]
fn an_item_edit_undoes_and_redoes_without_touching_a_later_edit_to_another_item() {
    let mut editor = Editor::open(&base(), Some("list.adf")).unwrap();
    let saved = editor.save("list.adf").unwrap();
    let mine = run(&mut editor, person(5), edit_item(0, "oat milk", &saved))
        .unwrap()
        .transaction
        .unwrap();
    let now = editor.save("list.adf").unwrap();
    run(&mut editor, person(9), edit_item(2, "rye bread", &now)).unwrap();

    let undo = json!([{"command": "undo", "transaction": mine}]);
    run(&mut editor, person(5), undo).unwrap();
    let after_undo = editor.save("list.adf").unwrap();
    assert_eq!(list(&after_undo).1, ["milk", "eggs", "rye bread"]);

    run(
        &mut editor,
        person(5),
        json!([{"command": "redo", "transaction": mine}]),
    )
    .unwrap();
    assert_eq!(
        list(&editor.save("list.adf").unwrap()).1,
        ["oat milk", "eggs", "rye bread"]
    );
}

#[test]
fn inserting_and_deleting_items_undo_as_one_step_each() {
    let mut editor = Editor::open(&base(), Some("list.adf")).unwrap();
    let (id, _) = list(&editor.save("list.adf").unwrap());
    let inserted = run(
        &mut editor,
        person(5),
        json!([{"command": "insert_list_item", "target": id, "at": 0, "blocks": item("tea")}]),
    )
    .unwrap()
    .transaction
    .unwrap();
    let deleted = run(
        &mut editor,
        person(5),
        json!([{"command": "delete_list_item", "target": id, "item": 2}]),
    )
    .unwrap()
    .transaction
    .unwrap();
    assert_eq!(
        list(&editor.save("list.adf").unwrap()).1,
        ["tea", "milk", "bread"]
    );
    for transaction in [deleted, inserted] {
        run(
            &mut editor,
            person(5),
            json!([{"command": "undo", "transaction": transaction}]),
        )
        .unwrap();
    }
    assert_eq!(
        list(&editor.save("list.adf").unwrap()).1,
        ["milk", "eggs", "bread"]
    );
}

#[test]
fn numbering_a_promoted_list_keeps_its_items_and_undoes() {
    let base = base();
    let (id, _) = list(&base);
    let mut editor = Editor::open(&base, Some("list.adf")).unwrap();
    run(&mut editor, person(5), edit_item(1, "brown eggs", &base)).unwrap();
    let numbered = run(
        &mut editor,
        person(5),
        json!([{"command": "set_block_style", "target": id, "ordered": true, "start": 3}]),
    )
    .unwrap()
    .transaction
    .unwrap();
    let state = editor.state();
    let block = &state["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pair| pair[0] == id)
        .unwrap()[1];
    assert_eq!(
        (block["ordered"].clone(), block["start"].clone()),
        (json!(true), json!(3))
    );
    assert_eq!(
        list(&editor.save("list.adf").unwrap()).1,
        ["milk", "brown eggs", "bread"]
    );
    run(
        &mut editor,
        person(5),
        json!([{"command": "undo", "transaction": numbered}]),
    )
    .unwrap();
    let state = editor.state();
    let block = &state["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pair| pair[0] == id)
        .unwrap()[1];
    assert_eq!(block["ordered"], json!(false));
    assert_eq!(
        list(&editor.save("list.adf").unwrap()).1,
        ["milk", "brown eggs", "bread"]
    );
}

/// Lists cost nothing until their items are edited: other edits, and edits
/// to the list's numbering alone, keep it one node and the file's minor.
#[test]
fn a_list_whose_items_are_not_edited_stays_one_node() {
    let base = base();
    let (id, _) = list(&base);
    let state = Editor::open(&base, Some("list.adf")).unwrap().state();
    let paragraph = state["blocks"][0][0].clone();
    let edited = apply(
        &base,
        person(5),
        json!([
            {"command": "replace_block", "target": paragraph, "block": irondocuments::doc::Block::paragraph("Groceries.")},
            {"command": "set_block_style", "target": id, "ordered": true}
        ]),
    );
    assert!(minor(&edited) < irondocuments::adf::MINOR_WITH_LIST_ITEMS);
    let log = AdfDoc::open(&edited).unwrap().oplog().unwrap();
    assert!(!log.has_list_items());
}

/// Compaction keeps a promoted list's items, and its check that the compacted
/// file reads back the same passes.
#[test]
fn compacting_a_promoted_list_keeps_its_items() {
    let mut bytes = base();
    for (index, text) in [(0, "oat milk"), (1, "brown eggs"), (2, "rye bread")] {
        let commands = edit_item(index, text, &bytes);
        bytes = apply(&bytes, person(5), commands);
    }
    let (compacted, report) = irondocuments::compaction::compact(
        &bytes,
        irondocuments::compaction::Policy { keep_last: 1 },
    )
    .unwrap();
    assert!(report.changed, "{report:?}");
    assert_eq!(list(&compacted).1, ["oat milk", "brown eggs", "rye bread"]);
}
