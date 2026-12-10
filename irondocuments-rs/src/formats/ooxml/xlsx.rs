// SPDX-License-Identifier: AGPL-3.0-or-later
//! SpreadsheetML (`.xlsx`) reader.
//!
//! Each worksheet becomes one [`Section`] holding a single table, so sheet
//! boundaries survive into Markdown, chunk provenance and the structure tree.
//!
//! A worksheet is not a dense grid. Rows and cells are *sparse*: `<row r="7">`
//! may follow `<row r="2">`, and within a row `<c r="D3">` may follow
//! `<c r="A3">`. Reading cells in document order and appending them produces a
//! table whose columns do not line up with anything. This reader parses the
//! `r` reference on each cell and places it at its true coordinates, padding
//! the gaps — which is what makes a column of figures stay a column.
//!
//! Cell *values* are equally indirect. Most text is not in the worksheet at
//! all: `<c t="s"><v>4</v></c>` means "the string at index 4 of
//! `xl/sharedStrings.xml`", and a reader that prints the `<v>` verbatim emits
//! a spreadsheet full of integers.

use crate::PdfError;
use std::collections::{BTreeMap, HashMap};

use crate::cell_style::{
    Align, Border, BorderStyle, Color, Fill, Font, HAlign, Script, Side, Style, StyleRun,
    StyleTable, Underline, VAlign, normalize,
};
use crate::container::zip::ZipArchive;
use crate::doc::{Block, Section, SemanticDoc, Table};
use crate::formats::SheetCell;
use crate::formats::ooxml::{Package, Rels, attr_i64, resolve_path, split_path};
use crate::sheet::{
    Cell, CellError, DefinedName, ImportNotes, Range, Sheet, Value, Workbook, loss,
};
use crate::xml::{Element, Event, Reader};

/// Cap on cells read per sheet, bounding a hostile or corrupt dimension.
const MAX_CELLS_PER_SHEET: usize = 2_000_000;
/// Cap on columns, so a stray reference like `XFD1` cannot allocate a huge row.
const MAX_COLUMNS: usize = 16_384;
/// Cap on rows, the worksheet bound of the format, so a stray `r` cannot size a height list.
const MAX_ROWS: usize = 1_048_576;

/// Parse a SpreadsheetML package.
pub fn parse(archive: &ZipArchive, package: &Package) -> Result<SemanticDoc, PdfError> {
    let workbook = archive.read(&package.main_part)?;
    let base = package.base();
    let shared = SharedStrings::read(archive, &base);
    let styles = CellStyles::read(archive, &base);

    let mut document = SemanticDoc::default();
    for sheet in read_sheet_list(&workbook) {
        // Sheets are located through relationships, not by convention: the
        // order in `workbook.xml` is the tab order, and the paths need not be
        // `sheet1.xml`, `sheet2.xml` at all.
        let Some(path) = package.main_rels.resolve(&base, &sheet.relationship) else {
            continue;
        };
        let Some(bytes) = archive.read_optional(&path) else {
            continue;
        };

        // A cell's hyperlink is stated away from the cell, at the end of the
        // sheet and through a relationship of the sheet's own -- so reading
        // the cells alone gave the link's text and lost where it points.
        let links = read_hyperlinks(&bytes, &Rels::for_part(archive, &path), &base);
        let grid = read_sheet(&bytes, &shared, &styles, &links);
        if grid.is_empty() {
            // An empty sheet still exists; recording it keeps sheet indices
            // aligned with the workbook a user is looking at.
            document.sections.push(Section {
                kind: crate::doc::SectionKind::Sheet,
                title: Some(sheet.name),
                ..Section::default()
            });
            continue;
        }

        let rows = crate::formats::sheet_rows(grid);

        document.sections.push(Section {
            kind: crate::doc::SectionKind::Sheet,
            title: Some(sheet.name),
            blocks: vec![Block::Table(Table {
                // Spreadsheets carry no header marker; the first row is one by
                // overwhelming convention, and a GFM table requires one.
                header_rows: 1.min(rows.len()),
                rows,
                ..Table::default()
            })],
            ..Section::default()
        });
    }

    if document.sections.is_empty() {
        return Err(PdfError::MissingPart("xlsx contains no worksheets".into()));
    }
    Ok(document)
}

/// A worksheet as named by the workbook.
struct SheetRef {
    name: String,
    relationship: String,
}

/// Read `<sheets>` from `xl/workbook.xml`, in tab order.
fn read_sheet_list(xml: &[u8]) -> Vec<SheetRef> {
    let mut sheets = Vec::new();
    let mut reader = Reader::new(xml);
    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        if element.local != "sheet" {
            continue;
        }
        // Hidden sheets are deliberately not shown to the reader of a workbook;
        // extracting them anyway would surface content the author concealed.
        if matches!(
            element.attr_local("state"),
            Some("hidden") | Some("veryHidden")
        ) {
            continue;
        }
        let Some(relationship) = element.attr_local("id") else {
            continue;
        };
        sheets.push(SheetRef {
            name: element
                .attr_local("name")
                .unwrap_or("Sheet")
                .trim()
                .to_string(),
            relationship: relationship.to_string(),
        });
    }
    sheets
}

/// The hyperlink on each cell, by `(column, row)`.
///
/// `<hyperlink ref="B11" r:id="rId1"/>` sits after the cells and names a
/// relationship of the worksheet part, not of the workbook. A `location`
/// without a relationship is a reference within the workbook rather than a
/// URL, and is kept as a fragment so it is not mistaken for one.
fn read_hyperlinks(xml: &[u8], rels: &Rels, base: &str) -> HashMap<(usize, usize), String> {
    /// A sheet naming more links than it has cells is not a sheet.
    const MAX_LINKS: usize = 1 << 16;

    let mut links = HashMap::new();
    let mut reader = Reader::new(xml);

    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        if element.local != "hyperlink" || links.len() >= MAX_LINKS {
            continue;
        }
        let href = element
            .attr_local("id")
            .and_then(|id| rels.resolve(base, id))
            .or_else(|| {
                element
                    .attr_local("location")
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| format!("#{value}"))
            });
        let (Some(href), Some(reference)) = (href, element.attr_local("ref")) else {
            continue;
        };
        // The reference may be a range, and every cell in it carries the link.
        for (column, row) in reference_cells(reference) {
            if links.len() >= MAX_LINKS {
                break;
            }
            links.insert((column, row), href.clone());
        }
    }
    links
}

/// Every cell a reference names, whether it is one cell or a range.
fn reference_cells(reference: &str) -> Vec<(usize, usize)> {
    /// A range wider or taller than this is a whole-sheet link, and marking
    /// every cell of it says nothing.
    const MAX_SPAN: usize = 4096;

    let (from, to) = match reference.split_once(':') {
        Some((from, to)) => (from, to),
        None => (reference, reference),
    };
    let (Some(from), Some(to)) = (parse_reference(from), parse_reference(to)) else {
        return Vec::new();
    };
    let columns = from.0.min(to.0)..=from.0.max(to.0);
    let rows = from.1.min(to.1)..=from.1.max(to.1);
    if columns.clone().count() * rows.clone().count() > MAX_SPAN {
        return Vec::new();
    }
    rows.flat_map(|row| columns.clone().map(move |column| (column, row)))
        .collect()
}

/// Read a worksheet into a dense, rectangular grid of strings.
fn read_sheet(
    xml: &[u8],
    shared: &SharedStrings,
    styles: &CellStyles,
    links: &HashMap<(usize, usize), String>,
) -> Vec<Vec<SheetCell>> {
    let mut grid: Vec<Vec<SheetCell>> = Vec::new();
    let mut reader = Reader::new(xml);
    let mut cells_read = 0usize;
    let mut row_index = 0usize;
    // A hidden row or column is content the author chose not to show, and its
    // text is as extractable as any other -- the same reasoning that already
    // skips a hidden sheet, one division down. Columns are stated before the
    // rows and removed once the grid is built.
    let mut row_hidden = false;
    let mut hidden_columns: Vec<usize> = Vec::new();
    let mut hidden_rows: Vec<usize> = Vec::new();

    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        match element.local.as_str() {
            "col" => {
                if matches!(element.attr_local("hidden"), Some("1") | Some("true")) {
                    let first = attr_i64(&element, "min").unwrap_or(1).max(1) as usize;
                    let last = attr_i64(&element, "max").unwrap_or(0).max(1) as usize;
                    // The range is inclusive and 1-based, and may span the
                    // whole sheet, so it is bounded before being materialised.
                    for column in first..=last.min(MAX_COLUMNS) {
                        hidden_columns.push(column - 1);
                    }
                }
            }
            "row" => {
                // `r` is 1-based; a missing one means "the next row".
                row_index = attr_i64(&element, "r")
                    .map(|r| (r.max(1) as usize) - 1)
                    .unwrap_or(grid.len());
                row_hidden = matches!(element.attr_local("hidden"), Some("1") | Some("true"));
                if row_hidden {
                    hidden_rows.push(row_index);
                }
            }
            "c" => {
                if cells_read >= MAX_CELLS_PER_SHEET {
                    break;
                }
                cells_read += 1;
                if row_hidden {
                    continue;
                }

                let (column, row) = cell_position(&element, row_index, &grid);
                if column >= MAX_COLUMNS {
                    continue;
                }
                let value = read_cell_value(&mut reader, &element, shared, styles);
                if value.is_empty() {
                    continue;
                }

                if grid.len() <= row {
                    grid.resize(row + 1, Vec::new());
                }
                if grid[row].len() <= column {
                    grid[row].resize(column + 1, SheetCell::default());
                }
                grid[row][column] = SheetCell {
                    text: value,
                    href: links.get(&(column, row)).cloned(),
                };
            }
            _ => {}
        }
    }

    for row in &mut grid {
        for column in hidden_columns.iter().rev() {
            if *column < row.len() {
                row.remove(*column);
            }
        }
    }
    // Dropped outright rather than left blank: skipping only the cells would
    // leave a gap where the row was, and the other two readers of the same
    // workbook remove the row itself.
    let mut index = 0usize;
    grid.retain(|_| {
        let keep = !hidden_rows.contains(&index);
        index += 1;
        keep
    });

    crate::formats::square_grid(&mut grid);
    grid
}

