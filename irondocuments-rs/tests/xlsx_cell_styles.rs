// SPDX-License-Identifier: AGPL-3.0-or-later
//! XLSX cell styles, stage S2 of `docs/implementation/CELL_STYLES_DESIGN.md`:
//! the reader maps `<cellXfs>` (font, fill, border, alignment), the theme and the
//! palette onto the workbook's style table; `<col style>`, `<row s customFormat>`
//! and the per-cell `s` become runs and style-only cells; and the writer puts the
//! table back into `styles.xml`.
//!
//! The packages are built in memory, so each test states the XML it reads.
//! `plain_workbook_has_no_styles` is the file a styled one must not change.

use irondocuments::adf::{AdfDoc, AdfWriter};
use irondocuments::cell_style::{
    Align, BorderStyle, Color, Fill, Font, HAlign, Style, Underline, VAlign,
};
use irondocuments::detect::Format;
use irondocuments::doc::SemanticDoc;
use irondocuments::sheet::Workbook;
use irondocuments::testing::build_zip;

const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// The theme of a file Excel wrote: accent1 is 4472C4.
const THEME: &str = r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:themeElements><a:clrScheme name="Office"><a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1><a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1><a:dk2><a:srgbClr val="44546A"/></a:dk2><a:lt2><a:srgbClr val="E7E6E6"/></a:lt2><a:accent1><a:srgbClr val="4472C4"/></a:accent1><a:accent2><a:srgbClr val="ED7D31"/></a:accent2><a:accent3><a:srgbClr val="A5A5A5"/></a:accent3><a:accent4><a:srgbClr val="FFC000"/></a:accent4><a:accent5><a:srgbClr val="5B9BD5"/></a:accent5><a:accent6><a:srgbClr val="70AD47"/></a:accent6><a:hlink><a:srgbClr val="0563C1"/></a:hlink><a:folHlink><a:srgbClr val="954F72"/></a:folHlink></a:clrScheme><a:fontScheme name="Office"><a:majorFont><a:latin typeface="Calibri Light"/></a:majorFont><a:minorFont><a:latin typeface="Calibri"/></a:minorFont></a:fontScheme></a:themeElements></a:theme>"#;

/// The fonts, fills and borders a file starts with: the default font, and the
/// two fills and the one border every file carries.
const DEFAULT_FONT: &str = r#"<font><sz val="11"/><color theme="1"/><name val="Calibri"/><family val="2"/><scheme val="minor"/></font>"#;
const DEFAULT_FILLS: &str = r#"<fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill>"#;
const DEFAULT_BORDERS: &str = r#"<border><left/><right/><top/><bottom/><diagonal/></border>"#;
const DEFAULT_XF: &str = r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>"#;

/// A `styles.xml` with the given extra fonts, fills, borders and cell formats,
/// after the defaults. Each argument is the inner XML of its list.
fn styles_xml(fonts: &str, fills: &str, borders: &str, xfs: &str) -> String {
    format!(
        r#"<styleSheet xmlns="{MAIN}"><numFmts count="1"><numFmt numFmtId="164" formatCode="0.00"/></numFmts><fonts>{DEFAULT_FONT}{fonts}</fonts><fills>{DEFAULT_FILLS}{fills}</fills><borders>{DEFAULT_BORDERS}{borders}</borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs>{DEFAULT_XF}{xfs}</cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#
    )
}

/// A worksheet around `cols` (the inner XML of `<cols>`, or empty) and `data`
/// (the inner XML of `<sheetData>`).
fn sheet_xml(cols: &str, data: &str) -> String {
    let cols = match cols.is_empty() {
        true => String::new(),
        false => format!("<cols>{cols}</cols>"),
    };
    format!(
        r#"<worksheet xmlns="{MAIN}" xmlns:r="{REL}">{cols}<sheetData>{data}</sheetData></worksheet>"#
    )
}

