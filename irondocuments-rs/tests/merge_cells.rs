// SPDX-License-Identifier: AGPL-3.0-or-later
//! Merged cells through the executor: creating and removing merges, what a
//! merge may discard, undo and redo, structural edits that move a merge, and
//! the saved and exported forms of all of it.

use irondocuments::command::{Command, EditAuthority, Transaction};
use irondocuments::document::Document;
use irondocuments::editing::{self, Editor};
use irondocuments::sheet::{Cell, Range, Sheet, Value, Workbook};
use irondocuments::sheet_edit::{Axis, Structure};

/// Sheet `Data`: a title, numbers down column A, and a styled empty cell at C1.
fn book() -> Workbook {
    let mut data = Sheet::new("Data");
    data.set(Cell::new(0, 0, Value::Text("Title".into())));
    for row in 1..5 {
        data.set(Cell::new(row, 0, Value::Number(row as f64)));
    }
    Workbook {
        styles: Default::default(),
        sheets: vec![data],
        defined_names: vec![],
        import_notes: Vec::new(),
        date_1904: false,
    }
}

/// A sheet with a merge already in place over A2:B3, and content around it.
/// The covered cell A3 is cleared, as a merge requires.
fn merged_book() -> Workbook {
    let mut wb = book();
    wb.sheets[0].clear(2, 0);
    wb.sheets[0].merges.push(Range::parse("A2:B3").unwrap());
    wb
}

fn authority() -> EditAuthority {
    EditAuthority {
        actor: editing::AGENT_ACTOR,
        can_edit: true,
    }
}

fn open(wb: &Workbook) -> Editor {
    Editor::open(&irondocuments::writer::xlsx(wb).unwrap(), Some("m.xlsx")).unwrap()
}

/// Run one transaction, refusing with the refusal's reason as the error.
fn attempt(
    editor: &mut Editor,
    commands: Vec<Command>,
) -> Result<irondocuments::command::ChangeSet, String> {
    let revision = serde_json::from_value(editor.state()["revision"].clone()).unwrap();
    editor
        .execute(
            editing::agent(),
            authority(),
            Transaction {
                idempotency_key: None,
                actor: editing::AGENT_ACTOR,
                base_revision: revision,
                coalesce: None,
                rationale: None,
                timestamp: 1,
                commands,
            },
        )
        .map_err(|refusal| refusal.because)
}

fn run(editor: &mut Editor, commands: Vec<Command>) -> irondocuments::command::ChangeSet {
    attempt(editor, commands).expect("the edit is accepted")
}

fn workbook_of(editor: &Editor) -> Workbook {
    serde_json::from_value(editor.state()["workbook"].clone()).unwrap()
}

fn reopen(bytes: &[u8], name: &str) -> Workbook {
    let document = Document::open_with_hint(bytes, Some(name)).unwrap();
    irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap()
}

fn range(reference: &str) -> Range {
    Range::parse(reference).unwrap()
}

fn merge(sheet: u32, reference: &str, discard: bool) -> Command {
    Command::MergeCells {
        sheet,
        range: range(reference),
        discard,
    }
}

fn unmerge(sheet: u32, reference: &str) -> Command {
    Command::UnmergeCells {
        restore_looks: Vec::new(),
        sheet,
        range: range(reference),
        restore: vec![],
    }
}

fn references(wb: &Workbook) -> Vec<String> {
    wb.sheets[0].merges.iter().map(Range::reference).collect()
}

fn undo(editor: &mut Editor, transaction: irondocuments::id::NodeId) {
    run(editor, vec![Command::Undo { transaction }]);
}

#[test]
fn merging_keeps_the_top_left_value_and_refuses_covered_content() {
    let mut wb = book();
    wb.sheets[0].set(Cell::new(0, 1, Value::Number(5.0)));
    let mut editor = open(&wb);
    let before = workbook_of(&editor);

    let refusal = attempt(&mut editor, vec![merge(0, "A1:B2", false)])
        .expect_err("B1 holds a value that the merge would discard");
    assert!(refusal.contains("B1"), "{refusal}");
    assert!(refusal.contains("discard"), "{refusal}");
    assert_eq!(workbook_of(&editor).sheets[0].cells, before.sheets[0].cells);
    assert!(workbook_of(&editor).sheets[0].merges.is_empty());

    run(&mut editor, vec![merge(0, "A1:B2", true)]);
    let live = workbook_of(&editor);
    assert_eq!(references(&live), ["A1:B2"]);
    assert!(live.sheets[0].cell(0, 1).is_none(), "B1 was discarded");
    assert_eq!(
        live.sheets[0].cell(0, 0).unwrap().value,
        Value::Text("Title".into()),
        "the top-left value is kept"
    );
}

