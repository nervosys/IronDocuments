// SPDX-License-Identifier: AGPL-3.0-or-later
//! Legacy `.xls` import, checked against LibreOffice 26.8.
//!
//! The fixtures under `tests/fixtures/lo/xls/` are workbooks LibreOffice wrote
//! as BIFF8 (`.xls`), with their `.xlsx` re-exports as the oracle. Formulas,
//! number formats, merges, hidden rows and columns, links and defined names must
//! agree with the oracle. Column widths agree to 0.02, since LibreOffice rounds
//! them to two decimals. Cached values are compared only after recalculation,
//! because the workbooks were built from guessed cached values.

use irondocuments::PdfError;
use irondocuments::calc;
use irondocuments::document::Document;
use irondocuments::sheet::{CellError, Value, Workbook};

fn load(file: &str) -> Result<Workbook, PdfError> {
    let bytes = std::fs::read(format!(
        "{}/tests/fixtures/lo/xls/{file}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let document = Document::open_with_hint(&bytes, Some(file))?;
    irondocuments::agent_ops::workbook_of(document.data(), &document)
}

/// The formula as the oracle writes it, so the two spellings compare equal:
/// LibreOffice writes `TRUE()` and `FALSE()` with their parentheses, and
/// writes the `NA()` function as the error literal `#N/A`.
fn normal_formula(text: &str) -> String {
    text.replace(' ', "")
        .replace("TRUE()", "TRUE")
        .replace("FALSE()", "FALSE")
        .replace("NA()", "#N/A")
}

fn same_number(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * a.abs().max(b.abs()).max(1.0)
}

fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => same_number(*x, *y),
        _ => a == b,
    }
}

/// Every cell and sheet property the oracle states must agree.
fn assert_matches_oracle(ours: &Workbook, oracle: &Workbook) {
    let our_names: Vec<&str> = ours.sheets.iter().map(|s| s.name.as_str()).collect();
    let their_names: Vec<&str> = oracle.sheets.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(our_names, their_names, "sheet names");

    for (ours, theirs) in ours.sheets.iter().zip(&oracle.sheets) {
        let name = &theirs.name;
        assert_eq!(ours.hidden, theirs.hidden, "[{name}] hidden");

        let merges = |sheet: &irondocuments::sheet::Sheet| {
            let mut all: Vec<(u32, u32, u32, u32)> = sheet
                .merges
                .iter()
                .map(|r| (r.first_row, r.first_column, r.last_row, r.last_column))
                .collect();
            all.sort();
            all
        };
        assert_eq!(merges(ours), merges(theirs), "[{name}] merges");

        let sorted = |v: &[u32]| {
            let mut v = v.to_vec();
            v.sort();
            v
        };
        assert_eq!(
            sorted(&ours.hidden_rows),
            sorted(&theirs.hidden_rows),
            "[{name}] hidden rows"
        );
        assert_eq!(
            sorted(&ours.hidden_columns),
            sorted(&theirs.hidden_columns),
            "[{name}] hidden columns"
        );

        for oracle_cell in &theirs.cells {
            let at = format!(
                "[{name}] {}",
                irondocuments::sheet::a1(oracle_cell.row, oracle_cell.column)
            );
            let our_cell = ours
                .cell(oracle_cell.row, oracle_cell.column)
                .unwrap_or_else(|| panic!("{at}: missing from the import"));
            assert_eq!(
                our_cell.number_format, oracle_cell.number_format,
                "{at} number format"
            );
            assert_eq!(our_cell.href, oracle_cell.href, "{at} link");
            assert_eq!(
                our_cell.formula.as_deref().map(normal_formula),
                oracle_cell.formula.as_deref().map(normal_formula),
                "{at} formula"
            );
        }
        for our_cell in &ours.cells {
            assert!(
                theirs.cell(our_cell.row, our_cell.column).is_some(),
                "[{name}] {} is not in the oracle",
                irondocuments::sheet::a1(our_cell.row, our_cell.column)
            );
        }

        // LibreOffice omits columns at the default width, which reads as zero.
        let columns = ours.column_widths.len().max(theirs.column_widths.len());
        for i in 0..columns {
            let w = theirs.column_widths.get(i).copied().unwrap_or(0.0);
            if w > 0.0 {
                let ours_w = ours.column_widths.get(i).copied().unwrap_or(0.0);
                assert!(
                    (ours_w - w).abs() <= 0.02,
                    "[{name}] column {} width {ours_w} against {w}",
                    i + 1
                );
            }
        }
    }

    let names = |w: &Workbook| {
        let mut all: Vec<(String, String, Option<u32>)> = w
            .defined_names
            .iter()
            .map(|d| (d.name.clone(), normal_formula(&d.refers_to), d.sheet))
            .collect();
        all.sort();
        all
    };
    assert_eq!(names(ours), names(oracle), "defined names");
}

#[test]
fn types_agree_with_libreoffice_on_everything_but_cached_values() {
    let ours = load("types.xls").unwrap();
    let oracle = load("types.xlsx").unwrap();
    assert_matches_oracle(&ours, &oracle);
}

