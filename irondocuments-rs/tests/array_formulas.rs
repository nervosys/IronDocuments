// SPDX-License-Identifier: AGPL-3.0-or-later
//! Array (matrix) formulas on import, checked against LibreOffice 26.8.
//!
//! `tests/fixtures/lo/arrays/arrays.fods` is the source: one sheet, `Arr`, with
//! six matrix cells and the plain formula `D1`. LibreOffice wrote the `.xls`,
//! `.xlsx` and `.ods` from it, so each carries the array formulas as that
//! program stores them. `arrays.csv` is what LibreOffice shows for every cell.
//!
//! The rule under test: a single-cell array formula is a formula only when the
//! engine evaluates it as an array formula would (`SUM(A1:A3)` is, `SUM(A1:A3 *
//! B1:B3)` is not). Anything else keeps the stored value and is named in the
//! import notes. A range of several cells is always kept as values.

use irondocuments::calc;
use irondocuments::document::Document;
use irondocuments::sheet::{Sheet, Value, Workbook, a1};

fn load(file: &str) -> Workbook {
    let bytes = std::fs::read(format!(
        "{}/tests/fixtures/lo/arrays/{file}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let document = Document::open_with_hint(&bytes, Some(file)).unwrap();
    irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap()
}

/// The notes every format must give for the fixture, in sheet order. The BIFF
/// and xlsx readers group the two losses of one kind on the sheet into one
/// line; the ODS reader still gives one line per cell.
fn expected_notes(file: &str) -> Vec<String> {
    if file == "arrays.xls" || file == "arrays.xlsx" {
        return vec![
            "Arr: 2 array formulas kept as cached values; array evaluation is not modelled; first C1, last G1".to_string(),
            "Arr!E1:E2: array formula E1:E2 kept as values".to_string(),
        ];
    }
    vec![
        "Arr!C1: array formula {=SUM(A1:A3*B1:B3)} kept as its cached value; array evaluation is not modelled".to_string(),
        "Arr!E1:E2: array formula E1:E2 kept as values".to_string(),
        "Arr!G1: array formula {=IF(A1:A3>1,1,0)} kept as its cached value; array evaluation is not modelled".to_string(),
    ]
}

fn same_number(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
}

fn number_at(sheet: &Sheet, row: u32, column: u32) -> Option<f64> {
    match sheet.cell(row, column).map(|cell| &cell.value) {
        Some(Value::Number(n)) => Some(*n),
        _ => None,
    }
}

#[test]
fn every_format_reads_the_arrays_the_same_way() {
    for file in ["arrays.xls", "arrays.xlsx", "arrays.ods"] {
        let wb = load(file);
        let sheet = wb
            .sheet_by_name("Arr")
            .unwrap_or_else(|| panic!("{file}: no Arr"));

        // C1: a sum of products as one cell. Kept as its value, not as a formula.
        let c1 = sheet
            .cell(0, 2)
            .unwrap_or_else(|| panic!("{file}: C1 missing"));
        assert_eq!(c1.value, Value::Number(32.0), "{file} C1");
        assert_eq!(c1.formula, None, "{file} C1 formula");

        // D1: an ordinary formula in a matrix-free cell. Imported as it is.
        let d1 = sheet.cell(0, 3).unwrap();
        assert_eq!(d1.formula.as_deref(), Some("A1*2+1"), "{file} D1");
        assert_eq!(d1.value, Value::Number(3.0), "{file} D1 value");

        // E1:E2: a matrix over two cells. Both keep their stored values.
        assert_eq!(number_at(sheet, 0, 4), Some(4.0), "{file} E1");
        assert_eq!(number_at(sheet, 1, 4), Some(10.0), "{file} E2");
        assert_eq!(sheet.cell(0, 4).unwrap().formula, None, "{file} E1 formula");
        assert_eq!(sheet.cell(1, 4).unwrap().formula, None, "{file} E2 formula");

        // F1: a single-cell range aggregate, the same in either reading.
        let f1 = sheet.cell(0, 5).unwrap();
        assert_eq!(f1.formula.as_deref(), Some("SUM(A1:A3)"), "{file} F1");
        assert_eq!(f1.value, Value::Number(6.0), "{file} F1 value");

        // G1: a range compared in an array; the engine would refuse it, so the value stays.
        let g1 = sheet.cell(0, 6).unwrap();
        assert_eq!(g1.value, Value::Number(0.0), "{file} G1");
        assert_eq!(g1.formula, None, "{file} G1 formula");

        assert_eq!(wb.import_notes, expected_notes(file), "{file} notes");
    }
}

#[test]
fn recalculation_agrees_with_libreoffice_and_leaves_kept_arrays_alone() {
    let oracle = std::fs::read_to_string(format!(
        "{}/tests/fixtures/lo/arrays/arrays.csv",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    for file in ["arrays.xls", "arrays.xlsx", "arrays.ods"] {
        let mut wb = load(file);
        let report = calc::recalculate(&mut wb);
        assert!(report.cycles.is_empty(), "{file}: cycles");
        assert!(
            report.disagreements.is_empty(),
            "{file}: disagreements {:?}",
            report.disagreements
        );
        let sheet = wb.sheet_by_name("Arr").unwrap();
        for (row, line) in oracle.lines().enumerate() {
            for (column, shown) in line.split(',').enumerate() {
                let shown = shown.trim();
                let (row, column) = (row as u32, column as u32);
                match (shown.parse::<f64>(), number_at(sheet, row, column)) {
                    (Ok(theirs), Some(ours)) => assert!(
                        same_number(theirs, ours),
                        "{file} {}: {ours} against LibreOffice {theirs}",
                        a1(row, column)
                    ),
                    (Err(_), None) => {}
                    (Ok(theirs), None) => {
                        panic!(
                            "{file} {}: missing; LibreOffice shows {theirs}",
                            a1(row, column)
                        )
                    }
                    (Err(_), Some(ours)) if shown.is_empty() => {
                        panic!(
                            "{file} {}: {ours} where LibreOffice shows nothing",
                            a1(row, column)
                        )
                    }
                    (Err(_), Some(_)) => {}
                }
            }
        }
    }
}