/// A complete package with one worksheet, the given styles and, when given, a theme.
fn package(sheet: &str, styles: &str, theme: Option<&str>) -> Vec<u8> {
    let workbook = format!(
        r#"<workbook xmlns="{MAIN}" xmlns:r="{REL}"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="{REL}/styles" Target="styles.xml"/><Relationship Id="rId3" Type="{REL}/theme" Target="theme/theme1.xml"/></Relationships>"#
    );
    let root = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
    );
    let mut members: Vec<(&str, &[u8], bool)> = vec![
        ("_rels/.rels", root.as_bytes(), true),
        ("xl/workbook.xml", workbook.as_bytes(), true),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes(), true),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes(), true),
        ("xl/styles.xml", styles.as_bytes(), true),
    ];
    if let Some(theme) = theme {
        members.push(("xl/theme/theme1.xml", theme.as_bytes(), true));
    }
    build_zip(&members)
}

fn read(bytes: &[u8]) -> Workbook {
    irondocuments::formats::parse_workbook(bytes, Format::Xlsx)
        .expect("the package reads")
        .0
}

fn look(workbook: &Workbook, row: u32, column: u32) -> Style {
    workbook
        .effective_style(0, row, column)
        .expect("sheet 0 exists")
}

/// The look with each theme colour replaced by the RGB it resolved to: how a
/// reader sees it, and what the writer puts back.
fn visible(style: &Style) -> Style {
    fn plain(color: Color) -> Color {
        match color {
            Color::Theme { rgb, .. } => Color::Rgb(rgb),
            other => other,
        }
    }
    let mut style = style.clone();
    style.font.color = plain(style.font.color);
    style.fill.fg = plain(style.fill.fg);
    style.fill.bg = plain(style.fill.bg);
    style.border.left.color = plain(style.border.left.color);
    style.border.right.color = plain(style.border.right.color);
    style.border.top.color = plain(style.border.top.color);
    style.border.bottom.color = plain(style.border.bottom.color);
    style
}

fn notes_about(workbook: &Workbook, kind: &str) -> Vec<String> {
    workbook
        .import_notes
        .iter()
        .filter(|note| note.contains(kind))
        .cloned()
        .collect()
}

/// A workbook of one sheet with the cells of `data`, and the looks it needs.
fn styled_fixture() -> Vec<u8> {
    let styles = styles_xml(
        // 1: bold, Calibri 11
        r#"<font><b/><sz val="11"/><name val="Calibri"/></font>"#,
        // 2: solid fill, rgb
        r#"<fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/><bgColor indexed="64"/></patternFill></fill>"#,
        // 1: thin bottom border, indexed blue (palette entry 12)
        r#"<border><left/><right/><top/><bottom style="thin"><color indexed="12"/></bottom><diagonal/></border>"#,
        // xf 1: bold; xf 2: italic red text on yellow, bordered; xf 3: wrapped,
        // right and centre aligned, indented; xf 4: number format and fill
        concat!(
            r#"<xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/>"#,
            r#"<xf numFmtId="0" fontId="2" fillId="2" borderId="1" xfId="0" applyFont="1" applyFill="1" applyBorder="1"/>"#,
            r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0" applyAlignment="1"><alignment horizontal="right" vertical="center" wrapText="1" indent="2"/></xf>"#,
            r#"<xf numFmtId="164" fontId="0" fillId="2" borderId="0" xfId="0" applyNumberFormat="1" applyFill="1"/>"#,
        ),
    );
    // The italic red font is font 2; it must come after the bold font (font 1).
    let styles = styles.replace(
        "</fonts>",
        r#"<font><i/><sz val="12"/><color rgb="FFFF0000"/><name val="Arial"/></font></fonts>"#,
    );
    let data = concat!(
        r#"<row r="1"><c r="A1" s="1" t="inlineStr"><is><t>bold</t></is></c><c r="B1" s="2" t="inlineStr"><is><t>styled</t></is></c>"#,
        r#"<c r="C1" s="3"><v>12.5</v></c><c r="D1" s="4"><v>2</v></c><c r="E1" t="inlineStr"><is><t>plain</t></is></c></row>"#,
    );
    package(&sheet_xml("", data), &styles, Some(THEME))
}

