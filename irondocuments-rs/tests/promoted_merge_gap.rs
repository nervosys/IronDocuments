// SPDX-License-Identifier: AGPL-3.0-or-later
//! A copy edited by a build from before list and table nodes replaces a whole
//! list or table. Merged into a copy where that block is promoted, the
//! replacement's children are ignored, because a promoted block's children are
//! its child nodes. The merge must say so, as a conflict, rather than drop the
//! edit quietly. Later builds never write such a replacement: they change
//! children as child edits, and a numbering or caption change carries the
//! children unchanged, which must not be reported.

use irondocuments::adf::AdfDoc;
use irondocuments::adf::oplog::Change;
use irondocuments::command::EditAuthority;
use irondocuments::doc::Block;
use irondocuments::editing::{self, Editor};
use irondocuments::replica::person;
use irondocuments::sync::{ConflictKind, merge_adf};
use serde_json::{Value, json};

fn save(markdown: &[u8]) -> Vec<u8> {
    Editor::open(markdown, Some("d.md"))
        .unwrap()
        .save("d.adf")
        .unwrap()
}

fn apply(bytes: &[u8], actor: u64, commands: Value) -> Vec<u8> {
    let mut editor = Editor::open(bytes, Some("d.adf")).unwrap();
    let state = editor.state();
    let request = editing::request(
        &json!({"base_revision": state["revision"], "commands": commands}),
        actor,
        2,
    )
    .unwrap();
    editor
        .execute(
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
        .unwrap();
    editor.save("d.adf").unwrap()
}

/// The first block of `kind`, with its node id.
fn block(bytes: &[u8], kind: &str) -> (Value, Block) {
    let state = Editor::open(bytes, Some("d.adf")).unwrap().state();
    let pair = state["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pair| pair[1]["block"] == kind)
        .unwrap()
        .clone();
    (
        pair[0].clone(),
        serde_json::from_value(pair[1].clone()).unwrap(),
    )
}

/// What a build from before list and table nodes writes for any edit to a
/// list or table: one replacement of the whole block, appended to the file.
fn older_build_replaces(bytes: &[u8], kind: &str, edit: impl FnOnce(&mut Block)) -> Vec<u8> {
    let (id, mut content) = block(bytes, kind);
    edit(&mut content);
    let mut log = AdfDoc::open(bytes).unwrap().oplog().unwrap();
    let id: irondocuments::id::NodeId = serde_json::from_value(id).unwrap();
    log.push(
        irondocuments::editing::AGENT_ACTOR,
        2,
        Change::Replace {
            target: id,
            block: content,
        },
    );
    let mut out = bytes.to_vec();
    irondocuments::adf::write::append_ops(&mut out, &log, None);
    out
}

fn paragraph(text: &str) -> Value {
    json!([Block::paragraph(text)])
}

#[test]
fn an_older_whole_list_edit_overridden_by_item_nodes_is_reported() {
    let base = save(b"- milk\n- eggs\n");
    let (list, _) = block(&base, "list");
    let promoted = apply(
        &base,
        person(5),
        json!([{"command": "edit_list_item", "target": list, "item": 0, "blocks": paragraph("oat milk")}]),
    );
    let older = older_build_replaces(&base, "list", |block| {
        let Block::List(list) = block else { panic!() };
        list.items[1].blocks = vec![Block::paragraph("duck eggs")];
    });

    for (ours, theirs) in [(&promoted, &older), (&older, &promoted)] {
        let (_, report) = merge_adf(ours, theirs).unwrap();
        let overridden: Vec<_> = report
            .conflicts
            .iter()
            .filter(|conflict| conflict.rule.contains("older version"))
            .collect();
        assert_eq!(overridden.len(), 1, "{:?}", report.conflicts);
        assert_eq!(overridden[0].kind, ConflictKind::Block);
        assert!(
            overridden[0].target.starts_with("list "),
            "{:?}",
            overridden[0]
        );
        assert_eq!(
            overridden[0].overridden_actor,
            irondocuments::editing::AGENT_ACTOR
        );
    }
}

#[test]
fn an_older_whole_table_edit_overridden_by_cell_nodes_is_reported() {
    let base = save(b"| a | b |\n|---|---|\n| 1 | 2 |\n");
    let (table, _) = block(&base, "table");
    let promoted = apply(
        &base,
        person(5),
        json!([{"command": "edit_table_cell", "target": table, "row": 1, "column": 0, "blocks": paragraph("one")}]),
    );
    let older = older_build_replaces(&base, "table", |block| {
        let Block::Table(table) = block else { panic!() };
        table.rows[1].cells[1].blocks = vec![Block::paragraph("two")];
    });
    let (_, report) = merge_adf(&promoted, &older).unwrap();
    assert!(
        report
            .conflicts
            .iter()
            .any(|conflict| conflict.rule.contains("older version")
                && conflict.target.starts_with("table ")),
        "{:?}",
        report.conflicts
    );
}

/// A numbering change made on a copy where the list was never promoted carries
/// the items unchanged: merged with item edits, both apply and nothing is
/// reported.
#[test]
fn a_numbering_change_beside_item_edits_is_not_reported() {
    let base = save(b"- milk\n- eggs\n");
    let (list, _) = block(&base, "list");
    let promoted = apply(
        &base,
        person(5),
        json!([{"command": "edit_list_item", "target": list, "item": 1, "blocks": paragraph("duck eggs")}]),
    );
    let numbered = apply(
        &base,
        person(9),
        json!([{"command": "set_block_style", "target": list, "ordered": true}]),
    );
    let (merged, report) = merge_adf(&promoted, &numbered).unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    let (_, Block::List(list)) = block(&merged, "list") else {
        panic!()
    };
    assert!(list.ordered);
    let mut text = String::new();
    irondocuments::doc::block_text_into(&Block::List(list), &mut text);
    assert!(text.contains("duck eggs"), "{text}");
}

/// An older build's edit that a later build then promoted from, on the same
/// copy, is what the promotion started from: nothing was lost.
#[test]
fn an_older_edit_the_same_copy_then_promoted_is_not_reported() {
    let base = save(b"- milk\n- eggs\n");
    let older = older_build_replaces(&base, "list", |block| {
        let Block::List(list) = block else { panic!() };
        list.items[1].blocks = vec![Block::paragraph("duck eggs")];
    });
    let (list, _) = block(&older, "list");
    let then_promoted = apply(
        &older,
        person(5),
        json!([{"command": "edit_list_item", "target": list, "item": 0, "blocks": paragraph("oat milk")}]),
    );
    let (_, report) = merge_adf(&base, &then_promoted).unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
}
