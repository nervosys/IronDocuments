// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cell style export, stage S3 of `docs/implementation/CELL_STYLES_DESIGN.md`.
//!
//! The ODS writer states each look as an automatic cell style, with row and column
//! looks as default cell styles. The xlsx writer writes theme colours as theme
//! references (with the RGB they resolved to beside them) and indexed colours as
//! indexes. These tests check:
//!
//! - model to ODS to model: every position shows the same look (the round trip);
//! - model to ODS, read by LibreOffice (`soffice`, found through `IRON_SOFFICE` or
//!   the default install path): LibreOffice's own ODS writing of the file reads back
//!   with the same look at every position. Skipped, with a message, when `soffice` is
//!   absent;
//! - model to xlsx to model: theme and indexed colours, and the look of every cell;
//! - an unstyled workbook writes no look styles.

use irondocuments::cell_style::{
    Align, Border, BorderStyle, Color, Fill, Font, HAlign, Script, Side, Style, Underline, VAlign,
};
use irondocuments::container::zip::ZipArchive;
use irondocuments::document::Document;
use irondocuments::sheet::{Cell, Sheet, Value, Workbook};
use std::path::{Path, PathBuf};
use std::process::Command;

fn courier(size: u16, bold: bool, italic: bool) -> Font {
    Font {
        name: Some("Courier New".into()),
        size,
        bold,
        italic,
        ..Font::default()
    }
}

fn solid(rgb: [u8; 3]) -> Fill {
    Fill {
        pattern: 1,
        fg: Color::Rgb(rgb),
        bg: Color::Auto,
    }
}

/// The workbook every test exports: one sheet with styled cells, a number format
/// on a styled cell, a style-only cell, a row look, a far row look and column looks.
/// Each look states a font name and size, so LibreOffice's own defaults do not
/// stand in for a look the model holds.
fn fixture() -> Workbook {
    let mut sheet = Sheet::new("Looks");
    sheet.set(Cell::new(0, 0, Value::Text("bold".into())));
    sheet.set(Cell::new(0, 1, Value::Text("slanted".into())));
    sheet.set(Cell::new(0, 2, Value::Text("indented".into())));
    let mut money = Cell::new(0, 3, Value::Number(1.5));
    money.number_format = Some("0.00".into());
    sheet.set(money);
    sheet.set(Cell::new(0, 4, Value::Empty));
    sheet.set(Cell::new(0, 6, Value::Text("turned".into())));
    sheet.set(Cell::new(0, 7, Value::Text("steep".into())));
    let mut book = Workbook {
        sheets: vec![sheet],
        ..Default::default()
    };

    let bold = Style {
        font: Font {
            name: Some("Times New Roman".into()),
            size: 1200,
            bold: true,
            color: Color::Rgb([0xFF, 0, 0]),
            ..Font::default()
        },
        fill: solid([0xFF, 0xFF, 0]),
        border: Border {
            left: Side {
                style: BorderStyle::Thin,
                color: Color::Rgb([0, 0, 0xFF]),
            },
            bottom: Side {
                style: BorderStyle::Double,
                color: Color::Auto,
            },
            ..Border::default()
        },
        align: Align {
            horizontal: HAlign::Center,
            vertical: VAlign::Center,
            wrap: true,
            ..Align::default()
        },
    };
    book.set_cell_style(0, 0, 0, &bold).unwrap();

    let slanted = Style {
        font: Font {
            underline: Underline::Double,
            strike: true,
            script: Script::Superscript,
            ..courier(1100, false, true)
        },
        align: Align {
            horizontal: HAlign::Right,
            vertical: VAlign::Top,
            ..Align::default()
        },
        ..Style::default()
    };
    book.set_cell_style(0, 0, 1, &slanted).unwrap();

    let indented = Style {
        font: courier(1100, false, false),
        align: Align {
            horizontal: HAlign::Left,
            indent: 2,
            ..Align::default()
        },
        ..Style::default()
    };
    book.set_cell_style(0, 0, 2, &indented).unwrap();

    let money_look = Style {
        font: courier(1100, true, false),
        ..Style::default()
    };
    book.set_cell_style(0, 0, 3, &money_look).unwrap();

    let green = Style {
        font: courier(1100, false, false),
        fill: solid([0, 0xFF, 0]),
        ..Style::default()
    };
    book.set_cell_style(0, 0, 4, &green).unwrap();

    let turned = Style {
        font: courier(1100, false, false),
        align: Align {
            rotation: 45,
            ..Align::default()
        },
        ..Style::default()
    };
    book.set_cell_style(0, 0, 6, &turned).unwrap();

    let steep = Style {
        font: courier(1100, false, false),
        border: Border {
            top: Side {
                style: BorderStyle::MediumDashed,
                color: Color::Rgb([0x80, 0, 0x80]),
            },
            ..Border::default()
        },
        align: Align {
            rotation: 120,
            ..Align::default()
        },
        ..Style::default()
    };
    book.set_cell_style(0, 0, 7, &steep).unwrap();

    // Row 2 carries a look its cells take; a far row band holds one look for 1000 rows.
    let row_look = Style {
        font: Font {
            name: Some("Times New Roman".into()),
            size: 1000,
            italic: true,
            color: Color::Rgb([0, 0, 0x80]),
            ..Font::default()
        },
        ..Style::default()
    };
    book.set_row_style(0, 1, 1, &row_look).unwrap();
    let band = Style {
        font: courier(1100, false, false),
        fill: solid([0xE6, 0xE6, 0xE6]),
        ..Style::default()
    };
    book.set_row_style(0, 2000, 2999, &band).unwrap();

    // Column F has a look, and so do columns U to Z.
    let column_look = Style {
        font: courier(1100, false, false),
        border: Border {
            right: Side {
                style: BorderStyle::Hair,
                color: Color::Rgb([0, 0, 0]),
            },
            ..Border::default()
        },
        ..Style::default()
    };
    book.set_column_style(0, 5, 5, &column_look).unwrap();
    let column_band = Style {
        font: Font {
            name: Some("Courier New".into()),
            size: 1100,
            color: Color::Rgb([0, 0x80, 0]),
            ..Font::default()
        },
        ..Style::default()
    };
    book.set_column_style(0, 20, 25, &column_band).unwrap();
    // LibreOffice writes a column's default only inside the used range, so one cell of
    // the band extends the range to it.
    book.set_cell_style(0, 0, 25, &column_band).unwrap();
    book
}