/// Resolve a cell's `(column, row)` from its `r` reference.
fn cell_position(element: &Element, row_index: usize, grid: &[Vec<SheetCell>]) -> (usize, usize) {
    match element.attr_local("r").and_then(parse_reference) {
        Some((column, row)) => (column, row),
        // Without a reference, the cell follows the previous one in its row.
        None => (grid.get(row_index).map_or(0, Vec::len), row_index),
    }
}

/// Parse an A1-style reference into zero-based `(column, row)`.
fn parse_reference(reference: &str) -> Option<(usize, usize)> {
    let letters: String = reference
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    let digits = &reference[letters.len()..];
    if letters.is_empty() || digits.is_empty() {
        return None;
    }

    // Column letters are bijective base-26: A=1, Z=26, AA=27.
    let mut column = 0usize;
    for ch in letters.chars() {
        let value = (ch.to_ascii_uppercase() as u8).checked_sub(b'A')? as usize + 1;
        column = column.checked_mul(26)?.checked_add(value)?;
    }
    let row: usize = digits.parse().ok()?;
    Some((column.checked_sub(1)?, row.checked_sub(1)?))
}

/// Read one `<c>`'s value, resolving its type.
fn read_cell_value(
    reader: &mut Reader,
    start: &Element,
    shared: &SharedStrings,
    styles: &CellStyles,
) -> String {
    let cell_type = start.attr_local("t").unwrap_or("n").to_string();
    let style_index = attr_i64(start, "s").and_then(|v| usize::try_from(v).ok());
    let mut value = String::new();
    let mut inline = String::new();

    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == start.qname => break,
            Event::Start(element) => match element.local.as_str() {
                // `<v>` is the stored value: a number, a boolean, an error, or
                // an index into the shared string table.
                "v" => value = crate::xml::text_of(reader, &element.qname),
                // `<is>` holds a string stored inline rather than shared.
                "is" | "t" => {
                    let text = crate::xml::text_of(reader, &element.qname);
                    if !text.is_empty() {
                        inline.push_str(&text);
                    }
                }
                // `<f>` is the formula source; the cached result in `<v>` is
                // what a reader wants, so the formula itself is skipped.
                "f" => {
                    let _ = crate::xml::text_of(reader, &element.qname);
                }
                _ => {}
            },
            _ => {}
        }
    }

    match cell_type.as_str() {
        "s" => value
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|index| shared.get(index))
            .unwrap_or_default(),
        "inlineStr" => inline.trim().to_string(),
        "b" => match value.trim() {
            "1" => "TRUE".to_string(),
            "0" => "FALSE".to_string(),
            other => other.to_string(),
        },
        // A number, which is also the default when `t` is absent. Excel
        // writes seventeen significant digits so the double round-trips, so
        // the stored text is not the text the cell shows.
        "n" => {
            let text = match inline.trim().is_empty() {
                false => inline.trim(),
                true => value.trim(),
            };
            // A date is a number with a format that says otherwise.
            match styles.shows_a_date(style_index) {
                true => text
                    .parse::<f64>()
                    .ok()
                    .and_then(crate::formats::format_date_serial)
                    .unwrap_or_else(|| crate::formats::format_number_text(text)),
                false => crate::formats::format_number_text(text),
            }
        }
        // "str" is a formula's string result; "e" is an error code such as
        // #DIV/0!. Both are already text, and neither is a number to reformat.
        _ => {
            if !inline.trim().is_empty() {
                inline.trim().to_string()
            } else {
                value.trim().to_string()
            }
        }
    }
}

/// Which cell styles show a date, and which looks the workbook uses.
///
/// A `<c>` carries `s="N"`, an index into `<cellXfs>`; that entry names a
/// number format; and the format decides whether the stored number is a
/// quantity or a moment. Without reading the chain a date cell reports its
/// serial -- `46095` for 2026-03-14 -- which is the truth of the file and not
/// the answer to the question.
///
/// The same entries are also the cell looks (font, fill, border, alignment).
/// Each one is resolved here, by value, against the fonts, fills, borders and
/// the theme and palette of the file, and is interned into the workbook's
/// [`StyleTable`] the first time a cell or a row or column uses it. An entry
/// nothing uses costs nothing, and the style cap is reached only by looks in use.
#[derive(Debug, Default)]
struct CellStyles {
    /// Style index -> number format id, in `<cellXfs>` order.
    formats: Vec<u32>,
    /// Custom format id -> its code, for anything at 164 or above.
    codes: HashMap<u32, String>,
    /// Each `<cellXfs>` entry as a look, in order.
    looks: Vec<LookSpec>,
    /// The table index of each entry once it is first used; `None` before.
    mapped: Vec<Option<u32>>,
    /// The looks the workbook uses.
    table: StyleTable,
    /// The default font is not the one the writer assumes, so its face and size
    /// are not carried over.
    default_font_unusual: bool,
}

/// One `<cellXfs>` entry, resolved to a look, and the features of it that the
/// model does not keep.
#[derive(Debug, Default)]
struct LookSpec {
    style: Style,
    losses: Vec<&'static str>,
}

/// The theme's colours and fonts, from `xl/theme/theme1.xml`.
struct Theme {
    /// By SpreadsheetML theme index: 0 lt1, 1 dk1, 2 lt2, 3 dk2, 4 to 9 accent1
    /// to accent6, 10 hyperlink, 11 followed hyperlink.
    colours: [[u8; 3]; 12],
    major: Option<String>,
    minor: Option<String>,
}

/// The Office 2007 theme, used when a file has no theme part.
const OFFICE_THEME: [&str; 12] = [
    "FFFFFF", "000000", "EEECE1", "1F497D", "4F81BD", "C0504D", "9BBB59", "8064A2", "4BACC6",
    "F79646", "0000FF", "800080",
];

/// The default 64-entry indexed palette (ECMA-376 section 18.8.27).
pub(crate) const INDEXED_COLOURS: [&str; 64] = [
    "000000", "FFFFFF", "FF0000", "00FF00", "0000FF", "FFFF00", "FF00FF", "00FFFF", "000000",
    "FFFFFF", "FF0000", "00FF00", "0000FF", "FFFF00", "FF00FF", "00FFFF", "800000", "008000",
    "000080", "808000", "800080", "008080", "C0C0C0", "808080", "9999FF", "993366", "FFFFCC",
    "CCFFFF", "660066", "FF8080", "0066CC", "CCCCFF", "000080", "FF00FF", "FFFF00", "00FFFF",
    "800080", "800000", "008080", "0000FF", "00CCFF", "CCFFFF", "CCFFCC", "FFFF99", "99CCFF",
    "FF99CC", "CC99FF", "FFCC99", "3366FF", "33CCCC", "99CC00", "FFCC00", "FF9900", "FF6600",
    "666699", "969696", "003366", "339966", "003300", "333300", "993300", "993366", "333399",
    "333333",
];

/// What colour and theme lookups need: the theme colours and the palette.
struct Palette {
    theme: [[u8; 3]; 12],
    /// Whether the file has a theme part. Without one a theme reference cannot
    /// be resolved from the file, so a cached RGB beside it is what it means.
    theme_part: bool,
    indexed: Vec<[u8; 3]>,
}