#[test]
fn plain_workbook_has_no_styles_and_no_notes() {
    let data = sheet_xml(
        r#"<col min="1" max="2" width="12" customWidth="1"/>"#,
        r#"<row r="1"><c r="A1" t="inlineStr"><is><t>Name</t></is></c><c r="B1"><v>3</v></c></row><row r="2"><c r="A2" s="0"/><c r="B2"><v>4</v></c></row>"#,
    );
    let bytes = package(&data, &styles_xml("", "", "", ""), Some(THEME));
    let workbook = read(&bytes);
    assert_eq!(workbook.styles.count(), 1, "only the default look");
    assert!(workbook.sheets[0].row_styles.is_empty());
    assert!(workbook.sheets[0].column_styles.is_empty());
    assert!(workbook.sheets[0].cells.iter().all(|cell| cell.style == 0));
    assert!(
        workbook.import_notes.is_empty(),
        "{:?}",
        workbook.import_notes
    );

    // The model it reads to is the model a hand-built workbook of the same
    // cells has, so the ADF bytes are the same too.
    let mut bare = workbook.clone();
    bare.styles = Default::default();
    let metadata = SemanticDoc::default();
    let writer = || AdfWriter::new().with_doc_id([7; 16]);
    assert_eq!(
        writer().write_workbook(&workbook, &metadata, "xlsx"),
        writer().write_workbook(&bare, &metadata, "xlsx"),
    );
}

#[test]
fn bold_italic_colour_fill_border_alignment_are_imported() {
    let workbook = read(&styled_fixture());

    let bold = look(&workbook, 0, 0);
    assert!(bold.font.bold && !bold.font.italic);
    assert_eq!(bold.font.name.as_deref(), Some("Calibri"));

    let styled = look(&workbook, 0, 1);
    assert!(styled.font.italic);
    assert_eq!(styled.font.color, Color::Rgb([0xFF, 0, 0]));
    assert_eq!(styled.font.size, 1200);
    assert_eq!(styled.font.name.as_deref(), Some("Arial"));
    assert_eq!(styled.fill.pattern, 1);
    assert_eq!(styled.fill.fg, Color::Rgb([0xFF, 0xFF, 0]));
    assert_eq!(styled.fill.bg, Color::Auto);
    // Indexed 12 is blue in the default palette.
    assert_eq!(styled.border.bottom.style, BorderStyle::Thin);
    assert_eq!(styled.border.bottom.color, Color::Rgb([0, 0, 0xFF]));

    let aligned = look(&workbook, 0, 2);
    assert_eq!(aligned.align.horizontal, HAlign::Right);
    assert_eq!(aligned.align.vertical, VAlign::Center);
    assert!(aligned.align.wrap);
    assert_eq!(aligned.align.indent, 2);

    // A number format and a fill: the number format stays on the cell, the look
    // is the fill.
    let formatted = look(&workbook, 0, 3);
    assert_eq!(formatted.fill.fg, Color::Rgb([0xFF, 0xFF, 0]));
    assert_eq!(
        workbook.sheets[0]
            .cell(0, 3)
            .unwrap()
            .number_format
            .as_deref(),
        Some("0.00")
    );

    // A cell with its default look is the default look, not a new one.
    assert_eq!(look(&workbook, 0, 4), Style::default());
    assert_eq!(workbook.sheets[0].cell(0, 4).unwrap().style, 0);

    // Four distinct looks, and the default.
    assert_eq!(workbook.styles.count(), 5);
    assert!(
        workbook.import_notes.is_empty(),
        "{:?}",
        workbook.import_notes
    );
}

#[test]
fn theme_colour_keeps_its_reference_and_resolves_its_tint() {
    let styles = styles_xml(
        r#"<font><color theme="4" tint="-0.25"/><sz val="11"/><name val="Calibri"/></font><font><color theme="0"/><name val="+mn-lt"/><sz val="11"/></font>"#,
        "",
        "",
        r#"<xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/><xf numFmtId="0" fontId="2" fillId="0" borderId="0" xfId="0" applyFont="1"/>"#,
    );
    let data = sheet_xml(
        "",
        r#"<row r="1"><c r="A1" s="1" t="inlineStr"><is><t>dark</t></is></c><c r="B1" s="2"><v>1</v></c></row>"#,
    );
    let workbook = read(&package(&data, &styles, Some(THEME)));

    match look(&workbook, 0, 0).font.color {
        Color::Theme { index, tint, rgb } => {
            assert_eq!(index, 4);
            assert_eq!(tint, -250);
            // 4472C4 darkened by a quarter of its lightness, worked out in HLS by
            // hand: about (48, 85, 150). The check allows for rounding.
            for (got, want) in rgb.iter().zip([48i32, 85, 150]) {
                assert!((i32::from(*got) - want).abs() <= 2, "{rgb:?}");
            }
        }
        other => panic!("expected a theme colour, got {other:?}"),
    }
    // A theme face resolves to the theme's minor font, and theme 0 is white.
    let second = look(&workbook, 0, 1);
    assert_eq!(second.font.name.as_deref(), Some("Calibri"));
    assert_eq!(
        second.font.color,
        Color::Theme {
            index: 0,
            tint: 0,
            rgb: [0xFF, 0xFF, 0xFF]
        }
    );
}

