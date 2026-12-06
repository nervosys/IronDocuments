// SPDX-License-Identifier: AGPL-3.0-or-later
//! ODS cell styles, stage S2 of `docs/implementation/CELL_STYLES_DESIGN.md`:
//! the reader maps the table-cell styles of an ODS file (font, fill, border,
//! alignment, indent, parent chains, column and row defaults, and whole-cell
//! text spans) onto the workbook's style table.
//!
//! The fixtures under `tests/fixtures/lo/styles/` are LibreOffice's writing of
//! `build_styles.py` and `inherit.fods`. `plain.ods` is a workbook with no
//! formatting: it must gain no looks and no notes.

use irondocuments::adf::{AdfDoc, AdfWriter};
use irondocuments::cell_style::{BorderStyle, Color, HAlign, Script, Style, Underline, VAlign};
use irondocuments::doc::SemanticDoc;
use irondocuments::document::Document;
use irondocuments::sheet::Workbook;

fn open(file: &str) -> Workbook {
    let bytes = std::fs::read(format!(
        "{}/tests/fixtures/lo/styles/{file}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let document = Document::open_with_hint(&bytes, Some(file)).unwrap();
    irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap()
}

/// The look a cell shows, with the defaults of its row and column applied.
fn look(workbook: &Workbook, row: u32, column: u32) -> Style {
    workbook
        .effective_style(0, row, column)
        .expect("sheet 0 exists")
}

/// The sample of label `n` in the Looks sheet: row `n`, column B.
fn sample(workbook: &Workbook, n: u32) -> Style {
    look(workbook, n - 1, 1)
}

#[test]
fn libreoffice_looks_are_read_as_written() {
    let book = open("looks.ods");
    assert!(book.import_notes.is_empty(), "{:?}", book.import_notes);

    let bold = sample(&book, 1);
    assert!(bold.font.bold && !bold.font.italic);
    assert!(sample(&book, 2).font.italic);
    assert_eq!(sample(&book, 3).font.underline, Underline::Single);
    assert_eq!(sample(&book, 4).font.underline, Underline::Double);
    assert_eq!(sample(&book, 5).font.color, Color::Rgb([0xFF, 0, 0]));

    let yellow = sample(&book, 6);
    assert_eq!(yellow.fill.fg, Color::Rgb([0xFF, 0xFF, 0]));

    let bordered = sample(&book, 7);
    assert_eq!(bordered.border.left.style, BorderStyle::Thin);
    assert_eq!(bordered.border.bottom.style, BorderStyle::Thin);

    assert!(sample(&book, 8).align.wrap, "wrap");
    assert_eq!(sample(&book, 9).align.horizontal, HAlign::Center);
    let right_top = sample(&book, 10);
    assert_eq!(right_top.align.horizontal, HAlign::Right);
    assert_eq!(right_top.align.vertical, VAlign::Top);
    let indented = sample(&book, 11);
    assert_eq!(indented.align.horizontal, HAlign::Left);
    assert_eq!(indented.align.indent, 2);

    let arial = sample(&book, 12);
    assert_eq!(arial.font.name.as_deref(), Some("Arial"));
    assert_eq!(arial.font.size, 1400);
    assert!(sample(&book, 13).font.strike);
    assert_eq!(sample(&book, 14).font.script, Script::Superscript);

    let combined = sample(&book, 15);
    assert!(combined.font.bold && combined.font.italic);
    assert_eq!(combined.fill.fg, Color::Rgb([0xFF, 0xFF, 0]));
    assert_eq!(combined.border.left.style, BorderStyle::Thin);
    assert_eq!(combined.align.horizontal, HAlign::Left);

    assert_eq!(sample(&book, 16).fill.fg, Color::Rgb([192, 192, 192]));
    assert_eq!(sample(&book, 17).align.horizontal, HAlign::Left);

    // Every label is the default look: its own cell has no style.
    for n in 1..=17 {
        let label = book.sheets[0].cell(n - 1, 0).expect("label cell");
        assert_eq!(label.style, 0, "label {n}");
    }
}

#[test]
fn column_defaults_are_runs_and_make_no_cells() {
    let book = open("looks.ods");
    let sheet = &book.sheets[0];
    // Column E is bold and column G yellow, far below the sample rows.
    assert!(look(&book, 40, 4).font.bold, "column E default");
    assert_eq!(
        look(&book, 40, 6).fill.fg,
        Color::Rgb([0xFF, 0xFF, 0]),
        "column G default"
    );
    assert!(!look(&book, 40, 5).font.bold, "column F is not bold");
    // Nothing below the data has a cell of its own.
    assert!(
        sheet.cells.iter().all(|cell| cell.row < 25),
        "no per-column cells below the data"
    );
}

#[test]
fn a_whole_formatted_sheet_is_one_run_and_no_cells() {
    let book = open("looks.ods");
    let wide = book
        .sheets
        .iter()
        .position(|sheet| sheet.name == "Wide")
        .expect("Wide sheet");
    let cells = book.sheets[wide].cells.len();
    assert!(cells <= 2, "{cells} cells for a 16,384-column bold sheet");
    // LibreOffice wrote the bold of the sheet as runs of cells that repeat across
    // the 16,384 columns, and as a row run for the rows below them. Both are bold
    // at the far corner.
    assert!(book.effective_style(wide, 5_000, 12_000).unwrap().font.bold);
    assert!(
        book.effective_style(wide, 1_000_000, 16_383)
            .unwrap()
            .font
            .bold
    );
    assert!(book.import_notes.is_empty(), "{:?}", book.import_notes);
}

/// A flat ODS with one sheet, `styles` in its automatic styles and `table` as
/// the sheet.
fn ods(styles: &str, table: &str) -> Vec<u8> {
    let content = format!(
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" office:version="1.2"><office:automatic-styles>{styles}</office:automatic-styles><office:body><office:spreadsheet>{table}</office:spreadsheet></office:body></office:document-content>"#
    );
    irondocuments::testing::build_zip(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
            true,
        ),
        ("content.xml", content.as_bytes(), true),
    ])
}

