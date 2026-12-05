// SPDX-License-Identifier: AGPL-3.0-or-later
//! Number formats with sections, conditions and colours, through ODS.
//!
//! The fixtures `tests/fixtures/lo/number_sections.{ods,xlsx}` were written by LibreOffice
//! 26.8: the `.ods` from a generated xlsx of the section matrix, the `.xlsx` from that `.ods`.
//! Column `c` of row 0 holds the format `CODES[c]`, and each row holds one value. The
//! LibreOffice part runs only where `soffice` is found: set `IRON_SOFFICE` to its path, or
//! install it at the default Windows location. Otherwise it is reported and skipped.

use irondocuments::document::Document;
use irondocuments::sheet::Workbook;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The format of each column, as the model reads and writes it: the canonical code. The
/// canonical code writes `$`, `(`, `)` and `-` bare, which Excel reads as the quoted form.
const CODES: [&str; 17] = [
    "0",
    "[Red]0",
    "0;[Red]-0",
    "$#,##0_);($#,##0)",
    "#,##0.00;(#,##0.00);-",
    "0;-0;\"z\"",
    "0;-0;0;\"T:\"@",
    "[>100]\"big \"0;0.00",
    "[<0]\"neg \"0;[>100]\"big \"0;0",
    "[<-5]0;0.0",
    "[Cyan]0;[Magenta]-0;[Yellow]0;[White]@",
    "[Blue]#,##0.0;[Green]-#,##0.0",
    "[Black]0;-0",
    "[>=10]0;[<=-10]-0;0.00",
    "[=0]\"zero\";0.00",
    "[Red][>100]0;0.0",
    "0.00;[Red]-0.00;0",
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

/// The format of each column, read from the first row.
fn codes_of(workbook: &Workbook) -> Vec<String> {
    let sheet = &workbook.sheets[0];
    (0..CODES.len() as u32)
        .map(|column| {
            sheet
                .cell(0, column)
                .and_then(|c| c.number_format.clone())
                .unwrap_or_default()
        })
        .collect()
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

/// The text LibreOffice shows for each cell of the first sheet, as its CSV export writes
/// it with "save cell contents as shown".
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
        .arg("csv:Text - txt - csv (StarCalc):44,34,76,1,,0,false,true,true")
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
fn libreoffice_sections_import_to_their_codes() {
    let workbook = open(&fixture("number_sections.ods"), "number_sections.ods");
    assert_eq!(codes_of(&workbook), CODES);
}

#[test]
fn libreoffice_sections_xlsx_imports_to_the_same_codes() {
    let workbook = open(&fixture("number_sections.xlsx"), "number_sections.xlsx");
    // The xlsx is LibreOffice's own writing of the same formats. It spells colour names in
    // capitals (`[RED]`), which the reader keeps as written, so the comparison ignores case.
    // LibreOffice writes a colour after a condition (`[>100][RED]`); the canonical code puts
    // the colour first. The two are the same format.
    let plain = |code: &str| {
        code.replace(['\\', '"'], "")
            .to_lowercase()
            .replace("[>100][red]", "[red][>100]")
    };
    for (got, want) in codes_of(&workbook).iter().zip(CODES) {
        assert_eq!(plain(got), plain(want), "column format");
    }
}

#[test]
fn sections_export_to_ods_and_read_back_with_the_same_codes() {
    let bytes = fixture("number_sections.ods");
    let document = Document::open_with_hint(&bytes, Some("number_sections.ods")).unwrap();
    let exported =
        irondocuments::agent_ops::convert(&document, "number_sections.ods", "ods").unwrap();
    let again = open(&exported, "exported.ods");
    assert_eq!(codes_of(&again), CODES);
}

#[test]
fn libreoffice_shows_each_export_as_it_shows_the_original() {
    let Some(soffice) = soffice() else {
        return;
    };
    let work =
        std::env::temp_dir().join(format!("irondocs-number-sections-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let profile = work.join("profile");
    std::fs::create_dir_all(&work).unwrap();

    for name in ["number_sections.ods", "number_sections.xlsx"] {
        let original = work.join(name);
        std::fs::write(&original, fixture(name)).unwrap();
        let document = Document::open_with_hint(&fixture(name), Some(name)).unwrap();
        let exported = irondocuments::agent_ops::convert(&document, name, "ods").unwrap();
        let export_dir = work.join(format!("export-{name}"));
        std::fs::create_dir_all(&export_dir).unwrap();
        let export_path = export_dir.join("export.ods");
        std::fs::write(&export_path, &exported).unwrap();

        let from_original = shown_text(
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
            from_original.contains("big 1235"),
            "{name}: {from_original}"
        );
        assert_eq!(from_export, from_original, "{name}: displayed text");
    }
    let _ = std::fs::remove_dir_all(&work);
}
