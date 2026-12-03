// SPDX-License-Identifier: AGPL-3.0-or-later
//! BIFF8 (`.xls`) cell styles, stage S2 of `docs/implementation/CELL_STYLES_DESIGN.md`:
//! the reader maps `XF`, `FONT`, `PALETTE`, `ROW` and `COLINFO`, and the blank
//! cell records, onto the workbook's style table, its row and column runs and its
//! style-only cells. The fixtures are built by `tests/fixtures/lo/styles/build_styles.py`
//! and converted by LibreOffice: `lines.xls` is LibreOffice's writing of
//! `lines.xlsx`. Each cell's look from the `.xls` is compared with the look the
//! xlsx reader gives the same cell of the `.xlsx` it was written from.
//!
//! LibreOffice rewrites a few samples when it converts, and those are left out of
//! the comparison, each where it is excluded: the dark-grey and light-grid patterns
//! are written as solid fills; centre-across is written as centre; an automatic
//! border colour is written as explicit black; vertical justify is written as
//! bottom, with wrap. The pattern and alignment mappings are covered by unit tests
//! in `xls_cells.rs`, which build the records directly.

use irondocuments::adf::{AdfDoc, AdfWriter};
use irondocuments::cell_style::{BorderStyle, Color, HAlign, Style, Underline};
use irondocuments::detect::Format;
use irondocuments::doc::SemanticDoc;
use irondocuments::sheet::Workbook;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/tests/fixtures/lo/styles/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|error| panic!("{path}: {error}"))
}

fn read_xls(bytes: &[u8]) -> Workbook {
    irondocuments::formats::parse_workbook(bytes, Format::Xls)
        .expect("the workbook reads")
        .0
}

fn read_xlsx(bytes: &[u8]) -> Workbook {
    irondocuments::formats::parse_workbook(bytes, Format::Xlsx)
        .expect("the workbook reads")
        .0
}

fn sheet_index(workbook: &Workbook, name: &str) -> usize {
    workbook
        .sheets
        .iter()
        .position(|sheet| sheet.name == name)
        .unwrap_or_else(|| panic!("no sheet named {name}"))
}

/// The look a cell displays with, by value.
fn look(workbook: &Workbook, sheet: &str, row: u32, column: u32) -> Style {
    workbook
        .effective_style(sheet_index(workbook, sheet), row, column)
        .expect("the sheet exists")
}

fn notes_about(workbook: &Workbook, kind: &str) -> Vec<String> {
    workbook
        .import_notes
        .iter()
        .filter(|note| note.contains(kind))
        .cloned()
        .collect()
}

/// A list of runs as `(first, last)` pairs.
type Runs = Vec<(u32, u32)>;

/// Each sheet's runs as `(first, last)` pairs, with their looks by value.
fn runs(workbook: &Workbook, sheet: &str) -> (Runs, Runs) {
    let index = sheet_index(workbook, sheet);
    let rows = workbook.sheets[index]
        .row_styles
        .iter()
        .map(|run| (run.first, run.last))
        .collect();
    let columns = workbook.sheets[index]
        .column_styles
        .iter()
        .map(|run| (run.first, run.last))
        .collect();
    (rows, columns)
}

#[test]
fn every_rich_look_reads_the_same_from_xls_as_from_xlsx() {
    let xls = read_xls(&fixture("lines.xls"));
    let xlsx = read_xlsx(&fixture("lines.xlsx"));
    let mut non_default = 0;
    for row in 0..31 {
        // Rows 9, 11 and 30 are patterns LibreOffice writes as solid; row 14 has
        // an automatic border colour, which it writes as black; row 24 is
        // centre-across, which it writes as centre; row 25 is vertical justify,
        // which it writes as bottom with wrap.
        if [9, 11, 14, 24, 25, 30].contains(&row) {
            continue;
        }
        for column in 0..2 {
            let from_xls = look(&xls, "Rich", row, column);
            let from_xlsx = look(&xlsx, "Rich", row, column);
            assert_eq!(from_xls, from_xlsx, "row {row}, column {column}");
            if from_xls != Style::default() {
                non_default += 1;
            }
        }
    }
    // Twenty-one of the samples compared have a look of their own: the test is not
    // comparing default cells with default cells.
    assert!(
        non_default >= 20,
        "most samples have a look, found {non_default}"
    );
}

