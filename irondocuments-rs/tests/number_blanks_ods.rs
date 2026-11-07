// SPDX-License-Identifier: AGPL-3.0-or-later
//! Excel's `_c` padding in number formats, exported to ODS and read by LibreOffice.
//!
//! The fixtures `tests/fixtures/lo/number_blanks.{ods,xlsx}` were written by
//! LibreOffice 26.8: the `.ods` from a hand-made xlsx, the `.xlsx` from that `.ods`.
//! The export must read back with the same codes here, and LibreOffice must show
//! the same text for the export as it shows for the `.xlsx`. The LibreOffice part
//! runs only where `soffice` is found: set `IRON_SOFFICE` to its path, or install
//! it at the default Windows location. Otherwise it is reported and skipped.

use irondocuments::document::Document;
use irondocuments::sheet::Workbook;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The codes the fixture carries, one per column, as the reader gives them.
const CODES: [&str; 6] = [
    "#,##0_)",
    "$#,##0_)",
    "0.00_-",
    "_)0.00",
    "0.00_)\"kg\"",
    "#,##0.00_)",
];

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/lo/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn reopen(bytes: &[u8], name: &str) -> Workbook {
    let document = Document::open_with_hint(bytes, Some(name)).unwrap();
    irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap()
}

fn codes_of(workbook: &Workbook) -> Vec<String> {
    let sheet = &workbook.sheets[0];
    (0..CODES.len() as u32)
        .map(|row| {
            sheet
                .cell(row, 0)
                .and_then(|c| c.number_format.clone())
                .unwrap_or_default()
        })
        .collect()
}

fn values_of(workbook: &Workbook) -> Vec<(u32, u32, serde_json::Value)> {
    workbook.sheets[0]
        .cells
        .iter()
        .map(|c| (c.row, c.column, serde_json::to_value(&c.value).unwrap()))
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

/// The text LibreOffice shows for each cell of the first sheet, as its CSV export
/// writes it with "save cell contents as shown".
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
    let stem = input.file_stem().unwrap();
    std::fs::read_to_string(out.join(format!("{}.csv", stem.to_string_lossy()))).unwrap()
}

#[test]
fn the_libreoffice_fixture_reads_with_its_padding_codes() {
    let workbook = reopen(&fixture("number_blanks.ods"), "number_blanks.ods");
    assert_eq!(codes_of(&workbook), CODES);
}

#[test]
fn padding_exports_to_ods_and_reads_back_unchanged() {
    // The xlsx is the source: LibreOffice's ODS also styles every trailing column
    // with a width, which the ODS writer's grid bound refuses (reported separately).
    let source = reopen(&fixture("number_blanks.xlsx"), "number_blanks.xlsx");
    let document =
        Document::open_with_hint(&fixture("number_blanks.xlsx"), Some("number_blanks.xlsx"))
            .unwrap();
    let exported =
        irondocuments::agent_ops::convert(&document, "number_blanks.xlsx", "ods").unwrap();
    let again = reopen(&exported, "exported.ods");
    // The xlsx spells `$` as `\$`; the ODS reader gives the canonical `$`. The
    // values and the codes are what must survive.
    assert_eq!(codes_of(&again), CODES);
    assert_eq!(values_of(&again), values_of(&source));
}

#[test]
fn libreoffice_shows_the_export_as_it_shows_the_xlsx() {
    let Some(soffice) = soffice() else {
        return;
    };
    let work = std::env::temp_dir().join(format!("irondocs-number-blanks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let profile = work.join("profile");

    let document =
        Document::open_with_hint(&fixture("number_blanks.xlsx"), Some("number_blanks.xlsx"))
            .unwrap();
    let exported =
        irondocuments::agent_ops::convert(&document, "number_blanks.xlsx", "ods").unwrap();
    std::fs::create_dir_all(&work).unwrap();
    let export_path = work.join("exported.ods");
    std::fs::write(&export_path, &exported).unwrap();
    let xlsx_path = work.join("number_blanks.xlsx");
    std::fs::write(&xlsx_path, fixture("number_blanks.xlsx")).unwrap();

    let from_xlsx = shown_text(&soffice, &xlsx_path, &profile, &work.join("xlsx"));
    let from_export = shown_text(&soffice, &export_path, &profile, &work.join("ods"));
    let _ = std::fs::remove_dir_all(&work);

    // The comparison is only worth making if LibreOffice shows the padding at all.
    assert!(from_xlsx.contains("1,235 "), "{from_xlsx}");
    assert_eq!(from_export, from_xlsx);
}