/// A look whose font is exactly Calibri 11 is the default font in a file, and reads
/// back with no name or size stated (the S2 rule). The ODS keeps the name.
#[test]
fn calibri_11_is_the_default_font_in_xlsx_and_kept_in_ods() {
    let mut book = Workbook {
        sheets: vec![Sheet::new("Default")],
        ..Default::default()
    };
    book.sheets[0].set(Cell::new(0, 0, Value::Text("plain".into())));
    let style = Style {
        font: Font {
            name: Some("Calibri".into()),
            size: 1100,
            ..Font::default()
        },
        align: Align {
            indent: 1,
            ..Align::default()
        },
        ..Style::default()
    };
    book.set_cell_style(0, 0, 0, &style).unwrap();
    let xlsx = read_xlsx(&irondocuments::writer::xlsx(&book).unwrap());
    assert_eq!(look(&xlsx, 0, 0).font, Font::default());
    assert_eq!(look(&xlsx, 0, 0).align.indent, 1);
    let ods = read_ods(&irondocuments::writer::ods(&book).unwrap());
    assert_eq!(look(&ods, 0, 0), style);
}

/// The positions every comparison reads: the used block, a cell in the row look,
/// cells in the far row band and in the column looks.
fn positions() -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for row in 0..4 {
        for column in 0..9 {
            out.push((row, column));
        }
    }
    out.extend([
        (1, 300),
        (2500, 0),
        (2500, 5),
        (0, 22),
        (1500, 22),
        (3, 25),
        (0, 26),
        (5000, 5),
    ]);
    out
}

fn look(book: &Workbook, row: u32, column: u32) -> Style {
    book.effective_style(0, row, column)
        .expect("sheet 0 exists")
}

fn read_ods(bytes: &[u8]) -> Workbook {
    let document = Document::open_with_hint(bytes, Some("written.ods")).expect("the ODS opens");
    irondocuments::agent_ops::workbook_of(document.data(), &document).expect("the ODS imports")
}

fn read_xlsx(bytes: &[u8]) -> Workbook {
    irondocuments::formats::parse_workbook(bytes, irondocuments::detect::Format::Xlsx)
        .expect("the xlsx reads")
        .0
}

fn content_xml(bytes: &[u8]) -> String {
    let zip = ZipArchive::open(bytes).unwrap();
    String::from_utf8(zip.read("content.xml").unwrap()).unwrap()
}

fn assert_same_looks(got: &Workbook, want: &Workbook, what: &str) {
    for (row, column) in positions() {
        assert_eq!(
            look(got, row, column),
            look(want, row, column),
            "{what}: look at row {row} column {column}"
        );
    }
}

/// The look an xlsx reader gives a model look. A font that is exactly the
/// application's default (Calibri 11, nothing else) is the default font in a file,
/// and reads back with no name or size stated: the same look, as the S2 rule says.
fn as_xlsx_reads(style: &Style) -> Style {
    let mut style = style.clone();
    if style.font
        == (Font {
            name: Some("Calibri".into()),
            size: 1100,
            ..Font::default()
        })
    {
        style.font = Font::default();
    }
    style
}

