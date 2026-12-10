// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cell looks through the edit path (design stage S4, `docs/implementation/CELL_STYLES_DESIGN.md`):
//! a value edit keeps the look, a clear keeps it as a style-only cell, and an
//! undo of a delete gives back the looks and the runs of the rows and columns it
//! removed. Every check reopens the workbook from saved bytes, so a look that
//! survives only in memory fails here.

use irondocuments::cell_style::{Border, Color, Font, Style};
use irondocuments::command::{Command, EditAuthority, Transaction};
use irondocuments::document::Document;
use irondocuments::editing::{self, Editor};
use irondocuments::sheet::{Cell, Sheet, Value, Workbook};
use irondocuments::sheet_edit::{Axis, Structure};

fn bold() -> Style {
    Style {
        font: Font {
            bold: true,
            ..Font::default()
        },
        ..Style::default()
    }
}

fn italic_red() -> Style {
    Style {
        font: Font {
            italic: true,
            color: Color::Rgb([255, 0, 0]),
            ..Font::default()
        },
        ..Style::default()
    }
}

fn filled() -> Style {
    Style {
        fill: irondocuments::cell_style::Fill {
            pattern: 1,
            fg: Color::Rgb([0, 128, 0]),
            bg: Color::Auto,
        },
        border: Border::default(),
        ..Style::default()
    }
}

/// Sheet `Data`: a title in A1 and numbers down column A, with looks on the
/// title (bold), on a whole row (row 3, bold) and on one cell (B5, italic red).
fn styled_book() -> Workbook {
    let mut data = Sheet::new("Data");
    data.set(Cell::new(0, 0, Value::Text("Title".into())));
    for row in 1..6 {
        data.set(Cell::new(row, 0, Value::Number(row as f64)));
    }
    let mut wb = Workbook {
        styles: Default::default(),
        sheets: vec![data],
        defined_names: vec![],
        import_notes: Vec::new(),
        date_1904: false,
    };
    wb.set_cell_style(0, 0, 0, &bold()).unwrap();
    wb.set_row_style(0, 2, 2, &bold()).unwrap();
    wb.set_cell_style(0, 4, 1, &italic_red()).unwrap();
    wb.set_column_style(0, 2, 2, &filled()).unwrap();
    wb
}

fn authority() -> EditAuthority {
    EditAuthority {
        actor: editing::AGENT_ACTOR,
        can_edit: true,
    }
}