#[test]
fn indexed_colour_uses_the_files_own_palette() {
    // Entry 0 of the file's palette is 123456; entry 10 keeps the default red.
    let palette = r#"<colors><indexedColors><rgbColor rgb="FF123456"/></indexedColors></colors>"#;
    let styles = styles_xml(
        "",
        concat!(
            r#"<fill><patternFill patternType="solid"><fgColor indexed="0"/></patternFill></fill>"#,
            r#"<fill><patternFill patternType="solid"><fgColor indexed="10"/></patternFill></fill>"#,
        ),
        "",
        concat!(
            r#"<xf numFmtId="0" fontId="0" fillId="2" borderId="0" xfId="0" applyFill="1"/>"#,
            r#"<xf numFmtId="0" fontId="0" fillId="3" borderId="0" xfId="0" applyFill="1"/>"#,
        ),
    )
    .replace("<cellStyleXfs", &format!("{palette}<cellStyleXfs"));
    let data = sheet_xml(
        "",
        r#"<row r="1"><c r="A1" s="1"><v>1</v></c><c r="B1" s="2"><v>2</v></c></row>"#,
    );
    let workbook = read(&package(&data, &styles, None));
    assert_eq!(
        look(&workbook, 0, 0).fill.fg,
        Color::Rgb([0x12, 0x34, 0x56])
    );
    assert_eq!(look(&workbook, 0, 1).fill.fg, Color::Rgb([0xFF, 0, 0]));
}

#[test]
fn a_whole_formatted_column_is_one_run_and_no_cells() {
    // Column B is formatted (xf 1, bold) to the end of the sheet. The cell in B5
    // carries only that format, so it is not a cell; C5 has a different format,
    // so it is one.
    let styles = styles_xml(
        r#"<font><b/><sz val="11"/><name val="Calibri"/></font>"#,
        "",
        "",
        r#"<xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0" applyAlignment="1"><alignment horizontal="center"/></xf>"#,
    );
    let data = sheet_xml(
        r#"<col min="2" max="16384" style="1" width="9" customWidth="1"/>"#,
        r#"<row r="1"><c r="B1" t="inlineStr"><is><t>title</t></is></c></row><row r="5"><c r="B5" s="1"/><c r="C5" s="2"/></row>"#,
    );
    let workbook = read(&package(&data, &styles, None));
    let sheet = &workbook.sheets[0];

    assert_eq!(sheet.column_styles.len(), 1, "one run for the whole range");
    assert_eq!(sheet.column_styles[0].first, 1);
    assert_eq!(sheet.column_styles[0].last, 16_383);
    // B5 is not materialised: its own look equals the column's.
    assert!(sheet.cell(4, 1).is_none());
    // C5 is a style-only cell with its own look.
    let c5 = sheet.cell(4, 2).expect("C5 is a style-only cell");
    assert!(c5.is_style_only());
    assert!(
        look(&workbook, 4, 1).font.bold,
        "B5 is bold through the column"
    );
    assert!(look(&workbook, 900_000, 1).font.bold, "far below the data");
    assert!(
        !look(&workbook, 4, 0).font.bold,
        "column A is outside the run"
    );
    // The used range is content-based: the style-only cell does not extend it.
    assert_eq!(sheet.extent(), (1, 2));
}