#[test]
fn ods_round_trip_keeps_every_look_and_format() {
    let original = fixture();
    let bytes = irondocuments::writer::ods(&original).expect("the fixture exports");
    let back = read_ods(&bytes);
    assert_same_looks(&back, &original, "ODS round trip");
    assert_eq!(
        back.sheets[0].cell(0, 3).unwrap().number_format.as_deref(),
        Some("0.00")
    );
    assert!(back.import_notes.is_empty(), "{:?}", back.import_notes);

    // Exporting what was read gives the same looks again.
    let again = read_ods(&irondocuments::writer::ods(&back).unwrap());
    assert_same_looks(&again, &original, "second ODS round trip");
}

#[test]
fn ods_writes_the_looks_as_automatic_styles_and_default_cell_styles() {
    let bytes = irondocuments::writer::ods(&fixture()).unwrap();
    let content = content_xml(&bytes);
    assert!(
        content.contains("<style:style style:name=\"X1\" style:family=\"table-cell\">"),
        "{content}"
    );
    assert!(
        content.contains("fo:background-color=\"#ffff00\""),
        "{content}"
    );
    assert!(
        content.contains("style:text-underline-type=\"double\""),
        "{content}"
    );
    assert!(
        content.contains("style:rotation-angle=\"330\""),
        "{content}"
    );
    assert!(
        content.contains("table:default-cell-style-name=\"X"),
        "{content}"
    );
    assert!(
        content.contains("table:number-rows-repeated=\"1000\""),
        "{content}"
    );
}

#[test]
fn an_indexed_colour_is_written_as_its_palette_rgb_and_reads_back_as_rgb() {
    let mut book = Workbook {
        sheets: vec![Sheet::new("Palette")],
        ..Default::default()
    };
    book.sheets[0].set(Cell::new(0, 0, Value::Text("blue".into())));
    let style = Style {
        font: Font {
            name: Some("Courier New".into()),
            size: 1100,
            color: Color::Indexed(12),
            ..Font::default()
        },
        ..Style::default()
    };
    book.set_cell_style(0, 0, 0, &style).unwrap();
    let back = read_ods(&irondocuments::writer::ods(&book).unwrap());
    // Palette entry 12 is blue in the default palette. The model keeps the index only
    // for a look it was given; a file reads back the RGB it names.
    assert_eq!(look(&back, 0, 0).font.color, Color::Rgb([0, 0, 0xFF]));
    let xlsx = irondocuments::writer::xlsx(&book).unwrap();
    let zip = ZipArchive::open(&xlsx).unwrap();
    let styles = String::from_utf8(zip.read("xl/styles.xml").unwrap()).unwrap();
    assert!(styles.contains("<color indexed=\"12\"/>"), "{styles}");
}

