// SPDX-License-Identifier: AGPL-3.0-or-later
//! Structural sheet edits through the executor: durable, undoable, and still a
//! workbook that Excel and LibreOffice formats can carry.

use irondocuments::adf::AdfWriter;
use irondocuments::command::{Command, EditAuthority, Transaction};
use irondocuments::doc::SemanticDoc;
use irondocuments::document::Document;
use irondocuments::editing::{self, Editor};
use irondocuments::sheet::{Cell, Sheet, Value, Workbook};
use irondocuments::sheet_edit::{Axis, Structure};

fn book() -> Workbook {
    let mut data = Sheet::new("Data");
    for (row, v) in [(0, 1.0), (1, 2.0), (2, 3.0)] {
        data.set(Cell::new(row, 0, Value::Number(v)));
    }
    data.set(Cell::computed(3, 0, "SUM(A1:A3)", Value::Number(6.0)));
    let mut other = Sheet::new("Other");
    other.set(Cell::computed(0, 0, "Data!A2*2", Value::Number(4.0)));
    Workbook {
        styles: Default::default(),
        sheets: vec![data, other],
        defined_names: vec![],
        import_notes: Vec::new(),
        date_1904: false,
    }
}

fn authority() -> EditAuthority {
    EditAuthority {
        actor: editing::AGENT_ACTOR,
        can_edit: true,
    }
}

fn run(editor: &mut Editor, commands: Vec<Command>) -> irondocuments::command::ChangeSet {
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
        .expect("the edit is accepted")
}

fn workbook_of(editor: &Editor) -> Workbook {
    serde_json::from_value(editor.state()["workbook"].clone()).unwrap()
}

fn reopen(bytes: &[u8], name: &str) -> Workbook {
    let document = Document::open_with_hint(bytes, Some(name)).unwrap();
    irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap()
}

fn formula(book: &Workbook, sheet: usize, row: u32) -> Option<String> {
    book.sheets[sheet]
        .cell(row, 0)
        .and_then(|c| c.formula.clone())
}

fn insert_row() -> Command {
    Command::StructuralEdit {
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
    }
}

#[test]
fn insert_moves_cells_and_formulas_and_survives_save_and_reopen() {
    let mut editor = Editor::open(
        &irondocuments::writer::xlsx(&book()).unwrap(),
        Some("b.xlsx"),
    )
    .unwrap();
    run(&mut editor, vec![insert_row()]);

    let live = workbook_of(&editor);
    assert_eq!(formula(&live, 0, 4).as_deref(), Some("SUM(A1:A4)"));
    assert_eq!(formula(&live, 1, 0).as_deref(), Some("Data!A3*2"));

    // The log is the truth: a saved ADF replays to the same workbook.
    let saved = editor.save("b.xlsx").unwrap();
    let reloaded = reopen(&saved, "b.adf");
    assert_eq!(formula(&reloaded, 0, 4).as_deref(), Some("SUM(A1:A4)"));
    assert_eq!(formula(&reloaded, 1, 0).as_deref(), Some("Data!A3*2"));
    assert!(
        reloaded.sheets[0].cell(1, 0).is_none(),
        "the new row is empty"
    );
    assert_eq!(
        reloaded.sheets[0].cell(2, 0).unwrap().value,
        Value::Number(2.0)
    );
}