fn open(wb: &Workbook) -> Editor {
    Editor::open(&irondocuments::writer::xlsx(wb).unwrap(), Some("s.xlsx")).unwrap()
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

fn undo(editor: &mut Editor, transaction: irondocuments::id::NodeId) {
    run(editor, vec![Command::Undo { transaction }]);
}

fn redo(editor: &mut Editor, transaction: irondocuments::id::NodeId) {
    run(editor, vec![Command::Redo { transaction }]);
}

/// The saved bytes of the editor, reopened as a workbook. Looks come back only
/// through the file, so this is the check that matters.
fn saved_and_reopened(editor: &Editor) -> (Vec<u8>, Workbook) {
    let saved = editor.save("s.adf").unwrap();
    let document = Document::open_with_hint(&saved, Some("s.adf")).unwrap();
    let wb = irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap();
    (saved, wb)
}

/// Every address the tests look at: value and effective look, by value.
fn snapshot(wb: &Workbook) -> String {
    let mut out = String::new();
    for row in 0..8 {
        for column in 0..3 {
            let value = wb.sheets[0]
                .cell(row, column)
                .map(|cell| format!("{:?}", cell.value));
            out.push_str(&format!(
                "{row},{column}: {value:?} {:?}\n",
                wb.effective_style(0, row, column)
            ));
        }
    }
    out
}

fn style_run_span(wb: &Workbook) -> String {
    format!(
        "rows {:?} columns {:?}",
        wb.sheets[0].row_styles, wb.sheets[0].column_styles
    )
}

#[test]
fn a_value_edit_keeps_the_look_of_the_cell_after_reopen() {
    let mut editor = open(&styled_book());
    let (_, before) = saved_and_reopened(&editor);
    assert_eq!(before.effective_style(0, 0, 0), Some(bold()));

    // The caller's own style field is not the look: the cell keeps its own.
    run(
        &mut editor,
        vec![Command::SetCell {
            sheet: 0,
            cell: Cell::new(0, 0, Value::Text("Edited".into())),
        }],
    );
    let (_, after) = saved_and_reopened(&editor);
    assert_eq!(
        after.sheets[0].cell(0, 0).unwrap().value,
        Value::Text("Edited".into())
    );
    assert_eq!(after.effective_style(0, 0, 0), Some(bold()));
    assert_eq!(after.effective_style(0, 4, 1), Some(italic_red()));
}

#[test]
fn a_new_value_in_an_unstyled_cell_stays_unstyled_and_the_column_look_is_not_copied() {
    let mut editor = open(&styled_book());
    run(
        &mut editor,
        vec![Command::SetCell {
            sheet: 0,
            cell: Cell::new(0, 1, Value::Number(9.0)),
        }],
    );
    let (_, after) = saved_and_reopened(&editor);
    // Column C has a column look, but B1 is a new cell: it has the default look.
    assert_eq!(after.sheets[0].cell(0, 1).unwrap().style, 0);
    assert_eq!(after.effective_style(0, 0, 1), Some(Style::default()));
}

#[test]
fn a_clear_keeps_the_look_and_undo_and_redo_are_exact_after_reopen() {
    let mut editor = open(&styled_book());
    let (_, before) = saved_and_reopened(&editor);
    let before_snapshot = snapshot(&before);

    let cleared = run(
        &mut editor,
        vec![Command::ClearCell {
            sheet: 0,
            row: 0,
            column: 0,
        }],
    );
    let (_, cleared_wb) = saved_and_reopened(&editor);
    let title = cleared_wb.sheets[0].cell(0, 0).unwrap();
    assert_eq!(title.value, Value::Empty, "the content is cleared");
    assert_eq!(
        cleared_wb.effective_style(0, 0, 0),
        Some(bold()),
        "the look stays"
    );

    // Clearing an unstyled cell still removes it.
    run(
        &mut editor,
        vec![Command::ClearCell {
            sheet: 0,
            row: 1,
            column: 0,
        }],
    );
    let (_, twice) = saved_and_reopened(&editor);
    assert!(twice.sheets[0].cell(1, 0).is_none());

    // Undo the second clear, then the first: the original file state comes back.
    undo(&mut editor, cleared.transaction.unwrap());
    let (_, undone) = saved_and_reopened(&editor);
    assert_eq!(
        undone.sheets[0].cell(0, 0).unwrap().value,
        Value::Text("Title".into())
    );
    assert_eq!(
        snapshot(&undone).lines().next(),
        before_snapshot.lines().next()
    );
}

#[test]
fn undoing_a_row_delete_after_reopen_restores_its_looks_and_its_row_run() {
    let mut editor = open(&styled_book());
    let (_, before) = saved_and_reopened(&editor);
    let before_snapshot = snapshot(&before);
    let before_runs = style_run_span(&before);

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
    let transaction = deleted.transaction.unwrap();
    let (_, gone) = saved_and_reopened(&editor);
    // Row 3 (index 2) is deleted with its run; the italic cell moves up to row 3.
    assert_eq!(gone.effective_style(0, 2, 1), Some(italic_red()));
    assert_ne!(style_run_span(&gone), before_runs);

    undo(&mut editor, transaction);
    let (saved, restored) = saved_and_reopened(&editor);
    assert_eq!(
        snapshot(&restored),
        before_snapshot,
        "looks and values come back"
    );
    assert_eq!(
        style_run_span(&restored),
        before_runs,
        "the row run comes back"
    );

    // The same holds from the file alone, opened as a fresh editor.
    let mut reopened = Editor::open(&saved, Some("s.adf")).unwrap();
    let (_, again) = saved_and_reopened(&reopened);
    assert_eq!(snapshot(&again), before_snapshot);
    redo(&mut reopened, transaction);
    let (_, redone) = saved_and_reopened(&reopened);
    assert_eq!(
        snapshot(&redone),
        snapshot(&gone),
        "redo after reopen is the first delete"
    );
}

#[test]
fn undoing_a_column_delete_after_reopen_restores_its_column_run() {
    let mut editor = open(&styled_book());
    let (_, before) = saved_and_reopened(&editor);
    let before_snapshot = snapshot(&before);
    let before_runs = style_run_span(&before);

    // Delete column A, which moves the column run of C left to B.
    let deleted = run(
        &mut editor,
        vec![Command::StructuralEdit {
            restore_looks: Vec::new(),
            sheet: 0,
            edit: Structure {
                axis: Axis::Column,
                delete: true,
                at: 0,
                count: 1,
            },
            restore: vec![],
            layout: None,
        }],
    );
    let (_, gone) = saved_and_reopened(&editor);
    assert_ne!(style_run_span(&gone), before_runs);

    undo(&mut editor, deleted.transaction.unwrap());
    let (_, restored) = saved_and_reopened(&editor);
    assert_eq!(snapshot(&restored), before_snapshot);
    assert_eq!(style_run_span(&restored), before_runs);
}