#[test]
fn functions_agree_with_libreoffice_formula_by_formula() {
    let ours = load("functions.xls").unwrap();
    let oracle = load("functions.xlsx").unwrap();
    // The placeholder names for functions added after Excel 97 are not
    // imported; LibreOffice exports them as `#REF!` names, so they are left out
    // of the defined-name comparison.
    let mut ours = ours;
    ours.defined_names.retain(|d| !d.name.starts_with("_xlfn"));
    let mut oracle = oracle;
    oracle
        .defined_names
        .retain(|d| !d.name.starts_with("_xlfn"));
    assert_matches_oracle(&ours, &oracle);
}

#[test]
fn recalculated_values_agree_with_libreoffice() {
    for file in ["types.xls", "functions.xls"] {
        let oracle = load(&file.replace(".xls", ".xlsx")).unwrap();
        let mut ours = load(file).unwrap();
        let report = calc::recalculate(&mut ours);
        assert!(report.cycles.is_empty(), "{file}: cycles");
        for d in &report.disagreements {
            // The cell is named as A1; find it in the oracle by its position.
            let oracle_sheet = oracle.sheet_by_name(&d.sheet).unwrap();
            let theirs = oracle_sheet
                .cells
                .iter()
                .find(|c| irondocuments::sheet::a1(c.row, c.column) == d.reference)
                .unwrap_or_else(|| panic!("{file}: {} not in the oracle", d.reference));
            assert!(
                same_value(&d.computed, &theirs.value),
                "{file} {}: computed {:?} against LibreOffice {:?}",
                d.reference,
                d.computed,
                theirs.value
            );
        }
    }
}

#[test]
fn a_1904_workbook_keeps_its_serials_and_says_so() {
    let wb = load("date1904.xls").unwrap();
    let sheet = &wb.sheets[0];
    // Serial 44000 counted from 1 January 1904 is kept as written, as the xlsx
    // reader keeps it.
    assert_eq!(sheet.cell(0, 0).unwrap().value, Value::Number(44000.0));
    assert_eq!(sheet.cell(0, 2).unwrap().value, Value::Number(44001.0));
    assert_eq!(sheet.cell(0, 2).unwrap().formula.as_deref(), Some("A1+1"));
    assert!(
        wb.import_notes
            .iter()
            .any(|note| note.contains("1904 date system")),
        "notes: {:?}",
        wb.import_notes
    );
}

/// A multi-cell array formula is not modelled: each cell keeps the value the
/// file stored, and the import says so. The workbook still opens.
#[test]
fn a_multi_cell_array_formula_is_kept_as_values_with_a_note() {
    let wb = load("array.xls").unwrap();
    let sheet = wb.sheet_by_name("Arr").unwrap();
    let b1 = sheet.cell(0, 1).unwrap();
    assert_eq!(b1.value, Value::Number(2.0));
    assert_eq!(b1.formula, None);
    assert_eq!(sheet.cell(1, 1).unwrap().value, Value::Number(4.0));
    assert!(
        wb.import_notes
            .iter()
            .any(|note| note == "Arr!B1:B2: array formula B1:B2 kept as values"),
        "notes: {:?}",
        wb.import_notes
    );
}

#[test]
fn built_in_names_import_once_under_their_xlnm_spelling() {
    let wb = load("builtins.xls").unwrap();
    let print_area: Vec<_> = wb
        .defined_names
        .iter()
        .filter(|d| d.name == "_xlnm.Print_Area")
        .collect();
    assert_eq!(print_area.len(), 1, "{:?}", wb.defined_names);
    assert_eq!(print_area[0].sheet, Some(0));
    assert_eq!(print_area[0].refers_to, "Data!$A$1:$B$3");

    let filter: Vec<_> = wb
        .defined_names
        .iter()
        .filter(|d| d.name == "_xlnm._FilterDatabase")
        .collect();
    assert_eq!(filter.len(), 1, "{:?}", wb.defined_names);

    assert!(
        !wb.defined_names
            .iter()
            .any(|d| d.name.starts_with("Excel_BuiltIn_")),
        "LibreOffice spellings leaked: {:?}",
        wb.defined_names
    );
    let rate = wb.defined_names.iter().find(|d| d.name == "Rate").unwrap();
    assert_eq!(rate.refers_to, "Data!$A$1");
    assert_eq!(rate.sheet, None);
}

#[test]
fn a_function_placeholder_is_not_carried_into_the_workbook() {
    let wb = load("functions.xls").unwrap();
    assert!(
        !wb.defined_names
            .iter()
            .any(|d| d.name.starts_with("_xlfn.")),
        "{:?}",
        wb.defined_names
    );
    // IFERROR, SUMIFS and AVERAGEIF are written through those placeholders and
    // come out as the function calls.
    let texts: Vec<String> = wb.sheets[0]
        .cells
        .iter()
        .filter_map(|c| c.formula.clone())
        .collect();
    for call in [
        "IFERROR(1/0,0)",
        "SUMIFS(A1:A5,A1:A5,\">2\")",
        "AVERAGEIF(A1:A5,\">2\")",
    ] {
        assert!(texts.iter().any(|t| t == call), "no {call} in {texts:?}");
    }
    // NA() in LibreOffice's file is a error literal, which the reader keeps as
    // the error it names.
    let na = wb.sheets[0]
        .cells
        .iter()
        .find(|c| c.formula.as_deref() == Some("#N/A"))
        .expect("the NA() cell");
    assert!(matches!(
        na.value,
        Value::Error(CellError::Name) | Value::Error(CellError::NotAvailable)
    ));
}