#[test]
fn an_edited_workbook_still_exports_to_office_formats() {
    let mut editor = Editor::open(
        &irondocuments::writer::xlsx(&book()).unwrap(),
        Some("b.xlsx"),
    )
    .unwrap();
    run(&mut editor, vec![insert_row()]);
    // Export from the saved native file, the path a user actually takes.
    let saved = editor.save("b.xlsx").unwrap();
    let document = Document::open_with_hint(&saved, Some("b.adf")).unwrap();

    let xlsx_bytes = irondocuments::agent_ops::convert(&document, "b.adf", "xlsx").unwrap();
    let xlsx = reopen(&xlsx_bytes, "out.xlsx");
    assert_eq!(formula(&xlsx, 0, 4).as_deref(), Some("SUM(A1:A4)"));
    assert_eq!(formula(&xlsx, 1, 0).as_deref(), Some("Data!A3*2"));

    let ods_bytes = irondocuments::agent_ops::convert(&document, "b.adf", "ods").unwrap();
    let ods = reopen(&ods_bytes, "out.ods");
    assert_eq!(formula(&ods, 0, 4).as_deref(), Some("SUM(A1:A4)"));
    assert_eq!(formula(&ods, 1, 0).as_deref(), Some("Data!A3*2"));
    assert_eq!(ods.sheets[0].cell(2, 0).unwrap().value, Value::Number(2.0));
}

#[test]
fn undoing_a_delete_restores_cells_and_the_formulas_it_broke() {
    let mut editor = Editor::open(
        &irondocuments::writer::xlsx(&book()).unwrap(),
        Some("b.xlsx"),
    )
    .unwrap();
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
    let after = workbook_of(&editor);
    assert_eq!(
        formula(&after, 1, 0).as_deref(),
        Some("#REF!*2"),
        "Data!A2 was deleted"
    );
    assert_eq!(formula(&after, 0, 1).as_deref(), Some("SUM(A1:A1)"));

    run(
        &mut editor,
        vec![Command::Undo {
            transaction: receipt.transaction.unwrap(),
        }],
    );
    let restored = workbook_of(&editor);
    for sheet in 0..2 {
        assert_eq!(
            restored.sheets[sheet].cells, before.sheets[sheet].cells,
            "sheet {sheet} is back as it was"
        );
    }
}

#[test]
fn a_later_edit_blocks_undo_of_a_structural_edit() {
    let mut editor = Editor::open(
        &irondocuments::writer::xlsx(&book()).unwrap(),
        Some("b.xlsx"),
    )
    .unwrap();
    let receipt = run(&mut editor, vec![insert_row()]);
    run(
        &mut editor,
        vec![Command::SetCell {
            sheet: 1,
            cell: Cell::new(5, 5, Value::Number(1.0)),
        }],
    );
    let revision = serde_json::from_value(editor.state()["revision"].clone()).unwrap();
    let refusal = editor
        .execute(
            editing::agent(),
            authority(),
            Transaction {
                idempotency_key: None,
                actor: editing::AGENT_ACTOR,
                base_revision: revision,
                coalesce: None,
                rationale: None,
                timestamp: 2,
                commands: vec![Command::Undo {
                    transaction: receipt.transaction.unwrap(),
                }],
            },
        )
        .expect_err("undo would overwrite later work");
    assert!(
        refusal.because.contains("later edits"),
        "{}",
        refusal.because
    );
}

#[test]
fn out_of_bounds_edits_are_refused() {
    let mut editor = Editor::open(
        &irondocuments::writer::xlsx(&book()).unwrap(),
        Some("b.xlsx"),
    )
    .unwrap();
    let revision = serde_json::from_value(editor.state()["revision"].clone()).unwrap();
    for (at, count) in [(0, 0), (1_048_576, 1), (1, 1_048_576)] {
        let refusal = editor.execute(
            editing::agent(),
            authority(),
            Transaction {
                idempotency_key: None,
                actor: editing::AGENT_ACTOR,
                base_revision: revision,
                coalesce: None,
                rationale: None,
                timestamp: 1,
                commands: vec![Command::StructuralEdit {
                    restore_looks: Vec::new(),
                    sheet: 0,
                    edit: Structure {
                        axis: Axis::Row,
                        delete: false,
                        at,
                        count,
                    },
                    restore: vec![],
                    layout: None,
                }],
            },
        );
        assert!(refusal.is_err(), "at {at} count {count} must be refused");
    }
}

