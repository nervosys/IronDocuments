// SPDX-License-Identifier: AGPL-3.0-or-later
//! Adversarial edge cases for structural edits: insert and delete rows and
//! columns, and the reference rewrite that must follow them.
//!
//! Every expectation here is what a spreadsheet user would see in Excel. Where
//! the implementation disagrees, the test stays and is marked `#[ignore]` with
//! the reason, so the bug is recorded rather than hidden.
//!
//! Only the public API is used. Coordinates are zero-based `(row, column)`, as
//! in the crate; the comments give the A1 form.

use irondocuments::sheet::{Cell, DefinedName, Range, Sheet, Value, Workbook, a1, parse_a1};

fn num(n: f64) -> Value {
    Value::Number(n)
}

fn book(sheets: Vec<Sheet>) -> Workbook {
    Workbook {
        styles: Default::default(),
        sheets,
        defined_names: Vec::new(),
        import_notes: Vec::new(),
    }
}

fn formula(wb: &Workbook, sheet: usize, row: u32, column: u32) -> Option<String> {
    wb.sheets[sheet].cell(row, column)?.formula.clone()
}

/// Rows `(lo, hi)` of a `SUM(X:Y)` formula, whichever order the endpoints
/// were written in. A reversed range `A5:A1` covers the same cells as `A1:A5`.
fn sum_rows(f: &str) -> (u32, u32) {
    let inner = f
        .strip_prefix("SUM(")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or_else(|| panic!("not a SUM: {f}"));
    let (from, to) = inner
        .split_once(':')
        .unwrap_or_else(|| panic!("not a range: {f}"));
    let (r1, _) = parse_a1(from).unwrap_or_else(|| panic!("bad ref in {f}"));
    let (r2, _) = parse_a1(to).unwrap_or_else(|| panic!("bad ref in {f}"));
    (r1.min(r2), r1.max(r2))
}

#[test]
fn absolute_refs_shift_on_insert_and_keep_their_dollars() {
    // B10: =$A$3*2+A3+$A3+A$3
    let mut s = Sheet::new("S");
    s.set(Cell::computed(9, 1, "$A$3*2+A3+$A3+A$3", num(0.0)));
    let mut wb = book(vec![s]);

    // Insert two rows before row 2 (A2 in A1 form).
    wb.insert_rows(0, 1, 2).unwrap();

    assert_eq!(
        formula(&wb, 0, 11, 1).as_deref(),
        Some("$A$5*2+A5+$A5+A$5"),
        "every reference to row 3 moves to row 5, absolute or not"
    );
    assert!(
        wb.sheets[0].cell(9, 1).is_none(),
        "the cell itself moved down"
    );
}

#[test]
fn reversed_range_covers_the_same_cells_after_edits() {
    // A5:A1 is written backwards but names the same five cells as A1:A5.
    let mut grown = book(vec![{
        let mut s = Sheet::new("S");
        s.set(Cell::computed(9, 0, "SUM(A5:A1)", num(0.0)));
        s
    }]);
    // Insert before row 3 (index 2): the range must grow to cover six rows.
    grown.insert_rows(0, 2, 1).unwrap();
    assert_eq!(sum_rows(&formula(&grown, 0, 10, 0).unwrap()), (0, 5));

    let mut shrunk = book(vec![{
        let mut s = Sheet::new("S");
        s.set(Cell::computed(9, 0, "SUM(A5:A1)", num(0.0)));
        s
    }]);
    // Delete row 3 (index 2): the range shrinks to four rows, A1:A4.
    shrunk.delete_rows(0, 2, 1).unwrap();
    assert_eq!(sum_rows(&formula(&shrunk, 0, 8, 0).unwrap()), (0, 3));
}

#[test]
fn quoted_sheet_name_with_apostrophe_follows_the_edit() {
    // The sheet is named Bob's Sheet, so it is written 'Bob''s Sheet'!.
    let mut bob = Sheet::new("Bob's Sheet");
    bob.set(Cell::computed(9, 1, "A3", num(0.0)));
    bob.set(Cell::computed(9, 2, "'Bob''s Sheet'!A3", num(0.0)));
    let mut data = Sheet::new("Data");
    data.set(Cell::computed(
        0,
        0,
        "'Bob''s Sheet'!A3+'Bob''s Sheet'!$B$3",
        num(0.0),
    ));
    let mut wb = book(vec![bob, data]);

    wb.insert_rows(0, 0, 1).unwrap();

    assert_eq!(formula(&wb, 0, 10, 1).as_deref(), Some("A4"));
    assert_eq!(formula(&wb, 0, 10, 2).as_deref(), Some("'Bob''s Sheet'!A4"));
    assert_eq!(
        formula(&wb, 1, 0, 0).as_deref(),
        Some("'Bob''s Sheet'!A4+'Bob''s Sheet'!$B$4")
    );
}