#[test]
fn a_row_default_is_a_run_for_the_rows_it_covers() {
    let styles = r#"<style:style style:name="Bold" style:family="table-cell"><style:text-properties fo:font-weight="bold"/></style:style>"#;
    // Rows 1 and 2 are a row each with the bold default and no cells; row 3 is
    // plain and has one cell.
    let table = r#"<table:table table:name="R"><table:table-column table:number-columns-repeated="1024"/><table:table-row table:default-cell-style-name="Bold" table:number-rows-repeated="2"/><table:table-row><table:table-cell office:value-type="string"><text:p>plain</text:p></table:table-cell></table:table-row></table:table>"#;
    let bytes = ods(styles, table);
    let document = Document::open_with_hint(&bytes, Some("rows.ods")).unwrap();
    let book = irondocuments::agent_ops::workbook_of(document.data(), &document).unwrap();
    assert!(
        book.effective_style(0, 0, 5).unwrap().font.bold,
        "row 1 is bold"
    );
    assert!(
        book.effective_style(0, 1, 700).unwrap().font.bold,
        "row 2 is bold"
    );
    assert!(
        !book.effective_style(0, 2, 5).unwrap().font.bold,
        "row 3 is plain"
    );
    assert!(
        book.sheets[0].cells.len() <= 1,
        "{} cells",
        book.sheets[0].cells.len()
    );
    assert!(book.import_notes.is_empty(), "{:?}", book.import_notes);
}

#[test]
fn plain_libreoffice_workbook_gains_no_styles_and_no_notes() {
    let book = open("plain.ods");
    assert_eq!(book.styles.count(), 1, "only the default look");
    assert!(book.import_notes.is_empty(), "{:?}", book.import_notes);
    assert!(book.sheets[0].cells.iter().all(|cell| cell.style == 0));
    assert!(book.sheets[0].column_styles.is_empty());
    assert!(book.sheets[0].row_styles.is_empty());

    // The model is the one a hand-built workbook of the same cells has, so the
    // saved bytes are the same too.
    let mut bare = book.clone();
    bare.styles = Default::default();
    let metadata = SemanticDoc::default();
    let writer = || AdfWriter::new().with_doc_id([7; 16]);
    assert_eq!(
        writer().write_workbook(&book, &metadata, "ods"),
        writer().write_workbook(&bare, &metadata, "ods"),
    );
}

#[test]
fn parent_chains_inherit_their_properties() {
    let book = open("inherit.ods");
    // Base is bold; Child adds italic, so it keeps bold; Grand adds red, so it
    // keeps both.
    let base = look(&book, 0, 0);
    assert!(base.font.bold && !base.font.italic, "{base:?}");
    let child = look(&book, 0, 1);
    assert!(child.font.bold && child.font.italic, "{child:?}");
    let grand = look(&book, 0, 2);
    assert!(grand.font.bold && grand.font.italic, "{grand:?}");
    assert_eq!(grand.font.color, Color::Rgb([0xFF, 0, 0]));
    // Column D's default is Child (LibreOffice wrote it so), and the plain cell in
    // D1 has no style of its own, so it takes the column's default, as ODF says.
    let plain = look(&book, 0, 3);
    assert!(plain.font.bold && plain.font.italic, "{plain:?}");
    // B2 to D2 are cells LibreOffice wrote in the default look, inside columns whose
    // default is not it. The model cannot store a default cell under a column run,
    // so the cell is not kept as a cell: it shows its column's look, and the one
    // grouped note says so.
    assert!(look(&book, 1, 1).font.bold && look(&book, 1, 1).font.italic);
    assert_eq!(book.import_notes.len(), 1, "{:?}", book.import_notes);
    assert!(
        book.import_notes[0].contains("reset to the default"),
        "{:?}",
        book.import_notes
    );
}

#[test]
fn a_styled_workbook_survives_adf_save_and_reopen() {
    let book = open("looks.ods");
    let metadata = SemanticDoc::default();
    let bytes = AdfWriter::new().write_workbook(&book, &metadata, "ods");
    let back = AdfDoc::open(&bytes).unwrap().workbook().unwrap();
    assert_eq!(back.styles.count(), book.styles.count());
    for index in 0..book.styles.count() as u32 {
        assert_eq!(back.style_at(index), book.style_at(index), "look {index}");
    }
    for n in 1..=17 {
        assert_eq!(sample(&back, n), sample(&book, n), "sample {n}");
    }
    assert_eq!(look(&back, 40, 4), look(&book, 40, 4));
}
