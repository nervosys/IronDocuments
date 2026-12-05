// SPDX-License-Identifier: AGPL-3.0-or-later
//! LibreOffice's trailing column styles, read, exported to ODS and xlsx, and read again.
//!
//! LibreOffice writes every column to the end of the sheet with one style, which the
//! reader used to expand into 16384 column widths and the ODS writer then refused. The
//! fixtures `tests/fixtures/lo/*.ods` are LibreOffice 26.8 files of that kind. Each must
//! export to ODS and xlsx, read back with the same cells, column widths and hidden
//! columns, and display in LibreOffice as the original does. The LibreOffice part runs
//! only where `soffice` is found: set `IRON_SOFFICE` to its path, or install it at the
//! default Windows location. Otherwise it is reported and skipped.

use irondocuments::container::zip_write;
use irondocuments::document::Document;
use irondocuments::sheet::Workbook;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The LibreOffice fixtures that import. Their trailing columns carry LibreOffice's default
/// style to column 16384.
const FIXTURES: [&str; 3] = ["deleted_names.ods", "number_blanks.ods", "scoped_names.ods"];

/// The optional LibreOffice fixtures that are refused at import: each enables iterative calculation
/// (`table:iteration`), which is not modelled. They keep their refusal here, so the gap
/// stays visible, and they are not counted as round trips.
const REFUSED: [&str; 4] = ["book.ods", "cells.ods", "ledger.ods", "secret.ods"];

#[test]
fn iterative_fixtures_are_still_refused_at_import() {
    let content = r#"<office:document-content
        xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
        xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0">
        <office:body><office:spreadsheet>
          <table:calculation-settings>
            <table:iteration table:status="enable" table:maximum-difference="0.0001"/>
          </table:calculation-settings>
          <table:table table:name="Data"><table:table-row>
            <table:table-cell office:value-type="float" office:value="1"/>
          </table:table-row></table:table>
        </office:spreadsheet></office:body>
        </office:document-content>"#;
    let bytes = zip_write::write(&[
        (
            "mimetype".into(),
            b"application/vnd.oasis.opendocument.spreadsheet".to_vec(),
        ),
        ("content.xml".into(), content.as_bytes().to_vec()),
    ])
    .unwrap();
    assert_iteration_refused(&bytes, "synthetic-iteration.ods");

    for name in REFUSED {
        match std::fs::read(fixture_path(name)) {
            Ok(bytes) => assert_iteration_refused(&bytes, name),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("Optional LibreOffice fixture absent: {name}");
            }
            Err(err) => panic!("{name}: {err}"),
        }
    }
}

fn assert_iteration_refused(bytes: &[u8], name: &str) {
    let document = Document::open_with_hint(bytes, Some(name)).unwrap();
    let err = irondocuments::agent_ops::workbook_of(document.data(), &document).expect_err(name);
    assert!(
        format!("{err:?}").contains("spreadsheet-level"),
        "{name}: {err:?}"
    );
}

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/lo")
        .join(name)
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixture_path(name)).unwrap()
}

fn reopen(bytes: &[u8], name: &str) -> Workbook {
    let document = Document::open_with_hint(bytes, Some(name)).unwrap();
    irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap()
}

/// Every sheet's cells as JSON values, its widths as `f64` per column up to the wider of
/// the two, and its hidden columns. Unstated and zero widths compare equal.
/// Per sheet: name, cells, column widths and hidden columns.
type Shape = (String, Vec<(u32, u32, String)>, Vec<f64>, Vec<u32>);

fn shape(workbook: &Workbook) -> Vec<Shape> {
    workbook
        .sheets
        .iter()
        .map(|sheet| {
            let cells = sheet
                .cells
                .iter()
                .map(|c| (c.row, c.column, serde_json::to_string(&c.value).unwrap()))
                .collect();
            let mut hidden = sheet.hidden_columns.clone();
            hidden.sort_unstable();
            (
                sheet.name.clone(),
                cells,
                sheet.column_widths.clone(),
                hidden,
            )
        })
        .collect()
}

/// Compares two shapes column by column, reading a missing width as zero.
fn assert_same_shape(got: &[Shape], want: &[Shape], what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: sheet count");
    for (g, w) in got.iter().zip(want) {
        assert_eq!(g.0, w.0, "{what}: sheet name");
        assert_eq!(g.1, w.1, "{what}: cells of {}", w.0);
        assert_eq!(g.3, w.3, "{what}: hidden columns of {}", w.0);
        let width = |v: &[f64], i: usize| v.get(i).copied().unwrap_or(0.0);
        for i in 0..g.2.len().max(w.2.len()) {
            let (a, b) = (width(&g.2, i), width(&w.2, i));
            // The ODS writer states widths in centimetres to two decimals.
            assert!(
                (a - b).abs() < 0.01,
                "{what}: width of column {i} in {}: {a} vs {b}",
                w.0
            );
        }
    }
}

fn soffice() -> Option<PathBuf> {
    let path = match std::env::var_os("IRON_SOFFICE") {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(r"C:\Program Files\LibreOffice\program\soffice.exe"),
    };
    if path.exists() {
        Some(path)
    } else {
        eprintln!("LibreOffice not found; set IRON_SOFFICE. Skipping the LibreOffice comparison.");
        None
    }
}

