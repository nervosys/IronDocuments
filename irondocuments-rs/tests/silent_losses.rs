// SPDX-License-Identifier: AGPL-3.0-or-later
//! Spreadsheet features the readers do not model are named in the import notes,
//! grouped per sheet and kind, rather than dropped without a word.
//!
//! `tests/fixtures/lo/silent/silent.xlsx` carries one of each feature, and its
//! `.xls` is LibreOffice's conversion of it. `frozen.xls` and `protected.xls` are
//! copies of that `.xls` with one flag each set (frozen panes, the structure
//! lock). `plain.xlsx` and `plain.xls` carry none of the features and must give
//! no notes. `build_silent.py` makes them.

use irondocuments::document::Document;
use irondocuments::sheet::Workbook;

fn open(file: &str) -> Result<Workbook, irondocuments::PdfError> {
    let bytes = std::fs::read(format!(
        "{}/tests/fixtures/lo/silent/{file}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let document = Document::open_with_hint(&bytes, Some(file)).unwrap();
    irondocuments::agent_ops::workbook_of(document.data(), &document)
}

fn notes(file: &str) -> Vec<String> {
    open(file).unwrap().import_notes
}

#[test]
fn xlsx_names_each_feature_it_does_not_import() {
    assert_eq!(
        notes("silent.xlsx"),
        vec![
            "workbook protection not imported; the structure opens unlocked",
            "Silent: 2 rows or columns grouped (outline levels) not imported; first column G, last row 5",
            "Silent!B2: rich-text cell kept as plain text, its run formatting is not imported",
            "Silent: sheet protection not imported; the sheet opens unprotected",
            "Silent: autofilter not imported, range A1:B3; the rows it hides stay hidden",
            "Silent: 3 conditional-format rules not imported; first range A1:B9 (cellIs), last range D1:D9 (expression)",
            "Silent: 2 data-validation rules not imported; first range E1:E5 (list), last range F1:F5 (whole)",
            "Silent: cell comment at A2 not imported",
            "Silent: drawing object not imported (H2)",
            "Silent: table at A12:B13 is kept as its cells, not as a table",
        ]
    );
}

#[test]
fn xls_names_each_feature_it_does_not_import() {
    assert_eq!(
        notes("silent.xls"),
        vec![
            "Silent: sheet protection not imported; the sheet opens unprotected",
            "Silent: autofilter not imported; the rows it hides stay hidden",
            "Silent: 2 rows or columns grouped (outline levels) not imported; first column G, last row 5",
            "Silent!B2: rich-text cell kept as plain text, its run formatting is not imported",
            "Silent: 2 data-validation rules not imported; first rule 1, last rule 2",
            "Silent: drawing object not imported (object 1)",
            "Silent: cell comment at A2 not imported",
            "Silent: 3 conditional-format rules not imported; first range A1:B9, last range D1:D9",
        ]
    );
}

#[test]
fn xls_names_frozen_panes_when_the_sheet_has_them() {
    let frozen = notes("frozen.xls");
    assert!(
        frozen.contains(&"Silent: frozen panes not imported".to_string()),
        "{frozen:?}"
    );
    // The flag is the only change from silent.xls.
    assert_eq!(frozen.len(), notes("silent.xls").len() + 1, "{frozen:?}");
}

#[test]
fn xls_names_workbook_protection_when_the_globals_lock_it() {
    // LibreOffice's .xls of the fixture carries no structure lock, so the lock is
    // checked on protected.xls, a copy with the globals PROTECT record set.
    let protected = notes("protected.xls");
    assert_eq!(
        protected.first().map(String::as_str),
        Some("workbook protection not imported; the structure opens unlocked"),
        "{protected:?}"
    );
    assert_eq!(
        protected.len(),
        notes("silent.xls").len() + 1,
        "{protected:?}"
    );
}

#[test]
fn plain_workbooks_give_no_notes() {
    for file in ["plain.xlsx", "plain.xls"] {
        assert!(notes(file).is_empty(), "{file}: {:?}", notes(file));
    }
}

#[test]
fn ods_refuses_a_workbook_with_these_features_rather_than_dropping_them() {
    // The ODS reader refuses at spreadsheet level, so the workbook is not
    // imported half-way. The refusal names the level, not the feature.
    assert!(open("silent.ods").is_err());
}
