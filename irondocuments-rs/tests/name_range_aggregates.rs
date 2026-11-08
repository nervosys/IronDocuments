// SPDX-License-Identifier: AGPL-3.0-or-later
//! A defined name for a range, passed to an aggregate, is read as its cells.
//!
//! `tests/fixtures/lo/names_over_ranges.xlsx` was built by hand with `Vals`
//! defined as `Sheet1!$A$1:$A$3` and MAX, MIN, SUM, AVERAGE and COUNT over it,
//! then saved by LibreOffice 26.8, so the cached values are LibreOffice's. Our
//! recalculation must agree with every one of them.

use irondocuments::agent_ops;
use irondocuments::calc;
use irondocuments::document::Document;
use irondocuments::sheet::Value;

#[test]
fn a_name_for_a_range_inside_an_aggregate_recalculates_to_libreoffices_values() {
    let bytes = std::fs::read(format!(
        "{}/tests/fixtures/lo/names_over_ranges.xlsx",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let document = Document::open_with_hint(&bytes, Some("names_over_ranges.xlsx")).unwrap();
    let workbook = agent_ops::workbook_of(document.data(), &document).unwrap();
    assert_eq!(workbook.defined_names.len(), 1);

    let report = calc::check(&workbook);
    assert_eq!(report.evaluated, 6);
    assert!(
        report.disagreements.is_empty(),
        "{:?}",
        report.disagreements
    );
    assert!(report.unsupported.is_empty(), "{:?}", report.unsupported);

    // LibreOffice's displayed values, cell by cell.
    let sheet = &workbook.sheets[0];
    let expect = [
        ("C1", Value::Number(5.0)),
        ("D1", Value::Number(2.0)),
        ("C2", Value::Number(10.0)),
        ("D2", Value::Number(10.0 / 3.0)),
        ("C3", Value::Number(3.0)),
        ("D3", Value::Number(6.0)),
    ];
    for (reference, value) in expect {
        let (row, column) = irondocuments::sheet::parse_a1(reference).unwrap();
        let got = &sheet.cell(row, column).unwrap().value;
        match (got, &value) {
            (Value::Number(a), Value::Number(b)) => {
                assert!((a - b).abs() < 1e-9, "{reference}: {a} vs {b}")
            }
            _ => panic!("{reference}: {got:?}"),
        }
    }
}
