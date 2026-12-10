// SPDX-License-Identifier: AGPL-3.0-or-later
//! `Command::SetStyle` (design stage S4, part 2, `docs/implementation/CELL_STYLES_DESIGN.md`):
//! a look given to a cell range or to whole rows or columns, its undo and redo,
//! and its refusals. Every check reopens the workbook from saved bytes, so a
//! look that survives only in memory fails here.

use irondocuments::cell_style::{Color, Font, Style, StyleScope};
use irondocuments::command::{Command, EditAuthority, Transaction};
use irondocuments::document::Document;
use irondocuments::editing::{self, Editor};
use irondocuments::id::NodeId;
use irondocuments::sheet::{Cell, Range, Sheet, Value, Workbook};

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

/// Sheet `Data`: a title in A1 and numbers down column A, with looks on the
/// title (bold), on row 3 (bold) and on one cell (B5, italic red).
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

fn try_run(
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
    try_run(editor, commands).expect("the edit is accepted")
}

fn undo(editor: &mut Editor, transaction: NodeId) {
    run(editor, vec![Command::Undo { transaction }]);
}

fn redo(editor: &mut Editor, transaction: NodeId) {
    run(editor, vec![Command::Redo { transaction }]);
}

fn cells(first_row: u32, first_column: u32, last_row: u32, last_column: u32) -> StyleScope {
    StyleScope::Cells {
        range: Range {
            first_row,
            first_column,
            last_row,
            last_column,
        },
    }
}

fn set_style(scope: StyleScope, look: Option<Style>) -> Command {
    Command::SetStyle {
        sheet: 0,
        scope,
        look,
        restore: None,
    }
}

