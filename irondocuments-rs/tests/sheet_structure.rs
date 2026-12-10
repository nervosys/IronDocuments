// SPDX-License-Identifier: AGPL-3.0-or-later
//! Worksheets added, removed and renamed through the executor: Excel's name
//! rules, the formulas and defined names that follow a change, undo and redo,
//! the saved and exported forms, and replay of a log that mixes sheet edits
//! with cell edits.

use irondocuments::adf::oplog::{Actor, Change, OpLog};
use irondocuments::adf::read::{AdfDoc, replay_workbook};
use irondocuments::command::{Command, EditAuthority, Transaction, execute_with_workbook};
use irondocuments::document::Document;
use irondocuments::editing::{self, Editor};
use irondocuments::id::NodeId;
use irondocuments::sheet::{Cell, CellError, DefinedName, Range, Sheet, Value, Workbook};
use irondocuments::sheet_edit::{SheetEdit, SheetRestore};

/// Sheet `Data` (a title and three numbers) and sheet `Summary`, whose formulas
/// refer to `Data` in three spellings, plus a workbook name that refers to it.
fn book() -> Workbook {
    let mut data = Sheet::new("Data");
    data.set(Cell::new(0, 0, Value::Text("Title".into())));
    for row in 1..4 {
        data.set(Cell::new(row, 0, Value::Number(row as f64)));
    }
    let mut summary = Sheet::new("Summary");
    summary.set(Cell::computed(0, 0, "Data!A2*2", Value::Number(4.0)));
    summary.set(Cell::computed(1, 0, "'Data'!A3", Value::Number(3.0)));
    summary.set(Cell::computed(2, 0, "SUM(Data!A1:A4)", Value::Number(6.0)));
    summary.set(Cell::computed(3, 0, "A1+1", Value::Number(1.0)));
    Workbook {
        styles: Default::default(),
        sheets: vec![data, summary],
        defined_names: vec![DefinedName {
            name: "Rate".into(),
            refers_to: "Data!$A$2".into(),
            sheet: None,
        }],
        import_notes: Vec::new(),
        date_1904: false,
    }
}