/// A 6-digit hex colour, taking the last six digits of an ARGB value.
fn hex_rgb(text: &str) -> Option<[u8; 3]> {
    let text = text.trim();
    if text.len() < 6 || !text.is_ascii() {
        return None;
    }
    let digits = &text[text.len() - 6..];
    let byte = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// A hex colour from a constant table, which always parses.
pub(crate) fn constant_rgb(hex: &str) -> [u8; 3] {
    hex_rgb(hex).unwrap_or([0, 0, 0])
}

impl Theme {
    fn office() -> Theme {
        let mut colours = [[0u8; 3]; 12];
        for (slot, hex) in colours.iter_mut().zip(OFFICE_THEME) {
            *slot = constant_rgb(hex);
        }
        Theme {
            colours,
            major: None,
            minor: None,
        }
    }

    fn read(bytes: Option<Vec<u8>>) -> Theme {
        let Some(bytes) = bytes else {
            return Theme::office();
        };
        let mut theme = Theme::office();
        let mut reader = Reader::new(&bytes);
        let mut slot: Option<usize> = None;
        let mut major_font: Option<bool> = None; // Some(true) inside majorFont
        while let Some(event) = reader.read_event() {
            match event {
                Event::Start(element) => match element.local.as_str() {
                    "majorFont" => major_font = Some(true),
                    "minorFont" => major_font = Some(false),
                    "latin" => {
                        let face = element.attr_local("typeface").filter(|f| !f.is_empty());
                        match (major_font, face) {
                            (Some(true), Some(face)) => theme.major = Some(face.to_string()),
                            (Some(false), Some(face)) => theme.minor = Some(face.to_string()),
                            _ => {}
                        }
                    }
                    "srgbClr" => {
                        if let (Some(index), Some(rgb)) =
                            (slot, element.attr_local("val").and_then(hex_rgb))
                        {
                            theme.colours[index] = rgb;
                        }
                    }
                    "sysClr" => {
                        if let (Some(index), Some(rgb)) =
                            (slot, element.attr_local("lastClr").and_then(hex_rgb))
                        {
                            theme.colours[index] = rgb;
                        }
                    }
                    name => {
                        if let Some(index) = theme_slot(name) {
                            slot = Some(index);
                        }
                    }
                },
                Event::End(name) => {
                    let local = crate::xml::local_name(&name);
                    if theme_slot(local).is_some() {
                        slot = None;
                    }
                    if local == "majorFont" || local == "minorFont" {
                        major_font = None;
                    }
                }
                _ => {}
            }
        }
        theme
    }
}

/// The theme index of a colour slot in `clrScheme`.
fn theme_slot(name: &str) -> Option<usize> {
    Some(match name {
        "lt1" => 0,
        "dk1" => 1,
        "lt2" => 2,
        "dk2" => 3,
        "accent1" => 4,
        "accent2" => 5,
        "accent3" => 6,
        "accent4" => 7,
        "accent5" => 8,
        "accent6" => 9,
        "hlink" => 10,
        "folHlink" => 11,
        _ => return None,
    })
}

/// The indexed palette: the default, replaced by the file's own
/// `<indexedColors>` when it states one.
fn read_palette(bytes: &[u8]) -> Vec<[u8; 3]> {
    let mut palette: Vec<[u8; 3]> = INDEXED_COLOURS
        .iter()
        .map(|hex| constant_rgb(hex))
        .collect();
    let mut custom: Vec<[u8; 3]> = Vec::new();
    let mut in_palette = false;
    let mut reader = Reader::new(bytes);
    while let Some(event) = reader.read_event() {
        match event {
            Event::Start(element) if element.local == "indexedColors" => in_palette = true,
            Event::Start(element) if in_palette && element.local == "rgbColor" => {
                custom.push(
                    element
                        .attr_local("rgb")
                        .and_then(hex_rgb)
                        .unwrap_or([0, 0, 0]),
                );
            }
            Event::End(name) if crate::xml::local_name(&name) == "indexedColors" => {
                in_palette = false;
            }
            _ => {}
        }
    }
    for (slot, rgb) in palette.iter_mut().zip(custom) {
        *slot = rgb;
    }
    palette
}

/// Apply a theme tint (ECMA-376 section 18.8.3, in HLS): negative darkens,
/// positive lightens. `tint` is in thousandths, as it is stored.
fn tinted(rgb: [u8; 3], tint: i16) -> [u8; 3] {
    if tint == 0 {
        return rgb;
    }
    let tint = f64::from(tint) / 1000.0;
    let [r, g, b] = rgb.map(|c| f64::from(c) / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let lightness = (max + min) / 2.0;
    let delta = max - min;
    let (hue, saturation) = if delta == 0.0 {
        (0.0, 0.0)
    } else {
        let saturation = if lightness > 0.5 {
            delta / (2.0 - max - min)
        } else {
            delta / (max + min)
        };
        let hue = if max == r {
            (g - b) / delta + if g < b { 6.0 } else { 0.0 }
        } else if max == g {
            (b - r) / delta + 2.0
        } else {
            (r - g) / delta + 4.0
        };
        (hue / 6.0, saturation)
    };
    let lightness = if tint < 0.0 {
        lightness * (1.0 + tint)
    } else {
        lightness * (1.0 - tint) + tint
    }
    .clamp(0.0, 1.0);
    let channels = if saturation == 0.0 {
        [lightness; 3]
    } else {
        let q = if lightness < 0.5 {
            lightness * (1.0 + saturation)
        } else {
            lightness + saturation - lightness * saturation
        };
        let p = 2.0 * lightness - q;
        [
            hue_channel(p, q, hue + 1.0 / 3.0),
            hue_channel(p, q, hue),
            hue_channel(p, q, hue - 1.0 / 3.0),
        ]
    };
    channels.map(|c| (c * 255.0).round().clamp(0.0, 255.0) as u8)
}

fn hue_channel(p: f64, q: f64, t: f64) -> f64 {
    let t = if t < 0.0 {
        t + 1.0
    } else if t > 1.0 {
        t - 1.0
    } else {
        t
    };
    if t < 1.0 / 6.0 {
        p + (q - p) * 6.0 * t
    } else if t < 0.5 {
        q
    } else if t < 2.0 / 3.0 {
        p + (q - p) * (2.0 / 3.0 - t) * 6.0
    } else {
        p
    }
}

/// A colour element, resolved. A theme colour keeps its reference and the RGB it
/// resolves to; the tint is quantised to thousandths before it is applied, so the
/// stored tint and the RGB agree. An indexed colour becomes its palette RGB.
fn read_colour(element: &Element, palette: &Palette) -> Color {
    if matches!(element.attr_local("auto"), Some("1") | Some("true")) {
        return Color::Auto;
    }
    let cached = element.attr_local("rgb").and_then(hex_rgb);
    if let Some(index) = element
        .attr_local("theme")
        .and_then(|t| t.parse::<u8>().ok())
    {
        let tint = element
            .attr_local("tint")
            .and_then(|t| t.parse::<f64>().ok())
            .filter(|t| t.is_finite())
            .map_or(0, |t| (t.clamp(-1.0, 1.0) * 1000.0).round() as i16);
        // A theme reference is resolved against the file's theme part. Without one,
        // a cached RGB beside it (what this crate's writer leaves) is the colour.
        match (palette.theme.get(usize::from(index)), cached) {
            (Some(base), _) if palette.theme_part => {
                return Color::Theme {
                    index,
                    tint,
                    rgb: tinted(*base, tint),
                };
            }
            (_, Some(rgb)) => return Color::Theme { index, tint, rgb },
            (Some(base), None) => {
                return Color::Theme {
                    index,
                    tint,
                    rgb: tinted(*base, tint),
                };
            }
            (None, None) => return Color::Auto,
        }
    }
    if let Some(rgb) = cached {
        return Color::Rgb(rgb);
    }
    if let Some(index) = element
        .attr_local("indexed")
        .and_then(|t| t.parse::<usize>().ok())
    {
        // 64 and 65 are the system foreground and background, not palette entries.
        return palette
            .indexed
            .get(index)
            .map_or(Color::Auto, |rgb| Color::Rgb(*rgb));
    }
    Color::Auto
}

/// The value of a boolean child such as `<b/>`, where `val="0"` is off.
fn toggle(element: &Element) -> bool {
    !matches!(element.attr_local("val"), Some("0") | Some("false"))
}

/// A boolean attribute such as `wrapText="1"`, which is off when absent.
fn flag(element: &Element, name: &str) -> bool {
    matches!(element.attr_local(name), Some("1") | Some("true"))
}

/// Read a `<font>` through its end. Returns the font, and whether it states an
/// effect (shadow, outline, condensed, extended) the model does not keep.
fn read_font(reader: &mut Reader, palette: &Palette, theme: &Theme) -> (Font, bool) {
    let mut font = Font::default();
    let mut effects = false;
    let mut scheme: Option<String> = None;
    while let Some(event) = reader.read_event() {
        match event {
            Event::Start(element) => match element.local.as_str() {
                "b" => font.bold = toggle(&element),
                "i" => font.italic = toggle(&element),
                "strike" => font.strike = toggle(&element),
                "u" => {
                    font.underline = match element.attr_local("val") {
                        Some("none") => Underline::None,
                        Some("double") | Some("doubleAccounting") => Underline::Double,
                        _ => Underline::Single,
                    }
                }
                "vertAlign" => {
                    font.script = match element.attr_local("val") {
                        Some("superscript") => Script::Superscript,
                        Some("subscript") => Script::Subscript,
                        _ => Script::Baseline,
                    }
                }
                "sz" => {
                    font.size = element
                        .attr_local("val")
                        .and_then(|v| v.parse::<f64>().ok())
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .map_or(0, |v| (v * 100.0).round().min(f64::from(u16::MAX)) as u16);
                }
                "color" => font.color = read_colour(&element, palette),
                "name" => font.name = element.attr_local("val").map(str::to_string),
                "scheme" => scheme = element.attr_local("val").map(str::to_string),
                "condense" | "extend" | "outline" | "shadow" => effects |= toggle(&element),
                _ => {}
            },
            Event::End(name) if crate::xml::local_name(&name) == "font" => break,
            _ => {}
        }
    }
    // A theme face (`+mn-lt`, `+mj-lt`, or a scheme with no name) becomes the
    // face the theme names. The reference itself is not kept.
    font.name = match font.name.as_deref() {
        Some(name) if name.starts_with("+mj") => theme.major.clone(),
        Some(name) if name.starts_with('+') => theme.minor.clone(),
        Some(name) => Some(name.to_string()),
        None => match scheme.as_deref() {
            Some("major") => theme.major.clone(),
            Some("minor") => theme.minor.clone(),
            _ => None,
        },
    };
    (font, effects)
}

/// The number of a named pattern, as ECMA-376 numbers them (`solid` is 1).
fn pattern_index(name: &str) -> u8 {
    match name {
        "solid" => 1,
        "mediumGray" => 2,
        "darkGray" => 3,
        "lightGray" => 4,
        "darkHorizontal" => 5,
        "darkVertical" => 6,
        "darkDown" => 7,
        "darkUp" => 8,
        "darkGrid" => 9,
        "darkTrellis" => 10,
        "lightHorizontal" => 11,
        "lightVertical" => 12,
        "lightDown" => 13,
        "lightUp" => 14,
        "lightGrid" => 15,
        "lightTrellis" => 16,
        "gray125" => 17,
        "gray0625" => 18,
        _ => 0,
    }
}

/// Read a `<fill>` through its end. A gradient keeps its first stop as a solid
/// colour, and says so. Returns the fill and the loss it states, if any.
fn read_fill(reader: &mut Reader, palette: &Palette) -> (Fill, Option<&'static str>) {
    let mut pattern: Option<u8> = None;
    let mut fg = Color::Auto;
    let mut bg = Color::Auto;
    let mut gradient = false;
    let mut first_stop: Option<Color> = None;
    let mut in_stop = false;
    while let Some(event) = reader.read_event() {
        match event {
            Event::Start(element) => match element.local.as_str() {
                "patternFill" => {
                    pattern = Some(element.attr_local("patternType").map_or(0, pattern_index));
                }
                "fgColor" => fg = read_colour(&element, palette),
                "bgColor" => bg = read_colour(&element, palette),
                "gradientFill" => gradient = true,
                "stop" => in_stop = true,
                "color" if in_stop && first_stop.is_none() => {
                    first_stop = Some(read_colour(&element, palette));
                }
                _ => {}
            },
            Event::End(name) => match crate::xml::local_name(&name) {
                "stop" => in_stop = false,
                "fill" => break,
                _ => {}
            },
            _ => {}
        }
    }
    if gradient {
        let fill = Fill {
            pattern: 1,
            fg: first_stop.unwrap_or(Color::Auto),
            bg: Color::Auto,
        };
        return (fill, Some(loss::GRADIENT_FILL));
    }
    match pattern.unwrap_or(0) {
        0 => (Fill::default(), None),
        1 => (
            Fill {
                pattern: 1,
                fg,
                bg: Color::Auto,
            },
            None,
        ),
        other => (
            Fill {
                pattern: other,
                fg,
                bg,
            },
            Some(loss::PATTERN_FILL),
        ),
    }
}

fn border_style(name: &str) -> BorderStyle {
    match name {
        "thin" => BorderStyle::Thin,
        "medium" => BorderStyle::Medium,
        "thick" => BorderStyle::Thick,
        "double" => BorderStyle::Double,
        "hair" => BorderStyle::Hair,
        "dotted" => BorderStyle::Dotted,
        "dashed" => BorderStyle::Dashed,
        "dashDot" => BorderStyle::DashDot,
        "dashDotDot" => BorderStyle::DashDotDot,
        "mediumDashed" => BorderStyle::MediumDashed,
        "mediumDashDot" => BorderStyle::MediumDashDot,
        "mediumDashDotDot" => BorderStyle::MediumDashDotDot,
        "slantDashDot" => BorderStyle::SlantDashDot,
        _ => BorderStyle::None,
    }
}

/// Read a `<border>` through its end. A diagonal edge is not kept, and is said so.
fn read_border(reader: &mut Reader, palette: &Palette) -> (Border, Option<&'static str>) {
    // Edge order: left, right, top, bottom, diagonal.
    let mut sides = [Side::default(); 5];
    let mut target: Option<usize> = None;
    while let Some(event) = reader.read_event() {
        match event {
            Event::Start(element) => {
                let edge = match element.local.as_str() {
                    "left" | "start" => Some(0),
                    "right" | "end" => Some(1),
                    "top" => Some(2),
                    "bottom" => Some(3),
                    "diagonal" => Some(4),
                    "color" => {
                        if let Some(edge) = target {
                            sides[edge].color = read_colour(&element, palette);
                        }
                        None
                    }
                    _ => None,
                };
                if let Some(edge) = edge {
                    target = Some(edge);
                    sides[edge].style =
                        border_style(element.attr_local("style").unwrap_or_default());
                }
            }
            Event::End(name) => match crate::xml::local_name(&name) {
                "left" | "start" | "right" | "end" | "top" | "bottom" | "diagonal" => target = None,
                "border" => break,
                _ => {}
            },
            _ => {}
        }
    }
    let lost = (sides[4].style != BorderStyle::None).then_some(loss::DIAGONAL_BORDER);
    let border = Border {
        left: sides[0],
        right: sides[1],
        top: sides[2],
        bottom: sides[3],
    };
    (border, lost)
}

/// The `<alignment>` attributes the model keeps, and whether the file states any
/// of the others (shrink to fit, reading order, justified last line).
fn read_alignment(element: &Element) -> (Align, bool) {
    let horizontal = match element.attr_local("horizontal") {
        Some("left") => HAlign::Left,
        Some("center") => HAlign::Center,
        Some("right") => HAlign::Right,
        Some("fill") => HAlign::Fill,
        Some("justify") => HAlign::Justify,
        Some("centerContinuous") => HAlign::CenterContinuous,
        Some("distributed") => HAlign::Distributed,
        _ => HAlign::General,
    };
    let vertical = match element.attr_local("vertical") {
        Some("top") => VAlign::Top,
        Some("center") => VAlign::Center,
        Some("justify") => VAlign::Justify,
        Some("distributed") => VAlign::Distributed,
        _ => VAlign::Bottom,
    };
    let indent = element
        .attr_local("indent")
        .and_then(|v| v.parse::<u32>().ok())
        .map_or(0, |v| v.min(255) as u8);
    let rotation = element
        .attr_local("textRotation")
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|v| *v <= 255)
        .map_or(0, |v| v as u8);
    let align = Align {
        horizontal,
        vertical,
        wrap: flag(element, "wrapText"),
        indent,
        rotation,
    };
    let lost = flag(element, "shrinkToFit")
        || flag(element, "justifyLastLine")
        || element.attr_local("readingOrder").is_some_and(|v| v != "0");
    (align, lost)
}

/// Read one `<xf>` through its end: its number format, its look, and the losses
/// its attributes and children state.
fn read_xf_entry(
    reader: &mut Reader,
    element: &Element,
    fonts: &[(Font, bool)],
    fills: &[(Fill, Option<&'static str>)],
    borders: &[(Border, Option<&'static str>)],
) -> (u32, Style, Vec<&'static str>) {
    let index = |name: &str| {
        element
            .attr_local(name)
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0)
    };
    let format = attr_i64(element, "numFmtId").unwrap_or(0).max(0) as u32;
    let mut align = Align::default();
    let mut losses: Vec<&'static str> = Vec::new();
    while let Some(event) = reader.read_event() {
        match event {
            Event::Start(child) => match child.local.as_str() {
                "alignment" => {
                    let (parsed, lost) = read_alignment(&child);
                    align = parsed;
                    if lost {
                        losses.push(loss::CELL_OPTIONS);
                    }
                }
                "protection" if !toggle_locked(&child) || flag(&child, "hidden") => {
                    losses.push(loss::CELL_PROTECTION);
                }
                _ => {}
            },
            Event::End(name) if crate::xml::local_name(&name) == "xf" => break,
            _ => {}
        }
    }
    if flag(element, "quotePrefix") {
        losses.push(loss::CELL_OPTIONS);
    }
    if element
        .attr_local("xfId")
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(0)
        > 0
    {
        losses.push(loss::NAMED_STYLES);
    }
    let font = match fonts.get(index("fontId")) {
        Some((font, effects)) => {
            if *effects {
                losses.push(loss::FONT_EFFECTS);
            }
            font.clone()
        }
        None => Font::default(),
    };
    let fill = match fills.get(index("fillId")) {
        Some((fill, lost)) => {
            losses.extend(*lost);
            *fill
        }
        None => Fill::default(),
    };
    let border = match borders.get(index("borderId")) {
        Some((border, lost)) => {
            losses.extend(*lost);
            *border
        }
        None => Border::default(),
    };
    let style = Style {
        font,
        fill,
        border,
        align,
    };
    (format, style, losses)
}

/// `<protection locked="0">` leaves a cell unlocked; a cell is locked unless the
/// file says otherwise.
fn toggle_locked(element: &Element) -> bool {
    !matches!(element.attr_local("locked"), Some("0") | Some("false"))
}

/// A font identical to the first one is the default font: the application's
/// font, not a look of its own, so it becomes [`Font::default`]. The workbook's
/// default face is noted when it is not the one the writer assumes.
fn normalise_fonts(fonts: &mut [(Font, bool)], default_font_unusual: &mut bool) {
    let Some(first) = fonts.first().map(|(font, _)| font.clone()) else {
        return;
    };
    *default_font_unusual = first.name.as_deref() != Some("Calibri") || first.size != 1100;
    for (font, _) in fonts.iter_mut() {
        if *font == first {
            *font = Font::default();
        }
    }
}

impl CellStyles {
    fn read(archive: &ZipArchive, base: &str) -> CellStyles {
        let mut styles = CellStyles::default();
        let Some(bytes) = archive.read_optional(&resolve_path(base, "styles.xml")) else {
            return styles;
        };
        let theme_bytes = archive.read_optional(&resolve_path(base, "theme/theme1.xml"));
        let theme_part = theme_bytes.is_some();
        let theme = Theme::read(theme_bytes);
        let palette = Palette {
            theme: theme.colours,
            theme_part,
            indexed: read_palette(&bytes),
        };

        let mut fonts: Vec<(Font, bool)> = Vec::new();
        let mut fills: Vec<(Fill, Option<&'static str>)> = Vec::new();
        let mut borders: Vec<(Border, Option<&'static str>)> = Vec::new();
        let mut xfs: Vec<(u32, Style, Vec<&'static str>)> = Vec::new();

        // Only the top-level containers are read. `cellStyleXfs` (named styles)
        // and `dxfs` (differential formats) are left alone, so their `<xf>`,
        // `<font>` and `<fill>` children never reach a cell.
        let mut reader = Reader::new(&bytes);
        while let Some(event) = reader.read_event() {
            let Event::Start(element) = event else {
                continue;
            };
            match element.local.as_str() {
                "numFmts" => loop {
                    match reader.read_event() {
                        Some(Event::Start(child)) if child.local == "numFmt" => {
                            if let (Some(id), Some(code)) =
                                (attr_i64(&child, "numFmtId"), child.attr_local("formatCode"))
                            {
                                styles.codes.insert(id.max(0) as u32, code.to_string());
                            }
                        }
                        Some(Event::End(name)) if crate::xml::local_name(&name) == "numFmts" => {
                            break;
                        }
                        Some(_) => {}
                        None => break,
                    }
                },
                "fonts" => {
                    loop {
                        match reader.read_event() {
                            Some(Event::Start(child)) if child.local == "font" => {
                                fonts.push(read_font(&mut reader, &palette, &theme));
                            }
                            Some(Event::End(name)) if crate::xml::local_name(&name) == "fonts" => {
                                break;
                            }
                            Some(_) => {}
                            None => break,
                        }
                    }
                    normalise_fonts(&mut fonts, &mut styles.default_font_unusual);
                }
                "fills" => loop {
                    match reader.read_event() {
                        Some(Event::Start(child)) if child.local == "fill" => {
                            fills.push(read_fill(&mut reader, &palette));
                        }
                        Some(Event::End(name)) if crate::xml::local_name(&name) == "fills" => {
                            break;
                        }
                        Some(_) => {}
                        None => break,
                    }
                },
                "borders" => loop {
                    match reader.read_event() {
                        Some(Event::Start(child)) if child.local == "border" => {
                            borders.push(read_border(&mut reader, &palette));
                        }
                        Some(Event::End(name)) if crate::xml::local_name(&name) == "borders" => {
                            break;
                        }
                        Some(_) => {}
                        None => break,
                    }
                },
                "cellXfs" => loop {
                    match reader.read_event() {
                        Some(Event::Start(child)) if child.local == "xf" => {
                            xfs.push(read_xf_entry(&mut reader, &child, &fonts, &fills, &borders));
                        }
                        Some(Event::End(name)) if crate::xml::local_name(&name) == "cellXfs" => {
                            break;
                        }
                        Some(_) => {}
                        None => break,
                    }
                },
                _ => {}
            }
        }

        for (format, style, losses) in xfs {
            styles.formats.push(format);
            styles.looks.push(LookSpec { style, losses });
        }
        styles.mapped = vec![None; styles.looks.len()];
        styles
    }

    /// The table index of the look of `<cellXfs>` entry `xf`, interning it on
    /// first use. `0` for the default, for an entry that does not exist, and for
    /// a look past the cap, which is noted once as a group.
    fn look(
        &mut self,
        xf: u32,
        sheet: &str,
        place: impl FnOnce() -> String,
        notes: &mut ImportNotes,
    ) -> u32 {
        let index = xf as usize;
        let Some(spec) = self.looks.get(index) else {
            return 0;
        };
        if let Some(done) = self.mapped[index] {
            return done;
        }
        let place = place();
        let (style, losses) = (spec.style.clone(), spec.losses.clone());
        for loss in losses {
            let full = match sheet.is_empty() {
                true => format!("{loss} ({place})"),
                false => format!("{sheet}: {loss} ({place})"),
            };
            notes.add(sheet, loss, &place, full);
        }
        let look = match self.table.intern(&style) {
            Ok(look) => look,
            Err(_) => {
                notes.add(
                    "",
                    loss::STYLE_CAP,
                    &place,
                    format!(
                        "a cell format beyond the 65,535 kept is kept as the default ({place})"
                    ),
                );
                0
            }
        };
        self.mapped[index] = Some(look);
        look
    }

    /// The number-format code for a style, when it has a non-default one.
    ///
    /// `General` is the absence of a format rather than a format, so it is
    /// reported as `None`; storing it would put a meaningless string on the
    /// majority of cells in every workbook.
    fn format_code(&self, style_index: Option<usize>) -> Option<String> {
        let id = style_index.and_then(|at| self.formats.get(at).copied())?;
        crate::formats::stored_builtin_format(id, self.codes.get(&id).map(String::as_str))
    }

    fn shows_a_date(&self, style_index: Option<usize>) -> bool {
        let Some(id) = style_index.and_then(|at| self.formats.get(at).copied()) else {
            return false;
        };
        crate::formats::is_date_format(id, self.codes.get(&id).map(String::as_str))
    }
}

/// The workbook's shared string table.
#[derive(Debug, Default)]
struct SharedStrings {
    entries: Vec<String>,
    /// Whether each entry is made of formatted runs, by index into `entries`.
    rich: Vec<bool>,
}

impl SharedStrings {
    /// Whether the entry at `index` is rich text, whose formatting is not kept.
    fn is_rich(&self, index: usize) -> bool {
        self.rich.get(index).copied().unwrap_or(false)
    }

    fn read(archive: &ZipArchive, base: &str) -> SharedStrings {
        let Some(bytes) = archive.read_optional(&resolve_path(base, "sharedStrings.xml")) else {
            return SharedStrings::default();
        };

        let mut entries = Vec::new();
        let mut rich = Vec::new();
        let mut reader = Reader::new(&bytes);
        while let Some(event) = reader.read_event() {
            let Event::Start(element) = event else {
                continue;
            };
            if element.local != "si" {
                continue;
            }
            // An `<si>` may be a single `<t>` or a sequence of `<r><t>` runs
            // with different formatting; the text is the concatenation either
            // way.
            let mut text = String::new();
            let mut runs = 0usize;
            let mut depth = 1usize;
            while let Some(event) = reader.read_event() {
                match event {
                    Event::End(name) if name == element.qname => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    Event::Start(inner) if inner.qname == element.qname => depth += 1,
                    Event::Start(inner) if inner.local == "r" => runs += 1,
                    Event::Start(inner) if inner.local == "t" => {
                        text.push_str(&crate::xml::text_of(&mut reader, &inner.qname));
                    }
                    // `<rPh>` holds phonetic guides for CJK text, which are an
                    // annotation rather than content.
                    Event::Start(inner) if inner.local == "rPh" => {
                        let _ = crate::xml::text_of(&mut reader, &inner.qname);
                    }
                    _ => {}
                }
            }
            entries.push(text);
            rich.push(runs > 0);
        }
        SharedStrings { entries, rich }
    }

    fn get(&self, index: usize) -> Option<String> {
        self.entries.get(index).cloned()
    }
}

// ---------------------------------------------------------------------------
// The cell reader
//
// `parse` above answers "what does this spreadsheet say?" and throws away
// everything that is not text. This half answers "what is this spreadsheet?"
// and keeps the parts a conversion has to carry: the type of each value, the
// formula behind it, the format that decides whether a number is a date, and
// the rows the author hid.
// ---------------------------------------------------------------------------

/// Parse a SpreadsheetML package into the cell model.
pub fn parse_workbook(archive: &ZipArchive, package: &Package) -> Result<Workbook, PdfError> {
    let workbook_xml = archive.read(&package.main_part)?;
    let base = package.base();
    let shared = SharedStrings::read(archive, &base);
    let mut styles = CellStyles::read(archive, &base);
    let mut notes = ImportNotes::new();

    let date_1904 = attribute_of_each(&workbook_xml, "workbookPr", "date1904")
        .iter()
        .any(|value| value == "1" || value == "true");
    let mut workbook = Workbook {
        defined_names: read_defined_names(&workbook_xml),
        date_1904,
        ..Workbook::default()
    };
    // LibreOffice writes an empty `workbookProtection` when nothing is locked, so
    // the element alone says nothing; `lockStructure` is what locks the structure.
    let locked = attribute_of_each(&workbook_xml, "workbookProtection", "lockStructure")
        .iter()
        .any(|value| value == "1" || value == "true");
    if locked {
        notes.add(
            "",
            loss::PROTECTION,
            "workbook",
            "workbook protection not imported; the structure opens unlocked".to_string(),
        );
    }

    for sheet in read_sheet_list_including_hidden(&workbook_xml) {
        let Some(path) = package.main_rels.resolve(&base, &sheet.relationship) else {
            continue;
        };
        let Some(bytes) = archive.read_optional(&path) else {
            continue;
        };

        let rels = Rels::for_part(archive, &path);
        let links = read_hyperlinks(&bytes, &rels, &base);
        let mut parsed = read_cells(
            &bytes,
            &shared,
            &mut styles,
            &links,
            &sheet.name,
            &mut notes,
        );
        note_related_parts(archive, &path, &rels, &sheet.name, &mut notes);
        parsed.name = sheet.name;
        parsed.hidden = sheet.hidden;
        workbook.sheets.push(parsed);
    }

    if workbook.sheets.is_empty() {
        return Err(PdfError::MissingPart("xlsx contains no worksheets".into()));
    }
    // The default face is only worth a note when the workbook has a look of its
    // own, since a plain workbook has nothing that depends on it.
    if styles.default_font_unusual && styles.table.count() > 1 {
        notes.add(
            "",
            loss::DEFAULT_FONT,
            "default font",
            "the workbook's default font face and size are not imported; unformatted cells use the application font".to_string(),
        );
    }
    workbook.styles = std::mem::take(&mut styles.table);
    workbook.import_notes = notes.into_lines();
    Ok(workbook)
}

/// A worksheet as named by the workbook, hidden ones included.
struct SheetEntry {
    name: String,
    relationship: String,
    hidden: bool,
}

/// Like [`read_sheet_list`], but keeps hidden sheets and says which they are.
///
/// The text reader drops them; a conversion cannot, or the workbook it writes
/// is missing sheets that were in the one it read.
fn read_sheet_list_including_hidden(xml: &[u8]) -> Vec<SheetEntry> {
    let mut sheets = Vec::new();
    let mut reader = Reader::new(xml);
    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        if element.local != "sheet" {
            continue;
        }
        let Some(relationship) = element.attr_local("id") else {
            continue;
        };
        sheets.push(SheetEntry {
            name: element
                .attr_local("name")
                .unwrap_or("Sheet")
                .trim()
                .to_string(),
            relationship: relationship.to_string(),
            hidden: matches!(
                element.attr_local("state"),
                Some("hidden") | Some("veryHidden")
            ),
        });
    }
    sheets
}

/// Workbook-level names, such as `Tax_Rate` standing for `Rates!$A$1`.
fn read_defined_names(xml: &[u8]) -> Vec<DefinedName> {
    /// A workbook naming more ranges than this is not one a person wrote.
    const MAX_NAMES: usize = 1 << 14;

    let mut names = Vec::new();
    let mut reader = Reader::new(xml);
    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        if element.local != "definedName" || names.len() >= MAX_NAMES {
            continue;
        }
        let Some(name) = element.attr_local("name").map(str::to_string) else {
            continue;
        };
        // `localSheetId` is what scopes a name to one sheet; without it the
        // name belongs to the workbook.
        let sheet = attr_i64(&element, "localSheetId").and_then(|id| u32::try_from(id).ok());
        let refers_to = crate::xml::text_of(&mut reader, &element.qname);
        if refers_to.trim().is_empty() {
            continue;
        }
        names.push(DefinedName {
            name,
            refers_to: refers_to.trim().to_string(),
            sheet,
        });
    }
    names
}

/// Read one worksheet into cells, keeping types, formulas and formats.
fn read_cells(
    xml: &[u8],
    shared: &SharedStrings,
    styles: &mut CellStyles,
    links: &HashMap<(usize, usize), String>,
    sheet_name: &str,
    notes: &mut ImportNotes,
) -> Sheet {
    let mut sheet = Sheet::default();
    let mut reader = Reader::new(xml);
    let mut cells_read = 0usize;
    let mut row_index = 0usize;
    let mut last_column = 0usize;
    // The look of each column that a `<col style>` formats, by zero-based
    // column, and of each row that a `<row s customFormat>` formats. A cell that
    // does not exist takes its row's look, else its column's (ECMA-376 18.3.1.4);
    // these are runs, so a formatted column of a million rows costs one entry.
    let mut column_looks: Vec<u32> = Vec::new();
    let mut row_looks: BTreeMap<u32, u32> = BTreeMap::new();
    // The look of the row being read, `0` when it states none.
    let mut row_look = 0u32;
    // The range of the conditional-format block being read, and whether it is an
    // extension (`x14:`) block, whose rules have no range of their own.
    let mut cf_range = String::new();
    let mut cf_extension = false;
    let mut sparkline_groups = 0usize;

    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        match element.local.as_str() {
            // `<pane>` states the split; only a frozen one is a frozen pane,
            // a split pane is a scrolling convenience with no such meaning.
            "pane" => {
                if matches!(
                    element.attr_local("state"),
                    Some("frozen") | Some("frozenSplit")
                ) {
                    let columns = attr_i64(&element, "xSplit").unwrap_or(0).max(0) as u32;
                    let rows = attr_i64(&element, "ySplit").unwrap_or(0).max(0) as u32;
                    if rows > 0 || columns > 0 {
                        sheet.frozen = Some((rows, columns));
                    }
                }
            }
            "col" => {
                let first = attr_i64(&element, "min").unwrap_or(1).max(1) as usize;
                let last = attr_i64(&element, "max").unwrap_or(0).max(1) as usize;
                let hidden = matches!(element.attr_local("hidden"), Some("1") | Some("true"));
                let width = element
                    .attr_local("width")
                    .and_then(|w| w.parse::<f64>().ok());
                let look = attr_i64(&element, "style")
                    .and_then(|xf| u32::try_from(xf).ok())
                    .filter(|xf| *xf != 0)
                    .map_or(0, |xf| {
                        styles.look(
                            xf,
                            sheet_name,
                            || format!("column {}", crate::sheet::column_name((first - 1) as u32)),
                            notes,
                        )
                    });
                for column in first..=last.min(MAX_COLUMNS) {
                    let index = column - 1;
                    if look != 0 {
                        if column_looks.is_empty() {
                            column_looks.resize(MAX_COLUMNS, 0);
                        }
                        column_looks[index] = look;
                    }
                    if hidden {
                        sheet.hidden_columns.push(index as u32);
                    }
                    if let Some(width) = width {
                        if sheet.column_widths.len() <= index {
                            sheet.column_widths.resize(index + 1, 0.0);
                        }
                        sheet.column_widths[index] = width;
                    }
                }
                if attr_i64(&element, "outlineLevel").unwrap_or(0) > 0 {
                    let place = format!("column {}", crate::sheet::column_name((first - 1) as u32));
                    notes.add(
                        sheet_name,
                        loss::OUTLINE,
                        &place,
                        format!("{sheet_name}: {place} is grouped, grouping not imported"),
                    );
                }
            }
            "conditionalFormatting" => {
                cf_range = element.attr_local("sqref").unwrap_or_default().to_string();
                cf_extension = element.qname.contains(':');
            }
            "cfRule" => {
                let kind = element.attr_local("type").unwrap_or("unknown");
                let place = match cf_extension {
                    true => format!("extension rule ({kind})"),
                    false => format!("range {cf_range} ({kind})"),
                };
                notes.add(
                    sheet_name,
                    loss::CONDITIONAL_FORMAT,
                    &place,
                    format!("{sheet_name}: conditional-format rule not imported, {place}"),
                );
            }
            "dataValidation" => {
                let kind = element.attr_local("type").unwrap_or("any");
                // An extension rule (a list drawn from another sheet) states its
                // range as a child element, not an attribute.
                let place = match element.attr_local("sqref") {
                    Some(range) => format!("range {range} ({kind})"),
                    None => format!("extension rule ({kind})"),
                };
                notes.add(
                    sheet_name,
                    loss::VALIDATION,
                    &place,
                    format!("{sheet_name}: data-validation rule not imported, {place}"),
                );
            }
            "autoFilter" => {
                let range = element.attr_local("ref").unwrap_or_default();
                let place = format!("range {range}");
                notes.add(
                    sheet_name,
                    loss::AUTOFILTER,
                    &place,
                    format!(
                        "{sheet_name}: autofilter not imported, {place}; the rows it hides stay hidden"
                    ),
                );
            }
            "sheetProtection" => notes.add(
                sheet_name,
                loss::PROTECTION,
                "sheet",
                format!("{sheet_name}: sheet protection not imported; the sheet opens unprotected"),
            ),
            "sparklineGroup" => {
                sparkline_groups += 1;
                let place = format!("group {sparkline_groups}");
                notes.add(
                    sheet_name,
                    loss::SPARKLINES,
                    &place,
                    format!("{sheet_name}: sparkline {place} not imported"),
                );
            }
            "row" => {
                row_index = attr_i64(&element, "r")
                    .map(|r| (r.max(1) as usize) - 1)
                    .unwrap_or(row_index + 1);
                last_column = 0;
                // `s` applies to the row only when `customFormat` says so.
                row_look = 0;
                if flag(&element, "customFormat")
                    && row_index < MAX_ROWS
                    && let Some(xf) = attr_i64(&element, "s").and_then(|xf| u32::try_from(xf).ok())
                    && xf != 0
                {
                    row_look =
                        styles.look(xf, sheet_name, || format!("row {}", row_index + 1), notes);
                    if row_look != 0 {
                        row_looks.insert(row_index as u32, row_look);
                    }
                }
                if matches!(element.attr_local("hidden"), Some("1") | Some("true")) {
                    sheet.hidden_rows.push(row_index as u32);
                }
                if attr_i64(&element, "outlineLevel").unwrap_or(0) > 0 {
                    let place = format!("row {}", row_index + 1);
                    notes.add(
                        sheet_name,
                        loss::OUTLINE,
                        &place,
                        format!("{sheet_name}: {place} is grouped, grouping not imported"),
                    );
                }
                // `ht` is the height in points. A height that is missing, zero or
                // not a number is no height at all.
                let height = element
                    .attr_local("ht")
                    .and_then(|h| h.parse::<f64>().ok())
                    .filter(|h| h.is_finite() && *h > 0.0);
                if let Some(height) = height.filter(|_| row_index < MAX_ROWS) {
                    if sheet.row_heights.len() <= row_index {
                        sheet.row_heights.resize(row_index + 1, 0.0);
                    }
                    sheet.row_heights[row_index] = height;
                }
            }
            "mergeCell" => {
                if let Some(range) = element.attr_local("ref").and_then(Range::parse) {
                    sheet.merges.push(range);
                }
            }
            "c" => {
                if cells_read >= MAX_CELLS_PER_SHEET {
                    break;
                }
                cells_read += 1;

                let (column, row) = match element.attr_local("r").and_then(parse_reference) {
                    Some(position) => position,
                    // Without a reference the cell follows the previous one in
                    // its row, which is how a sheet written without `r` is
                    // meant to be read.
                    None => (last_column, row_index),
                };
                last_column = column + 1;
                if column >= MAX_COLUMNS {
                    continue;
                }

                let style = attr_i64(&element, "s").and_then(|v| usize::try_from(v).ok());
                let (value, formula, array, rich) = read_typed_cell(&mut reader, &element, shared);
                let formula = match array {
                    None => formula,
                    Some(reference) => {
                        let at = crate::sheet::a1(row as u32, column as u32);
                        array_formula(&reference, formula, sheet_name, &at, notes)
                    }
                };

                let look = match style {
                    Some(xf) if xf != 0 => styles.look(
                        xf as u32,
                        sheet_name,
                        || crate::sheet::a1(row as u32, column as u32),
                        notes,
                    ),
                    _ => 0,
                };

                // A cell with nothing in it and no formula is not a cell, unless
                // it is formatted differently from what its row or column already
                // gives it: then it is a style-only cell. One that is empty but
                // computed is a cell: the formula is the content.
                if value.is_empty() && formula.is_none() {
                    let covering = match row_look {
                        0 => column_looks.get(column).copied().unwrap_or(0),
                        row => row,
                    };
                    if look != covering {
                        if look != 0 {
                            sheet.set(Cell {
                                style: look,
                                row: row as u32,
                                column: column as u32,
                                ..Cell::default()
                            });
                        } else {
                            let at = crate::sheet::a1(row as u32, column as u32);
                            notes.add(
                                sheet_name,
                                loss::RESET_CELLS,
                                &at,
                                format!(
                                    "{sheet_name}!{at}: cell reset to the default inside a formatted row or column, not kept"
                                ),
                            );
                        }
                    }
                    continue;
                }
                if rich {
                    let at = crate::sheet::a1(row as u32, column as u32);
                    notes.add(
                        sheet_name,
                        loss::RICH_TEXT,
                        &at,
                        format!(
                            "{sheet_name}!{at}: rich-text cell kept as plain text, its run formatting is not imported"
                        ),
                    );
                }

                sheet.set(Cell {
                    style: look,
                    row: row as u32,
                    column: column as u32,
                    value,
                    formula,
                    number_format: styles.format_code(style),
                    href: links.get(&(column, row)).cloned(),
                });
            }
            _ => {}
        }
    }

    sheet.hidden_rows.sort_unstable();
    sheet.hidden_rows.dedup();
    sheet.hidden_columns.sort_unstable();
    sheet.hidden_columns.dedup();
    crate::sheet::trim_row_heights(&mut sheet.row_heights);

    // Rows arrive keyed by row, so each run is one row until `normalize` joins
    // neighbours that share a look.
    let mut rows: Vec<StyleRun> = row_looks
        .into_iter()
        .map(|(row, xf)| StyleRun {
            first: row,
            last: row,
            xf,
        })
        .collect();
    normalize(&mut rows);
    sheet.row_styles = rows;
    let mut columns: Vec<StyleRun> = column_looks
        .iter()
        .enumerate()
        .filter(|(_, xf)| **xf != 0)
        .map(|(column, xf)| StyleRun {
            first: column as u32,
            last: column as u32,
            xf: *xf,
        })
        .collect();
    normalize(&mut columns);
    sheet.column_styles = columns;
    sheet
}

/// What an array formula's `<f t="array" ref="...">` becomes in the cell model.
///
/// A single cell whose formula the engine evaluates the same way as an ordinary
/// one keeps that formula. Any other array formula keeps the value the file
/// stored, and the reason goes into the notes: a range of several cells, or an
/// expression the engine would evaluate as one value where Excel evaluates it
/// element by element (`SUM(A1:A3*B1:B3)`).
fn array_formula(
    reference: &str,
    text: Option<String>,
    sheet_name: &str,
    at: &str,
    notes: &mut ImportNotes,
) -> Option<String> {
    let ends: Vec<&str> = reference.split(':').collect();
    let single = match ends.as_slice() {
        [_] => true,
        [first, last] => crate::sheet::parse_a1(first) == crate::sheet::parse_a1(last),
        _ => false,
    };
    if !single {
        notes.add(
            sheet_name,
            loss::ARRAY_VALUES,
            reference,
            format!("{sheet_name}!{reference}: array formula {reference} kept as values"),
        );
        return None;
    }
    let text = text?;
    if crate::calc::array_formula_is_ordinary(&text) {
        return Some(text);
    }
    notes.add(
        sheet_name,
        loss::ARRAY_CACHED,
        at,
        format!(
            "{sheet_name}!{at}: array formula {{={text}}} kept as its cached value; array evaluation is not modelled"
        ),
    );
    None
}

/// Notes for the parts a worksheet reaches through its relationships, which the
/// cell reader does not open: comments, drawings (pictures, charts, shapes),
/// tables and pivot tables. Each is named, counted and placed; none is read.
fn note_related_parts(
    archive: &ZipArchive,
    path: &str,
    rels: &Rels,
    sheet_name: &str,
    notes: &mut ImportNotes,
) {
    let folder = split_path(path).0;
    let part = |target: &str| archive.read_optional(&resolve_path(&folder, target));

    for rel in rels.all("comments") {
        let Some(bytes) = part(&rel.target) else {
            continue;
        };
        for reference in attribute_of_each(&bytes, "comment", "ref") {
            notes.add(
                sheet_name,
                loss::COMMENTS,
                &reference,
                format!("{sheet_name}: cell comment at {reference} not imported"),
            );
        }
    }
    for rel in rels.all("drawing") {
        let Some(bytes) = part(&rel.target) else {
            continue;
        };
        for (index, anchor) in drawing_anchors(&bytes).into_iter().enumerate() {
            let place = match anchor {
                Some((column, row)) => crate::sheet::a1(row, column),
                None => format!("object {}", index + 1),
            };
            notes.add(
                sheet_name,
                loss::DRAWINGS,
                &place,
                format!("{sheet_name}: drawing object not imported ({place})"),
            );
        }
    }
    for rel in rels.all("table") {
        let Some(bytes) = part(&rel.target) else {
            continue;
        };
        for reference in attribute_of_each(&bytes, "table", "ref") {
            notes.add(
                sheet_name,
                loss::TABLES,
                &reference,
                format!("{sheet_name}: table at {reference} is kept as its cells, not as a table"),
            );
        }
    }
    for rel in rels.all("pivotTable") {
        let Some(bytes) = part(&rel.target) else {
            continue;
        };
        for reference in attribute_of_each(&bytes, "location", "ref") {
            notes.add(
                sheet_name,
                loss::PIVOTS,
                &reference,
                format!("{sheet_name}: pivot table at {reference} is kept as its cached values"),
            );
        }
    }
}

/// The `attr` of every element named `local`, in document order.
fn attribute_of_each(xml: &[u8], local: &str, attr: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut reader = Reader::new(xml);
    while let Some(event) = reader.read_event() {
        if let Event::Start(element) = event
            && element.local == local
        {
            values.push(element.attr_local(attr).unwrap_or_default().to_string());
        }
    }
    values
}

/// The top-left cell of each object a drawing part anchors, `None` for an
/// anchor that states no cell (an absolute one).
fn drawing_anchors(xml: &[u8]) -> Vec<Option<(u32, u32)>> {
    let mut anchors: Vec<Option<(u32, u32)>> = Vec::new();
    let mut reader = Reader::new(xml);
    while let Some(event) = reader.read_event() {
        let Event::Start(element) = event else {
            continue;
        };
        match element.local.as_str() {
            "twoCellAnchor" | "oneCellAnchor" | "absoluteAnchor" => anchors.push(None),
            "from" => {
                if let Some(cell) = read_anchor_cell(&mut reader, &element)
                    && let Some(last) = anchors.last_mut()
                {
                    *last = Some(cell);
                }
            }
            _ => {}
        }
    }
    anchors
}

/// The `col` and `row` of an anchor's `from`, both zero-based.
fn read_anchor_cell(reader: &mut Reader, start: &Element) -> Option<(u32, u32)> {
    let (mut column, mut row) = (None, None);
    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == start.qname => break,
            Event::Start(child) if child.local == "col" => {
                column = crate::xml::text_of(reader, &child.qname)
                    .trim()
                    .parse::<u32>()
                    .ok();
            }
            Event::Start(child) if child.local == "row" => {
                row = crate::xml::text_of(reader, &child.qname)
                    .trim()
                    .parse::<u32>()
                    .ok();
            }
            _ => {}
        }
    }
    Some((column?, row?))
}

/// The text of an inline string (`<is>`), and how many formatted runs (`<r>`) it
/// is made of. The runs are the formatting this model does not keep.
fn inline_text(reader: &mut Reader, start: &Element) -> (String, usize) {
    let mut text = String::new();
    let mut runs = 0usize;
    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == start.qname => break,
            Event::Start(child) if child.local == "r" => runs += 1,
            Event::Start(child) if child.local == "t" => {
                text.push_str(&crate::xml::text_of(reader, &child.qname));
            }
            _ => {}
        }
    }
    (text, runs)
}