/// The saved bytes of the editor, reopened as a workbook.
fn reopened(editor: &Editor) -> Workbook {
    let saved = editor.save("s.adf").unwrap();
    let document = Document::open_with_hint(&saved, Some("s.adf")).unwrap();
    irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap()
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

fn runs(wb: &Workbook) -> String {
    format!(
        "rows {:?} columns {:?}",
        wb.sheets[0].row_styles, wb.sheets[0].column_styles
    )
}

#[test]
fn a_range_look_is_visible_after_reopen_and_keeps_content() {
    let mut editor = open(&styled_book());
    run(
        &mut editor,
        vec![set_style(cells(0, 0, 2, 1), Some(bold()))],
    );
    let after = reopened(&editor);
    assert_eq!(
        after.sheets[0].cell(0, 0).unwrap().value,
        Value::Text("Title".into())
    );
    assert_eq!(after.effective_style(0, 0, 0), Some(bold()));
    // B2 did not exist: the change creates a style-only cell and shows its look.
    assert_eq!(after.effective_style(0, 1, 1), Some(bold()));
    assert!(after.sheets[0].cell(0, 1).unwrap().value.is_empty());
    // Outside the range nothing moved.
    assert_eq!(after.effective_style(0, 4, 1), Some(italic_red()));
    assert_eq!(
        after.effective_style(0, 3, 0),
        Some(Style::default()),
        "row 4 is outside the range"
    );
    assert_eq!(
        after.effective_style(0, 2, 0),
        Some(bold()),
        "row 3 keeps its own look"
    );
    assert_eq!(after.effective_style(0, 5, 0), Some(Style::default()));
}

#[test]
fn undo_and_redo_of_a_range_are_exact_after_reopen() {
    let mut editor = open(&styled_book());
    let before = snapshot(&reopened(&editor));

    // The range holds existing looks (A1 bold, row 3 bold, B5 italic red) and
    // absent cells, so the undo has to put back both kinds.
    let forward = run(
        &mut editor,
        vec![set_style(cells(0, 0, 4, 2), Some(italic_red()))],
    );
    let transaction = forward.transaction.unwrap();
    let applied = snapshot(&reopened(&editor));
    assert_ne!(applied, before);

    undo(&mut editor, transaction);
    assert_eq!(
        snapshot(&reopened(&editor)),
        before,
        "undo restores every look"
    );

    redo(&mut editor, transaction);
    assert_eq!(
        snapshot(&reopened(&editor)),
        applied,
        "redo repeats the change exactly"
    );
}

#[test]
fn a_default_look_removes_style_only_cells_and_undo_brings_them_back() {
    let mut editor = open(&styled_book());
    let before = snapshot(&reopened(&editor));
    // Reset A1 (content, bold) and B5 (content, italic red) to the default.
    let forward = run(&mut editor, vec![set_style(cells(0, 0, 0, 0), None)]);
    let after = reopened(&editor);
    assert_eq!(after.effective_style(0, 0, 0), Some(Style::default()));
    assert_eq!(
        after.sheets[0].cell(0, 0).unwrap().value,
        Value::Text("Title".into())
    );

    undo(&mut editor, forward.transaction.unwrap());
    assert_eq!(snapshot(&reopened(&editor)), before);
}

#[test]
fn a_row_look_replaces_the_run_and_its_undo_restores_the_runs_exactly() {
    let mut editor = open(&styled_book());
    let before_runs = runs(&reopened(&editor));
    let forward = run(
        &mut editor,
        vec![set_style(
            StyleScope::Rows { first: 1, last: 3 },
            Some(italic_red()),
        )],
    );
    let after = reopened(&editor);
    // B3 does not exist, so it shows the row's new look. A3 exists with no look
    // of its own, and an existing cell's own look wins over the row's.
    assert_eq!(after.effective_style(0, 2, 1), Some(italic_red()));
    assert_eq!(after.effective_style(0, 2, 0), Some(Style::default()));
    assert_eq!(after.effective_style(0, 5, 0), Some(Style::default()));

    undo(&mut editor, forward.transaction.unwrap());
    assert_eq!(
        runs(&reopened(&editor)),
        before_runs,
        "the runs are the same as before"
    );
}

#[test]
fn a_column_look_is_one_run_and_redo_matches_the_first_change() {
    let mut editor = open(&styled_book());
    let forward = run(
        &mut editor,
        vec![set_style(
            StyleScope::Columns { first: 1, last: 2 },
            Some(bold()),
        )],
    );
    let applied = runs(&reopened(&editor));
    assert!(
        applied.contains("columns [StyleRun { first: 1, last: 2"),
        "{applied}"
    );

    let transaction = forward.transaction.unwrap();
    undo(&mut editor, transaction);
    redo(&mut editor, transaction);
    assert_eq!(runs(&reopened(&editor)), applied);
}

#[test]
fn a_default_over_an_empty_cell_in_a_styled_row_is_refused_by_name() {
    let mut editor = open(&styled_book());
    // Row 3 (index 2) is bold. B3 is empty and inherits that look, so the
    // default needs an explicit cell, which this build does not store.
    let refused = try_run(&mut editor, vec![set_style(cells(2, 1, 2, 1), None)])
        .expect_err("the default is refused");
    assert!(refused.contains("B3"), "{refused}");
    assert!(refused.contains("explicit cell"), "{refused}");
}

#[test]
fn a_cell_scope_above_the_area_limit_is_refused_by_name() {
    let mut editor = open(&styled_book());
    let refused = try_run(
        &mut editor,
        vec![set_style(cells(0, 0, 999, 999), Some(bold()))],
    )
    .expect_err("a million cells are refused");
    assert!(refused.contains("1000000"), "{refused}");
    assert!(refused.contains("250000"), "{refused}");
}

#[test]
fn a_style_change_is_one_target_and_conflicts_with_a_later_cell_edit() {
    let mut editor = open(&styled_book());
    let forward = run(
        &mut editor,
        vec![set_style(cells(0, 0, 1, 1), Some(bold()))],
    );
    let transaction = forward.transaction.unwrap();
    run(
        &mut editor,
        vec![Command::SetCell {
            sheet: 0,
            cell: Cell::new(1, 1, Value::Number(7.0)),
        }],
    );
    // The later cell edit lies inside the styled range, so the older style
    // change cannot be undone past it, and the report names the later edit.
    let report = editor.history_conflicts(transaction).unwrap();
    assert!(!report.undoable);
    assert_eq!(report.conflicts.len(), 1);
    let attempt = try_run(&mut editor, vec![Command::Undo { transaction }]);
    assert!(
        attempt.is_err(),
        "the undo is refused while the later edit stands"
    );
    assert_eq!(reopened(&editor).effective_style(0, 0, 0), Some(bold()));
}

#[test]
fn a_structural_insert_after_a_style_change_undoes_and_redoes_exactly_after_reopen() {
    use irondocuments::sheet_edit::{Axis, Structure};
    let mut editor = open(&styled_book());
    let styled = run(
        &mut editor,
        vec![set_style(cells(4, 0, 4, 1), Some(bold()))],
    );
    let styled_snapshot = snapshot(&reopened(&editor));

    let inserted = run(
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
    // The row of A5:B5 moved down one, with its looks.
    let moved = reopened(&editor);
    assert_eq!(moved.effective_style(0, 5, 1), Some(bold()));
    assert_eq!(moved.effective_style(0, 4, 1), Some(Style::default()));

    undo(&mut editor, inserted.transaction.unwrap());
    assert_eq!(snapshot(&reopened(&editor)), styled_snapshot);
    undo(&mut editor, styled.transaction.unwrap());
    assert_ne!(snapshot(&reopened(&editor)), styled_snapshot);

    redo(&mut editor, styled.transaction.unwrap());
    assert_eq!(
        snapshot(&reopened(&editor)),
        styled_snapshot,
        "redo of the style change"
    );
    redo(&mut editor, inserted.transaction.unwrap());
    assert_eq!(
        snapshot(&reopened(&editor)),
        snapshot(&moved),
        "redo of the insert"
    );
}

#[test]
fn compaction_keeps_a_style_change_and_its_look() {
    use irondocuments::compaction::{Policy, compact};
    let mut editor = open(&styled_book());
    run(
        &mut editor,
        vec![set_style(cells(0, 1, 1, 1), Some(bold()))],
    );
    for value in 0..4 {
        run(
            &mut editor,
            vec![Command::SetCell {
                sheet: 0,
                cell: Cell::new(6, 0, Value::Number(value as f64)),
            }],
        );
    }
    let saved = editor.save("s.adf").unwrap();
    let (compacted, report) = compact(&saved, Policy { keep_last: 1 }).unwrap();
    assert!(report.changed, "{report:?}");
    let document = Document::open_with_hint(&compacted, Some("s.adf")).unwrap();
    let wb = irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap();
    assert_eq!(
        wb.effective_style(0, 0, 1),
        Some(bold()),
        "the folded look survives"
    );
    assert_eq!(
        wb.effective_style(0, 1, 1),
        Some(bold()),
        "so does the absent cell's look"
    );
    assert_eq!(wb.effective_style(0, 4, 1), Some(italic_red()));
}