#[test]
fn a_formatted_row_is_a_row_run_only_when_custom_format_says_so() {
    let styles = styles_xml(
        r#"<font><i/><sz val="11"/><name val="Calibri"/></font>"#,
        "",
        "",
        r#"<xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/>"#,
    );
    let data = sheet_xml(
        "",
        r#"<row r="3" s="1" customFormat="1"/><row r="4" s="1"/><row r="6" s="1" customFormat="1"><c r="A6" t="inlineStr"><is><t>x</t></is></c></row>"#,
    );
    let workbook = read(&package(&data, &styles, None));
    let sheet = &workbook.sheets[0];
    assert_eq!(sheet.row_styles.len(), 2);
    assert_eq!(
        (sheet.row_styles[0].first, sheet.row_styles[0].last),
        (2, 2)
    );
    assert_eq!(
        (sheet.row_styles[1].first, sheet.row_styles[1].last),
        (5, 5)
    );
    assert!(look(&workbook, 2, 7).font.italic);
    assert!(
        !look(&workbook, 3, 7).font.italic,
        "row 4 has no customFormat"
    );
    assert!(
        !look(&workbook, 5, 0).font.italic,
        "a cell with no s is the default look, even in a formatted row"
    );
    assert!(
        look(&workbook, 5, 9).font.italic,
        "a cell-less column of a formatted row is formatted"
    );
    // A row with no cell is no cell.
    assert!(sheet.cell(2, 0).is_none());
}

#[test]
fn over_cap_looks_fall_back_to_the_default_with_one_note() {
    // One more distinct fill than the table holds: each cell names its own xf,
    // and each xf has its own fill colour.
    const XFS: usize = 65_600;
    let mut fills = String::new();
    let mut xfs = String::new();
    for index in 0..XFS {
        fills.push_str(&format!(
            r#"<fill><patternFill patternType="solid"><fgColor rgb="FF{:06X}"/></patternFill></fill>"#,
            index + 1
        ));
        xfs.push_str(&format!(
            r#"<xf numFmtId="0" fontId="0" fillId="{}" borderId="0" xfId="0" applyFill="1"/>"#,
            index + 2
        ));
    }
    let styles = styles_xml("", &fills, "", &xfs);
    let mut data = String::new();
    for index in 0..XFS {
        data.push_str(&format!(
            r#"<row r="{}"><c r="A{}" s="{}"><v>1</v></c></row>"#,
            index + 1,
            index + 1,
            index + 1
        ));
    }
    let workbook = read(&package(&sheet_xml("", &data), &styles, None));
    assert_eq!(
        workbook.styles.count(),
        65_535,
        "the most looks the table holds"
    );

    let capped: Vec<_> = notes_about(&workbook, "65,535");
    assert_eq!(
        capped.len(),
        1,
        "one grouped note: {:?}",
        workbook.import_notes
    );
    assert!(capped[0].contains("65"), "{capped:?}");

    // The first look past the cap is the default; the last is also the default.
    let last = workbook.sheets[0].cell(XFS as u32 - 1, 0).unwrap();
    assert_eq!(last.style, 0);
    assert_eq!(look(&workbook, XFS as u32 - 1, 0), Style::default());
    // The 65,534th look is kept.
    let kept = workbook.sheets[0].cell(65_533, 0).unwrap();
    assert_eq!(kept.style, 65_534);
}

#[test]
fn gradient_and_pattern_fills_and_diagonal_borders_are_named() {
    let styles = styles_xml(
        "",
        concat!(
            r#"<fill><gradientFill type="linear"><stop position="0"><color rgb="FF112233"/></stop><stop position="1"><color rgb="FF445566"/></stop></gradientFill></fill>"#,
            r#"<fill><patternFill patternType="darkGrid"><fgColor rgb="FF000000"/><bgColor rgb="FFFFFFFF"/></patternFill></fill>"#,
        ),
        r#"<border diagonalDown="1"><left/><right/><top/><bottom/><diagonal style="thin"><color auto="1"/></diagonal></border>"#,
        concat!(
            r#"<xf numFmtId="0" fontId="0" fillId="2" borderId="0" xfId="0" applyFill="1"/>"#,
            r#"<xf numFmtId="0" fontId="0" fillId="3" borderId="0" xfId="0" applyFill="1"/>"#,
            r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="1" xfId="0" applyBorder="1"/>"#,
        ),
    );
    let data = sheet_xml(
        "",
        r#"<row r="1"><c r="A1" s="1"><v>1</v></c><c r="B1" s="2"><v>2</v></c><c r="C1" s="3"><v>3</v></c></row>"#,
    );
    let workbook = read(&package(&data, &styles, None));
    // A gradient keeps its first stop as a solid colour.
    let gradient = look(&workbook, 0, 0).fill;
    assert_eq!(gradient.pattern, 1);
    assert_eq!(gradient.fg, Color::Rgb([0x11, 0x22, 0x33]));
    // A pattern keeps its pattern and both colours.
    let pattern = look(&workbook, 0, 1).fill;
    assert_eq!(pattern.pattern, 9);
    assert_eq!(pattern.bg, Color::Rgb([0xFF, 0xFF, 0xFF]));
    assert_eq!(look(&workbook, 0, 2).border.bottom.style, BorderStyle::None);

    assert_eq!(notes_about(&workbook, "gradient fills").len(), 1);
    assert_eq!(notes_about(&workbook, "pattern fills").len(), 1);
    assert_eq!(notes_about(&workbook, "diagonal").len(), 1);
    assert!(
        workbook.import_notes.iter().any(|note| note.contains("A1")),
        "the gradient note names its cell: {:?}",
        workbook.import_notes
    );
}

