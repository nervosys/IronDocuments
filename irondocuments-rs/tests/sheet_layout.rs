// SPDX-License-Identifier: AGPL-3.0-or-later
//! Worksheets moved, hidden and shown, and row heights and column widths set
//! (ADF 1.17): refusals, undo and redo, the version stamp, the saved and
//! exported forms, and what the history says about them.

use irondocuments::adf::read::AdfDoc;
use irondocuments::command::{Command, EditAuthority, Transaction};
use irondocuments::document::Document;
use irondocuments::editing::{self, Editor};
use irondocuments::id::NodeId;
use irondocuments::sheet::{Cell, DefinedName, Sheet, Value, Workbook};
use irondocuments::sheet_edit::{Axis, SheetEdit};

fn book() -> Workbook {
    let mut data = Sheet::new("Data");
    data.set(Cell::new(0, 0, Value::Number(2.0)));
    let mut summary = Sheet::new("Summary");
    summary.set(Cell::computed(0, 0, "Data!A1*2", Value::Number(4.0)));
    let notes = Sheet::new("Notes");
    Workbook {
        styles: Default::default(),
        sheets: vec![data, summary, notes],
        defined_names: vec![DefinedName {
            name: "Local".into(),
            refers_to: "Summary!$A$1".into(),
            sheet: Some(1),
        }],
        import_notes: Vec::new(),
        date_1904: false,
    }
}

fn open() -> Editor {
    Editor::open(
        &irondocuments::writer::xlsx(&book()).unwrap(),
        Some("m.xlsx"),
    )
    .unwrap()
}