#[test]
fn the_formatted_lines_read_the_same_from_xls_as_from_xlsx() {
    let xls = read_xls(&fixture("lines.xls"));
    let xlsx = read_xlsx(&fixture("lines.xlsx"));
    for row in 0..8 {
        for column in 0..10 {
            // B1 has no style of its own, so the xlsx reader gives it the column's
            // bold, which LibreOffice writes as the cell's own look. E6 takes
            // sample 9, a dark-grey pattern that LibreOffice writes as solid.
            if [(0, 1), (5, 4)].contains(&(row, column)) {
                continue;
            }
            assert_eq!(
                look(&xls, "Lines", row, column),
                look(&xlsx, "Lines", row, column),
                "row {row}, column {column}"
            );
        }
    }
    // Past the cells, a row or column run gives the look: column 200 is bold,
    // except in row 2, where the row's border wins.
    for column in [0u32, 100, 255] {
        for row in [0u32, 1, 4, 100] {
            assert_eq!(
                look(&xls, "Lines", row, column),
                look(&xlsx, "Lines", row, column),
                "row {row}, column {column} past the cells"
            );
        }
    }
}

#[test]
fn whole_column_and_row_formats_become_runs_not_cells() {
    let xls = read_xls(&fixture("lines.xls"));
    let xlsx = read_xlsx(&fixture("lines.xlsx"));
    // Rows 2 and 5 are formatted (zero-based 1 and 4); columns B, E:F, and H to
    // the last column are formatted. BIFF8 stops at column IV (index 255).
    assert_eq!(
        runs(&xls, "Lines"),
        (vec![(1, 1), (4, 4)], vec![(1, 1), (4, 5), (7, 255)])
    );
    assert_eq!(runs(&xlsx, "Lines").0, vec![(1, 1), (4, 4)]);
    assert_eq!(runs(&xlsx, "Lines").1, vec![(1, 1), (4, 5), (7, 16383)]);
    // The cells that repeat their row or column look are not stored: C2 takes row
    // 2's border, B6 takes column B's bold.
    let sheet = &xls.sheets[sheet_index(&xls, "Lines")];
    assert!(
        sheet.cell(1, 2).is_none(),
        "C2 holds nothing and takes its row's look"
    );
    assert!(
        sheet.cell(5, 1).is_none(),
        "B6 holds nothing and takes its column's look"
    );
    // F4 holds nothing but has a look its column does not give: a style-only cell.
    assert!(sheet.cell(3, 5).is_some_and(|cell| cell.is_style_only()));
    assert!(sheet.cell(5, 4).is_some_and(|cell| cell.is_style_only()));
    // A cell that exists keeps its own look: D3 is bold in an unformatted column.
    assert!(look(&xls, "Lines", 2, 3).font.bold);
    assert_eq!(look(&xls, "Lines", 2, 4).align.horizontal, HAlign::Center);
}

#[test]
fn indexed_colours_resolve_to_rgb_and_are_never_kept_as_indices() {
    let xls = read_xls(&fixture("lines.xls"));
    let xlsx = read_xlsx(&fixture("lines.xlsx"));
    // B3 is xf 2: indexed 10, which is FF0000.
    let red = look(&xls, "Rich", 2, 1);
    assert_eq!(red.font.color, Color::Rgb([0xFF, 0x00, 0x00]));
    assert_eq!(red.font.color, look(&xlsx, "Rich", 2, 1).font.color);
    // B4 is xf 3: indexed 12, which is 0000FF.
    assert_eq!(
        look(&xls, "Rich", 3, 1).font.color,
        Color::Rgb([0x00, 0x00, 0xFF])
    );
    // B9 is xf 8: a solid fill of indexed 13, which is FFFF00.
    assert_eq!(
        look(&xls, "Rich", 8, 1).fill.fg,
        Color::Rgb([0xFF, 0xFF, 0x00])
    );
    for index in 0..xls.styles.count() as u32 {
        let style = xls.style_at(index).expect("every index has a look");
        for color in [
            style.font.color,
            style.fill.fg,
            style.fill.bg,
            style.border.left.color,
            style.border.right.color,
            style.border.top.color,
            style.border.bottom.color,
        ] {
            assert!(
                !matches!(color, Color::Theme { .. }),
                "BIFF8 has no theme colours (look {index})"
            );
        }
    }
}

#[test]
fn borders_fills_and_fonts_read_the_same_from_xls_as_from_xlsx() {
    let xls = read_xls(&fixture("lines.xls"));
    let xlsx = read_xlsx(&fixture("lines.xlsx"));
    // B13 is xf 12, a thin box; B14 is xf 13, mixed edges with indexed colours.
    let box_xls = look(&xls, "Rich", 12, 1);
    assert_eq!(box_xls.border.left.style, BorderStyle::Thin);
    assert_eq!(box_xls, look(&xlsx, "Rich", 12, 1));
    let mixed = look(&xls, "Rich", 13, 1);
    assert_eq!(mixed.border.left.style, BorderStyle::Medium);
    assert_eq!(mixed.border.top.style, BorderStyle::Dashed);
    assert_eq!(mixed.border.bottom.style, BorderStyle::Double);
    assert_eq!(mixed, look(&xlsx, "Rich", 13, 1));
    // B5 is xf 4: strike, single underline, an rgb colour.
    let strike = look(&xls, "Rich", 4, 1);
    assert!(strike.font.strike);
    assert_eq!(strike.font.underline, Underline::Single);
    assert_eq!(strike, look(&xlsx, "Rich", 4, 1));
    // B7 is xf 6: double underline. B8 is xf 7: subscript.
    assert_eq!(look(&xls, "Rich", 6, 1).font.underline, Underline::Double);
    assert_eq!(
        look(&xls, "Rich", 7, 1).font.script,
        irondocuments::cell_style::Script::Subscript
    );
}