/// External validation against a real LibreOffice. Ignored by default: set
/// `IRON_LO_OUT` to a directory and run with `--ignored`, then open the files
/// with `soffice --headless --convert-to csv` and compare.
#[test]
#[ignore = "needs LibreOffice; writes files for it to open"]
fn writes_an_edited_workbook_for_libreoffice() {
    let Ok(dir) = std::env::var("IRON_LO_OUT") else {
        return;
    };
    let mut editor = Editor::open(
        &irondocuments::writer::xlsx(&book()).unwrap(),
        Some("b.xlsx"),
    )
    .unwrap();
    run(&mut editor, vec![insert_row()]);
    let saved = editor.save("b.xlsx").unwrap();
    let document = Document::open_with_hint(&saved, Some("b.adf")).unwrap();
    for (ext, name) in [("ods", "edited.ods"), ("xlsx", "edited.xlsx")] {
        let bytes = irondocuments::agent_ops::convert(&document, "b.adf", ext).unwrap();
        std::fs::write(std::path::Path::new(&dir).join(name), bytes).unwrap();
    }
}

#[test]
fn defined_names_survive_ods_export() {
    let mut wb = book();
    wb.defined_names.push(irondocuments::sheet::DefinedName {
        name: "Third".into(),
        refers_to: "Data!$A$3".into(),
        sheet: None,
    });
    wb.sheets[1].set(Cell::computed(1, 0, "Third*10", Value::Number(30.0)));
    let editor = Editor::open(&irondocuments::writer::xlsx(&wb).unwrap(), Some("n.xlsx")).unwrap();
    let saved = editor.save("n.xlsx").unwrap();
    let document = Document::open_with_hint(&saved, Some("n.adf")).unwrap();
    let ods = irondocuments::agent_ops::convert(&document, "n.adf", "ods").unwrap();
    let back = reopen(&ods, "n.ods");
    assert_eq!(back.defined_names.len(), 1);
    assert_eq!(back.defined_names[0].name, "Third");
    assert_eq!(back.defined_names[0].refers_to, "Data!$A$3");
    assert_eq!(formula(&back, 1, 1).as_deref(), Some("Third*10"));
    if let Ok(dir) = std::env::var("IRON_LO_OUT") {
        std::fs::write(std::path::Path::new(&dir).join("names.ods"), ods).unwrap();
    }
}

/// The book with row heights, hidden rows and columns, and column widths, so
/// that a delete has a layout to destroy.
fn laid_out_book() -> Workbook {
    let mut wb = book();
    wb.sheets[0].row_heights = vec![18.0, 0.0, 30.0, 0.0, 0.0, 12.5];
    wb.sheets[0].hidden_rows = vec![2, 1];
    wb.sheets[0].column_widths = vec![9.0, 4.0];
    wb.sheets[0].hidden_columns = vec![1];
    wb
}

/// A workbook as an ADF file, the form an editor opens natively.
fn adf(workbook: &Workbook) -> Vec<u8> {
    AdfWriter::new().write_workbook(workbook, &SemanticDoc::default(), "xlsx")
}

/// Every field a structural edit's layout covers, for one sheet.
fn assert_same_layout(after: &Sheet, before: &Sheet) {
    assert_eq!(after.cells, before.cells, "cells");
    assert_eq!(after.row_heights, before.row_heights, "row heights");
    assert_eq!(after.column_widths, before.column_widths, "column widths");
    assert_eq!(after.hidden_rows, before.hidden_rows, "hidden rows");
    assert_eq!(
        after.hidden_columns, before.hidden_columns,
        "hidden columns"
    );
    assert_eq!(after.frozen, before.frozen, "frozen pane");
}

fn delete(axis: Axis, at: u32, count: u32) -> Command {
    Command::StructuralEdit {
        restore_looks: Vec::new(),
        sheet: 0,
        edit: Structure {
            axis,
            delete: true,
            at,
            count,
        },
        restore: vec![],
        layout: None,
    }
}

