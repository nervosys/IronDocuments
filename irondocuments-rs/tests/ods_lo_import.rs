// SPDX-License-Identifier: AGPL-3.0-or-later
//! Probe: imports a LibreOffice-written .ods named by IRON_LO_ODS.
//! Run with `cargo test --test ods_lo_import -- --ignored --nocapture`.

use irondocuments::document::Document;
use irondocuments::sheet::Workbook;

#[test]
#[ignore = "needs IRON_LO_ODS pointing at a LibreOffice-written .ods"]
fn reads_libreoffice_written_ods() {
    let path = std::env::var("IRON_LO_ODS").expect("IRON_LO_ODS");
    let bytes = std::fs::read(&path).unwrap();
    let document = Document::open_with_hint(&bytes, Some(&path)).unwrap();
    let book: Workbook = irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap();
    for sheet in &book.sheets {
        println!(
            "sheet {:?} widths {:?} heights {:?}",
            sheet.name, sheet.column_widths, sheet.row_heights
        );
        for row in sheet.rows() {
            println!("  {:?}", row);
        }
    }
}