/// A sheet with a merge, a column width, a hidden row and a formula, so an undo
/// of its removal has every part of a sheet to put back.
fn rich_book() -> Workbook {
    let mut wb = book();
    wb.sheets[0].set(Cell::new(0, 1, Value::Number(7.0)));
    wb.sheets[0].merges.push(Range::parse("B1:C1").unwrap());
    wb.sheets[0].column_widths = vec![12.0, 9.5];
    wb.sheets[0].hidden_rows = vec![2];
    wb.sheets[0].frozen = Some((1, 0));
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

/// The workbook as JSON, which compares every field the model keeps.
fn state(editor: &Editor) -> serde_json::Value {
    editor.state()["workbook"].clone()
}

fn reopen(bytes: &[u8], name: &str) -> Workbook {
    let document = Document::open_with_hint(bytes, Some(name)).unwrap();
    irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap()
}

fn names(wb: &Workbook) -> Vec<String> {
    wb.sheets.iter().map(|sheet| sheet.name.clone()).collect()
}

/// The formulas on a sheet, in reading order.
fn formulas(sheet: &Sheet) -> Vec<String> {
    sheet
        .formulas()
        .filter_map(|cell| cell.formula.clone())
        .collect()
}

fn add(name: &str, index: Option<u32>) -> Command {
    Command::AddSheet {
        name: name.into(),
        index,
        restore: None,
    }
}

fn rename(sheet: u32, name: &str) -> Command {
    Command::RenameSheet {
        sheet,
        name: name.into(),
        restore: None,
    }
}

fn remove(sheet: u32) -> Command {
    Command::RemoveSheet {
        sheet,
        restore: None,
    }
}

fn undo(editor: &mut Editor, transaction: NodeId) {
    run(editor, vec![Command::Undo { transaction }]);
}

fn redo(editor: &mut Editor, transaction: NodeId) {
    run(editor, vec![Command::Redo { transaction }]);
}

#[test]
fn adding_a_sheet_appends_or_inserts_and_leaves_references_by_name() {
    let mut editor = open(&book());
    let receipt = run(&mut editor, vec![add("Notes", None)]);
    assert!(receipt.transaction.is_some());
    assert_eq!(names(&workbook_of(&editor)), ["Data", "Summary", "Notes"]);

    run(&mut editor, vec![add("Front", Some(0))]);
    let live = workbook_of(&editor);
    assert_eq!(names(&live), ["Front", "Data", "Summary", "Notes"]);
    assert_eq!(
        formulas(&live.sheets[2]),
        ["Data!A2*2", "'Data'!A3", "SUM(Data!A1:A4)", "A1+1"],
        "a reference names its sheet, so an insert before it changes nothing"
    );
}

#[test]
fn renaming_rewrites_qualified_references_and_defined_names() {
    let mut editor = open(&book());
    run(&mut editor, vec![rename(0, "Q1 Sales")]);
    let live = workbook_of(&editor);
    assert_eq!(names(&live), ["Q1 Sales", "Summary"]);
    assert_eq!(
        formulas(&live.sheets[1]),
        [
            "'Q1 Sales'!A2*2",
            "'Q1 Sales'!A3",
            "SUM('Q1 Sales'!A1:A4)",
            "A1+1"
        ]
    );
    assert_eq!(live.defined_names[0].refers_to, "'Q1 Sales'!$A$2");
}

#[test]
fn removing_a_sheet_makes_references_to_it_ref_errors() {
    let mut editor = open(&book());
    run(&mut editor, vec![remove(0)]);
    let live = workbook_of(&editor);
    assert_eq!(names(&live), ["Summary"]);
    assert_eq!(
        formulas(&live.sheets[0]),
        ["#REF!*2", "#REF!", "SUM(#REF!)", "A1+1"]
    );
    assert_eq!(live.defined_names[0].refers_to, "#REF!");

    run(&mut editor, vec![Command::Recalculate]);
    let live = workbook_of(&editor);
    assert_eq!(
        live.sheets[0].cell(0, 0).unwrap().value,
        Value::Error(CellError::Ref),
        "the formula now computes #REF!"
    );
}

#[test]
fn a_removed_sheet_takes_its_scoped_names_and_later_scopes_move_up() {
    let mut wb = book();
    wb.defined_names.push(DefinedName {
        name: "Local".into(),
        refers_to: "Summary!$A$1".into(),
        sheet: Some(1),
    });
    wb.defined_names.push(DefinedName {
        name: "Gone".into(),
        refers_to: "Data!$A$1".into(),
        sheet: Some(0),
    });
    let mut editor = open(&wb);
    assert_eq!(workbook_of(&editor).defined_names.len(), 3);

    run(&mut editor, vec![remove(0)]);
    let live = workbook_of(&editor);
    let scoped: Vec<(String, Option<u32>)> = live
        .defined_names
        .iter()
        .map(|dn| (dn.name.clone(), dn.sheet))
        .collect();
    assert_eq!(
        scoped,
        [("Rate".to_string(), None), ("Local".to_string(), Some(0))],
        "the name scoped to Data is gone; the one scoped to Summary now names index 0"
    );
}

#[test]
fn refused_names_and_positions_leave_the_workbook_unchanged() {
    let mut editor = open(&book());
    let before = state(&editor);
    let cases = [
        (add("data", None), "already named"),
        (add("", None), "empty"),
        (add("A/B", None), "cannot hold"),
        (add("Ledger?", None), "cannot hold"),
        (add("History", None), "reserved"),
        (add("'Quoted", None), "apostrophe"),
        (add(&"x".repeat(32), None), "longer than 31"),
        (add("Ok", Some(9)), "position 9"),
        (rename(0, "Summary"), "already named"),
        (rename(1, "DATA"), "already named"),
        (rename(0, "Data"), "already named"),
        (remove(7), "no sheet at index 7"),
    ];
    for (command, reason) in cases {
        let refusal = attempt(&mut editor, vec![command]).expect_err("the edit is refused");
        assert!(
            refusal.contains(reason),
            "{refusal} should mention {reason}"
        );
        assert_eq!(state(&editor), before, "a refusal changes nothing");
    }
}

#[test]
fn a_workbook_keeps_at_least_one_sheet() {
    let mut editor = open(&book());
    run(&mut editor, vec![remove(0)]);
    let refusal = attempt(&mut editor, vec![remove(0)]).expect_err("the last sheet stays");
    assert!(refusal.contains("at least one sheet"), "{refusal}");
    assert_eq!(names(&workbook_of(&editor)), ["Summary"]);
}

#[test]
fn a_transaction_with_a_refused_sheet_edit_applies_none_of_it() {
    let mut editor = open(&book());
    let before = state(&editor);
    let refusal = attempt(&mut editor, vec![add("Notes", None), add("Notes", None)])
        .expect_err("the second add repeats the first name");
    assert!(refusal.contains("already named"), "{refusal}");
    assert_eq!(state(&editor), before);
}

#[test]
fn a_cell_batch_sees_staged_clears_and_preserves_undo() {
    let mut editor = open(&book());
    let before = editor.state();
    let clear = Command::ClearCell {
        sheet: 0,
        row: 1,
        column: 0,
    };
    let set = Command::SetCell {
        sheet: 1,
        cell: Cell::new(4, 0, Value::Number(12.0)),
    };

    let refusal = attempt(&mut editor, vec![clear.clone(), set.clone(), clear.clone()])
        .expect_err("the second clear sees the cell as absent");
    assert!(
        refusal.contains("cell to clear does not exist"),
        "{refusal}"
    );
    assert_eq!(editor.state(), before);

    let edit = run(&mut editor, vec![clear, set]);
    assert_eq!(edit.changed_cells, [(0, 1, 0), (1, 4, 0)]);
    let edited = workbook_of(&editor);
    assert!(edited.sheets[0].cell(1, 0).is_none());
    assert_eq!(
        edited.sheets[1].cell(4, 0).unwrap().value,
        Value::Number(12.0),
    );

    let after = state(&editor);
    let transaction = edit.transaction.unwrap();
    undo(&mut editor, transaction);
    assert_eq!(state(&editor), before["workbook"]);
    redo(&mut editor, transaction);
    assert_eq!(state(&editor), after);
}

#[test]
fn undo_and_redo_restore_each_sheet_edit_exactly() {
    let mut editor = open(&rich_book());
    let original = state(&editor);

    let added = run(&mut editor, vec![add("Notes", Some(1))])
        .transaction
        .unwrap();
    let with_notes = state(&editor);
    undo(&mut editor, added);
    assert_eq!(state(&editor), original, "undo of an add removes the sheet");
    redo(&mut editor, added);
    assert_eq!(state(&editor), with_notes, "redo of an add puts it back");

    let renamed = run(&mut editor, vec![rename(0, "Q1 Sales")])
        .transaction
        .unwrap();
    let after_rename = state(&editor);
    undo(&mut editor, renamed);
    assert_eq!(
        state(&editor),
        with_notes,
        "undo of a rename restores every formula"
    );
    redo(&mut editor, renamed);
    assert_eq!(state(&editor), after_rename);
}

#[test]
fn undo_of_a_removal_brings_back_cells_merges_layout_and_references() {
    let mut editor = open(&rich_book());
    let original = state(&editor);
    let removed = run(&mut editor, vec![remove(0)]).transaction.unwrap();
    assert_eq!(names(&workbook_of(&editor)), ["Summary"]);

    undo(&mut editor, removed);
    assert_eq!(
        state(&editor),
        original,
        "the sheet comes back with its merges, widths, hidden rows and frozen pane, and Summary's formulas name Data again"
    );
    let live = workbook_of(&editor);
    assert_eq!(live.sheets[0].merges, [Range::parse("B1:C1").unwrap()]);

    redo(&mut editor, removed);
    assert_eq!(names(&workbook_of(&editor)), ["Summary"]);
}

#[test]
fn an_undo_of_a_removal_checks_later_work_on_the_sheet() {
    let mut editor = open(&book());
    let removed = run(&mut editor, vec![remove(0)]).transaction.unwrap();
    run(&mut editor, vec![add("Later", None)]);
    let refusal = attempt(
        &mut editor,
        vec![Command::Undo {
            transaction: removed,
        }],
    )
    .expect_err("later sheet work overlaps the undo");
    assert!(!refusal.is_empty());
    assert_eq!(names(&workbook_of(&editor)), ["Summary", "Later"]);
}

#[test]
fn the_saved_file_reopens_with_the_same_sheets_and_formulas() {
    let mut editor = open(&book());
    run(&mut editor, vec![rename(0, "Q1 Sales")]);
    run(&mut editor, vec![add("Notes", None)]);
    run(
        &mut editor,
        vec![Command::SetCell {
            sheet: 2,
            cell: Cell::new(0, 0, Value::Text("memo".into())),
        }],
    );
    run(&mut editor, vec![remove(1)]);
    let live = workbook_of(&editor);

    let saved = editor.save("m.adf").unwrap();
    let minor = AdfDoc::open(&saved).unwrap().header().version_minor;
    assert_eq!(minor, 14, "a file holding a sheet edit is stamped minor 14");
    let reopened = reopen(&saved, "m.adf");
    assert_eq!(names(&reopened), names(&live));
    assert_eq!(
        serde_json::to_value(&reopened).unwrap(),
        serde_json::to_value(&live).unwrap()
    );
}

#[test]
fn a_file_without_sheet_edits_keeps_its_minor() {
    let mut editor = open(&book());
    run(
        &mut editor,
        vec![Command::SetCell {
            sheet: 1,
            cell: Cell::new(9, 0, Value::Number(9.0)),
        }],
    );
    let saved = editor.save("m.adf").unwrap();
    assert_eq!(AdfDoc::open(&saved).unwrap().header().version_minor, 8);
}

#[test]
fn exports_carry_the_renamed_names_and_rewritten_formulas() {
    let mut editor = open(&book());
    run(&mut editor, vec![rename(0, "Q1 Sales"), add("Notes", None)]);
    let live = workbook_of(&editor);

    let xlsx = irondocuments::writer::xlsx(&live).unwrap();
    let from_xlsx = reopen(&xlsx, "m.xlsx");
    assert_eq!(names(&from_xlsx), ["Q1 Sales", "Summary", "Notes"]);
    assert_eq!(formulas(&from_xlsx.sheets[1])[0], "'Q1 Sales'!A2*2");

    let ods = irondocuments::writer::ods(&live).unwrap();
    let from_ods = reopen(&ods, "m.ods");
    assert_eq!(names(&from_ods), ["Q1 Sales", "Summary", "Notes"]);
    assert_eq!(formulas(&from_ods.sheets[1])[0], "'Q1 Sales'!A2*2");
}

#[test]
fn replay_matches_the_session_when_sheet_edits_interleave_with_cell_edits() {
    let mut editor = open(&book());
    let set = |sheet: u32, row: u32, value: f64| Command::SetCell {
        sheet,
        cell: Cell::new(row, 5, Value::Number(value)),
    };
    run(&mut editor, vec![set(0, 9, 1.0)]);
    run(&mut editor, vec![add("Front", Some(0))]);
    // Front is 0, Data 1, Summary 2 from here.
    run(&mut editor, vec![set(1, 9, 2.0), rename(2, "Totals")]);
    run(&mut editor, vec![remove(0), set(0, 10, 3.0)]);
    let live = workbook_of(&editor);
    assert_eq!(names(&live), ["Data", "Totals"]);

    let saved = editor.save("m.adf").unwrap();
    let reopened = reopen(&saved, "m.adf");
    assert_eq!(
        serde_json::to_value(&reopened).unwrap(),
        serde_json::to_value(&live).unwrap(),
        "replaying the saved log gives the session's workbook"
    );
}

#[test]
fn a_replica_skips_a_sheet_edit_that_no_longer_has_its_sheet() {
    let mut base = book();
    base.defined_names.clear();
    let mut log = OpLog::new();
    log.push(
        2,
        1,
        Change::SheetStructure {
            edit: SheetEdit::Remove { index: 1 },
            restore: SheetRestore::default(),
        },
    );
    // Another replica renamed the sheet that the first one removed.
    log.push(
        3,
        1,
        Change::SheetStructure {
            edit: SheetEdit::Rename {
                index: 1,
                name: "Ghost".into(),
            },
            restore: SheetRestore::default(),
        },
    );
    let replayed = replay_workbook(base, &log).expect("both edits replay");
    assert_eq!(
        names(&replayed),
        ["Data"],
        "the rename finds no sheet and is skipped on every replica"
    );
}

/// Timing of add, rename and remove on a workbook of one million cells, through
/// the executor in release. Ignored by default; run with `--ignored --nocapture`.
#[test]
#[ignore]
fn timing_on_a_million_cells() {
    let mut big = Sheet::new("Big");
    for row in 0..1000u32 {
        for column in 0..1000u32 {
            big.set(Cell::new(
                row,
                column,
                Value::Number(f64::from(row * 1000 + column)),
            ));
        }
    }
    let mut small = Sheet::new("Small");
    small.set(Cell::computed(0, 0, "Big!A1+1", Value::Number(1.0)));
    let mut wb = Workbook {
        styles: Default::default(),
        sheets: vec![big, small],
        defined_names: vec![],
        import_notes: Vec::new(),
        date_1904: false,
    };
    let mut log = OpLog::new();
    let actor = Actor {
        id: editing::AGENT_ACTOR,
        name: "agent".into(),
        is_agent: true,
    };
    let mut step = |label: &str, commands: Vec<Command>| {
        let started = std::time::Instant::now();
        let base_revision = irondocuments::command::revision(&log);
        let receipt = execute_with_workbook(
            &mut log,
            Some(&mut wb),
            actor.clone(),
            authority(),
            Transaction {
                idempotency_key: None,
                actor: editing::AGENT_ACTOR,
                base_revision,
                coalesce: None,
                rationale: None,
                timestamp: 1,
                commands,
            },
        )
        .expect("the edit is accepted");
        eprintln!("{label}: {:?} ({} cells)", started.elapsed(), 1_000_000);
        receipt
    };
    step("add", vec![add("Scratch", None)]);
    step("rename Small", vec![rename(1, "Tiny")]);
    step("remove Scratch", vec![remove(2)]);
    assert_eq!(names(&wb), ["Big", "Tiny"]);

    // The name check that turns dangling references into #REF! is part of each
    // add and rename. Timed alone on a copy of the 1,000,000-cell workbook.
    let mut copy = wb.clone();
    let started = std::time::Instant::now();
    copy.add_sheet(2, Sheet::new("Scratch")).unwrap();
    eprintln!("add_sheet alone: {:?}", started.elapsed());
    let started = std::time::Instant::now();
    copy.rename_sheet(2, "Scratch2").unwrap();
    eprintln!("rename_sheet alone: {:?}", started.elapsed());
}

/// Writes sheet edits as xlsx and ods for LibreOffice to open. Ignored by default:
/// set `IRON_LO_OUT` to a directory, run with `--ignored`, then convert each file
/// with `soffice --headless --convert-to 'csv:Text - txt - csv (StarCalc):44,34,76,1,,0,false,true,false,false,false,-1'`
/// and check that every sheet opens under its name with the rewritten formulas.
#[test]
#[ignore]
fn writes_sheet_edits_for_libreoffice() {
    let Ok(dir) = std::env::var("IRON_LO_OUT") else {
        return;
    };
    let mut renamed = open(&book());
    run(
        &mut renamed,
        vec![rename(0, "Q1 Sales"), add("Notes", None)],
    );
    let live = workbook_of(&renamed);
    std::fs::write(
        format!("{dir}/sheet_renamed.xlsx"),
        irondocuments::writer::xlsx(&live).unwrap(),
    )
    .unwrap();
    std::fs::write(
        format!("{dir}/sheet_renamed.ods"),
        irondocuments::writer::ods(&live).unwrap(),
    )
    .unwrap();

    let mut removed = open(&book());
    run(&mut removed, vec![remove(0)]);
    let live = workbook_of(&removed);
    std::fs::write(
        format!("{dir}/sheet_removed.xlsx"),
        irondocuments::writer::xlsx(&live).unwrap(),
    )
    .unwrap();
    std::fs::write(
        format!("{dir}/sheet_removed.ods"),
        irondocuments::writer::ods(&live).unwrap(),
    )
    .unwrap();
}

#[test]
fn compacting_a_file_with_sheet_edits_keeps_its_sheets_and_formulas() {
    let mut editor = open(&book());
    run(&mut editor, vec![rename(0, "Q1 Sales")]);
    run(&mut editor, vec![add("Notes", None)]);
    run(&mut editor, vec![remove(1)]);
    run(
        &mut editor,
        vec![Command::SetCell {
            sheet: 1,
            cell: Cell::new(0, 0, Value::Text("memo".into())),
        }],
    );
    let live = workbook_of(&editor);
    let saved = editor.save("m.adf").unwrap();

    let (compacted, report) = irondocuments::compaction::compact(
        &saved,
        irondocuments::compaction::Policy { keep_last: 1 },
    )
    .expect("the sheet edits compact");
    assert!(report.transactions_dropped > 0, "older edits are folded");
    let reopened = reopen(&compacted, "m.adf");
    assert_eq!(
        serde_json::to_value(&reopened).unwrap(),
        serde_json::to_value(&live).unwrap(),
        "the compacted file holds the same sheets, names and formulas"
    );
}

#[test]
fn text_that_looks_like_a_reference_is_left_alone_by_a_rename() {
    let mut wb = book();
    wb.sheets[1].set(Cell::computed(4, 0, "\"Data!A1\"&Data!A1", Value::Empty));
    let mut editor = open(&wb);
    run(&mut editor, vec![rename(0, "Ledger")]);
    let live = workbook_of(&editor);
    assert_eq!(
        formulas(&live.sheets[1]).last().unwrap(),
        "\"Data!A1\"&Ledger!A1",
        "a string literal is not a reference and is copied as it is"
    );
    run(&mut editor, vec![Command::Recalculate]);
    let live = workbook_of(&editor);
    assert_eq!(
        live.sheets[1].cell(4, 0).unwrap().value,
        Value::Text("Data!A1Title".into()),
        "the text joins the value of Ledger!A1, which is Title"
    );
}

#[test]
fn an_apostrophe_in_a_sheet_name_is_refused() {
    let mut editor = open(&book());
    let refusal = attempt(&mut editor, vec![rename(0, "It's")]).expect_err("refused");
    assert!(refusal.contains("apostrophe"), "{refusal}");
    assert_eq!(names(&workbook_of(&editor)), ["Data", "Summary"]);
}

/// `book()` plus formulas on Summary that refer to `Notes`, a sheet that does not
/// exist yet, and a workbook name that does the same. Their cached values are
/// `#REF!`, as a file written by a producer that lacks the sheet would hold.
fn book_with_dangling() -> Workbook {
    let mut wb = book();
    wb.sheets[1].set(Cell::computed(
        4,
        0,
        "Notes!A1+1",
        Value::Error(CellError::Ref),
    ));
    wb.sheets[1].set(Cell::computed(
        5,
        0,
        "SUM(Notes!A1:A2)",
        Value::Error(CellError::Ref),
    ));
    wb.defined_names.push(DefinedName {
        name: "Memo".into(),
        refers_to: "Notes!$A$1".into(),
        sheet: None,
    });
    wb
}

fn value_at(editor: &Editor, sheet: usize, row: u32) -> Value {
    workbook_of(editor).sheets[sheet]
        .cell(row, 0)
        .unwrap()
        .value
        .clone()
}

#[test]
fn a_dangling_reference_stays_ref_when_a_sheet_of_its_name_is_added() {
    let mut editor = open(&book_with_dangling());
    run(&mut editor, vec![Command::Recalculate]);
    assert_eq!(value_at(&editor, 1, 4), Value::Error(CellError::Ref));

    let before_add = state(&editor);
    run(&mut editor, vec![add("Notes", None)]);
    let live = workbook_of(&editor);
    assert_eq!(names(&live), ["Data", "Summary", "Notes"]);
    assert_eq!(
        formulas(&live.sheets[1])[4..],
        ["#REF!+1", "SUM(#REF!)"],
        "the references were written against no sheet, so they do not start to resolve"
    );
    assert_eq!(live.defined_names[1].refers_to, "#REF!");
    assert_eq!(
        formulas(&live.sheets[1])[..4],
        formulas_of(&before_add, 1)[..4]
    );

    run(&mut editor, vec![Command::Recalculate]);
    assert_eq!(value_at(&editor, 1, 4), Value::Error(CellError::Ref));
    assert_eq!(value_at(&editor, 1, 5), Value::Error(CellError::Ref));

    let saved = editor.save("m.adf").unwrap();
    let reopened = reopen(&saved, "m.adf");
    assert_eq!(
        serde_json::to_value(&reopened).unwrap(),
        serde_json::to_value(&live).unwrap(),
        "a saved file replays the add the same way"
    );
}

/// The formulas of sheet `index` in a workbook state as the executor reports it.
fn formulas_of(state: &serde_json::Value, index: usize) -> Vec<String> {
    let book: Workbook = serde_json::from_value(state.clone()).unwrap();
    formulas(&book.sheets[index])
}

#[test]
fn a_dangling_reference_stays_ref_when_a_sheet_is_renamed_to_its_name() {
    let mut editor = open(&book_with_dangling());
    run(&mut editor, vec![rename(0, "Notes")]);
    let live = workbook_of(&editor);
    assert_eq!(
        formulas(&live.sheets[1]),
        [
            "Notes!A2*2",
            "Notes!A3",
            "SUM(Notes!A1:A4)",
            "A1+1",
            "#REF!+1",
            "SUM(#REF!)"
        ],
        "the old name's references follow the sheet; the dangling ones stay #REF!"
    );
    assert_eq!(live.defined_names[0].refers_to, "Notes!$A$2");
    assert_eq!(live.defined_names[1].refers_to, "#REF!");

    run(&mut editor, vec![Command::Recalculate]);
    assert_eq!(value_at(&editor, 1, 0), Value::Number(2.0), "Notes!A2 is 1");
    assert_eq!(value_at(&editor, 1, 4), Value::Error(CellError::Ref));
}

#[test]
fn the_name_check_for_dangling_references_ignores_case() {
    let mut editor = open(&book_with_dangling());
    run(&mut editor, vec![add("NOTES", None)]);
    assert_eq!(formulas(&workbook_of(&editor).sheets[1])[4], "#REF!+1");
}

#[test]
fn a_case_only_rename_keeps_references_live() {
    let mut editor = open(&book_with_dangling());
    run(&mut editor, vec![rename(0, "data")]);
    let live = workbook_of(&editor);
    assert_eq!(formulas(&live.sheets[1])[0], "data!A2*2");
    assert_eq!(
        formulas(&live.sheets[1])[4],
        "Notes!A1+1",
        "the dangling reference names a sheet that still does not exist, and is kept"
    );
    run(&mut editor, vec![Command::Recalculate]);
    assert_eq!(value_at(&editor, 1, 0), Value::Number(2.0));
}

#[test]
fn undo_and_redo_restore_dangling_references_exactly() {
    let mut editor = open(&book_with_dangling());
    let original = state(&editor);

    let added = run(&mut editor, vec![add("Notes", None)])
        .transaction
        .unwrap();
    let with_notes = state(&editor);
    assert_ne!(with_notes, original);
    undo(&mut editor, added);
    assert_eq!(
        state(&editor),
        original,
        "undo of the add gives back Notes!A1 and the name"
    );
    redo(&mut editor, added);
    assert_eq!(state(&editor), with_notes);

    let mut editor = open(&book_with_dangling());
    let original = state(&editor);
    let renamed = run(&mut editor, vec![rename(0, "Notes")])
        .transaction
        .unwrap();
    let after_rename = state(&editor);
    undo(&mut editor, renamed);
    assert_eq!(
        state(&editor),
        original,
        "undo of the rename restores the dangling text"
    );
    redo(&mut editor, renamed);
    assert_eq!(state(&editor), after_rename);
}

#[test]
fn a_removed_sheets_references_are_not_revived_by_adding_its_name_again() {
    let mut editor = open(&book());
    run(&mut editor, vec![remove(0)]);
    run(&mut editor, vec![add("Data", None)]);
    let live = workbook_of(&editor);
    assert_eq!(
        formulas(&live.sheets[0]),
        ["#REF!*2", "#REF!", "SUM(#REF!)", "A1+1"],
        "#REF! is final: a new sheet with the old name is not what the formulas named"
    );
}

#[test]
fn undo_of_a_removal_keeps_the_sheets_own_references_valid() {
    let mut wb = book();
    let mut own = Sheet::new("Self");
    own.set(Cell::new(1, 0, Value::Number(5.0)));
    own.set(Cell::computed(0, 0, "Self!A2*10", Value::Number(50.0)));
    wb.sheets.push(own);
    wb.sheets[1].set(Cell::computed(4, 0, "Self!A2", Value::Number(5.0)));
    let mut editor = open(&wb);
    let original = state(&editor);

    let removed = run(&mut editor, vec![remove(2)]).transaction.unwrap();
    assert_eq!(formulas(&workbook_of(&editor).sheets[1])[4], "#REF!");
    undo(&mut editor, removed);
    assert_eq!(
        state(&editor),
        original,
        "the restored sheet's own references are as they were"
    );

    run(&mut editor, vec![Command::Recalculate]);
    assert_eq!(value_at(&editor, 2, 0), Value::Number(50.0));
    assert_eq!(value_at(&editor, 1, 4), Value::Number(5.0));
}