#[test]
fn a_style_only_covered_cell_is_removed_silently_and_the_undo_gives_it_back() {
    let mut wb = book();
    let mut styled = Cell::new(0, 1, Value::Empty);
    styled.number_format = Some("0.00".into());
    wb.sheets[0].set(styled);
    let mut editor = open(&wb);
    let before = workbook_of(&editor);

    let receipt = run(&mut editor, vec![merge(0, "A1:B1", false)]);
    assert!(workbook_of(&editor).sheets[0].cell(0, 1).is_none());

    undo(&mut editor, receipt.transaction.unwrap());
    let restored = workbook_of(&editor);
    assert_eq!(restored.sheets[0].cells, before.sheets[0].cells);
    assert!(restored.sheets[0].merges.is_empty());
}

#[test]
fn undo_restores_discarded_cells_and_redo_merges_again() {
    let mut wb = book();
    wb.sheets[0].set(Cell::new(1, 1, Value::Text("gone".into())));
    let mut editor = open(&wb);
    let before = workbook_of(&editor);

    let merged = run(&mut editor, vec![merge(0, "A1:B2", true)]);
    assert_eq!(references(&workbook_of(&editor)), ["A1:B2"]);

    undo(&mut editor, merged.transaction.unwrap());
    let undone = workbook_of(&editor);
    assert_eq!(undone.sheets[0].cells, before.sheets[0].cells);
    assert!(undone.sheets[0].merges.is_empty());

    run(
        &mut editor,
        vec![Command::Redo {
            transaction: merged.transaction.unwrap(),
        }],
    );
    let redone = workbook_of(&editor);
    assert_eq!(references(&redone), ["A1:B2"]);
    assert!(redone.sheets[0].cell(1, 1).is_none());
}

#[test]
fn merges_that_overlap_are_degenerate_or_too_large_are_refused_without_a_change() {
    let mut editor = open(&book());
    run(&mut editor, vec![merge(0, "A1:B2", true)]);
    let settled = workbook_of(&editor);

    let overlapping = attempt(&mut editor, vec![merge(0, "A2:C3", false)]).unwrap_err();
    assert!(overlapping.contains("overlaps"), "{overlapping}");
    let single = attempt(&mut editor, vec![merge(0, "C3", false)]).unwrap_err();
    assert!(single.contains("at least two cells"), "{single}");
    let large = attempt(
        &mut editor,
        vec![Command::MergeCells {
            sheet: 0,
            range: Range {
                first_row: 10,
                first_column: 0,
                last_row: 999,
                last_column: 999,
            },
            discard: false,
        }],
    )
    .unwrap_err();
    assert!(large.contains("more cells"), "{large}");
    let reversed = attempt(
        &mut editor,
        vec![Command::MergeCells {
            sheet: 0,
            range: Range {
                first_row: 5,
                first_column: 0,
                last_row: 4,
                last_column: 1,
            },
            discard: false,
        }],
    )
    .unwrap_err();
    assert!(reversed.contains("top-left"), "{reversed}");
    let missing_sheet = attempt(&mut editor, vec![merge(3, "A5:B6", false)]).unwrap_err();
    assert!(missing_sheet.contains("no sheet"), "{missing_sheet}");

    assert_eq!(
        serde_json::to_value(workbook_of(&editor)).unwrap(),
        serde_json::to_value(settled).unwrap(),
        "refused merges change nothing"
    );
}

#[test]
fn unmerge_needs_an_exact_merge_and_its_undo_merges_again() {
    let mut editor = open(&book());
    let merged = run(&mut editor, vec![merge(0, "A1:B2", true)]);
    let merged_state = workbook_of(&editor);

    let refusal = attempt(&mut editor, vec![unmerge(0, "A1:B1")]).unwrap_err();
    assert!(
        refusal.contains("no merge covers exactly A1:B1"),
        "{refusal}"
    );

    let unmerged = run(&mut editor, vec![unmerge(0, "A1:B2")]);
    assert!(workbook_of(&editor).sheets[0].merges.is_empty());

    undo(&mut editor, unmerged.transaction.unwrap());
    assert_eq!(
        serde_json::to_value(workbook_of(&editor)).unwrap(),
        serde_json::to_value(merged_state).unwrap()
    );

    undo(&mut editor, merged.transaction.unwrap());
    assert!(workbook_of(&editor).sheets[0].merges.is_empty());
}

