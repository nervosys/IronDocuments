// SPDX-License-Identifier: AGPL-3.0-or-later
//! A defined name whose target was deleted, as LibreOffice writes it: the error
//! `#ref!` with no formula prefix. It imports as `#REF!`, and a cell that
//! refers to a missing sheet imports and evaluates to `#REF!`.

use irondocuments::document::Document;
use irondocuments::sheet::{Value, Workbook};

fn reopen(bytes: &[u8], name: &str) -> Workbook {
    let document = Document::open_with_hint(bytes, Some(name)).unwrap();
    irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap()
}

#[test]
fn a_libreoffice_name_for_a_deleted_target_imports_as_ref() {
    let bytes = std::fs::read(format!(
        "{}/tests/fixtures/lo/deleted_names.ods",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let mut wb = reopen(&bytes, "deleted_names.ods");
    let gone = wb
        .defined_names
        .iter()
        .find(|dn| dn.name == "Gone")
        .unwrap();
    assert_eq!(gone.refers_to, "#REF!");
    assert_eq!(gone.sheet, None);

    irondocuments::calc::recalculate(&mut wb);
    let data = &wb.sheets[0];
    assert_eq!(
        data.cell(1, 0).unwrap().value,
        Value::Error(irondocuments::sheet::CellError::Ref)
    );
    assert_eq!(
        data.cell(2, 0).unwrap().value,
        Value::Error(irondocuments::sheet::CellError::Ref)
    );
    assert_eq!(data.cell(3, 0).unwrap().value, Value::Number(2.0));
}