#[test]
fn xlsx_writes_theme_colours_as_references_and_reads_them_back() {
    let theme = Color::Theme {
        index: 4,
        tint: 400,
        rgb: [0x8F, 0xAA, 0xDC],
    };
    let mut book = Workbook {
        sheets: vec![Sheet::new("Theme")],
        ..Default::default()
    };
    book.sheets[0].set(Cell::new(0, 0, Value::Text("themed".into())));
    let style = Style {
        font: Font {
            name: Some("Courier New".into()),
            size: 1100,
            color: theme,
            ..Font::default()
        },
        fill: Fill {
            pattern: 1,
            fg: Color::Theme {
                index: 0,
                tint: -250,
                rgb: [0xBF, 0xBF, 0xBF],
            },
            bg: Color::Auto,
        },
        border: Border {
            bottom: Side {
                style: BorderStyle::Thin,
                color: theme,
            },
            ..Border::default()
        },
        ..Style::default()
    };
    book.set_cell_style(0, 0, 0, &style).unwrap();
    let bytes = irondocuments::writer::xlsx(&book).unwrap();
    let zip = ZipArchive::open(&bytes).unwrap();
    let styles = String::from_utf8(zip.read("xl/styles.xml").unwrap()).unwrap();
    assert!(
        styles.contains(r#"<color theme="4" tint="0.4" rgb="FF8FAADC"/>"#),
        "{styles}"
    );
    assert!(
        styles.contains(r#"<fgColor theme="0" tint="-0.25" rgb="FFBFBFBF"/>"#),
        "{styles}"
    );

    let back = read_xlsx(&bytes);
    let got = look(&back, 0, 0);
    assert_eq!(got.font.color, theme, "the theme reference survives");
    assert_eq!(
        got.fill.fg,
        Color::Theme {
            index: 0,
            tint: -250,
            rgb: [0xBF, 0xBF, 0xBF]
        }
    );
    assert_eq!(got.border.bottom.color, theme);
    assert!(back.import_notes.is_empty(), "{:?}", back.import_notes);
}

#[test]
fn xlsx_round_trip_keeps_every_look_and_format() {
    let original = fixture();
    let bytes = irondocuments::writer::xlsx(&original).unwrap();
    let back = read_xlsx(&bytes);
    for (row, column) in positions() {
        assert_eq!(
            look(&back, row, column),
            as_xlsx_reads(&look(&original, row, column)),
            "xlsx round trip: look at row {row} column {column}"
        );
    }
    assert!(back.import_notes.is_empty(), "{:?}", back.import_notes);
}

#[test]
fn an_unstyled_workbook_writes_no_look_styles() {
    let mut sheet = Sheet::new("Plain");
    sheet.set(Cell::new(0, 0, Value::Number(2.0)));
    sheet.set(Cell::new(1, 0, Value::Text("text".into())));
    let book = Workbook {
        sheets: vec![sheet],
        ..Default::default()
    };
    let bytes = irondocuments::writer::ods(&book).unwrap();
    let content = content_xml(&bytes);
    assert!(!content.contains("table-cell\""), "{content}");
    assert!(!content.contains("default-cell-style-name"), "{content}");
    assert!(!content.contains("X0"), "{content}");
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

/// `soffice --convert-to {format}` of `input`, into `out`. Returns the written file.
fn libreoffice_convert(
    soffice: &Path,
    input: &Path,
    profile: &Path,
    out: &Path,
    format: &str,
) -> PathBuf {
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
        .arg(format)
        .arg("--outdir")
        .arg(out)
        .arg(input)
        .status()
        .expect("soffice starts");
    assert!(status.success(), "soffice failed on {}", input.display());
    let stem = input.file_stem().unwrap().to_string_lossy().to_string();
    out.join(format!("{stem}.{format}"))
}

/// The look LibreOffice reads back for a position, with the parts the model does not
/// state taken from the model: a font with no name or size shows the application's
/// default in LibreOffice, which is not what the model holds.
fn as_model_states(read: &Style, model: &Style) -> Style {
    let mut read = read.clone();
    if model.font.name.is_none() {
        read.font.name = None;
    }
    if model.font.size == 0 {
        read.font.size = 0;
    }
    // LibreOffice writes an automatic colour (a border's or a font's, where none is stated)
    // as explicit black, which shows the same.
    let black = Color::Rgb([0, 0, 0]);
    let auto_black = |model: Color, read: &mut Color| {
        if model == Color::Auto && *read == black {
            *read = Color::Auto;
        }
    };
    auto_black(model.font.color, &mut read.font.color);
    for (m, r) in [
        (model.border.left, &mut read.border.left),
        (model.border.right, &mut read.border.right),
        (model.border.top, &mut read.border.top),
        (model.border.bottom, &mut read.border.bottom),
    ] {
        auto_black(m.color, &mut r.color);
    }
    read
}

#[test]
fn libreoffice_shows_the_exported_looks_as_the_model_holds_them() {
    let Some(soffice) = soffice() else {
        return;
    };
    let work = std::env::temp_dir().join(format!("irondocs-cell-styles-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();
    let profile = work.join("profile");

    let model = fixture();
    let ods = irondocuments::writer::ods(&model).unwrap();
    let input = work.join("looks.ods");
    std::fs::write(&input, &ods).unwrap();
    // LibreOffice's own ODS writing of what it read. Its xlsx writing drops the row and
    // column default styles, so it cannot show them; its ODS writing keeps them.
    let converted = libreoffice_convert(&soffice, &input, &profile, &work.join("out"), "ods");
    let shown = read_ods(&std::fs::read(&converted).unwrap());

    // Every mismatch is listed, so one run shows the whole set of differences.
    let mut differences = Vec::new();
    for (row, column) in positions() {
        let mut want = look(&model, row, column);
        // LibreOffice 26.8 drops `style:text-position` on import from this writer's output,
        // on the cell style and on a span of its text alike (the design document, 6.7). So a
        // superscript is compared as baseline here; the model and our reader keep it.
        want.font.script = Script::Baseline;
        let got = as_model_states(&look(&shown, row, column), &want);
        if got != want {
            differences.push(format!(
                "row {row} column {column}:\n  shown  {got:?}\n  model  {want:?}"
            ));
        }
    }
    let _ = std::fs::remove_dir_all(&work);
    assert!(
        differences.is_empty(),
        "LibreOffice shows {} position(s) differently:\n{}",
        differences.len(),
        differences.join("\n")
    );
}
