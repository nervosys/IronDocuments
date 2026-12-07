// SPDX-License-Identifier: AGPL-3.0-or-later
//! Fractions, `?` digit placeholders and `*` repeat-fill, through ODS.
//!
//! `tests/fixtures/lo/fraction_fill.xlsx` has one row per format: column A names it, and
//! columns B-H hold one value each (1234.5, -1234.5, 0, 0.333, 2.75, -2.75, 0.5; the
//! accounting rows also hold text). The first 44 rows are custom codes; the last six are
//! the built-in ids 12, 13 and 41-44, which the xlsx names by id alone.
//! `fraction_fill_libreoffice.ods` is LibreOffice's own ODS of the same workbook without
//! its currency rows, so its data styles are LibreOffice's shapes. LibreOffice writes a
//! currency symbol as the locale's, which the reader refuses by name (see `builtin_dates`),
//! so those rows are checked only through the export and LibreOffice's display.
//!
//! The LibreOffice part runs only where `soffice` is found: set `IRON_SOFFICE` to its path,
//! or install it at the default Windows location. Otherwise it is reported and skipped.

use irondocuments::agent_ops::{convert, workbook_of};
use irondocuments::document::Document;
use irondocuments::sheet::{Cell, Value, Workbook};
use std::path::{Path, PathBuf};
use std::process::Command;