#[test]
fn undoing_a_delete_restores_row_and_column_layout_exactly() {
    for (axis, at, count) in [
        (Axis::Row, 1, 2),
        (Axis::Column, 0, 1),
        (Axis::Column, 1, 3),
    ] {
        let mut editor = Editor::open(&adf(&laid_out_book()), Some("b.adf")).unwrap();
        let before = workbook_of(&editor);
        let receipt = run(&mut editor, vec![delete(axis, at, count)]);
        run(
            &mut editor,
            vec![Command::Undo {
                transaction: receipt.transaction.unwrap(),
            }],
        );
        assert_same_layout(&workbook_of(&editor).sheets[0], &before.sheets[0]);
    }
}

#[test]
fn undoing_a_delete_that_shrank_a_frozen_pane_restores_it_through_save() {
    let mut wb = laid_out_book();
    wb.sheets[0].frozen = Some((3, 1));
    let mut editor = Editor::open(&adf(&wb), Some("f.adf")).unwrap();
    let before = workbook_of(&editor);
    // Deleting rows 2 and 3 takes the frozen rows from three to one.
    let receipt = run(&mut editor, vec![delete(Axis::Row, 1, 2)]);
    assert_eq!(workbook_of(&editor).sheets[0].frozen, Some((1, 1)));
    run(
        &mut editor,
        vec![Command::Undo {
            transaction: receipt.transaction.unwrap(),
        }],
    );
    assert_same_layout(&workbook_of(&editor).sheets[0], &before.sheets[0]);

    let saved = editor.save("f.adf").unwrap();
    let reopened = reopen(&saved, "f.adf");
    assert_same_layout(&reopened.sheets[0], &before.sheets[0]);
    assert_eq!(reopened.sheets[0].frozen, Some((3, 1)));
}

#[test]
fn an_undone_delete_saves_and_reopens_with_its_layout() {
    let mut editor = Editor::open(&adf(&laid_out_book()), Some("b.adf")).unwrap();
    let before = workbook_of(&editor);
    let receipt = run(
        &mut editor,
        vec![delete(Axis::Row, 1, 2), delete(Axis::Column, 0, 1)],
    );
    run(
        &mut editor,
        vec![Command::Undo {
            transaction: receipt.transaction.unwrap(),
        }],
    );
    let saved = editor.save("b.adf").unwrap();
    let reopened = reopen(&saved, "b.adf");
    assert_same_layout(&reopened.sheets[0], &before.sheets[0]);
}

#[test]
fn redo_after_undo_reapplies_the_delete_and_undo_restores_again() {
    let mut editor = Editor::open(&adf(&laid_out_book()), Some("b.adf")).unwrap();
    let before = workbook_of(&editor);
    let receipt = run(&mut editor, vec![delete(Axis::Row, 1, 2)]);
    let deleted = workbook_of(&editor);
    let transaction = receipt.transaction.unwrap();

    run(&mut editor, vec![Command::Undo { transaction }]);
    assert_same_layout(&workbook_of(&editor).sheets[0], &before.sheets[0]);

    run(&mut editor, vec![Command::Redo { transaction }]);
    assert_same_layout(&workbook_of(&editor).sheets[0], &deleted.sheets[0]);

    run(&mut editor, vec![Command::Undo { transaction }]);
    let saved = editor.save("b.adf").unwrap();
    assert_same_layout(&reopen(&saved, "b.adf").sheets[0], &before.sheets[0]);
}

#[test]
fn a_file_whose_structural_operations_carry_no_layout_still_opens() {
    // An insert's undo carries no layout, so an insert-only history is the
    // operation shape that 1.5 files hold.
    let mut editor = Editor::open(&adf(&laid_out_book()), Some("b.adf")).unwrap();
    run(&mut editor, vec![insert_row()]);
    let live = workbook_of(&editor);
    let saved = editor.save("b.adf").unwrap();
    let reopened = reopen(&saved, "b.adf");
    assert_same_layout(&reopened.sheets[0], &live.sheets[0]);
    assert_eq!(
        reopened.sheets[0].row_heights,
        vec![18.0, 0.0, 0.0, 30.0, 0.0, 0.0, 12.5]
    );
}
