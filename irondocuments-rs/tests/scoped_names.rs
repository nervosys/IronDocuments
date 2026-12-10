// SPDX-License-Identifier: AGPL-3.0-or-later
//! Sheet-scoped defined names: read from and written to xlsx (`localSheetId`) and
//! ods (table-level named expressions), and the name a formula resolves to when a
//! sheet-scoped name and a workbook name share a spelling.

use irondocuments::document::Document;
use irondocuments::sheet::{Cell, DefinedName, Sheet, Value, Workbook};

/// `Data` holds 1, 2 and 3 in A1:A3. `Summary` holds `Rate*10` in A1 and in A2
/// `Local*10`, where `Rate` is a workbook name for `Data!$A$2` and also a name
/// scoped to `Summary` for `Data!$A$3`. `Local` is scoped to `Data`.
fn book() -> Workbook {
    let mut data = Sheet::new("Data");
    for row in 0..3 {
        data.set(Cell::new(row, 0, Value::Number(f64::from(row + 1))));
    }
    let mut summary = Sheet::new("Summary");
    summary.set(Cell::computed(0, 0, "Rate*10", Value::Empty));
    summary.set(Cell::computed(1, 0, "Local*10", Value::Empty));
    let mut wb = Workbook {
        styles: Default::default(),
        sheets: vec![data, summary],
        defined_names: vec![
            DefinedName {
                name: "Rate".into(),
                refers_to: "Data!$A$2".into(),
                sheet: None,
            },
            DefinedName {
                name: "Rate".into(),
                refers_to: "Data!$A$3".into(),
                sheet: Some(1),
            },
            DefinedName {
                name: "Local".into(),
                refers_to: "Data!$A$1".into(),
                sheet: Some(0),
            },
        ],
        import_notes: Vec::new(),
        date_1904: false,
    };
    irondocuments::calc::recalculate(&mut wb);
    wb
}

fn value(wb: &Workbook, sheet: usize, row: u32) -> Value {
    wb.sheets[sheet].cell(row, 0).unwrap().value.clone()
}

fn reopen(bytes: &[u8], name: &str) -> Workbook {
    let document = Document::open_with_hint(bytes, Some(name)).unwrap();
    irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap()
}

/// The names with their scopes and targets. ODS keeps workbook names ahead of each
/// sheet's names, so the comparison does not depend on order.
fn scopes(wb: &Workbook) -> Vec<(String, Option<u32>, String)> {
    let mut names: Vec<_> = wb
        .defined_names
        .iter()
        .map(|dn| (dn.name.clone(), dn.sheet, dn.refers_to.clone()))
        .collect();
    names.sort();
    names
}

#[test]
fn a_sheet_scoped_name_wins_over_the_workbook_name_on_its_sheet() {
    let wb = book();
    assert_eq!(
        value(&wb, 1, 0),
        Value::Number(30.0),
        "Summary sees its own Rate, Data!A3"
    );
    assert_eq!(
        value(&wb, 1, 1),
        Value::Number(10.0),
        "Local is scoped to Data and found from Summary, as before"
    );
}

#[test]
fn a_workbook_name_still_serves_every_other_sheet() {
    let mut wb = book();
    wb.sheets[0].set(Cell::computed(5, 0, "Rate*10", Value::Empty));
    irondocuments::calc::recalculate(&mut wb);
    assert_eq!(
        value(&wb, 0, 5),
        Value::Number(20.0),
        "Data has no scoped Rate, so Data!A2 is used"
    );
}

#[test]
fn an_xlsx_keeps_scopes_and_resolution() {
    let wb = book();
    let saved = irondocuments::writer::xlsx(&wb).unwrap();
    let mut back = reopen(&saved, "scoped.xlsx");
    assert_eq!(scopes(&back), scopes(&wb));
    irondocuments::calc::recalculate(&mut back);
    assert_eq!(value(&back, 1, 0), Value::Number(30.0));
    assert_eq!(value(&back, 1, 1), Value::Number(10.0));
}

#[test]
fn an_ods_keeps_scopes_and_resolution() {
    let wb = book();
    let saved = irondocuments::writer::ods(&wb).unwrap();
    let mut back = reopen(&saved, "scoped.ods");
    assert_eq!(scopes(&back), scopes(&wb));
    irondocuments::calc::recalculate(&mut back);
    assert_eq!(value(&back, 1, 0), Value::Number(30.0));
    assert_eq!(value(&back, 1, 1), Value::Number(10.0));
}

/// Writes the workbook as xlsx and ods for LibreOffice to open. Ignored by default:
/// set `IRON_LO_OUT` to a directory and run with `--ignored`. Then convert each file
/// with `soffice --headless --convert-to ods` (or csv) and check the scoped names
/// survive, and that `Summary!A1` shows 30.
#[test]
#[ignore]
fn writes_scoped_names_for_libreoffice() {
    let Ok(dir) = std::env::var("IRON_LO_OUT") else {
        return;
    };
    let wb = book();
    std::fs::write(
        format!("{dir}/scoped.xlsx"),
        irondocuments::writer::xlsx(&wb).unwrap(),
    )
    .unwrap();
    std::fs::write(
        format!("{dir}/scoped.ods"),
        irondocuments::writer::ods(&wb).unwrap(),
    )
    .unwrap();
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/lo/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

/// The same workbook, as LibreOffice 26.8 wrote it from our xlsx (`xl/workbook.xml`
/// `localSheetId`) and as LibreOffice wrote it to ods (table-level named ranges).
#[test]
fn libreoffice_written_scoped_names_read_with_their_scopes() {
    let mut expected = vec![
        ("Local".to_string(), Some(0), "Data!$A$1".to_string()),
        ("Rate".to_string(), None, "Data!$A$2".to_string()),
        ("Rate".to_string(), Some(1), "Data!$A$3".to_string()),
    ];
    expected.sort();
    for name in ["scoped_names.xlsx", "scoped_names.ods"] {
        let mut wb = reopen(&fixture(name), name);
        assert_eq!(scopes(&wb), expected, "{name}");
        irondocuments::calc::recalculate(&mut wb);
        assert_eq!(
            value(&wb, 1, 0),
            Value::Number(30.0),
            "{name}: Summary sees its own Rate"
        );
    }
}