#[test]
fn merge_commands_read_from_agent_json_in_both_range_forms() {
    let text: Command = serde_json::from_value(serde_json::json!({
        "command": "merge_cells", "sheet": 0, "range": "A1:C1"
    }))
    .unwrap();
    assert!(matches!(
        text,
        Command::MergeCells { sheet: 0, discard: false, ref range, .. } if range.reference() == "A1:C1"
    ));

    let object: Command = serde_json::from_value(serde_json::json!({
        "command": "merge_cells", "sheet": 0, "discard": true,
        "range": {"first_row": 0, "first_column": 0, "last_row": 1, "last_column": 1}
    }))
    .unwrap();
    assert!(matches!(object, Command::MergeCells { discard: true, .. }));

    let unmerge: Command = serde_json::from_value(serde_json::json!({
        "command": "unmerge_cells", "sheet": 0, "range": "A1:B2"
    }))
    .unwrap();
    assert!(matches!(unmerge, Command::UnmergeCells { ref restore, .. } if restore.is_empty()));

    assert!(
        serde_json::from_value::<Command>(serde_json::json!({
            "command": "merge_cells", "sheet": 0, "range": "not a range"
        }))
        .is_err()
    );
}

#[test]
fn inserting_inside_a_merge_expands_it_and_the_undo_shrinks_it_back() {
    let mut editor = open(&merged_book());
    let before = workbook_of(&editor);
    let receipt = run(
        &mut editor,
        vec![Command::StructuralEdit {
            restore_looks: Vec::new(),
            sheet: 0,
            edit: Structure {
                axis: Axis::Row,
                delete: false,
                at: 2,
                count: 1,
            },
            restore: vec![],
            layout: None,
        }],
    );
    assert_eq!(references(&workbook_of(&editor)), ["A2:B4"]);

    undo(&mut editor, receipt.transaction.unwrap());
    let undone = workbook_of(&editor);
    assert_eq!(references(&undone), ["A2:B3"]);
    assert_eq!(undone.sheets[0].cells, before.sheets[0].cells);
}

#[test]
fn deleting_inside_a_merge_shrinks_it() {
    let mut editor = open(&merged_book());
    run(
        &mut editor,
        vec![Command::StructuralEdit {
            restore_looks: Vec::new(),
            sheet: 0,
            edit: Structure {
                axis: Axis::Row,
                delete: true,
                at: 2,
                count: 1,
            },
            restore: vec![],
            layout: None,
        }],
    );
    assert_eq!(references(&workbook_of(&editor)), ["A2:B2"]);
}

#[test]
fn deleting_a_whole_merge_removes_it_and_the_undo_restores_it() {
    let mut editor = open(&merged_book());
    let before = workbook_of(&editor);
    let receipt = run(
        &mut editor,
        vec![Command::StructuralEdit {
            restore_looks: Vec::new(),
            sheet: 0,
            edit: Structure {
                axis: Axis::Row,
                delete: true,
                at: 1,
                count: 2,
            },
            restore: vec![],
            layout: None,
        }],
    );
    assert!(workbook_of(&editor).sheets[0].merges.is_empty());

    undo(&mut editor, receipt.transaction.unwrap());
    let undone = workbook_of(&editor);
    assert_eq!(undone.sheets[0].merges, before.sheets[0].merges);
    assert_eq!(undone.sheets[0].cells, before.sheets[0].cells);
}

#[test]
fn deleting_the_top_of_a_merge_moves_its_anchor_and_the_undo_restores_the_range() {
    let mut editor = open(&merged_book());
    let before = workbook_of(&editor);
    let receipt = run(
        &mut editor,
        vec![Command::StructuralEdit {
            restore_looks: Vec::new(),
            sheet: 0,
            edit: Structure {
                axis: Axis::Row,
                delete: true,
                at: 0,
                count: 2,
            },
            restore: vec![],
            layout: None,
        }],
    );
    // The merge kept its bottom row, now the top row of the sheet.
    assert_eq!(references(&workbook_of(&editor)), ["A1:B1"]);

    undo(&mut editor, receipt.transaction.unwrap());
    let undone = workbook_of(&editor);
    assert_eq!(
        references(&undone),
        ["A2:B3"],
        "the merge is back where it was"
    );
    assert_eq!(undone.sheets[0].cells, before.sheets[0].cells);
}

#[test]
fn merges_survive_save_and_reopen_and_export_to_both_office_formats() {
    let mut editor = open(&book());
    run(&mut editor, vec![merge(0, "A1:B2", true)]);
    run(
        &mut editor,
        vec![Command::StructuralEdit {
            restore_looks: Vec::new(),
            sheet: 0,
            edit: Structure {
                axis: Axis::Row,
                delete: false,
                at: 1,
                count: 1,
            },
            restore: vec![],
            layout: None,
        }],
    );
    let live = workbook_of(&editor);
    assert_eq!(references(&live), ["A1:B3"]);

    let saved = editor.save("m.xlsx").unwrap();
    assert_eq!(references(&reopen(&saved, "m.adf")), ["A1:B3"]);

    let document = Document::open_with_hint(&saved, Some("m.adf")).unwrap();
    for ext in ["ods", "xlsx"] {
        let bytes = irondocuments::agent_ops::convert(&document, "m.adf", ext).unwrap();
        let exported = reopen(&bytes, &format!("out.{ext}"));
        assert_eq!(references(&exported), ["A1:B3"], "{ext} keeps the merge");
        assert_eq!(
            exported.sheets[0].cell(3, 0),
            live.sheets[0].cell(3, 0),
            "{ext}"
        );
    }
}

