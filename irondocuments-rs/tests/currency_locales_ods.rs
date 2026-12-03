// SPDX-License-Identifier: AGPL-3.0-or-later
//! Currency formats written by LibreOffice, read and exported to ODS.
//!
//! LibreOffice writes a currency symbol that is the locale's own as an empty
//! `number:currency-symbol`, with the locale on the style. `currency_locales.ods` is
//! LibreOffice's ODS of a generated xlsx that holds the currency formats: the three
//! English locales with the bare `$` (which LibreOffice writes empty), and explicit
//! symbols for the rest. Column B of each row is formatted; column A holds the value.
//! `currency_locale_probe.ods` is written by hand in LibreOffice's shape, with an empty
//! symbol for each locale of the reader's table, so LibreOffice displays the locale's
//! currency and the reader can be checked against it. The LibreOffice part runs only
//! where `soffice` is found: set `IRON_SOFFICE` to its path, or install it at the default
//! Windows location. Otherwise it is reported and skipped.
//!
//! `currency_assumed.ods` is LibreOffice's ODS of `currency_assumed.xlsx` (written by a
//! script, with no author stamped). Its column B is a custom `$#,##0.00`, which LibreOffice
//! writes with a literal `$`. Columns C to H are Excel's built-in currency ids 5 to 8, 42
//! and 44: LibreOffice writes their symbol empty and names no locale, so the reader reads
//! `$` and notes it.

use irondocuments::document::Document;
use irondocuments::sheet::Workbook;
use std::path::{Path, PathBuf};
use std::process::Command;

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