#[test]
fn protection_named_styles_and_a_non_calibri_default_are_named() {
    // Font 0 is Arial 10 here, so the default face is not the one a writer
    // assumes. Each look has a fill, so the workbook has looks of its own.
    let styles = styles_xml(
        "",
        r#"<fill><patternFill patternType="solid"><fgColor rgb="FF00FF00"/></patternFill></fill>"#,
        "",
        concat!(
            r#"<xf numFmtId="0" fontId="0" fillId="2" borderId="0" xfId="0" applyProtection="1"><protection locked="0"/></xf>"#,
            r#"<xf numFmtId="0" fontId="0" fillId="2" borderId="0" xfId="1" applyFill="1"/>"#,
        ),
    )
    .replace(DEFAULT_FONT, r#"<font><sz val="10"/><name val="Arial"/></font>"#);
    let data = sheet_xml(
        "",
        r#"<row r="1"><c r="A1" s="1"><v>1</v></c><c r="B1" s="2"><v>2</v></c></row>"#,
    );
    let workbook = read(&package(&data, &styles, None));
    assert_eq!(notes_about(&workbook, "cell protection").len(), 1);
    assert_eq!(notes_about(&workbook, "named cell styles").len(), 1);
    assert_eq!(notes_about(&workbook, "default font").len(), 1);
}

#[test]
fn an_empty_cell_reset_inside_a_formatted_row_is_noted() {
    let styles = styles_xml(
        r#"<font><b/><sz val="11"/><name val="Calibri"/></font>"#,
        "",
        "",
        r#"<xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/>"#,
    );
    let data = sheet_xml(
        "",
        r#"<row r="2" s="1" customFormat="1"><c r="C2"/><c r="D2" s="1"/></row>"#,
    );
    let workbook = read(&package(&data, &styles, None));
    assert_eq!(notes_about(&workbook, "reset to the default").len(), 1);
    assert!(workbook.sheets[0].cell(1, 2).is_none());
    assert!(
        look(&workbook, 1, 2).font.bold,
        "C2 keeps the row format, as the file says"
    );
}

#[test]
fn a_styled_workbook_survives_adf_save_and_reopen() {
    let workbook = read(&styled_fixture());
    let metadata = SemanticDoc::default();
    let bytes = AdfWriter::new().write_workbook(&workbook, &metadata, "xlsx");
    let back = AdfDoc::open(&bytes).unwrap().workbook().unwrap();
    assert_eq!(back.styles.count(), workbook.styles.count());
    for index in 0..workbook.styles.count() as u32 {
        assert_eq!(
            back.style_at(index),
            workbook.style_at(index),
            "look {index}"
        );
    }
    for (row, column) in [(0, 0), (0, 1), (0, 2), (0, 3), (0, 4)] {
        assert_eq!(look(&back, row, column), look(&workbook, row, column));
    }
}

#[test]
fn the_xlsx_writer_round_trips_every_cells_look() {
    let original = read(&styled_fixture());
    let bytes = irondocuments::writer::xlsx(&original).expect("the workbook writes");
    let back = read(&bytes);

    // Every cell, and every empty position of the used range, shows the same
    // look. A theme colour comes back as the RGB it resolved to.
    let (rows, columns) = original.sheets[0].extent();
    for row in 0..rows.max(3) {
        for column in 0..columns.max(6) {
            assert_eq!(
                visible(&look(&back, row, column)),
                visible(&look(&original, row, column)),
                "look at row {row} column {column}"
            );
        }
    }
    assert_eq!(
        back.sheets[0].cell(0, 3).unwrap().number_format,
        original.sheets[0].cell(0, 3).unwrap().number_format
    );
    assert!(back.import_notes.is_empty(), "{:?}", back.import_notes);
}

#[test]
fn the_xlsx_writer_keeps_row_and_column_runs() {
    let styles = styles_xml(
        r#"<font><b/><sz val="11"/><name val="Calibri"/></font>"#,
        "",
        "",
        r#"<xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/>"#,
    );
    let data = sheet_xml(
        r#"<col min="3" max="4" style="1" width="8" customWidth="1"/>"#,
        r#"<row r="2" s="1" customFormat="1"/><row r="3"><c r="A3" t="inlineStr"><is><t>x</t></is></c></row>"#,
    );
    let original = read(&package(&data, &styles, None));
    let back = read(&irondocuments::writer::xlsx(&original).unwrap());
    assert_eq!(
        back.sheets[0].column_styles,
        original.sheets[0].column_styles
    );
    assert_eq!(back.sheets[0].row_styles, original.sheets[0].row_styles);
    assert!(look(&back, 1, 9).font.bold);
    assert!(look(&back, 40, 2).font.bold);
}

#[test]
fn an_unstyled_workbook_is_written_as_it_always_was() {
    let data = sheet_xml("", r#"<row r="1"><c r="A1"><v>1</v></c></row>"#);
    let workbook = read(&package(&data, &styles_xml("", "", "", ""), None));
    let bytes = irondocuments::writer::xlsx(&workbook).unwrap();
    let styles = {
        let zip = irondocuments::container::zip::ZipArchive::open(&bytes).unwrap();
        String::from_utf8(zip.read("xl/styles.xml").unwrap()).unwrap()
    };
    assert!(
        styles.contains(
            r#"<fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts>"#
        ),
        "{styles}"
    );
    assert!(styles.contains(r#"<cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs>"#), "{styles}");
}

#[test]
fn a_look_built_through_the_model_survives_xlsx_export() {
    // The model's own font and fill, not read from a file: each field is written
    // and read back.
    let mut workbook = Workbook::default();
    workbook
        .sheets
        .push(irondocuments::sheet::Sheet::new("Sheet1"));
    let style = Style {
        font: Font {
            name: Some("Georgia".into()),
            size: 1350,
            bold: true,
            italic: true,
            underline: Underline::Double,
            color: Color::Rgb([0x10, 0x20, 0x30]),
            ..Font::default()
        },
        fill: Fill {
            pattern: 1,
            fg: Color::Rgb([0xAB, 0xCD, 0xEF]),
            bg: Color::Auto,
        },
        align: Align {
            horizontal: HAlign::Center,
            vertical: VAlign::Top,
            wrap: true,
            indent: 1,
            rotation: 45,
        },
        ..Style::default()
    };
    workbook.sheets[0].set(irondocuments::sheet::Cell::new(
        2,
        2,
        irondocuments::sheet::Value::Text("hello".into()),
    ));
    // The style goes on after the value: a SetCell replaces the whole cell.
    workbook.set_cell_style(0, 2, 2, &style).unwrap();
    let bytes = irondocuments::writer::xlsx(&workbook).unwrap();
    let back = read(&bytes);
    assert_eq!(visible(&look(&back, 2, 2)), visible(&look(&workbook, 2, 2)));
    assert_eq!(look(&back, 2, 2).font.underline, Underline::Double);
}

/// Writes the input of the LibreOffice fixture `tests/fixtures/lo/styles/styled.xlsx`
/// to the path in `IRONDOCUMENTS_STYLES_INPUT`. LibreOffice then converts it with
/// `soffice --headless --convert-to xlsx`, so the fixture is LibreOffice's own
/// writing of these styles. Run with `--ignored`.
#[test]
#[ignore = "writes the input of the LibreOffice fixture; run with --ignored"]
fn write_the_libreoffice_fixture_input() {
    let path = std::env::var("IRONDOCUMENTS_STYLES_INPUT").expect("set the output path");
    let bytes = irondocuments::writer::xlsx(&read(&styled_fixture())).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// The fixture `tests/fixtures/lo/styles/styled.xlsx` is LibreOffice's writing of
/// the styles of `styled_fixture`: its bold, italic, colour, fill, border and
/// alignment must read back as they were written.
#[test]
fn a_libreoffice_written_styled_workbook_reads_back() {
    let bytes = std::fs::read(format!(
        "{}/tests/fixtures/lo/styles/styled.xlsx",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let workbook = read(&bytes);
    let bold = look(&workbook, 0, 0);
    assert!(bold.font.bold && !bold.font.italic, "{bold:?}");
    let styled = look(&workbook, 0, 1);
    assert!(styled.font.italic);
    assert_eq!(styled.font.color, Color::Rgb([0xFF, 0, 0]));
    assert_eq!(styled.font.name.as_deref(), Some("Arial"));
    assert_eq!(styled.font.size, 1200);
    assert_eq!(styled.fill.fg, Color::Rgb([0xFF, 0xFF, 0]));
    assert_eq!(styled.border.bottom.style, BorderStyle::Thin);
    let aligned = look(&workbook, 0, 2);
    assert_eq!(aligned.align.horizontal, HAlign::Right);
    assert_eq!(aligned.align.vertical, VAlign::Center);
    assert!(aligned.align.wrap);
    assert_eq!(aligned.align.indent, 2);
    assert_eq!(look(&workbook, 0, 3).fill.fg, Color::Rgb([0xFF, 0xFF, 0]));
    assert!(
        workbook.import_notes.is_empty(),
        "{:?}",
        workbook.import_notes
    );
}

/// Writes the LibreOffice fixture read back and exported by this crate, to the
/// path in `IRONDOCUMENTS_STYLES_REEXPORT`, for the comparison in
/// `REAL_WORKBOOKS.md`. Run with `--ignored`.
#[test]
#[ignore = "writes a re-export for a LibreOffice comparison; run with --ignored"]
fn write_the_reexport_of_the_libreoffice_fixture() {
    let path = std::env::var("IRONDOCUMENTS_STYLES_REEXPORT").expect("set the output path");
    let bytes = std::fs::read(format!(
        "{}/tests/fixtures/lo/styles/styled.xlsx",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let exported = irondocuments::writer::xlsx(&read(&bytes)).unwrap();
    std::fs::write(path, exported).unwrap();
}

/// A worksheet of `rows` rows, each with one empty cell in column B that carries
/// `style` (an attribute string, empty for none). Column B itself is formatted
/// to the end of the sheet when `column_style` is set.
fn million_rows(rows: u32, style: &str, column_style: bool) -> Vec<u8> {
    let mut data = String::with_capacity(rows as usize * 40);
    for row in 1..=rows {
        data.push_str(&format!(r#"<row r="{row}"><c r="B{row}"{style}/></row>"#));
    }
    let cols = match column_style {
        true => r#"<col min="2" max="2" style="1" width="9" customWidth="1"/>"#,
        false => "",
    };
    let styles = styles_xml(
        r#"<font><b/><sz val="11"/><name val="Calibri"/></font>"#,
        "",
        "",
        r#"<xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/>"#,
    );
    package(&sheet_xml(cols, &data), &styles, None)
}

/// Memory evidence for S2 (run with `--ignored --nocapture`, measured from outside
/// the process). A column formatted to the end of a million-row sheet, with a
/// million empty styled cells in it, must read to no cells at all: the format is
/// one run, and each cell carries only that format.
#[test]
#[ignore = "memory measurement at a million rows; run with --ignored --nocapture"]
fn a_million_row_formatted_column_allocates_no_cells() {
    let bytes = match std::env::var("IRONDOCUMENTS_MILLION_CONTROL").is_ok() {
        // The control has the same million rows and no style at all.
        true => million_rows(1_000_000, "", false),
        false => million_rows(1_000_000, r#" s="1""#, true),
    };
    let started = std::time::Instant::now();
    let workbook = read(&bytes);
    let elapsed = started.elapsed();
    let sheet = &workbook.sheets[0];
    println!(
        "rows read: 1000000, cells: {}, column runs: {}, looks: {}, read in {:.2?}",
        sheet.cells.len(),
        sheet.column_styles.len(),
        workbook.styles.count(),
        elapsed
    );
    if std::env::var("IRONDOCUMENTS_MILLION_CONTROL").is_err() {
        assert!(
            sheet.cells.is_empty(),
            "no cell is materialised for a format alone"
        );
        assert_eq!(sheet.column_styles.len(), 1);
        assert!(look(&workbook, 999_999, 1).font.bold);
    }
}