#[test]
fn a_merge_whose_top_left_cell_is_empty_exports_and_reopens() {
    let mut wb = book();
    wb.sheets[0].merges.push(range("C3:D4"));
    let bytes = irondocuments::writer::ods(&wb).unwrap();
    let reopened = reopen(&bytes, "empty-anchor.ods");
    assert_eq!(references(&reopened), ["C3:D4"]);
}

#[test]
fn a_redo_of_an_unmerge_in_the_middle_of_several_merges_works() {
    let mut editor = open(&book());
    run(&mut editor, vec![merge(0, "A1:B1", false)]);
    run(&mut editor, vec![merge(0, "A3:B3", true)]);
    run(&mut editor, vec![merge(0, "A5:B5", false)]);

    let unmerged = run(&mut editor, vec![unmerge(0, "A3:B3")]);
    assert_eq!(references(&workbook_of(&editor)), ["A1:B1", "A5:B5"]);

    undo(&mut editor, unmerged.transaction.unwrap());
    assert_eq!(
        references(&workbook_of(&editor)).len(),
        3,
        "the merge is back"
    );

    run(
        &mut editor,
        vec![Command::Redo {
            transaction: unmerged.transaction.unwrap(),
        }],
    );
    assert_eq!(references(&workbook_of(&editor)), ["A1:B1", "A5:B5"]);
}

#[test]
fn a_saved_undo_of_a_merge_history_replays_to_the_live_merges() {
    let mut editor = open(&merged_book());
    let deleted = run(
        &mut editor,
        vec![Command::StructuralEdit {
            restore_looks: Vec::new(),
            sheet: 0,
            edit: Structure {
                axis: Axis::Row,
                delete: true,
                at: 1,
                count: 2,
            },
            restore: vec![],
            layout: None,
        }],
    );
    undo(&mut editor, deleted.transaction.unwrap());
    let unmerged = run(&mut editor, vec![unmerge(0, "A2:B3")]);
    let live = workbook_of(&editor);
    assert!(live.sheets[0].merges.is_empty());

    let saved = editor.save("m.xlsx").unwrap();
    let reloaded = reopen(&saved, "m.adf");
    assert!(reloaded.sheets[0].merges.is_empty(), "the unmerge replays");
    assert_eq!(reloaded.sheets[0].cells, live.sheets[0].cells);

    // Undo the unmerge too: the merge is back in the saved file as well.
    let mut editor = Editor::open(&saved, Some("m.adf")).unwrap();
    undo(&mut editor, unmerged.transaction.unwrap());
    let again = workbook_of(&editor);
    assert_eq!(references(&again), ["A2:B3"]);
    let resaved = editor.save("m.adf").unwrap();
    assert_eq!(references(&reopen(&resaved, "m.adf")), ["A2:B3"]);
}

/// External validation against a real LibreOffice. Ignored by default: set
/// `IRON_LO_OUT` to a directory and run with `--ignored`. The files it writes
/// hold merges that cover styled cells, an empty top-left cell, and a merge
/// that a structural edit moved; open them with
/// `soffice --headless --convert-to html` and check the `colspan` and `rowspan`.
#[test]
#[ignore = "needs LibreOffice; writes files for it to open"]
fn writes_merged_workbooks_for_libreoffice() {
    let Ok(dir) = std::env::var("IRON_LO_OUT") else {
        return;
    };
    let mut wb = merged_book();
    wb.sheets[0].merges.push(range("C3:D4"));
    let mut styled = Cell::new(1, 2, Value::Empty);
    styled.number_format = Some("0.00".into());
    wb.sheets[0].set(styled);
    let mut editor = open(&wb);
    run(
        &mut editor,
        vec![Command::StructuralEdit {
            restore_looks: Vec::new(),
            sheet: 0,
            edit: Structure {
                axis: Axis::Row,
                delete: false,
                at: 2,
                count: 1,
            },
            restore: vec![],
            layout: None,
        }],
    );
    let saved = editor.save("m.xlsx").unwrap();
    let document = Document::open_with_hint(&saved, Some("m.adf")).unwrap();
    for (ext, name) in [("ods", "merged.ods"), ("xlsx", "merged.xlsx")] {
        let bytes = irondocuments::agent_ops::convert(&document, "m.adf", ext).unwrap();
        std::fs::write(std::path::Path::new(&dir).join(name), bytes).unwrap();
    }
}