/// One row of the workbook: a custom code, or a built-in id whose code is the en-US one.
enum Row {
    Custom(&'static str),
    Builtin(u32),
}

const ROWS: [Row; 50] = [
    Row::Custom(r#"# ?/?"#),
    Row::Custom(r#"?/?"#),
    Row::Custom(r#"# ??/??"#),
    Row::Custom(r#"??/??"#),
    Row::Custom(r#"# ?/8"#),
    Row::Custom(r#"# ?/16"#),
    Row::Custom(r#"# ??/8"#),
    Row::Custom(r#"# ?/100"#),
    Row::Custom(r#"# ?/10"#),
    Row::Custom(r#"# ?/2"#),
    Row::Custom(r#"# ?/4"#),
    Row::Custom(r#"0/100"#),
    Row::Custom(r#"0/8"#),
    Row::Custom(r#"?/8"#),
    Row::Custom(r#"??/8"#),
    Row::Custom(r#"0/16"#),
    Row::Custom(r#"0 ?/?"#),
    Row::Custom(r#"0 ??/??"#),
    Row::Custom(r#"# ???/??"#),
    Row::Custom(r#"0 ?/8"#),
    Row::Custom(r#"??0.00"#),
    Row::Custom(r#"???.??"#),
    Row::Custom(r#"0.0??"#),
    Row::Custom(r#"0.??"#),
    Row::Custom(r#"?0.0?"#),
    Row::Custom(r#"??0"#),
    Row::Custom(r#"?0"#),
    Row::Custom(r#"??.00"#),
    Row::Custom(r#"???0.0??"#),
    Row::Custom(r#"0.00?"#),
    Row::Custom(r#"#.??"#),
    Row::Custom(r#"?"#),
    Row::Custom(r#"??"#),
    Row::Custom(r#"*-#,##0"#),
    Row::Custom(r#"*x0"#),
    Row::Custom(r#"0*x"#),
    Row::Custom(r#"0.0*x"#),
    Row::Custom(r#"*.0"#),
    Row::Custom(r#"0*-"#),
    Row::Custom(r#"_(* #,##0_);_(* \(#,##0\);_(* "-"_);_(@_)"#),
    Row::Custom(r#"_("$"* #,##0_);_("$"* \(#,##0\);_("$"* "-"_);_(@_)"#),
    Row::Custom(r#"_(* #,##0.00_);_(* \(#,##0.00\);_(* "-"??_);_(@_)"#),
    Row::Custom(r#"_("$"* #,##0.00_);_("$"* \(#,##0.00\);_("$"* "-"??_);_(@_)"#),
    Row::Custom(r#"_(* #,##0.00_);_(* \(#,##0.00\);_(* "-"??_);_(@_)"#),
    Row::Builtin(12),
    Row::Builtin(13),
    Row::Builtin(41),
    Row::Builtin(42),
    Row::Builtin(43),
    Row::Builtin(44),
];

/// The en-US code of a built-in id: the codes ECMA-376 gives for these ids.
fn builtin(id: u32) -> &'static str {
    match id {
        12 => "# ?/?",
        13 => "# ??/??",
        41 => r#"_(* #,##0_);_(* \(#,##0\);_(* "-"_);_(@_)"#,
        42 => r#"_("$"* #,##0_);_("$"* \(#,##0\);_("$"* "-"_);_(@_)"#,
        43 => r#"_(* #,##0.00_);_(* \(#,##0.00\);_(* "-"??_);_(@_)"#,
        44 => r#"_("$"* #,##0.00_);_("$"* \(#,##0.00\);_("$"* "-"??_);_(@_)"#,
        _ => panic!("id {id} is not in the fixture"),
    }
}

fn code_of(row: &Row) -> String {
    match row {
        Row::Custom(code) => (*code).to_string(),
        Row::Builtin(id) => builtin(*id).to_string(),
    }
}

/// A format with its quotes and escapes dropped and its letters lowered: the export writes
/// the quoted literals bare, which the same format reads as.
fn plain(code: &str) -> String {
    code.replace(['\\', '"'], "").to_lowercase()
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/lo/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn open(bytes: &[u8], name: &str) -> Workbook {
    let document = Document::open_with_hint(bytes, Some(name)).unwrap();
    workbook_of(bytes, &document).unwrap()
}

/// The format of each of the first `rows` rows' first value column, as read.
fn formats_of(workbook: &Workbook, rows: usize) -> Vec<Option<String>> {
    let sheet = &workbook.sheets[0];
    (0..rows as u32)
        .map(|row| sheet.cell(row, 1).and_then(|c| c.number_format.clone()))
        .collect()
}

fn assert_formats(workbook: &Workbook, what: &str) {
    for (index, (row, got)) in ROWS
        .iter()
        .zip(formats_of(workbook, ROWS.len()))
        .enumerate()
    {
        let got = got.unwrap_or_else(|| panic!("{what}: row {index} lost its format"));
        assert_eq!(plain(&got), plain(&code_of(row)), "{what}: row {index}");
    }
}

/// The rows LibreOffice's fixture holds: all but the currency rows.
fn libreoffice_rows() -> Vec<&'static Row> {
    ROWS.iter()
        .filter(|row| !code_of(row).contains('$'))
        .collect()
}

fn assert_libreoffice_formats(workbook: &Workbook, what: &str) {
    let rows = libreoffice_rows();
    for (index, (row, got)) in rows
        .iter()
        .zip(formats_of(workbook, rows.len()))
        .enumerate()
    {
        let got = got.unwrap_or_else(|| panic!("{what}: row {index} lost its format"));
        assert_eq!(plain(&got), plain(&code_of(row)), "{what}: row {index}");
    }
}

#[test]
fn the_workbook_reads_each_row_as_its_code() {
    assert_formats(
        &open(&fixture("fraction_fill.xlsx"), "fraction_fill.xlsx"),
        "xlsx",
    );
}

#[test]
fn an_ods_export_reads_back_with_the_same_formats() {
    let bytes = fixture("fraction_fill.xlsx");
    let document = Document::open_with_hint(&bytes, Some("fraction_fill.xlsx")).unwrap();
    let exported = convert(&document, "fraction_fill.xlsx", "ods").unwrap();
    assert_formats(&open(&exported, "exported.ods"), "export");
}

/// LibreOffice's own ODS of the workbook reads to the same formats, so the reader takes
/// LibreOffice's shapes for fractions, `?` placeholders and `*` fills as the codes they are.
#[test]
fn a_libreoffice_written_ods_reads_to_the_same_formats() {
    let bytes = fixture("fraction_fill_libreoffice.ods");
    assert_libreoffice_formats(
        &open(&bytes, "fraction_fill_libreoffice.ods"),
        "LibreOffice",
    );
}

/// Exporting what LibreOffice wrote and reading it back gives the same formats again.
#[test]
fn a_libreoffice_ods_exports_and_reads_back_unchanged() {
    let bytes = fixture("fraction_fill_libreoffice.ods");
    let document = Document::open_with_hint(&bytes, Some("fraction_fill_libreoffice.ods")).unwrap();
    let exported = convert(&document, "fraction_fill_libreoffice.ods", "ods").unwrap();
    let rows = libreoffice_rows().len();
    let before = formats_of(&open(&bytes, "fraction_fill_libreoffice.ods"), rows);
    let after = formats_of(&open(&exported, "again.ods"), rows);
    assert_eq!(before, after);
}

/// A denominator the model cannot express is refused by name where a cell uses it.
#[test]
fn a_fraction_the_model_cannot_express_is_refused_by_name() {
    let mut workbook = Workbook::default();
    let mut sheet = irondocuments::sheet::Sheet::new("Refused");
    let mut cell = Cell::new(0, 0, Value::Number(1.0));
    cell.number_format = Some("# ???/?????".into());
    sheet.set(cell);
    workbook.sheets.push(sheet);
    let bytes = irondocuments::writer::xlsx(&workbook).unwrap();
    let document = Document::open_with_hint(&bytes, Some("refused.xlsx")).unwrap();
    let refused = convert(&document, "refused.xlsx", "ods");
    let why = format!(
        "{:?}",
        refused.expect_err("a five-digit denominator is refused")
    );
    assert!(why.contains("denominator"), "{why}");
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

/// The text LibreOffice shows for each cell of the first sheet, as its CSV export writes it
/// with "save cell contents as shown".
fn shown_text(soffice: &Path, input: &Path, profile: &Path, out: &Path) -> String {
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
        .arg("csv:Text - txt - csv (StarCalc):44,34,76,1,,1033,false,true,true")
        .arg("--outdir")
        .arg(out)
        .arg(input)
        .status()
        .expect("soffice starts");
    assert!(status.success(), "soffice failed on {}", input.display());
    let stem = input.file_stem().unwrap().to_string_lossy().to_string();
    std::fs::read_to_string(out.join(format!("{stem}.csv"))).unwrap()
}

/// LibreOffice shows the export as it shows the workbook, cell for cell: the fractions,
/// the placeholders, the fills and the accounting rows.
#[test]
fn libreoffice_shows_the_export_as_it_shows_the_workbook() {
    let Some(soffice) = soffice() else {
        return;
    };
    let work = std::env::temp_dir().join(format!("irondocs-fraction-fill-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let profile = work.join("profile");
    std::fs::create_dir_all(&work).unwrap();

    let name = "fraction_fill.xlsx";
    let original = work.join(name);
    std::fs::write(&original, fixture(name)).unwrap();
    let document = Document::open_with_hint(&fixture(name), Some(name)).unwrap();
    let exported = convert(&document, name, "ods").unwrap();
    let export_dir = work.join("export");
    std::fs::create_dir_all(&export_dir).unwrap();
    let export_path = export_dir.join("export.ods");
    std::fs::write(&export_path, &exported).unwrap();

    let from_original = shown_text(&soffice, &original, &profile, &work.join("orig"));
    let from_export = shown_text(&soffice, &export_path, &profile, &work.join("exp"));
    // Sanity: the original shows the whole-part fraction and an accounting negative as written.
    assert!(from_original.contains("1234 1/2"), "{from_original}");
    assert!(from_original.contains(" (1,235)"), "{from_original}");
    assert_eq!(from_export, from_original, "displayed text");
    let _ = std::fs::remove_dir_all(&work);
}