/// Read one `<c>` as a typed value, its formula, and the range of an array
/// formula (`ref`) when the formula is one.
///
/// The difference from [`read_cell_value`] is what is kept rather than how it
/// is found: the type stays a type instead of becoming its rendering, and the
/// `<f>` element is read instead of skipped.
fn read_typed_cell(
    reader: &mut Reader,
    start: &Element,
    shared: &SharedStrings,
) -> (Value, Option<String>, Option<String>, bool) {
    let cell_type = start.attr_local("t").unwrap_or("n").to_string();
    let mut stored = String::new();
    let mut inline = String::new();
    let mut inline_runs = 0usize;
    let mut formula = None;
    let mut array = None;

    while let Some(event) = reader.read_event() {
        match event {
            Event::End(name) if name == start.qname => break,
            Event::Start(element) => match element.local.as_str() {
                "v" => stored = crate::xml::text_of(reader, &element.qname),
                "is" => {
                    let (text, runs) = inline_text(reader, &element);
                    inline.push_str(&text);
                    inline_runs += runs;
                }
                "t" => {
                    let text = crate::xml::text_of(reader, &element.qname);
                    if !text.is_empty() {
                        inline.push_str(&text);
                    }
                }
                "f" => {
                    // An array formula names its range; a single cell is the
                    // cell itself when the range is left out.
                    if element.attr_local("t") == Some("array") {
                        let range = element
                            .attr_local("ref")
                            .or_else(|| start.attr_local("r"))
                            .unwrap_or_default();
                        array = Some(range.to_string());
                    }
                    let text = crate::xml::text_of(reader, &element.qname);
                    // A shared formula is stated once and referenced by the
                    // cells that reuse it; those arrive with an empty `<f>`,
                    // and an empty string is not a formula.
                    if !text.trim().is_empty() {
                        // Excel spells SINGLE, the `@` operator, with a prefix.
                        formula = Some(crate::calc::rename_calls(
                            text.trim(),
                            "_xlfn.SINGLE",
                            "SINGLE",
                        ));
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    let stored = stored.trim();
    let inline = inline.trim();
    let rich = match cell_type.as_str() {
        "s" => stored
            .parse::<usize>()
            .ok()
            .is_some_and(|index| shared.is_rich(index)),
        "inlineStr" => inline_runs > 0,
        _ => false,
    };

    let value = match cell_type.as_str() {
        "s" => stored
            .parse::<usize>()
            .ok()
            .and_then(|index| shared.get(index))
            .map(Value::Text)
            .unwrap_or_default(),
        "inlineStr" => match inline.is_empty() {
            true => Value::Empty,
            false => Value::Text(inline.to_string()),
        },
        // A formula's string result, already text.
        "str" => match stored.is_empty() {
            true => Value::Empty,
            false => Value::Text(stored.to_string()),
        },
        "b" => match stored {
            "1" => Value::Bool(true),
            "0" => Value::Bool(false),
            _ => Value::Empty,
        },
        "e" => match CellError::from_code(stored) {
            Some(error) => Value::Error(error),
            // An error code this build does not know is kept as what the file
            // said rather than guessed at.
            None if !stored.is_empty() => Value::Text(stored.to_string()),
            None => Value::Empty,
        },
        // A number, and the default when `t` is absent. A date stays the number
        // it is stored as; the format code on the cell is what says otherwise,
        // and turning it into text here would be the same flattening this model
        // exists to avoid.
        _ => {
            let text = match inline.is_empty() {
                false => inline,
                true => stored,
            };
            match text.parse::<f64>() {
                Ok(number) => Value::Number(number),
                Err(_) if text.is_empty() => Value::Empty,
                Err(_) => Value::Text(text.to_string()),
            }
        }
    };

    (value, formula, array, rich)
}
