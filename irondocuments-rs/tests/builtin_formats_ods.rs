// SPDX-License-Identifier: AGPL-3.0-or-later
//! Excel's built-in number formats, read from xlsx and exported to ODS.
//!
//! `tests/fixtures/lo/builtin_formats.xlsx` has one row per built-in id the ODS writer
//! expresses: column A holds the id, columns B-F one value each, and every value cell
//! is formatted with that id. `builtin_refused.xlsx` holds ids the writer refuses by
//! name, and is the one that stays a refusal. The LibreOffice part runs only where
//! `soffice` is found: set `IRON_SOFFICE` to its path, or install it at the default
//! Windows location. Otherwise it is reported and skipped.

use irondocuments::document::Document;
use irondocuments::sheet::Workbook;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Each built-in id of `builtin_formats.xlsx`, in row order: the format the reader keeps
/// for it, and the code that id means. A date id keeps its `builtin:N` spelling, because
/// the file's locale decides what that date shows.
const EXPRESSED: [(u32, &str, &str); 18] = [
    (
        5,
        r##""$"#,##0_);("$"#,##0)"##,
        r##""$"#,##0_);("$"#,##0)"##,
    ),
    (
        6,
        r##""$"#,##0_);[Red]("$"#,##0)"##,
        r##""$"#,##0_);[Red]("$"#,##0)"##,
    ),
    (
        7,
        r##""$"#,##0.00_);("$"#,##0.00)"##,
        r##""$"#,##0.00_);("$"#,##0.00)"##,
    ),
    (
        8,
        r##""$"#,##0.00_);[Red]("$"#,##0.00)"##,
        r##""$"#,##0.00_);[Red]("$"#,##0.00)"##,
    ),
    (11, "0.00E+00", "0.00E+00"),
    (14, "builtin:14", "m/d/yyyy"),
    (15, "builtin:15", "d-mmm-yy"),
    (16, "builtin:16", "d-mmm"),
    (17, "builtin:17", "mmm-yy"),
    (18, "builtin:18", "h:mm AM/PM"),
    (19, "builtin:19", "h:mm:ss AM/PM"),
    (20, "builtin:20", "h:mm"),
    (21, "builtin:21", "h:mm:ss"),
    (22, "builtin:22", "m/d/yyyy h:mm"),
    (45, "builtin:45", "mm:ss"),
    (46, "builtin:46", "[h]:mm:ss"),
    (47, "builtin:47", "mm:ss.0"),
    (48, "##0.0E+0", "##0.0E+0"),
];

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/lo/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn open(bytes: &[u8], name: &str) -> Workbook {
    let document = Document::open_with_hint(bytes, Some(name)).unwrap();
    irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap()
}

/// The format of the first value column of each row of the first sheet.
fn row_formats(workbook: &Workbook, rows: usize) -> Vec<Option<String>> {
    let sheet = &workbook.sheets[0];
    (0..rows as u32)
        .map(|row| sheet.cell(row, 1).and_then(|c| c.number_format.clone()))
        .collect()
}

/// A format with its quotes and escapes dropped and its letters lowered: the export writes
/// `$` and the brackets bare, which the same format reads as.
fn plain(code: &str) -> String {
    code.replace(['\\', '"'], "").to_lowercase()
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

#[test]
fn xlsx_keeps_built_in_dates_as_their_id_and_maps_the_rest_to_their_code() {
    let workbook = open(&fixture("builtin_formats.xlsx"), "builtin_formats.xlsx");
    let formats = row_formats(&workbook, EXPRESSED.len());
    for ((id, stored, _), got) in EXPRESSED.iter().zip(formats) {
        assert_eq!(got.as_deref(), Some(*stored), "built-in id {id}");
    }
}

#[test]
fn the_export_reads_back_with_the_format_each_built_in_id_means() {
    let bytes = fixture("builtin_formats.xlsx");
    let document = Document::open_with_hint(&bytes, Some("builtin_formats.xlsx")).unwrap();
    let exported =
        irondocuments::agent_ops::convert(&document, "builtin_formats.xlsx", "ods").unwrap();
    let again = open(&exported, "exported.ods");
    let formats = row_formats(&again, EXPRESSED.len());
    for ((id, _, code), got) in EXPRESSED.iter().zip(formats) {
        let got = got.unwrap_or_else(|| panic!("built-in id {id} lost its format"));
        assert_eq!(plain(&got), plain(code), "built-in id {id}");
    }
}

#[test]
fn libreoffice_shows_the_export_as_it_shows_the_original() {
    let Some(soffice) = soffice() else {
        return;
    };
    let work =
        std::env::temp_dir().join(format!("irondocs-builtin-formats-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let profile = work.join("profile");
    std::fs::create_dir_all(&work).unwrap();

    let name = "builtin_formats.xlsx";
    let original = work.join(name);
    std::fs::write(&original, fixture(name)).unwrap();
    let document = Document::open_with_hint(&fixture(name), Some(name)).unwrap();
    let exported = irondocuments::agent_ops::convert(&document, name, "ods").unwrap();
    let export_dir = work.join("export");
    std::fs::create_dir_all(&export_dir).unwrap();
    let export_path = export_dir.join("export.ods");
    std::fs::write(&export_path, &exported).unwrap();

    let from_original = shown_text(&soffice, &original, &profile, &work.join("orig"));
    let from_export = shown_text(&soffice, &export_path, &profile, &work.join("exp"));
    // Sanity: the original shows the dates the built-in ids name.
    assert!(from_original.contains("18-May-03"), "{from_original}");
    assert!(from_original.contains("1:37:37 PM"), "{from_original}");
    assert_eq!(from_export, from_original, "displayed text");
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn an_id_the_writer_cannot_express_is_refused_by_name_not_written_as_general() {
    let bytes = fixture("builtin_refused.xlsx");
    let document = Document::open_with_hint(&bytes, Some("builtin_refused.xlsx")).unwrap();
    let refused = irondocuments::agent_ops::convert(&document, "builtin_refused.xlsx", "ods");
    let why = format!(
        "{:?}",
        refused.expect_err("a locale-specific id is refused")
    );
    // The first refused cell is the CJK date at row 1.
    assert!(why.contains("builtin:27"), "{why}");
    assert!(why.contains("locale-specific"), "{why}");
}

/// LibreOffice's own ODS of the date and time ids (`builtin_dates.xlsx`), read by this
/// reader: its elapsed hours and fractional seconds are the data styles the reader must
/// take as the codes they are. The currency ids are not in it: LibreOffice writes their
/// symbol as the locale's, which the reader refuses by name.
#[test]
fn a_libreoffice_written_ods_reads_to_the_same_codes() {
    let workbook = open(&fixture("builtin_dates.ods"), "builtin_dates.ods");
    let expected: Vec<(u32, &str)> = EXPRESSED
        .iter()
        .filter(|(id, _, _)| !(5..=8).contains(id))
        .map(|(id, _, code)| (*id, *code))
        .collect();
    let formats = row_formats(&workbook, expected.len());
    for ((id, code), got) in expected.into_iter().zip(formats) {
        let got = got.unwrap_or_else(|| panic!("built-in id {id} lost its format"));
        assert_eq!(plain(&got), plain(code), "built-in id {id}");
    }
}