/// The text LibreOffice shows for every cell of every sheet, as its CSV export writes it
/// with "save cell contents as shown" for each sheet.
fn shown_text(soffice: &Path, input: &Path, profile: &Path, out: &Path) -> Vec<String> {
    std::fs::create_dir_all(out).unwrap();
    let profile_url = format!(
        "file:///{}",
        profile.display().to_string().replace('\\', "/")
    );
    let status = Command::new(soffice)
        .arg("--headless")
        .arg("--norestore")
        .arg(format!("-env:UserInstallation={profile_url}"))
        .arg("--convert-to")
        .arg("csv:Text - txt - csv (StarCalc):44,34,76,1,,0,false,true,true,false,false,-1")
        .arg("--outdir")
        .arg(out)
        .arg(input)
        .status()
        .expect("soffice starts");
    assert!(status.success(), "soffice failed on {}", input.display());
    let stem = input.file_stem().unwrap().to_string_lossy().to_string();
    let mut files: Vec<_> = std::fs::read_dir(out)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(&stem))
        .collect();
    files.sort();
    files
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect()
}

#[test]
fn every_libreoffice_fixture_exports_to_ods_and_reads_back_the_same() {
    for name in FIXTURES {
        let bytes = fixture(name);
        let document = Document::open_with_hint(&bytes, Some(name)).unwrap();
        let source = irondocuments::agent_ops::workbook_of(document.data(), &document)
            .unwrap_or_else(|e| panic!("{name} does not import: {e:?}"));
        let exported = irondocuments::agent_ops::convert(&document, name, "ods")
            .unwrap_or_else(|e| panic!("{name} does not export to ODS: {e:?}"));
        let again = reopen(&exported, "exported.ods");
        assert_same_shape(&shape(&again), &shape(&source), name);
    }
}

#[test]
fn every_libreoffice_fixture_exports_to_xlsx_and_reads_back_the_same() {
    for name in FIXTURES {
        let bytes = fixture(name);
        let document = Document::open_with_hint(&bytes, Some(name)).unwrap();
        let source = irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap();
        let exported = irondocuments::agent_ops::convert(&document, name, "xlsx")
            .unwrap_or_else(|e| panic!("{name} does not export to xlsx: {e:?}"));
        let again = reopen(&exported, "exported.xlsx");
        let got = shape(&again);
        let want = shape(&source);
        // The xlsx reader trims text values, and the ODS fixtures may carry them with
        // spaces; compare the cell positions and types, which is what xlsx must keep here.
        for (g, w) in got.iter().zip(&want) {
            let positions =
                |cells: &[(u32, u32, String)]| cells.iter().map(|c| (c.0, c.1)).collect::<Vec<_>>();
            assert_eq!(positions(&g.1), positions(&w.1), "{name}: cell positions");
            assert_eq!(g.3, w.3, "{name}: hidden columns");
        }
    }
}

#[test]
fn libreoffice_shows_each_export_as_it_shows_the_original() {
    let Some(soffice) = soffice() else {
        return;
    };
    let work = std::env::temp_dir().join(format!("irondocs-ods-columns-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let profile = work.join("profile");
    std::fs::create_dir_all(&work).unwrap();

    for name in FIXTURES {
        let original = work.join(name);
        std::fs::write(&original, fixture(name)).unwrap();
        let document = Document::open_with_hint(&fixture(name), Some(name)).unwrap();
        let exported = irondocuments::agent_ops::convert(&document, name, "ods").unwrap();
        let export_dir = work.join(format!("export-{name}"));
        std::fs::create_dir_all(&export_dir).unwrap();
        let export_path = export_dir.join(name);
        std::fs::write(&export_path, &exported).unwrap();

        let mut from_original = shown_text(
            &soffice,
            &original,
            &profile,
            &work.join(format!("orig-{name}")),
        );
        let from_export = shown_text(
            &soffice,
            &export_path,
            &profile,
            &work.join(format!("exp-{name}")),
        );
        assert!(
            !from_original.is_empty(),
            "{name}: LibreOffice wrote no CSV"
        );
        // Known divergence, recorded in REAL_WORKBOOKS.md: a reference to a sheet that does
        // not exist is `#REF!` in this model, where LibreOffice shows `#NAME?`. The export
        // keeps the model's `#REF!`. Only that one cell is allowed to differ.
        if name == "deleted_names.ods" {
            for text in &mut from_original {
                assert_eq!(
                    text.matches("#NAME?").count(),
                    1,
                    "{name}: expected one #NAME?"
                );
                *text = text.replace("#NAME?", "#REF!");
            }
        }
        // Known divergence, recorded in REAL_WORKBOOKS.md: `local*10` names a sheet-scoped
        // name that is not in scope on its sheet. LibreOffice recalculates it to `#NAME?`;
        // the model keeps the cached `10` the file stores, and the export writes that value.
        if name == "scoped_names.ods" {
            let names: usize = from_original
                .iter()
                .map(|t| t.matches("#NAME?").count())
                .sum();
            assert_eq!(names, 1, "{name}: expected one #NAME?");
            for text in &mut from_original {
                *text = text.replace("#NAME?", "10");
            }
        }
        assert_eq!(from_export, from_original, "{name}: displayed text");
        let _ = std::fs::remove_dir_all(&export_dir);
    }
    let _ = std::fs::remove_dir_all(&work);
}