#[test]
fn alignment_and_text_layout_read_the_same_from_xls_as_from_xlsx() {
    let xls = read_xls(&fixture("lines.xls"));
    let xlsx = read_xlsx(&fixture("lines.xlsx"));
    for row in 15..31 {
        // Centre-across, vertical justify and the light-grid pattern are written
        // by LibreOffice as centre, as bottom with wrap, and as solid; see the
        // module note.
        if [24, 25, 30].contains(&row) {
            continue;
        }
        assert_eq!(
            look(&xls, "Rich", row, 1),
            look(&xlsx, "Rich", row, 1),
            "the sample in row {}",
            row + 1
        );
    }
    // Rotation is kept as the file states it: 45 degrees, stacked, 120.
    assert_eq!(look(&xls, "Rich", 18, 1).align.rotation, 45);
    assert_eq!(look(&xls, "Rich", 19, 1).align.rotation, 255);
    assert_eq!(look(&xls, "Rich", 20, 1).align.rotation, 120);
    // Indent and wrap are kept.
    assert_eq!(look(&xls, "Rich", 17, 1).align.indent, 3);
    assert!(look(&xls, "Rich", 15, 1).align.wrap);
}

#[test]
fn the_lossy_cases_are_noted_once_per_kind() {
    let xls = read_xls(&fixture("lines.xls"));
    for kind in [
        "cell protection (locked, hidden) not imported",
        "cell options not imported",
    ] {
        assert_eq!(notes_about(&xls, kind).len(), 1, "one line for {kind}");
    }
}

#[test]
fn a_plain_xls_has_no_styles_no_runs_and_no_notes() {
    let bytes = fixture("plain.xls");
    let workbook = read_xls(&bytes);
    assert_eq!(workbook.styles.count(), 1, "only the default look");
    for sheet in &workbook.sheets {
        assert!(sheet.row_styles.is_empty());
        assert!(sheet.column_styles.is_empty());
        assert!(sheet.cells.iter().all(|cell| cell.style == 0));
    }
    assert!(
        workbook.import_notes.is_empty(),
        "{:?}",
        workbook.import_notes
    );
    // Reading it again gives the same bytes: nothing about the styles varies.
    let first = AdfWriter::new().write_workbook(&workbook, &SemanticDoc::default(), "xls");
    let second = AdfWriter::new().write_workbook(&read_xls(&bytes), &SemanticDoc::default(), "xls");
    assert_eq!(first, second);
}

#[test]
fn a_styled_xls_survives_adf_save_and_reopen() {
    let workbook = read_xls(&fixture("lines.xls"));
    let bytes = AdfWriter::new().write_workbook(&workbook, &SemanticDoc::default(), "xls");
    let back = AdfDoc::open(&bytes).unwrap().workbook().unwrap();
    assert_eq!(back.styles.count(), workbook.styles.count());
    for index in 0..workbook.styles.count() as u32 {
        assert_eq!(
            back.style_at(index),
            workbook.style_at(index),
            "look {index}"
        );
    }
    for sheet in ["Rich", "Lines"] {
        assert_eq!(runs(&back, sheet), runs(&workbook, sheet), "{sheet} runs");
        for row in 0..8 {
            for column in 0..10 {
                assert_eq!(
                    look(&back, sheet, row, column),
                    look(&workbook, sheet, row, column)
                );
            }
        }
    }
}

#[test]
fn every_truncation_of_a_styled_xls_is_refused_or_read_without_a_panic() {
    let bytes = fixture("lines.xls");
    for len in 0..bytes.len() {
        let _ = irondocuments::formats::parse_workbook(&bytes[..len], Format::Xls);
    }
}

#[test]
fn corrupted_styled_xls_is_refused_or_read_without_a_panic() {
    // A xorshift generator with a fixed seed, so a failure reproduces.
    let mut state: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let bytes = fixture("lines.xls");
    for _ in 0..1500 {
        let mut copy = bytes.clone();
        for _ in 0..1 + (next() % 8) as usize {
            let at = (next() % copy.len() as u64) as usize;
            copy[at] = next() as u8;
        }
        let _ = irondocuments::formats::parse_workbook(&copy, Format::Xls);
    }
}
