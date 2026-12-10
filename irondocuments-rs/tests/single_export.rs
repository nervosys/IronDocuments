// SPDX-License-Identifier: AGPL-3.0-or-later
//! `SINGLE` (implicit intersection) through the xlsx and ODS writers, checked
//! against LibreOffice 26.8 where it is installed. Excel's `_xlfn.SINGLE` is
//! written and read back; LibreOffice does not know it, so its cell shows
//! `#NAME?`, and the other cells must still be right. ODS has no `SINGLE`, so a
//! wrapping `SINGLE` is dropped (LibreOffice intersects an ordinary formula
//! itself) and any other is refused by name.

use std::path::{Path, PathBuf};
use std::process::Command;

use irondocuments::agent_ops;
use irondocuments::container::zip::ZipArchive;
use irondocuments::document::Document;
use irondocuments::sheet::{Cell, Sheet, Value, Workbook};

/// A1:A3 = 1, 2, 3; B2 = SINGLE(A1:A3); C1 = 7; D1 = SUM(A1:A3). The formula
/// cells carry no cached value, so LibreOffice must compute them.
fn workbook(single: &str) -> Workbook {
    let mut sheet = Sheet::new("Sheet1");
    for (row, value) in [(0, 1.0), (1, 2.0), (2, 3.0)] {
        sheet.set(Cell::new(row, 0, Value::Number(value)));
    }
    sheet.set(Cell::new(0, 2, Value::Number(7.0)));
    sheet.set(Cell::computed(1, 1, single, Value::Empty));
    sheet.set(Cell::computed(0, 3, "SUM(A1:A3)", Value::Empty));
    Workbook {
        styles: Default::default(),
        sheets: vec![sheet],
        defined_names: Vec::new(),
        import_notes: Vec::new(),
        date_1904: false,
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
        eprintln!("LibreOffice not found; set IRON_SOFFICE. Skipping.");
        None
    }
}

/// The text LibreOffice shows for each cell of the first sheet, as the CSV
/// export writes it with "save cell contents as shown".
fn shown(soffice: &Path, input: &Path, tag: &str) -> Vec<Vec<String>> {
    let dir = std::env::temp_dir().join(format!("irondocs-single-{tag}"));
    std::fs::create_dir_all(&dir).unwrap();
    let profile = dir.join("profile");
    let profile_url = format!(
        "file:///{}",
        profile.display().to_string().replace(char::from(92u8), "/")
    );
    let status = Command::new(soffice)
        .arg("--headless")
        .arg("--norestore")
        .arg(format!("-env:UserInstallation={profile_url}"))
        .arg("--convert-to")
        .arg("csv:Text - txt - csv (StarCalc):44,34,76,1,,1033,false,true,true")
        .arg("--outdir")
        .arg(&dir)
        .arg(input)
        .status()
        .expect("soffice starts");
    assert!(status.success(), "soffice failed on {}", input.display());
    let stem = input.file_stem().unwrap().to_string_lossy().to_string();
    let text = std::fs::read_to_string(dir.join(format!("{stem}.csv"))).unwrap();
    text.lines()
        .map(|line| line.split(',').map(str::to_string).collect())
        .collect()
}

fn cell(grid: &[Vec<String>], row: usize, column: usize) -> &str {
    grid.get(row)
        .and_then(|r| r.get(column))
        .map(String::as_str)
        .unwrap_or("")
}

#[test]
fn xlsx_writes_the_excel_spelling_reads_it_back_and_libreoffice_opens_it() {
    let bytes = irondocuments::writer::xlsx(&workbook("SINGLE(A1:A3)")).unwrap();

    // The file carries Excel's spelling, and our reader gives the engine's back.
    let zip = ZipArchive::open(&bytes).unwrap();
    let sheet_xml = zip.read_to_string("xl/worksheets/sheet1.xml").unwrap();
    assert!(
        sheet_xml.contains("<f>_xlfn.SINGLE(A1:A3)</f>"),
        "{sheet_xml}"
    );
    let document = Document::open_with_hint(&bytes, Some("single.xlsx")).unwrap();
    let back = agent_ops::workbook_of(document.data(), &document).unwrap();
    assert_eq!(
        back.sheets[0].cell(1, 1).unwrap().formula.as_deref(),
        Some("SINGLE(A1:A3)")
    );

    let Some(soffice) = soffice() else { return };
    let dir = std::env::temp_dir().join("irondocs-single-xlsx-in");
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("single.xlsx");
    std::fs::write(&input, &bytes).unwrap();
    let grid = shown(&soffice, &input, "xlsx");
    // LibreOffice has no SINGLE, so its cell is an error; the rest are intact.
    assert_eq!(cell(&grid, 1, 1), "#NAME?");
    assert_eq!(cell(&grid, 1, 0), "2");
    assert_eq!(cell(&grid, 0, 2), "7");
    assert_eq!(cell(&grid, 0, 3), "6");
}

#[test]
fn ods_drops_a_wrapping_single_and_libreoffice_gives_the_same_value() {
    let Some(soffice) = soffice() else {
        // Without LibreOffice the drop is still checked by the writer's own tests.
        let bytes = irondocuments::writer::ods(&workbook("SINGLE(A1:A3)")).unwrap();
        assert!(!bytes.is_empty());
        return;
    };
    let bytes = irondocuments::writer::ods(&workbook("SINGLE(A1:A3)")).unwrap();
    let dir = std::env::temp_dir().join("irondocs-single-ods-in");
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("single.ods");
    std::fs::write(&input, &bytes).unwrap();
    let grid = shown(&soffice, &input, "ods");
    // Row 2 of A1:A3 is 2: the implicit intersection of the formula cell's row.
    assert_eq!(cell(&grid, 1, 1), "2");
    assert_eq!(cell(&grid, 0, 2), "7");
    assert_eq!(cell(&grid, 0, 3), "6");
}

#[test]
fn ods_refuses_a_single_inside_an_expression_by_name() {
    let error = irondocuments::writer::ods(&workbook("SUM(SINGLE(A1:A3))")).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("SINGLE (implicit intersection) has no ODS form"),
        "{error}"
    );
}