/// The format of `column` on the first `rows` rows of the first sheet.
fn formats_of(workbook: &Workbook, column: u32, rows: u32) -> Vec<String> {
    let sheet = &workbook.sheets[0];
    (0..rows)
        .map(|row| {
            sheet
                .cell(row, column)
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

/// The text LibreOffice shows for each row of the first sheet, as its CSV export writes it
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

/// The shown text without its separators and spaces. LibreOffice shows a locale's
/// separators (`1.234,50` in German), and the reader's model writes the English ones, so
/// the comparison is of the symbols and the digits.
fn plain(shown: &str) -> String {
    shown
        .chars()
        .filter(|c| !matches!(c, ',' | '.' | '\'' | '"' | ' ' | '\u{a0}' | '\u{202f}'))
        .collect()
}

/// The locales of `currency_locale_probe.ods`, in row order, with the symbol the reader's
/// table gives each.
const PROBE: [(&str, &str); 19] = [
    ("en-US", "$"),
    ("en-CA", "$"),
    ("en-AU", "$"),
    ("en-GB", "£"),
    ("en-IN", "₹"),
    ("de-DE", "€"),
    ("de-AT", "€"),
    ("de-CH", "CHF"),
    ("fr-FR", "€"),
    ("it-IT", "€"),
    ("es-ES", "€"),
    ("nl-NL", "€"),
    ("ja-JP", "¥"),
    ("zh-CN", "¥"),
    ("ko-KR", "₩"),
    ("pt-BR", "R$"),
    ("ru-RU", "₽"),
    ("sv-SE", "kr"),
    ("pl-PL", "zł"),
];

/// The locales whose LibreOffice display is the table's symbol. The others differ, and
/// the test below pins how: the euro locales show former currencies, and the CJK locales
/// show the fullwidth forms of yen and won.
const AGREE: [&str; 10] = [
    "en-US", "en-CA", "en-AU", "en-GB", "en-IN", "de-CH", "pt-BR", "ru-RU", "sv-SE", "pl-PL",
];

#[test]
fn libreoffice_currency_formats_read_to_their_symbols() {
    let workbook = open(&fixture("currency_locales.ods"), "currency_locales.ods");
    let formats = formats_of(&workbook, 1, 11);
    // The explicit symbols keep their text and the space LibreOffice put after them; the
    // empty symbols of the English locales read as `$`.
    assert_eq!(
        formats,
        [
            "0.00",
            "$#,##0.00",
            "$#,##0.00",
            "$#,##0.00",
            "\"€ \"#,##0.00",
            "\"£ \"#,##0.00",
            "\"¥ \"#,##0",
            "\"CHF \"#,##0.00",
            "$#,##0.00",
            "#,##0.00\" kr\"",
            "\"₹ \"#,##0.00",
        ]
    );
}

#[test]
fn libreoffice_currency_formats_export_and_read_back_with_the_same_codes() {
    let bytes = fixture("currency_locales.ods");
    let document = Document::open_with_hint(&bytes, Some("currency_locales.ods")).unwrap();
    let exported =
        irondocuments::agent_ops::convert(&document, "currency_locales.ods", "ods").unwrap();
    let again = open(&exported, "exported.ods");
    assert_eq!(
        formats_of(&again, 1, 11),
        formats_of(&open(&bytes, "currency_locales.ods"), 1, 11)
    );
}

#[test]
fn an_empty_symbol_reads_as_the_table_symbol_for_every_locale() {
    let workbook = open(
        &fixture("currency_locale_probe.ods"),
        "currency_locale_probe.ods",
    );
    let formats = formats_of(&workbook, 0, PROBE.len() as u32);
    for ((locale, symbol), format) in PROBE.iter().zip(&formats) {
        assert!(
            format.contains(symbol),
            "{locale}: {format} should carry {symbol}"
        );
    }
}

#[test]
fn libreoffice_shows_each_currency_export_as_it_shows_the_original() {
    let Some(soffice) = soffice() else {
        return;
    };
    let work =
        std::env::temp_dir().join(format!("irondocs-currency-locales-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let profile = work.join("profile");
    std::fs::create_dir_all(&work).unwrap();

    for name in [
        "currency_locales.ods",
        "currency_locale_probe.ods",
        "currency_assumed.ods",
    ] {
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
        let lines_original: Vec<&str> = from_original.lines().collect();
        let lines_export: Vec<&str> = from_export.lines().collect();
        assert_eq!(lines_original.len(), lines_export.len(), "{name}: rows");
        for (row, (original, export)) in lines_original.iter().zip(&lines_export).enumerate() {
            if name == "currency_locale_probe.ods" && !AGREE.contains(&PROBE[row].0) {
                continue;
            }
            assert_eq!(plain(export), plain(original), "{name} row {row}");
        }
    }
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn libreoffice_still_shows_former_currencies_for_the_euro_locales() {
    // The reader's table gives the euro for these. LibreOffice 26.8 shows the former
    // currency for an empty symbol in them, so the reader and LibreOffice differ there.
    // This test pins LibreOffice's display, so a change on either side shows.
    let Some(soffice) = soffice() else {
        return;
    };
    let work =
        std::env::temp_dir().join(format!("irondocs-currency-former-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let profile = work.join("profile");
    std::fs::create_dir_all(&work).unwrap();
    let original = work.join("currency_locale_probe.ods");
    std::fs::write(&original, fixture("currency_locale_probe.ods")).unwrap();
    let shown = shown_text(&soffice, &original, &profile, &work.join("orig"));
    let lines: Vec<&str> = shown.lines().collect();
    for (locale, former) in [
        ("de-DE", "DM"),
        ("fr-FR", "F"),
        ("it-IT", "₤"),
        ("es-ES", "₧"),
        ("nl-NL", "fl"),
        ("de-AT", "öS"),
    ] {
        let row = PROBE.iter().position(|(l, _)| *l == locale).unwrap();
        assert!(lines[row].contains(former), "{locale}: {}", lines[row]);
    }
    let _ = std::fs::remove_dir_all(&work);
}

/// The import note of an empty symbol with no locale, as the reader writes it.
const ASSUMED: &str = "currency symbol not stored in the file; assumed $";

#[test]
fn an_empty_symbol_with_no_locale_reads_as_dollar_and_is_noted_once_per_style() {
    let workbook = open(&fixture("currency_assumed.ods"), "currency_assumed.ods");
    let formats = formats_of(&workbook, 1, 4);
    // Column B's literal `$` is the file's own, so it is not noted.
    assert_eq!(formats[1], "$#,##0.00");
    // Each built-in column is a different data style, and each is noted once, at the
    // first row that shows it.
    for column in 2..8 {
        let format = &formats_of(&workbook, column, 4)[1];
        assert!(format.contains('$'), "column {column}: {format}");
    }
    let notes: Vec<String> = ["C", "D", "E", "F", "G", "H"]
        .iter()
        .map(|c| format!("Sheet1!{c}2: {ASSUMED}"))
        .collect();
    assert_eq!(workbook.import_notes, notes);
}

#[test]
fn an_assumed_dollar_exports_and_reads_back_without_a_note() {
    let bytes = fixture("currency_assumed.ods");
    let document = Document::open_with_hint(&bytes, Some("currency_assumed.ods")).unwrap();
    let exported =
        irondocuments::agent_ops::convert(&document, "currency_assumed.ods", "ods").unwrap();
    let again = open(&exported, "exported.ods");
    assert!(again.import_notes.is_empty(), "{:?}", again.import_notes);
    for column in 1..8 {
        assert_eq!(
            formats_of(&again, column, 4),
            formats_of(&open(&bytes, "currency_assumed.ods"), column, 4),
            "column {column}"
        );
    }
}

#[test]
fn libreoffice_shows_the_assumed_dollar_as_a_dollar_with_the_digits() {
    // The shown text of each cell in columns B to H, as LibreOffice 26.8 writes it on a
    // machine whose default currency is the dollar. An empty symbol shows the machine's
    // default currency, so on another default this test shows the difference.
    let Some(soffice) = soffice() else {
        return;
    };
    let work =
        std::env::temp_dir().join(format!("irondocs-currency-assumed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let profile = work.join("profile");
    std::fs::create_dir_all(&work).unwrap();
    let original = work.join("currency_assumed.ods");
    std::fs::write(&original, fixture("currency_assumed.ods")).unwrap();
    let shown = shown_text(&soffice, &original, &profile, &work.join("orig"));
    let rows: Vec<Vec<String>> = shown
        .lines()
        .skip(1)
        .map(|line| {
            // The CSV holds the value, then the seven formatted cells, all quoted where
            // they hold a separator.
            let mut fields = Vec::new();
            let mut field = String::new();
            let mut quoted = false;
            for c in line.chars() {
                match (c, quoted) {
                    ('"', _) => quoted = !quoted,
                    (',', false) => fields.push(std::mem::take(&mut field)),
                    _ => field.push(c),
                }
            }
            fields.push(field);
            // Only the thousands separators and blanks go: the point is the decimal.
            fields
                .into_iter()
                .skip(1)
                .map(|f| {
                    f.chars()
                        .filter(|c| !matches!(c, ',' | ' ' | '\u{a0}' | '\u{202f}'))
                        .collect()
                })
                .collect()
        })
        .collect();
    let expected = [
        [
            "$1234.50", "$1235", "$1235", "$1234.50", "$1234.50", "$1235", "$1234.50",
        ],
        [
            "-$98.25", "($98)", "($98)", "($98.25)", "($98.25)", "$(98)", "$(98.25)",
        ],
        ["$0.50", "$1", "$1", "$0.50", "$0.50", "$1", "$0.50"],
    ];
    assert_eq!(rows.len(), expected.len(), "{shown}");
    for (row, (got, want)) in rows.iter().zip(expected).enumerate() {
        assert_eq!(got.as_slice(), want.as_slice(), "row {row}: {shown}");
    }
    let _ = std::fs::remove_dir_all(&work);
}