fn attempt(editor: &mut Editor, commands: Vec<Command>) -> Result<Option<NodeId>, String> {
    let revision = serde_json::from_value(editor.state()["revision"].clone()).unwrap();
    editor
        .execute(
            editing::agent(),
            EditAuthority {
                actor: editing::AGENT_ACTOR,
                can_edit: true,
            },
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
        .map(|changes| changes.transaction)
        .map_err(|refusal| refusal.because)
}

fn run(editor: &mut Editor, command: Command) -> NodeId {
    attempt(editor, vec![command])
        .expect("accepted")
        .expect("a transaction")
}

fn workbook_of(editor: &Editor) -> Workbook {
    serde_json::from_value(editor.state()["workbook"].clone()).unwrap()
}

fn names(wb: &Workbook) -> Vec<&str> {
    wb.sheets.iter().map(|sheet| sheet.name.as_str()).collect()
}

fn hidden(wb: &Workbook) -> Vec<bool> {
    wb.sheets.iter().map(|sheet| sheet.hidden).collect()
}

fn resize(sheet: u32, axis: Axis, at: u32, sizes: &[f64]) -> Command {
    Command::Resize {
        sheet,
        axis,
        at,
        sizes: sizes.to_vec(),
    }
}

fn laid_out() -> (Editor, [NodeId; 4]) {
    let mut editor = open();
    let moved = run(&mut editor, Command::MoveSheet { sheet: 1, to: 0 });
    let hid = run(
        &mut editor,
        Command::SetSheetHidden {
            sheet: 2,
            hidden: true,
        },
    );
    let tall = run(&mut editor, resize(0, Axis::Row, 1, &[30.0]));
    let wide = run(&mut editor, resize(0, Axis::Column, 2, &[24.0, 40.0]));
    (editor, [moved, hid, tall, wide])
}

fn check_laid_out(wb: &Workbook) {
    assert_eq!(names(wb), ["Summary", "Data", "Notes"]);
    assert_eq!(hidden(wb), [false, false, true]);
    assert_eq!(wb.sheets[0].row_heights, [0.0, 30.0]);
    assert_eq!(wb.sheets[0].column_widths, [0.0, 0.0, 24.0, 40.0]);
}

#[test]
fn the_four_edits_apply_and_each_undoes_and_redoes() {
    let (mut editor, ids) = laid_out();
    let after = workbook_of(&editor);
    check_laid_out(&after);
    assert_eq!(
        after.defined_names[0].sheet,
        Some(0),
        "a scoped name follows its sheet"
    );
    assert_eq!(
        after.sheets[0].cell(0, 0).unwrap().formula.as_deref(),
        Some("Data!A1*2")
    );

    for id in ids.iter().rev() {
        run(&mut editor, Command::Undo { transaction: *id });
    }
    let undone = workbook_of(&editor);
    assert_eq!(names(&undone), ["Data", "Summary", "Notes"]);
    assert_eq!(hidden(&undone), [false, false, false]);
    assert!(
        undone
            .sheets
            .iter()
            .all(|s| s.row_heights.is_empty() && s.column_widths.is_empty())
    );
    assert_eq!(undone.defined_names[0].sheet, Some(1));

    for id in ids {
        run(&mut editor, Command::Redo { transaction: id });
    }
    check_laid_out(&workbook_of(&editor));
}

#[test]
fn impossible_edits_are_refused_and_change_nothing() {
    let mut editor = open();
    let before = editor.state()["workbook"].clone();
    for (command, phrase) in [
        (
            Command::MoveSheet { sheet: 0, to: 0 },
            "already at that position",
        ),
        (Command::MoveSheet { sheet: 0, to: 3 }, "cannot move"),
        (
            Command::SetSheetHidden {
                sheet: 9,
                hidden: true,
            },
            "no sheet",
        ),
        (
            Command::SetSheetHidden {
                sheet: 0,
                hidden: false,
            },
            "already shown",
        ),
        (resize(0, Axis::Row, 0, &[500.0]), "409.5"),
        (resize(0, Axis::Column, 0, &[-1.0]), "255"),
        (resize(0, Axis::Column, 0, &[f64::NAN]), "255"),
        (resize(0, Axis::Column, 16_383, &[1.0, 1.0]), "bounds"),
        (resize(0, Axis::Row, 0, &[]), "1 to 16384"),
    ] {
        let refused = attempt(&mut editor, vec![command.clone()]).unwrap_err();
        assert!(refused.contains(phrase), "{command:?}: {refused}");
    }
    run(
        &mut editor,
        Command::SetSheetHidden {
            sheet: 0,
            hidden: true,
        },
    );
    run(
        &mut editor,
        Command::SetSheetHidden {
            sheet: 1,
            hidden: true,
        },
    );
    let refused = attempt(
        &mut editor,
        vec![Command::SetSheetHidden {
            sheet: 2,
            hidden: true,
        }],
    )
    .unwrap_err();
    assert!(refused.contains("at least one visible"), "{refused}");
    let delete = Command::RemoveSheet {
        sheet: 2,
        restore: None,
    };
    let refused = attempt(&mut editor, vec![delete]).unwrap_err();
    assert!(refused.contains("at least one visible"), "{refused}");
    run(
        &mut editor,
        Command::SetSheetHidden {
            sheet: 0,
            hidden: false,
        },
    );
    run(
        &mut editor,
        Command::SetSheetHidden {
            sheet: 1,
            hidden: false,
        },
    );
    assert_eq!(editor.state()["workbook"], before);
}

#[test]
fn only_a_file_that_holds_one_is_stamped_17_and_it_reopens_the_same() {
    let mut plain = open();
    run(
        &mut plain,
        Command::RenameSheet {
            sheet: 0,
            name: "Raw".into(),
            restore: None,
        },
    );
    let bytes = plain.save("m.adf").unwrap();
    assert_eq!(AdfDoc::open(&bytes).unwrap().header().version_minor, 14);

    let (editor, _) = laid_out();
    let bytes = editor.save("m.adf").unwrap();
    let adf = AdfDoc::open(&bytes).unwrap();
    assert_eq!(
        adf.header().version_minor,
        irondocuments::adf::MINOR_WITH_SHEET_LAYOUT
    );
    check_laid_out(&adf.workbook().unwrap());
    assert_eq!(
        adf.sheet(0).unwrap().name,
        "Summary",
        "one sheet reads in its new place"
    );
    check_laid_out(&workbook_of(&Editor::open(&bytes, Some("m.adf")).unwrap()));
}

#[test]
fn xlsx_and_ods_keep_the_order_the_hidden_sheet_and_the_sizes() {
    let (editor, _) = laid_out();
    let wb = workbook_of(&editor);
    for (bytes, name) in [
        (irondocuments::writer::xlsx(&wb).unwrap(), "m.xlsx"),
        (irondocuments::writer::ods(&wb).unwrap(), "m.ods"),
    ] {
        let document = Document::open_with_hint(&bytes, Some(name)).unwrap();
        let back = irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap();
        assert_eq!(names(&back), ["Summary", "Data", "Notes"], "{name}");
        assert_eq!(hidden(&back), [false, false, true], "{name}");
        let sheet = &back.sheets[0];
        assert!(
            (sheet.row_heights[1] - 30.0).abs() < 0.1,
            "{name}: {:?}",
            sheet.row_heights
        );
        // A column with no stated width must not come back as zero wide and hidden.
        assert!(
            sheet.hidden_columns.is_empty(),
            "{name}: {:?}",
            sheet.hidden_columns
        );
        assert!(
            (sheet.column_widths[2] - 24.0).abs() < 0.2,
            "{name}: {:?}",
            sheet.column_widths
        );
        assert!(
            (sheet.column_widths[3] - 40.0).abs() < 0.2,
            "{name}: {:?}",
            sheet.column_widths
        );
    }
}

/// The sheet operation as ADF 1.16 reads it. A 1.16 reader refuses a file when
/// the operation does not decode ("invalid sheet operation"), so none of the
/// 1.17 kinds may decode as one of these.
#[test]
fn a_116_reader_cannot_decode_any_of_the_new_kinds() {
    #[derive(serde::Deserialize)]
    #[serde(tag = "edit", rename_all = "snake_case")]
    #[allow(dead_code)]
    enum Before {
        Add { index: u32, sheet: Box<Sheet> },
        Remove { index: u32 },
        Rename { index: u32, name: String },
    }
    for edit in [
        SheetEdit::Move { index: 0, to: 1 },
        SheetEdit::SetHidden {
            index: 0,
            hidden: true,
        },
        SheetEdit::Resize {
            index: 0,
            axis: Axis::Row,
            at: 0,
            sizes: vec![20.0],
        },
    ] {
        let written = serde_json::to_string(&edit).unwrap();
        assert!(
            serde_json::from_str::<Before>(&written).is_err(),
            "{written}"
        );
    }
}

/// A workbook whose first sheet is hidden still writes and reads.
#[test]
fn a_hidden_first_sheet_exports() {
    let mut editor = open();
    run(
        &mut editor,
        Command::SetSheetHidden {
            sheet: 0,
            hidden: true,
        },
    );
    let wb = workbook_of(&editor);
    let bytes = irondocuments::writer::xlsx(&wb).unwrap();
    let document = Document::open_with_hint(&bytes, Some("m.xlsx")).unwrap();
    let back = irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap();
    assert_eq!(hidden(&back), [true, false, false]);
}
