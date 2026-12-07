// SPDX-License-Identifier: AGPL-3.0-or-later
//! A range where one value is wanted is intersected with the formula cell's
//! row or column, in a workbook LibreOffice wrote as BIFF8 (`.xls`).
//!
//! `tests/fixtures/lo/xls/implicit_intersection.xlsx` is the hand-written input
//! (plain formulas, a row and a column range, a defined name, and out-of-range
//! cases); `implicit_intersection.xls` is the same workbook as LibreOffice 26.8
//! saved it. The values below are LibreOffice's displayed values for that file.
//! Each formula's stored value must equal our recalculated value.

use irondocuments::agent_ops;
use irondocuments::calc;
use irondocuments::document::Document;
use irondocuments::sheet::{CellError, Value, Workbook};

fn load() -> Workbook {
    let bytes = std::fs::read(format!(
        "{}/tests/fixtures/lo/xls/implicit_intersection.xls",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let document = Document::open_with_hint(&bytes, Some("implicit_intersection.xls")).unwrap();
    agent_ops::workbook_of(document.data(), &document).unwrap()
}

/// The value LibreOffice displays for each formula cell, by A1 reference.
const DISPLAYED: &[(&str, Value)] = &[
    ("C1", Value::Number(1.0)),
    ("C2", Value::Number(2.0)),
    ("C3", Value::Number(3.0)),
    ("D1", Value::Error(CellError::Value)),
    ("E1", Value::Number(10.0)),
    ("E3", Value::Number(30.0)),
    ("F5", Value::Error(CellError::Value)),
    ("G2", Value::Number(2.0)),
    ("H2", Value::Number(7.0)),
    ("I2", Value::Number(8.0)),
    ("J3", Value::Number(6.0)),
];

#[test]
fn implicit_intersection_matches_libreoffice_and_recalculates_to_the_stored_values() {
    let workbook = load();
    let report = calc::check(&workbook);
    assert_eq!(report.evaluated, DISPLAYED.len());
    assert!(
        report.disagreements.is_empty(),
        "{:?}",
        report.disagreements
    );
    assert!(report.unsupported.is_empty(), "{:?}", report.unsupported);
    assert!(report.unparsed.is_empty(), "{:?}", report.unparsed);
    assert!(
        workbook.import_notes.is_empty(),
        "{:?}",
        workbook.import_notes
    );

    let sheet = &workbook.sheets[0];
    for (reference, displayed) in DISPLAYED {
        let (row, column) = irondocuments::sheet::parse_a1(reference).unwrap();
        let cell = sheet.cell(row, column).unwrap();
        assert_eq!(&cell.value, displayed, "{reference}");
    }
}