#[test]
fn text_literals_are_never_rewritten_including_doubled_quotes() {
    // "A3" is text; "say ""A3""" is the text say "A3"; """A3""" is "A3".
    let f = r#""A3"&A3&"say ""A3"""&"""A3""""#;
    let mut s = Sheet::new("S");
    s.set(Cell::computed(9, 0, f, num(0.0)));
    let mut wb = book(vec![s]);

    wb.insert_rows(0, 0, 1).unwrap();

    assert_eq!(
        formula(&wb, 0, 10, 0).as_deref(),
        Some(r#""A3"&A4&"say ""A3"""&"""A3""""#)
    );
}

#[test]
fn function_names_resembling_refs_are_not_refs_but_their_arguments_are() {
    // LOG10 and ATAN2 look like cell references. A name followed by an open
    // parenthesis is a function, so only the arguments move.
    let mut s = Sheet::new("S");
    s.set(Cell::computed(
        9,
        0,
        "LOG10(A1)+ATAN2(A1,B1)+DEC2BIN(A1)+A1",
        num(0.0),
    ));
    let mut wb = book(vec![s]);

    wb.insert_rows(0, 0, 1).unwrap();

    assert_eq!(
        formula(&wb, 0, 10, 0).as_deref(),
        Some("LOG10(A2)+ATAN2(A2,B2)+DEC2BIN(A2)+A2")
    );
}

#[test]
fn defined_names_resembling_refs_are_left_alone_and_scope_is_respected() {
    // Q1_Total is not a cell reference (the digits are followed by letters),
    // so the formula keeps it verbatim and only the A3 moves.
    let mut s = Sheet::new("S");
    s.set(Cell::computed(9, 0, "Q1_Total+A3", num(0.0)));
    let mut t = Sheet::new("T");
    t.set(Cell::computed(0, 0, "Local+Q1_Total", num(0.0)));
    let mut wb = Workbook {
        styles: Default::default(),
        sheets: vec![s, t],
        defined_names: vec![
            DefinedName {
                name: "Q1_Total".into(),
                refers_to: "S!$A$3".into(),
                sheet: None,
            },
            DefinedName {
                // Scoped to T, so its unqualified A3 means T!A3.
                name: "Local".into(),
                refers_to: "A3".into(),
                sheet: Some(1),
            },
        ],
        import_notes: Vec::new(),
    };

    wb.insert_rows(0, 0, 1).unwrap();

    assert_eq!(formula(&wb, 0, 10, 0).as_deref(), Some("Q1_Total+A4"));
    assert_eq!(wb.defined_names[0].refers_to, "S!$A$4");
    assert_eq!(
        wb.defined_names[1].refers_to, "A3",
        "T's own name must not move when S is edited"
    );
}

#[test]
fn delete_at_row_zero_with_a_range_starting_there() {
    // A1:A3 loses its first row; the survivors are A2:A3, now A1:A2.
    let mut s = Sheet::new("S");
    s.set(Cell::new(0, 0, num(1.0)));
    s.set(Cell::new(1, 0, num(2.0)));
    s.set(Cell::new(2, 0, num(3.0)));
    s.set(Cell::computed(9, 1, "SUM(A1:A3)", num(5.0)));
    s.set(Cell::computed(9, 2, "A1+A2", num(3.0)));
    s.merges.push(Range::parse("B1:B3").unwrap());
    let mut wb = book(vec![s]);

    wb.delete_rows(0, 0, 1).unwrap();

    let s = &wb.sheets[0];
    assert_eq!(
        s.cell(0, 0).unwrap().value,
        num(2.0),
        "old row 2 is now row 1"
    );
    assert_eq!(s.cell(1, 0).unwrap().value, num(3.0));
    assert_eq!(formula(&wb, 0, 8, 1).as_deref(), Some("SUM(A1:A2)"));
    assert_eq!(
        formula(&wb, 0, 8, 2).as_deref(),
        Some("#REF!+A1"),
        "A1 was deleted, so it becomes #REF!; A2 becomes A1"
    );
    assert_eq!(s.merges[0].reference(), "B1:B2");
}

#[test]
fn delete_count_beyond_the_sheet_removes_everything_below_at() {
    let mut s = Sheet::new("S");
    for row in 0..6 {
        s.set(Cell::new(row, 0, num(row as f64)));
    }
    // A formula on row 1, above the deletion, that reaches far below it.
    s.set(Cell::computed(0, 1, "SUM(A1:A10)+A5+A2", num(0.0)));
    let mut wb = book(vec![s]);

    wb.delete_rows(0, 2, 1000).unwrap();

    let s = &wb.sheets[0];
    assert_eq!(
        s.cells.len(),
        3,
        "rows 0 and 1 of column A, plus the formula"
    );
    assert!(s.cells.iter().all(|c| c.row < 2));
    assert_eq!(
        formula(&wb, 0, 0, 1).as_deref(),
        Some("SUM(A1:A2)+#REF!+A2"),
        "the range shrinks to what survives; A5 is gone"
    );
}

#[test]
fn indexes_near_u32_max_move_without_panic() {
    let far = u32::MAX - 3;
    let mut s = Sheet::new("S");
    s.set(Cell::new(far, 0, num(7.0)));
    let mut wb = book(vec![s]);

    // Deleting above a cell near the top moves it down by one, no overflow.
    wb.delete_rows(0, 0, 1).unwrap();
    assert_eq!(wb.sheets[0].cell(far - 1, 0).unwrap().value, num(7.0));

    // Inserting back at the same place restores it.
    wb.insert_rows(0, 0, 1).unwrap();
    assert_eq!(wb.sheets[0].cell(far, 0).unwrap().value, num(7.0));
}

#[test]
fn deleting_columns_near_u32_max_does_not_overflow() {
    let mut s = Sheet::new("S");
    s.set(Cell::new(0, 0, num(1.0)));
    s.column_widths = vec![10.0];
    let mut wb = book(vec![s]);

    wb.delete_columns(0, u32::MAX - 1, 5).unwrap();

    assert_eq!(wb.sheets[0].cell(0, 0).unwrap().value, num(1.0));
}

#[test]
fn deleting_rows_near_u32_max_with_frozen_pane_does_not_overflow() {
    let mut s = Sheet::new("S");
    s.set(Cell::new(0, 0, num(1.0)));
    s.frozen = Some((2, 0));
    let mut wb = book(vec![s]);

    wb.delete_rows(0, u32::MAX - 1, 5).unwrap();

    assert_eq!(wb.sheets[0].frozen, Some((2, 0)));
}

#[test]
fn frozen_pane_is_recomputed_when_a_delete_overlaps_it() {
    // Three rows frozen (rows 1 to 3).
    let frozen = |rows: u32| {
        let mut s = Sheet::new("S");
        s.frozen = Some((rows, 0));
        book(vec![s])
    };

    // Delete rows 2 and 3 (index 1, count 2): only row 1 stays frozen.
    let mut wb = frozen(3);
    wb.delete_rows(0, 1, 2).unwrap();
    assert_eq!(wb.sheets[0].frozen, Some((1, 0)));

    // Delete rows 3 to 7 (index 2, count 5): rows 1 and 2 stay frozen.
    let mut wb = frozen(3);
    wb.delete_rows(0, 2, 5).unwrap();
    assert_eq!(wb.sheets[0].frozen, Some((2, 0)));

    // Insert just below the frozen rows: the freeze does not move.
    let mut wb = frozen(3);
    wb.insert_rows(0, 3, 1).unwrap();
    assert_eq!(wb.sheets[0].frozen, Some((3, 0)));

    // Insert above the frozen rows: they grow by one.
    let mut wb = frozen(3);
    wb.insert_rows(0, 0, 1).unwrap();
    assert_eq!(wb.sheets[0].frozen, Some((4, 0)));

    // Frozen columns follow the column axis, not the row one.
    let mut s = Sheet::new("S");
    s.frozen = Some((0, 2));
    let mut wb = book(vec![s]);
    wb.delete_columns(0, 0, 1).unwrap();
    assert_eq!(wb.sheets[0].frozen, Some((0, 1)));
}

#[test]
fn column_insert_with_column_widths_shorter_than_the_index() {
    let mut s = Sheet::new("S");
    s.column_widths = vec![10.0, 20.0];
    let mut wb = book(vec![s]);

    // Index 5 is past the end of the widths list: nothing to shift.
    wb.insert_columns(0, 5, 1).unwrap();
    assert_eq!(wb.sheets[0].column_widths, vec![10.0, 20.0]);

    // Index 1 is inside the list: the width of old column B moves to C.
    wb.insert_columns(0, 1, 1).unwrap();
    let w = &wb.sheets[0].column_widths;
    assert_eq!(w.len(), 3);
    assert_eq!(w[0], 10.0);
    assert_eq!(w[2], 20.0);
}

#[test]
fn inserted_column_does_not_get_zero_width() {
    let mut s = Sheet::new("S");
    s.column_widths = vec![10.0, 20.0, 30.0];
    let mut wb = book(vec![s]);

    wb.insert_columns(0, 1, 1).unwrap();

    assert_ne!(wb.sheets[0].column_widths[1], 0.0);
}

#[test]
fn only_the_edited_sheets_references_move() {
    // S is edited. T and U hold references to S and to each other.
    let mut s = Sheet::new("S");
    s.set(Cell::computed(9, 0, "A3", num(0.0)));
    s.set(Cell::computed(9, 1, "T!A3", num(0.0)));

    let mut t = Sheet::new("T");
    t.set(Cell::computed(0, 0, "A3+S!A3+'S'!A3+U!A3", num(0.0)));

    let mut u = Sheet::new("U");
    u.set(Cell::computed(0, 0, "S!A3+T!A3", num(0.0)));

    let mut wb = book(vec![s, t, u]);
    wb.insert_rows(0, 0, 1).unwrap();

    assert_eq!(
        formula(&wb, 0, 10, 0).as_deref(),
        Some("A4"),
        "own ref moves"
    );
    assert_eq!(
        formula(&wb, 0, 10, 1).as_deref(),
        Some("T!A3"),
        "a reference to T on S is not S's to move"
    );
    assert_eq!(
        formula(&wb, 1, 0, 0).as_deref(),
        Some("A3+S!A4+'S'!A4+U!A3"),
        "T's unqualified A3 is T's own and stays"
    );
    assert_eq!(formula(&wb, 2, 0, 0).as_deref(), Some("S!A4+T!A3"));
}

#[test]
fn cells_stay_sorted_and_findable_through_mixed_edits() {
    // Deterministic scatter of cells, then a sequence of edits.
    let mut s = Sheet::new("S");
    let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
    for _ in 0..200 {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let row = ((seed >> 33) % 60) as u32;
        let column = ((seed >> 17) % 12) as u32;
        s.set(Cell::new(row, column, num(seed as f64)));
    }
    let mut wb = book(vec![s]);

    wb.insert_rows(0, 10, 4).unwrap();
    wb.delete_columns(0, 3, 2).unwrap();
    wb.insert_columns(0, 0, 1).unwrap();
    wb.delete_rows(0, 0, 3).unwrap();
    wb.insert_rows(0, 30, 2).unwrap();

    let cells = &wb.sheets[0].cells;
    assert!(
        cells
            .windows(2)
            .all(|w| (w[0].row, w[0].column) < (w[1].row, w[1].column)),
        "sorted and unique"
    );
    for c in cells {
        let found = wb.sheets[0]
            .cell(c.row, c.column)
            .expect("binary search finds it");
        assert_eq!(found.value, c.value);
    }
}

#[test]
fn an_existing_ref_error_stays_an_error_while_live_refs_move() {
    // Earlier deletions leave #REF! in formulas. It must stay put, and the
    // live references beside it must still move.
    let mut s = Sheet::new("S");
    s.set(Cell::computed(9, 0, "#REF!+A3+SUM(#REF!)", num(0.0)));
    let mut wb = book(vec![s]);

    wb.insert_rows(0, 0, 1).unwrap();

    assert_eq!(
        formula(&wb, 0, 10, 0).as_deref(),
        Some("#REF!+A4+SUM(#REF!)")
    );
}

#[test]
fn a1_helper_agrees_with_the_rewrite_for_a_row_past_the_first_thousand() {
    // Sanity anchor for the coordinate convention the other tests depend on:
    // index 1000 is row 1001, and a formula pointing there moves with it.
    assert_eq!(a1(1000, 0), "A1001");
    let mut s = Sheet::new("S");
    s.set(Cell::computed(0, 1, "A1001*2", num(0.0)));
    let mut wb = book(vec![s]);

    wb.insert_rows(0, 500, 1).unwrap();

    assert_eq!(formula(&wb, 0, 0, 1).as_deref(), Some("A1002*2"));
}
